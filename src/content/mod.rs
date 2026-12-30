//! 문서 내용 색인
//!
//! - 뽑은 글자는 LZ4로 눌러 SQLite에 보관
//! - 찾기용 색인은 '두 글자 조각'(바이그램) — 한글은 낱말 경계가 없어도, 띄어쓰기가 달라도 찾음
//!   예) "기술이전" ⇒ 기술·술이·이전. 띄어쓰기는 빼고 맞추므로 "기술 이전"으로 쓴 문서도 찾음
//! - 조각으로 후보를 좁힌 뒤 실제 본문에서 다시 확인하고, 웹 검색처럼 앞뒤 문장(미리 보기)을 만듦

pub mod editor;
pub mod extract;
pub mod hwp;
pub mod ocr;
pub mod pdf;
pub mod worker;

use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// 엑셀 읽는 방식 판 (2: 행 차례·숫자 칸)
const XLSX_VER: i64 = 2;
pub const ST_OK: i64 = 1;
pub const ST_EMPTY: i64 = 2;
pub const ST_FAILED: i64 = 3;
pub const ST_SKIPPED: i64 = 4;

/// 글자를 어디서 얻었나 (docs.src)
pub mod src {
    /// 문서 안 글자
    pub const DOC: u8 = 0;
    /// 그림·스캔 쪽을 판독한 글자 (깃털 캡처 판독 결과 포함)
    pub const OCR: u8 = 1;
    /// 판독 기다림 (문서 글자만 들어 있음)
    pub const OCR_WAIT: u8 = 2;
    /// 판독하다 실패 (손상된 그림 등)
    pub const OCR_FAIL: u8 = 3;
    /// 윈도에 판독 언어가 없어 판독 못 함 — 언어를 설치하면 다시 판독
    pub const OCR_NOENGINE: u8 = 4;
}

#[derive(Clone, Debug, Default)]
#[allow(dead_code)] // 크기·시각은 다음 판 미리 보기 창에서 씀
pub struct ContentHit {
    pub path: String,
    pub size: u64,
    pub mtime: u32,
    /// 본문에 나온 횟수(검색어 모두 합)
    pub count: u32,
    /// 앞뒤 문장
    pub snippet: String,
    /// 미리 보기 안에서 검색어 자리(바이트)
    pub marks: Vec<(usize, usize)>,
    /// 글자 출처 (src::DOC·src::OCR)
    pub src: u8,
}

pub struct Store {
    conn: Connection,
}

const B36: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

#[inline]
fn b36(mut v: u32, out: &mut String) {
    let mut buf = [b'0'; 4];
    for i in (0..4).rev() {
        buf[i] = B36[(v % 36) as usize];
        v /= 36;
    }
    out.push_str(std::str::from_utf8(&buf).unwrap());
}

#[inline]
fn fold(c: char) -> char {
    c.to_ascii_lowercase()
}

/// 내용 검색에서 건너뛰는 글자 — 띄어쓰기·줄바꿈·붙임표·밑줄·가운뎃점
/// ("SEED LAB" = "SEED-LAB" = "SEEDLAB", "기술 이전" = "기술이전")
#[inline]
pub fn is_joiner(c: char) -> bool {
    c.is_whitespace() || matches!(c, '-' | '_' | '·' | '‧' | '・' | '\u{2010}' | '\u{2011}')
}

/// 앞뒤 문장을 검색할 때 바로 만드는 결과 수 (나머지는 보일 때)
const SNIP_EAGER: usize = 200;

/// 색인 방식이 바뀌면 올림 (예전 색인은 지우고 다시 읽음)
const SCHEMA: i64 = 3;

/// 본문 → 조각 낱말들 (띄어쓰기 무시, 문장 부호에서 끊음)
pub fn grams_of(text: &str) -> String {
    let mut set: HashSet<u64> = HashSet::with_capacity(4096);
    let mut prev: Option<char> = None;
    for c in text.chars() {
        if is_joiner(c) {
            continue;
        }
        if !c.is_alphanumeric() {
            prev = None;
            continue;
        }
        let c = fold(c);
        if !c.is_ascii() {
            set.insert((c as u64) << 32);
        }
        if let Some(p) = prev {
            set.insert(((p as u64) << 32) | (c as u64 + 1));
        }
        prev = Some(c);
    }
    let mut out = String::with_capacity(set.len() * 10);
    for g in set {
        token(g, &mut out);
        out.push(' ');
    }
    out
}

#[inline]
fn token(g: u64, out: &mut String) {
    let a = (g >> 32) as u32;
    let b = (g & 0xFFFF_FFFF) as u32;
    if b == 0 {
        out.push('u');
        b36(a, out);
    } else {
        out.push('b');
        b36(a, out);
        b36(b - 1, out);
    }
}

/// 두 글자 이하 한글 낱말 — 띄어쓰기를 넘어 맞추지 않고 쓴 그대로만 찾음
/// ('보고 결과'를 붙이면 '고결'이 되는 것처럼, 짧은 말은 낱말 경계를 넘는 엉뚱한 맞춤이 많음)
pub fn short_hangul(t: &str) -> bool {
    let t = t.trim();
    let n = t.chars().count();
    (1..=2).contains(&n) && t.chars().all(|c| ('가'..='힣').contains(&c))
}

fn short_hangul_bytes(t: &[u8]) -> bool {
    std::str::from_utf8(t).map(short_hangul).unwrap_or(false)
}

/// 검색어 하나 → 띄어쓰기 뺀 소문자 바이트
pub fn norm_term(t: &str) -> String {
    t.chars().filter(|c| !is_joiner(*c)).map(fold).collect()
}

