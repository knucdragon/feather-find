//! 문서 내용 색인
//!
//! - 뽑은 글자는 LZ4로 눌러 SQLite에 보관
//! - 찾기용 색인은 '두 글자 조각'(바이그램) — 한글은 낱말 경계가 없어도, 띄어쓰기가 달라도 찾음
//!   예) "기술이전" ⇒ 기술·술이·이전. 띄어쓰기는 빼고 맞추므로 "기술 이전"으로 쓴 문서도 찾음
//! - 조각으로 후보를 좁힌 뒤 실제 본문에서 다시 확인하고, 웹 검색처럼 앞뒤 문장(미리 보기)을 만듦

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
        for p in f.find_iter(&norm) {
            any = true;
            count += 1;
            if occ.len() < 200 {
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
             CREATE VIRTUAL TABLE IF NOT EXISTS grams USING fts5(t, content='', contentless_delete=1, detail=none, tokenize='ascii');",
        )?;
        Ok(Store { conn })
    }

    pub fn count_ok(&self) -> u64 {
        self.conn
            .query_row("SELECT COUNT(*) FROM docs WHERE status = ?1", [ST_OK], |r| r.get::<_, i64>(0))
            .unwrap_or(0) as u64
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
        let grams = query_grams(terms);
        let needles: Vec<Vec<u8>> = terms.iter().map(|t| norm_term(t).into_bytes()).filter(|t| !t.is_empty()).collect();
        if grams.is_empty() || needles.is_empty() {
            return (out, false);
        }
        let started = Instant::now();
        let q = grams.join(" ");
        let ids: Vec<i64> = {
            let Ok(mut st) = self.conn.prepare_cached(
                "SELECT d.id FROM docs d WHERE d.id IN (SELECT rowid FROM grams WHERE grams MATCH ?1) AND d.status = 1 ORDER BY d.mtime DESC",
            ) else {
                return (out, false);
            };
            let rows = st.query_map([&q], |r| r.get::<_, i64>(0));
            match rows {
                Ok(r) => r.flatten().collect(),
                Err(_) => return (out, false),
            }
        };
        let Ok(mut st) = self
            .conn
            .prepare_cached("SELECT d.path, d.size, d.mtime, b.z, d.src FROM docs d JOIN body b ON b.id = d.id WHERE d.id = ?1")
        else {
            return (out, false);
        };
        let mut truncated = false;
        for id in ids {
            if out.len() >= limit || started.elapsed() > budget || cancel.load(Ordering::Relaxed) {
                truncated = true;
                break;
            }
            let row = st
                .query_row([id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, Vec<u8>>(3)?, r.get::<_, i64>(4)?))
                })
                .optional();
            let Ok(Some((path, size, mtime, z, src))) = row else { continue };
            let Ok(raw) = lz4_flex::decompress_size_prepended(&z) else { continue };
            let Ok(text) = std::str::from_utf8(&raw) else { continue };
            if let Some((count, snippet, marks)) = verify(text, &needles) {
                out.push(ContentHit { path, size: size as u64, mtime: mtime as u32, count, snippet, marks, src: src as u8 });
            }
        }
        (out, truncated)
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
        // 한 글자 한글은 낱자 조각으로
        assert_eq!(query_grams(&["법".into()]).len(), 1);
        assert!(query_grams(&["a".into()]).is_empty());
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