/// 검색어 → 색인 조각 (없으면 색인으로 좁힐 수 없음)
pub fn query_grams(terms: &[String]) -> Vec<String> {
    let mut set: Vec<String> = Vec::new();
    for t in terms {
        let n = norm_term(t);
        let chars: Vec<char> = n.chars().collect();
        // 문장 부호로 끊긴 덩어리마다
        let mut runs: Vec<Vec<char>> = vec![Vec::new()];
        for c in chars {
            if c.is_alphanumeric() {
                runs.last_mut().unwrap().push(c);
            } else if !runs.last().unwrap().is_empty() {
                runs.push(Vec::new());
            }
        }
        for r in runs {
            if r.len() >= 2 {
                for w in r.windows(2) {
                    let mut s = String::new();
                    token(((w[0] as u64) << 32) | (w[1] as u64 + 1), &mut s);
                    if !set.contains(&s) {
                        set.push(s);
                    }
                }
            } else if r.len() == 1 && !r[0].is_ascii() {
                let mut s = String::new();
                token((r[0] as u64) << 32, &mut s);
                if !set.contains(&s) {
                    set.push(s);
                }
            }
        }
    }
    set
}

/// 본문을 띄어쓰기 뺀 소문자로 (자리표 없이 — 있는지·몇 번인지만 볼 때). `normalize_with_map` 과 같은 결과
fn normalize_fast(text: &str, out: &mut Vec<u8>) {
    // 바이트마다: 소문자로 바꾼 값, 남길지(빈칸·붙임표·밑줄은 뺌), C2·E1·E2·E3 은 건너뛸 글자일 수 있어 따로 봄
    const LOWER: [u8; 256] = {
        let mut t = [0u8; 256];
        let mut c = 0;
        while c < 256 {
            t[c] = (c as u8).to_ascii_lowercase();
            c += 1;
        }
        t
    };
    const KEEP: [u8; 256] = {
        let mut t = [1u8; 256];
        let skip = [b' ', b'\t', b'\n', 0x0B, 0x0C, b'\r', b'-', b'_'];
        let mut k = 0;
        while k < skip.len() {
            t[skip[k] as usize] = 0;
            k += 1;
        }
        t[0xC2] = 2;
        t[0xE1] = 2;
        t[0xE2] = 2;
        t[0xE3] = 2;
        t
    };
    let b = text.as_bytes();
    out.clear();
    out.resize(b.len(), 0);
    let (mut w, mut i) = (0usize, 0usize);
    while i < b.len() {
        let c = b[i];
        let k = KEEP[c as usize];
        if k == 2 {
            let ch = text[i..].chars().next().unwrap_or(' ');
            let n = ch.len_utf8();
            if !is_joiner(ch) {
                out[w..w + n].copy_from_slice(&b[i..i + n]);
                w += n;
            }
            i += n;
            continue;
        }
        out[w] = LOWER[c as usize];
        w += k as usize;
        i += 1;
    }
    out.truncate(w);
}

/// 본문을 내용 검색과 같은 방식으로 (띄어쓰기·붙임표 뺀 소문자) — 관련도 계산에 씀
pub fn normalize(text: &str, out: &mut Vec<u8>) {
    normalize_fast(text, out);
}

/// 본문에 검색어가 모두 있으면 나온 횟수 (앞뒤 문장은 만들지 않음 — 빠름)
pub fn verify_count(text: &str, terms: &[Vec<u8>], buf: &mut Vec<u8>) -> Option<u32> {
    normalize_fast(text, buf);
    let mut count = 0u32;
    for t in terms.iter().filter(|t| !t.is_empty()) {
        // 짧은 한글은 원래 글에서 쓴 그대로
        let hay: &[u8] = if short_hangul_bytes(t) { text.as_bytes() } else { buf };
        let n = memchr::memmem::find_iter(hay, t).take(1000).count() as u32;
        if n == 0 {
            return None;
        }
        count += n;
    }
    Some(count)
}

/// 본문을 띄어쓰기 뺀 소문자로 바꾸고, 바뀐 자리 → 원래 자리 표를 만듦
fn normalize_with_map(text: &str) -> (Vec<u8>, Vec<u32>) {
    let mut norm = Vec::with_capacity(text.len());
    let mut map = Vec::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        if is_joiner(c) {
            continue;
        }
        let c = fold(c);
        let mut buf = [0u8; 4];
        for &b in c.encode_utf8(&mut buf).as_bytes() {
            norm.push(b);
            map.push(i as u32);
        }
    }
    (norm, map)
}

fn floor_char(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// 본문에서 검색어를 모두 찾으면 (횟수, 미리 보기, 표시 자리)
pub fn verify(text: &str, terms: &[Vec<u8>]) -> Option<(u32, String, Vec<(usize, usize)>)> {
    if terms.is_empty() {
        return None;
    }
    let (norm, map) = normalize_with_map(text);
    let mut occ: Vec<(usize, usize)> = Vec::new(); // 원래 글의 (시작, 끝)
    let mut count = 0u32;
    for t in terms {
        if t.is_empty() {
            continue;
        }
        let f = memchr::memmem::Finder::new(t);
        let mut any = false;
        let lit = short_hangul_bytes(t);
        let hay: &[u8] = if lit { text.as_bytes() } else { &norm };
        for p in f.find_iter(hay) {
            any = true;
            count += 1;
            if occ.len() < 200 {
                if lit {
                    occ.push((p, p + t.len()));
                    continue;
                }
                let s = map[p] as usize;
                let last = map[p + t.len() - 1] as usize;
                let e = last + text[last..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                occ.push((s, e));
            }
            if count > 999 {
                break;
            }
        }
        if !any {
            return None;
        }
    }
    occ.sort();
    // 첫 검색어가 처음 나온 곳을 가운데로
    let (fs, _) = occ[0];
    let ws = floor_char(text, fs.saturating_sub(70));
    let ws = match text[ws..fs].find(' ') {
        Some(sp) if sp < 25 && ws > 0 => ws + sp + 1,
        _ => ws,
    };
    let we = ceil_char(text, fs + 170);
    let we = match text[fs.min(we)..we].rfind(' ') {
        Some(sp) if we < text.len() && we - (fs + sp) < 25 => fs + sp,
        _ => we,
    };
    let mut snippet = String::new();
    let pre = if ws > 0 { "… " } else { "" };
    snippet.push_str(pre);
    snippet.push_str(&text[ws..we]);
    if we < text.len() {
        snippet.push_str(" …");
    }
    let marks = occ
        .iter()
        .filter(|(s, e)| *s >= ws && *e <= we)
        .map(|(s, e)| (s - ws + pre.len(), e - ws + pre.len()))
        .collect();
    Some((count, snippet, marks))
}

/// 미리 보기 창용 — 색인해 둔 본문 (글, 글자 출처)
pub fn body_of(conn: &Connection, path: &str) -> Option<(String, u8)> {
    let (z, src): (Vec<u8>, i64) = conn
        .query_row("SELECT b.z, d.src FROM docs d JOIN body b ON b.id = d.id WHERE d.path = ?1 AND d.status = 1", [path], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()
        .ok()??;
    let raw = lz4_flex::decompress_size_prepended(&z).ok()?;
    Some((String::from_utf8(raw).ok()?, src as u8))
}

/// 본문에서 검색어가 나온 곳을 여러 군데 (앞뒤 문장과 표시 자리) — 총 횟수, 조각들
pub fn passages(text: &str, terms: &[Vec<u8>], max: usize) -> (u32, Vec<(String, Vec<(usize, usize)>)>) {
    let (norm, map) = normalize_with_map(text);
    let mut occ: Vec<(usize, usize)> = Vec::new();
    let mut count = 0u32;
    for t in terms.iter().filter(|t| !t.is_empty()) {
        let lit = short_hangul_bytes(t);
        let hay: &[u8] = if lit { text.as_bytes() } else { &norm };
        for p in memchr::memmem::find_iter(hay, t) {
            count += 1;
            if occ.len() < 2000 {
                if lit {
                    occ.push((p, p + t.len()));
                    continue;
                }
                let s = map[p] as usize;
                let last = map[p + t.len() - 1] as usize;
                let e = last + text[last..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                occ.push((s, e));
            }
        }
    }
    occ.sort();
    let mut out: Vec<(String, Vec<(usize, usize)>)> = Vec::new();
    let mut covered = 0usize;
    for &(fs, _) in &occ {
        if out.len() >= max {
            break;
        }
        if fs < covered {
            continue;
        }
        let ws = floor_char(text, fs.saturating_sub(60).max(covered));
        let ws = match text[ws..fs].find(char::is_whitespace) {
            Some(sp) if sp < 20 && ws > covered => ws + sp + 1,
            _ => ws,
        };
        let we = ceil_char(text, fs + 160);
        let we = match text[fs.min(we)..we].rfind(char::is_whitespace) {
            Some(sp) if we < text.len() && we - (fs + sp) < 20 => fs + sp,
            _ => we,
        };
        let pre = if ws > 0 { "… " } else { "" };
        let mut snip = String::with_capacity(we - ws + 8);
        snip.push_str(pre);
        snip.push_str(text[ws..we].trim_end());
        if we < text.len() {
            snip.push_str(" …");
        }
        let marks = occ
            .iter()
            .filter(|(s, e)| *s >= ws && *e <= ws + text[ws..we].trim_end().len())
            .map(|(s, e)| (s - ws + pre.len(), e - ws + pre.len()))
            .collect();
        // 줄바꿈·탭은 빈칸으로 (한 바이트끼리라 표시 자리는 그대로)
        let snip: String = snip.chars().map(|c| if matches!(c, '\n' | '\r' | '\t') { ' ' } else { c }).collect();
        out.push((snip, marks));
        covered = we;
    }
    (count, out)
}

/// 깃털파인더가 판독한 그림의 낱말 자리 (JSON, 기록한 크기, 기록한 고친 시각) — 미리보기 스레드가 따로 연 연결로 읽음
pub fn boxes_of(conn: &Connection, path: &str) -> Option<(String, u64, u32)> {
    let (z, size, mtime): (Vec<u8>, i64, i64) = conn
        .query_row("SELECT b.z, d.size, d.mtime FROM boxes b JOIN docs d ON d.id = b.id WHERE d.path = ?1", [path], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()
        .ok()??;
    let raw = lz4_flex::decompress_size_prepended(&z).ok()?;
    Some((String::from_utf8(raw).ok()?, size as u64, mtime as u32))
}

impl Store {
    pub fn open(path: &Path) -> rusqlite::Result<Store> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let ver: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap_or(0);
        if ver == 2 {
            // 2 → 3: 글자 출처 열만 더함 (다시 읽지 않음)
            let has_docs: bool = conn
                .query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='docs'", [], |r| r.get::<_, i64>(0))
                .map(|n| n > 0)
                .unwrap_or(false);
            if has_docs {
                conn.execute_batch("ALTER TABLE docs ADD COLUMN src INTEGER NOT NULL DEFAULT 0;")?;
            }
            conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA};"))?;
        } else if ver != SCHEMA {
            // 예전 방식 색인은 지우고 새로 (문서는 다시 읽음)
            conn.execute_batch("DROP TABLE IF EXISTS grams; DROP TABLE IF EXISTS body; DROP TABLE IF EXISTS docs;")?;
            conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA};"))?;
        }
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA temp_store=MEMORY;
             CREATE TABLE IF NOT EXISTS docs(
                id INTEGER PRIMARY KEY,
                path TEXT NOT NULL UNIQUE COLLATE NOCASE,
                name TEXT NOT NULL,
                size INTEGER NOT NULL,
                mtime INTEGER NOT NULL,
                status INTEGER NOT NULL,
                chars INTEGER NOT NULL DEFAULT 0,
                note TEXT,
                src INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS docs_mtime ON docs(mtime);
             CREATE INDEX IF NOT EXISTS docs_name ON docs(name, size, mtime);
             CREATE TABLE IF NOT EXISTS body(id INTEGER PRIMARY KEY, z BLOB NOT NULL);
             CREATE TABLE IF NOT EXISTS boxes(id INTEGER PRIMARY KEY, z BLOB NOT NULL);
             CREATE VIRTUAL TABLE IF NOT EXISTS grams USING fts5(t, content='', contentless_delete=1, detail=none, tokenize='ascii');
             CREATE TABLE IF NOT EXISTS meta(k TEXT PRIMARY KEY, v INTEGER NOT NULL);",
        )?;
        // 엑셀 읽는 방식이 바뀌면 (행 차례·숫자 칸) 한 번 다시 읽게 — 고친 시각을 0으로 두면 다음 맞춰 보기 때 대기열로
        let xv: i64 = conn.query_row("SELECT v FROM meta WHERE k = 'xlsx'", [], |r| r.get(0)).unwrap_or(0);
        if xv < XLSX_VER {
            conn.execute("UPDATE docs SET mtime = 0 WHERE lower(path) LIKE '%.xlsx' OR lower(path) LIKE '%.xlsm' OR lower(path) LIKE '%.xltx'", [])?;
            conn.execute("INSERT OR REPLACE INTO meta(k, v) VALUES('xlsx', ?1)", [XLSX_VER])?;
        }
        Ok(Store { conn })
    }

    pub fn count_ok(&self) -> u64 {
        self.conn
            .query_row("SELECT COUNT(*) FROM docs WHERE status = ?1", [ST_OK], |r| r.get::<_, i64>(0))
            .unwrap_or(0) as u64
    }

    /// 상태별 문서 수 — [전체, 읽음, 글자 없음, 못 읽음, 건너뜀]
    pub fn status_counts(&self) -> [u64; 5] {
        let mut out = [0u64; 5];
        if let Ok(mut st) = self.conn.prepare("SELECT status, COUNT(*) FROM docs GROUP BY status") {
            if let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))) {
                for (k, n) in rows.flatten() {
                    out[0] += n as u64;
                    if (1..=4).contains(&k) {
                        out[k as usize] += n as u64;
                    }
                }
            }
        }
        out
    }

    pub fn count_src(&self, src: u8) -> u64 {
        self.conn
            .query_row("SELECT COUNT(*) FROM docs WHERE src = ?1", [src as i64], |r| r.get::<_, i64>(0))
            .unwrap_or(0) as u64
    }

    /// (아이디, 크기, 수정 시각, 상태, 글자 출처)
    pub fn lookup(&self, path: &str) -> Option<(i64, u64, u32, i64, u8)> {
        self.conn
            .query_row("SELECT id, size, mtime, status, src FROM docs WHERE path = ?1", [path], |r| {
                Ok((r.get(0)?, r.get::<_, i64>(1)? as u64, r.get::<_, i64>(2)? as u32, r.get(3)?, r.get::<_, i64>(4)? as u8))
            })
            .optional()
            .ok()
            .flatten()
    }

    /// 경로 → (크기, 수정 시각, 상태, 글자 출처) 모두 (뿌리 아래만)
    pub fn all_under(&self, root: &str) -> HashMap<String, (u64, u32, i64, u8)> {
        let mut m = HashMap::new();
        let Ok(mut st) = self.conn.prepare("SELECT path, size, mtime, status, src FROM docs") else { return m };
        let rows = st.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64, r.get::<_, i64>(2)? as u32, r.get::<_, i64>(3)?, r.get::<_, i64>(4)? as u8))
        });
        if let Ok(rows) = rows {
            let rl = crate::scan::norm_lower(root);
            for (p, s, t, stt, src) in rows.flatten() {
                if crate::scan::norm_lower(&p).starts_with(&rl) {
                    m.insert(p, (s, t, stt, src));
                }
            }
        }
        m
    }

    /// 이름·크기·시각이 같은데 원래 자리에 없는 문서 (폴더 이름 바꾸기·옮기기) → 다시 뽑지 않고 경로만 바꿈
    pub fn find_moved(&self, name: &str, size: u64, mtime: u32) -> Option<(i64, String)> {
        let mut st = self.conn.prepare("SELECT id, path FROM docs WHERE name = ?1 AND size = ?2 AND mtime = ?3").ok()?;
        let rows = st.query_map(params![name, size as i64, mtime as i64], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).ok()?;
        for (id, p) in rows.flatten() {
            if !Path::new(&p).exists() {
                return Some((id, p));
            }
        }
        None
    }

    pub fn repath(&self, id: i64, path: &str) -> rusqlite::Result<()> {
        // 새 경로에 이미 다른 기록이 있으면 먼저 지움
        if let Some((other, ..)) = self.lookup(path) {
            if other != id {
                self.remove_id(other)?;
            }
        }
        self.conn.execute("UPDATE docs SET path = ?1 WHERE id = ?2", params![path, id])?;
        Ok(())
    }

    fn remove_id(&self, id: i64) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM grams WHERE rowid = ?1", [id])?;
        self.conn.execute("DELETE FROM body WHERE id = ?1", [id])?;
        self.conn.execute("DELETE FROM boxes WHERE id = ?1", [id])?;
        self.conn.execute("DELETE FROM docs WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn remove(&self, path: &str) -> rusqlite::Result<()> {
        if let Some((id, ..)) = self.lookup(path) {
            let tx = self.conn.unchecked_transaction()?;
            self.remove_id(id)?;
            tx.commit()?;
        }
        Ok(())
    }

    /// 폴더 아래 모두 지움
    pub fn remove_under(&self, dir: &str) -> rusqlite::Result<usize> {
        let d = dir.trim_end_matches(['\\', '/']);
        let ids: Vec<i64> = {
            let mut st = self.conn.prepare("SELECT id, path FROM docs")?;
            let dl = crate::scan::norm_lower(d);
            let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            rows.flatten()
                .filter(|(_, p)| {
                    let pl = crate::scan::norm_lower(p);
                    pl.starts_with(&dl) && matches!(pl.as_bytes().get(dl.len()), Some(b'\\') | Some(b'/'))
                })
                .map(|x| x.0)
                .collect()
        };
        let tx = self.conn.unchecked_transaction()?;
        for id in &ids {
            self.remove_id(*id)?;
        }
        tx.commit()?;
        Ok(ids.len())
    }

    /// 뽑은 결과 저장 (있던 기록은 바꿈)
    pub fn put(&self, path: &str, size: u64, mtime: u32, status: i64, text: &str, note: &str, src: u8) -> rusqlite::Result<()> {
        let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
        let tx = self.conn.unchecked_transaction()?;
        let id: i64 = match self.lookup(path) {
            Some((id, ..)) => {
                self.conn.execute("DELETE FROM grams WHERE rowid = ?1", [id])?;
                self.conn.execute("DELETE FROM body WHERE id = ?1", [id])?;
                self.conn.execute("DELETE FROM boxes WHERE id = ?1", [id])?;
                self.conn.execute(
                    "UPDATE docs SET name=?1, size=?2, mtime=?3, status=?4, chars=?5, note=?6, src=?7 WHERE id=?8",
                    params![name, size as i64, mtime as i64, status, text.chars().count() as i64, note, src as i64, id],
                )?;
                id
            }
            None => {
                self.conn.execute(
                    "INSERT INTO docs(path, name, size, mtime, status, chars, note, src) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                    params![path, name, size as i64, mtime as i64, status, text.chars().count() as i64, note, src as i64],
                )?;
                self.conn.last_insert_rowid()
            }
        };
        if status == ST_OK && !text.is_empty() {
            let z = lz4_flex::compress_prepend_size(text.as_bytes());
            self.conn.execute("INSERT INTO body(id, z) VALUES (?1, ?2)", params![id, z])?;
            self.conn.execute("INSERT INTO grams(rowid, t) VALUES (?1, ?2)", params![id, grams_of(text)])?;
        }
        tx.commit()
    }

    /// 판독한 그림의 낱말 자리 저장 (put 다음에 부름)
    pub fn put_boxes(&self, path: &str, json: &str) -> rusqlite::Result<()> {
        if let Some((id, ..)) = self.lookup(path) {
            let z = lz4_flex::compress_prepend_size(json.as_bytes());
            self.conn.execute("INSERT OR REPLACE INTO boxes(id, z) VALUES (?1, ?2)", params![id, z])?;
        }
        Ok(())
    }

    pub fn text_of(&self, path: &str) -> Option<String> {
        let z: Vec<u8> = self
            .conn
            .query_row("SELECT b.z FROM body b JOIN docs d ON d.id = b.id WHERE d.path = ?1", [path], |r| r.get(0))
            .optional()
            .ok()??;
        let raw = lz4_flex::decompress_size_prepended(&z).ok()?;
        String::from_utf8(raw).ok()
    }

    /// 내용 검색. 최근 문서부터 확인하고, 시간·개수 한도에서 멈춤
    pub fn search(&self, terms: &[String], limit: usize, budget: Duration, cancel: &AtomicBool) -> (Vec<ContentHit>, bool) {
        let mut out = Vec::new();
        let truncated = self.search_stream(terms, limit, budget, cancel, &mut |b: &[ContentHit]| {
            out.extend_from_slice(b);
            true
        });
        (out, truncated)
    }

    /// 내용 검색 — 최근 문서부터 조금씩 꺼내 여러 코어로 확인하고, 찾은 만큼 바로 `on_batch` 로 넘김
    /// (`on_batch` 가 false 를 돌려주면 멈춤). 반환: 다 못 보고 멈췄는지
    pub fn search_stream(
        &self,
        terms: &[String],
        limit: usize,
        budget: Duration,
        cancel: &AtomicBool,
        on_batch: &mut dyn FnMut(&[ContentHit]) -> bool,
    ) -> bool {
        use rayon::prelude::*;
        let grams = query_grams(terms);
        let needles: Vec<Vec<u8>> = terms.iter().map(|t| norm_term(t).into_bytes()).filter(|t| !t.is_empty()).collect();
        if grams.is_empty() || needles.is_empty() {
            return false;
        }
        let started = Instant::now();
        let q = grams.join(" ");
        let ids: Vec<i64> = {
            let Ok(mut st) = self.conn.prepare_cached(
                "SELECT d.id FROM docs d WHERE d.id IN (SELECT rowid FROM grams WHERE grams MATCH ?1) AND d.status = 1 ORDER BY d.mtime DESC",
            ) else {
                return false;
            };
            let rows = st.query_map([&q], |r| r.get::<_, i64>(0));
            match rows {
                Ok(r) => r.flatten().collect(),
                Err(_) => return false,
            }
        };
        let Ok(mut st) = self
            .conn
            .prepare_cached("SELECT d.path, d.size, d.mtime, b.z, d.src FROM docs d JOIN body b ON b.id = d.id WHERE d.id = ?1")
        else {
            return false;
        };
        let mut found = 0usize;
        let mut pos = 0usize;
        // 처음엔 조금만 (첫 결과를 빨리), 갈수록 크게
        let mut step = 16usize;
        type Row = (String, i64, i64, Vec<u8>, i64);
        let mut fetch = |pos: &mut usize, step: &mut usize| -> Vec<Row> {
            let end = (*pos + *step).min(ids.len());
            let mut rows = Vec::with_capacity(end - *pos);
            for &id in &ids[*pos..end] {
                let row = st
                    .query_row([id], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, Vec<u8>>(3)?, r.get::<_, i64>(4)?))
                    })
                    .optional();
                if let Ok(Some(r)) = row {
                    rows.push(r);
                }
            }
            *pos = end;
            *step = (*step * 2).min(256);
            rows
        };
        let needles = &needles;
        // 앞뒤 문장은 앞쪽 결과만 바로 만들고, 나머지는 화면에 보일 때 (미리 보기 창이 읽음)
        let check = |rows: Vec<Row>, eager: bool| -> Vec<ContentHit> {
            let one = |buf: &mut Vec<u8>, (path, size, mtime, z, src): Row| -> Option<ContentHit> {
                let raw = lz4_flex::decompress_size_prepended(&z).ok()?;
                let text = std::str::from_utf8(&raw).ok()?;
                let count = verify_count(text, needles, buf)?;
                let (snippet, marks) = if eager { verify(text, needles).map(|(_, s, m)| (s, m)).unwrap_or_default() } else { Default::default() };
                Some(ContentHit { path, size: size as u64, mtime: mtime as u32, count, snippet, marks, src: src as u8 })
            };
            rows.into_par_iter().map_init(Vec::new, one).flatten().collect()
        };
        let mut next = fetch(&mut pos, &mut step);
        loop {
            if next.is_empty() {
                // 그새 바뀌어 한 묶음이 통째로 비었을 수 있음 — 남은 것이 있으면 계속
                if pos >= ids.len() {
                    break;
                }
                if started.elapsed() > budget || cancel.load(Ordering::Relaxed) {
                    return true;
                }
                next = fetch(&mut pos, &mut step);
                continue;
            }
            let rows = std::mem::take(&mut next);
            let eager = found < SNIP_EAGER;
            let more = pos < ids.len() && started.elapsed() <= budget && !cancel.load(Ordering::Relaxed);
            // 이 묶음을 여러 코어로 확인하는 동안 다음 묶음을 꺼내 둠
            let (mut hits, fetched) = std::thread::scope(|sc| {
                let h = sc.spawn(|| check(rows, eager));
                let f = if more { fetch(&mut pos, &mut step) } else { Vec::new() };
                (h.join().unwrap_or_default(), f)
            });
            next = fetched;
            hits.truncate(limit - found);
            found += hits.len();
            if !on_batch(&hits) {
                return true;
            }
            if found >= limit || started.elapsed() > budget || cancel.load(Ordering::Relaxed) {
                return pos < ids.len() || !next.is_empty();
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grams_and_verify() {
        let text = "2026년 SEED Lab 사업 결과보고서. 기술 이전 성과와 seed-lab 운영 내용을 정리함";
        // 붙임표로 이은 것도 구절로 찾음
        let (n2, _, _) = verify(text, &[norm_term("seed lab").into_bytes()]).unwrap();
        assert_eq!(n2, 2);
        assert!(verify("lab seed 순서 다름", &[norm_term("seed lab").into_bytes()]).is_none());
        let g = grams_of(text);
        for t in query_grams(&["seed lab".into()]) {
            assert!(g.contains(&t), "{t}");
        }
        for t in query_grams(&["기술이전".into()]) {
            assert!(g.contains(&t), "기술이전 {t}");
        }
        let (n, snip, marks) = verify(text, &[norm_term("seed lab").into_bytes()]).unwrap();
        assert_eq!(n, 2);
        let (s, e) = marks[0];
        assert_eq!(&snip[s..e], "SEED Lab");
        assert!(verify(text, &[norm_term("기술이전").into_bytes()]).is_some());
        assert!(verify(text, &[norm_term("없는말").into_bytes()]).is_none());
        // 두 글자 한글은 낱말 경계를 넘지 않음 ('보고 결과' ≠ '고결'), 붙어 있으면 찾음
        let mut buf = Vec::new();
        assert!(verify_count("회의 보고 결과 정리", &[norm_term("고결").into_bytes()], &mut buf).is_none());
        assert!(verify("회의 보고 결과 정리", &[norm_term("고결").into_bytes()]).is_none());
        assert_eq!(verify_count("주식회사고결 계약, 고결 대표", &[norm_term("고결").into_bytes()], &mut buf), Some(2));
        assert_eq!(passages("보고 결과 / 고결 계약", &[norm_term("고결").into_bytes()], 3).0, 1);
        // 한 글자 한글은 낱자 조각으로
        assert_eq!(query_grams(&["법".into()]).len(), 1);
        assert!(query_grams(&["a".into()]).is_empty());
    }

    /// 엑셀 읽는 방식이 바뀌면 엑셀만 다시 읽게 (고친 시각 0), 한 번만 · 상태별 개수
    #[test]
    fn xlsx_reread_once_and_counts() {
        let dir = std::env::temp_dir().join(format!("ffxl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("c.db");
        {
            let s = Store::open(&db).unwrap();
            s.put("C:\\a\\연락처.xlsx", 10, 111, ST_OK, "이창용", "", src::DOC).unwrap();
            s.put("C:\\a\\보고.hwp", 20, 222, ST_OK, "보고", "", src::DOC).unwrap();
            s.put("C:\\a\\깨짐.pdf", 30, 333, ST_FAILED, "", "손상", src::DOC).unwrap();
            assert_eq!(s.status_counts(), [3, 2, 0, 1, 0]);
            // 처음 연 DB는 이미 새 판으로 표시 — 다시 읽을 것 없음
            assert_eq!(s.lookup("C:\\a\\연락처.xlsx").unwrap().2, 111);
            // 옛 판인 척
            s.conn.execute("UPDATE meta SET v = 1 WHERE k = 'xlsx'", []).unwrap();
        }
        let s = Store::open(&db).unwrap();
        assert_eq!(s.lookup("C:\\a\\연락처.xlsx").unwrap().2, 0, "엑셀은 다시 읽게");
        assert_eq!(s.lookup("C:\\a\\보고.hwp").unwrap().2, 222, "다른 문서는 그대로");
        s.put("C:\\a\\연락처.xlsx", 10, 111, ST_OK, "이창용 010-1234-5678", "", src::DOC).unwrap();
        drop(s);
        let s = Store::open(&db).unwrap();
        assert_eq!(s.lookup("C:\\a\\연락처.xlsx").unwrap().2, 111, "한 번만");
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 내용 검색 측정 — `cargo test --release bench_content -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_content() {
        let dir = std::env::temp_dir().join(format!("ffbench-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("c.db");
        let _ = std::fs::remove_file(&db);
        let s = Store::open(&db).unwrap();
        s.conn.execute_batch("PRAGMA synchronous=OFF;").unwrap();
        // 흔한 낱말로 된 문서 (평균 약 12KB)
        let words = [
            "사업", "계획", "기술", "이전", "성과", "보고서", "예산", "운영", "지원", "결과", "투자", "기업", "대학", "연구", "개발", "특허", "시장",
            "분석", "추진", "현황", "the", "report", "budget", "plan", "seed", "lab", "2026년", "제1조", "목적", "관련", "협약", "계약",
        ];
        let n = 20_000u32;
        let mut rng = 0x9E3779B97F4A7C15u64;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let t = Instant::now();
        for i in 0..n {
            let mut text = String::new();
            let len = 1500 + (next() % 1500) as usize;
            for _ in 0..len {
                text.push_str(words[(next() % words.len() as u64) as usize]);
                text.push(if next() % 9 == 0 { '\n' } else { ' ' });
            }
            if i % 100 == 7 {
                text.push_str(" 씨드랩 운영 결과 ");
            }
            s.put(&format!("/d/{i}.hwp"), text.len() as u64, 1_700_000_000 + i, ST_OK, &text, "", src::DOC).unwrap();
        }
        eprintln!("문서 {n}개 넣기 {:?}", t.elapsed());
        {
            // 어디에 시간이 드는지
            let t = Instant::now();
            let mut st = s.conn.prepare("SELECT d.path, d.size, d.mtime, b.z, d.src FROM docs d JOIN body b ON b.id = d.id WHERE d.id = ?1").unwrap();
            let mut blobs = Vec::new();
            for id in 1..=n as i64 {
                let z: Vec<u8> = st.query_row([id], |r| r.get(3)).unwrap();
                blobs.push(z);
            }
            let zb: usize = blobs.iter().map(|b| b.len()).sum();
            eprintln!("꺼내기 {:?} ({} MB 압축)", t.elapsed(), zb >> 20);
            let t = Instant::now();
            let texts: Vec<Vec<u8>> = blobs.iter().map(|z| lz4_flex::decompress_size_prepended(z).unwrap()).collect();
            let tb: usize = texts.iter().map(|b| b.len()).sum();
            eprintln!("압축 풀기 {:?} ({} MB)", t.elapsed(), tb >> 20);
            let t = Instant::now();
            let mut buf = Vec::new();
            let mut k = 0;
            for x in &texts {
                normalize_fast(std::str::from_utf8(x).unwrap(), &mut buf);
                k += buf.len();
            }
            eprintln!("정규화 {:?} ({k})", t.elapsed());
            let t = Instant::now();
            for x in &texts {
                let _ = normalize_with_map(std::str::from_utf8(x).unwrap());
            }
            eprintln!("자리표 정규화 {:?}", t.elapsed());
        }
        let cancel = AtomicBool::new(false);
        for (q, limit) in [("씨드랩", 100_000), ("사업계획", 600), ("사업계획", 100_000), ("기술 이전 성과", 100_000), ("보고서", 100_000)] {
            let t = Instant::now();
            let mut first = None;
            let mut total = 0;
            let tr = s.search_stream(&[q.to_string()], limit, Duration::from_secs(60), &cancel, &mut |b| {
                if first.is_none() && !b.is_empty() {
                    first = Some(t.elapsed());
                }
                total += b.len();
                true
            });
            eprintln!("{q:>12} (상한 {limit:>6}): {total:>6}개, 첫 결과 {:?}, 전체 {:?}, 잘림 {tr}", first.unwrap_or_default(), t.elapsed());
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn fast_normalize_same() {
        let samples = [
            "SEED Lab 사업\t결과\r\n보고서 — seed-lab_2026 · 기술‧이전・성과\u{3000}끝\u{a0}\u{2010}x\u{2011}y\u{85}z",
            "日本語テキスト ＡＢＣ ｱｲｳ 😀 emoji\u{1680}a\u{2028}b\u{202f}c\u{205f}d",
            "",
            "   ",
        ];
        let mut buf = Vec::new();
        for t in samples {
            normalize_fast(t, &mut buf);
            assert_eq!(buf, normalize_with_map(t).0, "{t}");
        }
        let terms = [norm_term("seed lab").into_bytes(), norm_term("기술이전").into_bytes()];
        assert_eq!(verify_count(samples[0], &terms, &mut buf), Some(3));
        assert_eq!(verify_count(samples[1], &terms, &mut buf), None);
    }

    /// 아무렇게나 만든 글로: 빠른 확인 = 자리표 확인, 표시 자리는 글자 경계이고 검색어와 같음
    #[test]
    fn random_texts_consistent() {
        let parts = ["SEED", "lab", "seed-lab", "씨드", "랩", " ", "\n", "·", "기술", "이전", "기술 이전", "_", "Ａ", "😀", "x"];
        let mut r = 7u64;
        let mut rnd = |n: usize| {
            r ^= r << 13;
            r ^= r >> 7;
            r ^= r << 17;
            (r % n as u64) as usize
        };
        let mut buf = Vec::new();
        for _ in 0..3000 {
            let mut t = String::new();
            for _ in 0..rnd(40) {
                t.push_str(parts[rnd(parts.len())]);
            }
            let q = ["seed lab", "기술이전", "씨드랩", "x"][rnd(4)];
            let needles = vec![norm_term(q).into_bytes()];
            let fast = verify_count(&t, &needles, &mut buf);
            let slow = verify(&t, &needles).map(|v| v.0);
            assert_eq!(fast.is_some(), slow.is_some(), "{t:?} / {q}");
            let (n, ps) = passages(&t, &needles, 50);
            assert_eq!(n > 0, fast.is_some());
            for (snip, marks) in &ps {
                for &(s, e) in marks {
                    assert!(snip.is_char_boundary(s) && snip.is_char_boundary(e), "{snip:?} {s}..{e}");
                    assert_eq!(norm_term(&snip[s..e]).into_bytes(), needles[0], "{snip:?}");
                }
            }
        }
    }

    #[test]
    fn many_passages() {
        let text = format!("첫머리 SEED Lab 소개.\n{}중간에 seed-lab 다시.\n{}끝에 seed lab", "가".repeat(300), "나".repeat(300));
        let (n, ps) = passages(&text, &[norm_term("seed lab").into_bytes()], 5);
        assert_eq!(n, 3);
        assert_eq!(ps.len(), 3);
        for (snip, marks) in &ps {
            assert!(!snip.contains('\n'));
            assert_eq!(marks.len(), 1, "{snip}");
            let (s, e) = marks[0];
            assert_eq!(snip[s..e].to_lowercase().replace('-', " "), "seed lab");
        }
        let (_, ps) = passages(&text, &[norm_term("seed lab").into_bytes()], 2);
        assert_eq!(ps.len(), 2);
    }

    #[test]
    fn store_roundtrip() {
        let dir = std::env::temp_dir().join(format!("ffcontent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("c.db");
        let _ = std::fs::remove_file(&db);
        let s = Store::open(&db).unwrap();
        let sep = crate::index::SEP as char;
        let p1 = format!("{}docs{sep}a.hwp", if cfg!(windows) { "C:\\" } else { "/" });
        let p2 = format!("{}docs{sep}b.pdf", if cfg!(windows) { "C:\\" } else { "/" });
        s.put(&p1, 10, 100, ST_OK, "씨드랩 seed lab 운영계획 및 예산", "", src::DOC).unwrap();
        s.put(&p2, 20, 200, ST_OK, "기술이전 계약서 — seed lab 관련 없음? 아니 seed  lab 있음", "", src::OCR).unwrap();
        let cancel = AtomicBool::new(false);
        let (hits, _) = s.search(&["seed lab".into()], 10, Duration::from_secs(2), &cancel);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].path, p2, "최근 문서 먼저");
        assert_eq!(hits[0].count, 2);
        assert_eq!(hits[0].src, src::OCR);
        assert_eq!(s.lookup(&p2).map(|x| x.4), Some(src::OCR));
        let (hits, _) = s.search(&["운영계획".into()], 10, Duration::from_secs(2), &cancel);
        assert_eq!(hits.len(), 1);
        // 판독한 그림의 낱말 자리: 따로 연 연결로 읽고, 다시 넣으면 지워짐
        let w = r#"{"v":1,"lang":"ko","w":[[1,2,3,4,0,"seed"]]}"#;
        s.put_boxes(&p2, w).unwrap();
        let ro = Connection::open(&db).unwrap();
        assert_eq!(boxes_of(&ro, &p2), Some((w.to_string(), 20, 200)));
        assert!(boxes_of(&ro, &p1).is_none());
        s.put(&p2, 21, 201, ST_OK, "seed lab", "", src::OCR).unwrap();
        assert!(boxes_of(&ro, &p2).is_none());
        // 다시 넣기 (바뀜)
        s.put(&p1, 11, 101, ST_OK, "완전히 다른 내용", "", src::DOC).unwrap();
        let (hits, _) = s.search(&["운영계획".into()], 10, Duration::from_secs(2), &cancel);
        assert!(hits.is_empty());
        assert_eq!(s.count_ok(), 2);
        s.remove_under(&format!("{}docs", if cfg!(windows) { "C:\\" } else { "/" })).unwrap();
        assert_eq!(s.count_ok(), 0);
        std::fs::remove_dir_all(&dir).ok();
    }
}
