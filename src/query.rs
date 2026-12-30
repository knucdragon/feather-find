//! 검색어 해석과 이름 맞추기
//!
//! - 띄어 쓴 낱말은 모두 들어간 것 (`seed lab`)
//! - 따옴표는 붙은 한 덩어리 (`"seed lab"`)
//! - 앞에 `-` 또는 `!` 는 빼기 (`보고서 -초안`)
//! - 초성 (`ㅅㅇㄱㅎ` → 사업계획서), 초성과 글자 섞기 (`ㅅ업`)
//! - 와일드카드는 이름 전체 (`*.pdf`, `보고서_??.hwp`)
//! - `\` 또는 `/` 가 들어가면 경로에서 찾음 (`문서\계약`)
//! - `ext:pdf;hwp` 또는 `확장자:pdf` 로 확장자 거르기, `-ext:tmp` 는 빼기
//! - `size:>10mb` `크기:1mb~10mb` 로 크기, `date:2026.1.1~3.31` `날짜:지난달` 로 수정한 날짜 (cond.rs)
//! - `kind:문서` `종류:그림` 으로 종류

use memchr::memmem;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TermKind {
    /// 이름 안에 들어 있음 (대소문자 무시)
    Sub,
    /// 띄어 쓴 그대로 붙어 있음 — 띄어쓰기·`_`·`-`·`.` 차이는 무시 (`SEED LAB` = `seed_lab` = `SEEDLAB`)
    Phrase,
    /// 초성 섞인 낱말
    Jamo,
    /// 와일드카드 (이름 전체)
    Glob,
    /// 경로 안에 들어 있음
    Path,
}

/// 이름을 맞출 때 쓰는 작업 공간 (할당 재사용)
#[derive(Default)]
pub struct Sc {
    pub lower: Vec<u8>,
    pub map: Vec<u16>,
}

pub struct Term {
    pub kind: TermKind,
    pub neg: bool,
    /// 소문자로 바꾼 바이트 (구절은 구분 글자를 뺀 것)
    pub bytes: Vec<u8>,
    pub chars: Vec<char>,
    /// 구절에 초성이 섞였나
    pub jamo: bool,
    finder: memmem::Finder<'static>,
}

/// 소문자로 바꾸며 구분 글자를 뺌. `map[i]` = 원래 이름에서의 바이트 자리
/// 소문자로 바꾸고 구분 글자를 뺀 꼴을 `out` 뒤에 덧붙임 (strip_into 와 같은 규칙, 자리표 없이)
pub fn strip_lower_into(name: &[u8], out: &mut Vec<u8>) {
    let mut i = 0usize;
    while i < name.len() {
        let b = name[i];
        if b < 0x80 {
            if !(b == b' ' || b == b'_' || b == b'-' || b == b'.' || b == b'\t') {
                out.push(b.to_ascii_lowercase());
            }
            i += 1;
            continue;
        }
        let n = match b {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            _ => 4,
        };
        let e = (i + n).min(name.len());
        let seq = &name[i..e];
        let skip = matches!(seq, [0xC2, 0xB7] | [0xC2, 0xA0] | [0xE2, 0x80, 0xA7] | [0xE3, 0x83, 0xBB] | [0xE3, 0x80, 0x80]);
        if !skip {
            out.extend_from_slice(seq);
        }
        i = e;
    }
}

pub fn strip_into(name: &[u8], out: &mut Vec<u8>, map: &mut Vec<u16>) {
    out.clear();
    map.clear();
    let mut i = 0usize;
    while i < name.len() {
        let b = name[i];
        if b < 0x80 {
            if !(b == b' ' || b == b'_' || b == b'-' || b == b'.' || b == b'\t') {
                out.push(b.to_ascii_lowercase());
                map.push(i as u16);
            }
            i += 1;
            continue;
        }
        let n = match b {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            _ => 4,
        };
        let e = (i + n).min(name.len());
        let seq = &name[i..e];
        // · (C2 B7), ‧ (E2 80 A7), ・ (E3 83 BB), 전각 공백 (E3 80 80), 줄바꿈 없는 공백 (C2 A0)
        let skip = matches!(seq, [0xC2, 0xB7] | [0xC2, 0xA0] | [0xE2, 0x80, 0xA7] | [0xE3, 0x83, 0xBB] | [0xE3, 0x80, 0x80]);
        if !skip {
            for &x in seq {
                out.push(x);
                map.push(i as u16);
            }
        }
        i = e;
    }
}

#[inline]
fn is_boundary_byte(b: u8) -> bool {
    matches!(b, b' ' | b'_' | b'-' | b'.' | b'(' | b')' | b'[' | b']' | b'{' | b'}' | b',' | b'+' | b'&' | b'\'' | b'~' | b'#' | b'@' | b'!' | b'=')
}

/// 맞은 자리에 따른 점수 (이름과 똑같음 > 이름 앞 > 낱말 경계 > 중간)
fn place_score(orig: &[u8], pos: usize, first_q: u8, exact: bool, stem_exact: bool) -> i32 {
    if exact {
        return 1000;
    }
    if stem_exact {
        return 900;
    }
    if pos == 0 {
        return 500;
    }
    let prev = orig[pos - 1].to_ascii_lowercase();
    let first = first_q;
    let transition = (prev.is_ascii_alphanumeric() && first >= 0x80)
        || (prev >= 0x80 && first.is_ascii_alphanumeric())
        || (prev.is_ascii_digit() != first.is_ascii_digit() && prev.is_ascii_alphanumeric() && first.is_ascii_alphanumeric());
    if is_boundary_byte(prev) || transition {
        300
    } else {
        150
    }
}

impl Term {
    fn new(kind: TermKind, neg: bool, text: &str) -> Term {
        // 두 글자 이하 한글 낱말은 띄어쓰기를 넘어 맞추지 않음 ('보고 결과'의 '고결' 같은 엉뚱한 맞춤을 막음)
        let kind = if kind == TermKind::Phrase && crate::content::short_hangul(text) { TermKind::Sub } else { kind };
        let lower = lower_ascii(text);
        let (bytes, chars): (Vec<u8>, Vec<char>) = if kind == TermKind::Phrase {
            let mut b = Vec::new();
            let mut m = Vec::new();
            strip_into(lower.as_bytes(), &mut b, &mut m);
            let s = String::from_utf8(b.clone()).unwrap_or_default();
            (b, s.chars().collect())
        } else {
            (lower.as_bytes().to_vec(), lower.chars().collect())
        };
        let jamo = chars.iter().any(|c| is_jamo_consonant(*c));
        let finder = memmem::Finder::new(&bytes).into_owned();
        Term { kind, neg, bytes, chars, jamo, finder }
    }

    /// 이름(원래 대소문자)에 맞는지 — 맞으면 (원래 이름에서의 자리, 점수)
    #[inline]
    pub fn match_score(&self, name: &[u8], sc: &mut Sc) -> Option<(usize, i32)> {
        match self.kind {
            TermKind::Sub | TermKind::Path => {
                lower_into(name, &mut sc.lower);
                let p = self.finder.find(&sc.lower)?;
                let q = self.bytes.as_slice();
                let exact = sc.lower == q;
                let stem = memchr::memrchr(b'.', &sc.lower).map(|d| &sc.lower[..d] == q).unwrap_or(false);
                Some((p, place_score(name, p, q.first().copied().unwrap_or(0), exact, stem)))
            }
            TermKind::Phrase => {
                if self.bytes.is_empty() {
                    return Some((0, 0));
                }
                strip_into(name, &mut sc.lower, &mut sc.map);
                let p = if self.jamo { jamo_find(&sc.lower, &self.chars)? } else { self.finder.find(&sc.lower)? };
                let orig = sc.map[p] as usize;
                let q = self.bytes.as_slice();
                let exact = p == 0 && sc.lower.len() == q.len();
                // 확장자만 남는가 (예: "seed lab" ↔ "SEED_LAB.hwp")
                let ext_len = memchr::memrchr(b'.', name).map(|d| name.len() - d - 1).unwrap_or(usize::MAX);
                let stem = p == 0 && ext_len != usize::MAX && sc.lower.len() == q.len() + ext_len;
                let first = name.get(orig).copied().unwrap_or(0).to_ascii_lowercase();
                Some((orig, place_score(name, orig, first, exact, stem)))
            }
            TermKind::Jamo => jamo_find(name, &self.chars).map(|p| (p, 260)),
            TermKind::Glob => glob_match(name, &self.chars).then_some((0, 400)),
        }
    }

    /// 이미 소문자로 바꾼 글(경로)에서 찾기
    #[inline]
    pub fn find_in_lower(&self, hay_lower: &[u8]) -> Option<usize> {
        self.finder.find(hay_lower)
    }
}

/// 화면 강조용: 구절이 이름에서 맞은 자리들 (원래 이름의 바이트 범위)
pub fn phrase_ranges(name: &str, t: &Term) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    if t.bytes.is_empty() {
        return out;
    }
    let mut sc = Sc::default();
    strip_into(name.as_bytes(), &mut sc.lower, &mut sc.map);
    let starts: Vec<usize> = if t.jamo {
        jamo_find(&sc.lower, &t.chars).into_iter().collect()
    } else {
        memmem::find_iter(&sc.lower, &t.bytes).collect()
    };
    for p in starts {
        let s = sc.map[p] as usize;
        // 맞은 마지막 글자 끝까지
        let end_stripped = if t.jamo {
            let st = std::str::from_utf8(&sc.lower[p..]).unwrap_or("");
            st.char_indices().nth(t.chars.len()).map(|(k, _)| p + k).unwrap_or(sc.lower.len())
        } else {
            p + t.bytes.len()
        };
        let last = sc.map[end_stripped - 1] as usize;
        let e = last + name[last..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        out.push((s, e));
    }
    out
}

pub struct Query {
    pub raw: String,
    pub terms: Vec<Term>,
    /// 확장자 거르기 (소문자, 점 없음)
    pub exts: Vec<String>,
    /// 뺄 확장자
    pub not_exts: Vec<String>,
    /// 크기 (최소, 최대) — 둘 다 포함
    pub size: Option<(u64, u64)>,
    /// 수정한 날짜 (이 시각부터, 이 시각 전까지) — 0이면 그쪽 끝 없음
    pub date: Option<(u32, u32)>,
    /// 종류
    pub kind: Option<Kind>,
    /// 내용 검색에 쓸 낱말·구절 (빼기·와일드카드·초성 제외)
    pub content_terms: Vec<String>,
    /// 띄어 쓴 그대로 찾기
    pub phrase: bool,
}

impl Query {
    /// `phrase` 가 참이면 띄어 쓴 낱말들을 붙은 한 구절로 찾음 (기본)
    pub fn parse(raw: &str, phrase: bool) -> Query {
        let mut terms = Vec::new();
        let mut exts: Vec<String> = Vec::new();
        let mut not_exts: Vec<String> = Vec::new();
        let mut size: Option<(u64, u64)> = None;
        let mut date: Option<(u32, u32)> = None;
        let mut kind_c: Option<Kind> = None;
        let mut content_terms = Vec::new();
        let mut parts: Vec<String> = Vec::new();
        let now = crate::index::now_secs();
        for (tok, quoted) in tokenize(raw) {
            if tok.is_empty() {
                continue;
            }
            let (neg, body) = if !quoted && tok.len() > 1 && (tok.starts_with('-') || tok.starts_with('!')) {
                (true, &tok[1..])
            } else {
                (false, tok.as_str())
            };
            if !quoted {
                if let Some((op, v)) = cond_op(body) {
                    // 조건 — 값이 아직 덜 쓰였거나 틀리면 낱말로도 안 씀 (치는 도중 결과가 비지 않게)
                    match op {
                        CondOp::Ext => {
                            let (inc, exc) = crate::cond::parse_ext_list(v);
                            let (inc, exc) = if neg { (exc, inc) } else { (inc, exc) };
                            for e in inc {
                                if !exts.contains(&e) {
                                    exts.push(e);
                                }
                            }
                            for e in exc {
                                if !not_exts.contains(&e) {
                                    not_exts.push(e);
                                }
                            }
                        }
                        CondOp::Size if !neg => {
                            if let Some((lo, hi)) = crate::cond::parse_size_cond(v) {
                                size = Some(match size {
                                    Some((a, b)) => (a.max(lo), b.min(hi)),
                                    None => (lo, hi),
                                });
                            }
                        }
                        CondOp::Kind if !neg => {
                            if let Some(k) = Kind::parse(v) {
                                kind_c = Some(k);
                            }
                        }
                        CondOp::Date if !neg => {
                            if let Some((a, b)) = crate::cond::parse_date_cond(v, now) {
                                date = Some(match date {
                                    Some((x, y)) => (x.max(a), min_end(y, b)),
                                    None => (a, b),
                                });
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
            }
            let kind = if quoted {
                TermKind::Phrase
            } else if body.contains('*') || body.contains('?') {
                TermKind::Glob
            } else if body.contains('\\') || body.contains('/') {
                TermKind::Path
            } else if phrase && !neg {
                // 구절 모드: 따로 모았다가 하나로 붙임
                parts.push(body.to_string());
                continue;
            } else if body.chars().any(is_jamo_consonant) {
                TermKind::Jamo
            } else {
                TermKind::Sub
            };
            let text = if kind == TermKind::Path { normalize_sep(body) } else { body.to_string() };
            if matches!(kind, TermKind::Sub | TermKind::Phrase) && !neg && !body.chars().any(is_jamo_consonant) {
                content_terms.push(body.to_string());
            }
            terms.push(Term::new(kind, neg, &text));
        }
        if !parts.is_empty() {
            let joined = parts.join(" ");
            if !joined.chars().any(is_jamo_consonant) {
                content_terms.insert(0, joined.clone());
            }
            terms.insert(0, Term::new(TermKind::Phrase, false, &joined));
        }
        Query { raw: raw.to_string(), terms, exts, not_exts, size, date, kind: kind_c, content_terms, phrase }
    }

    /// 접은 이름 띠(fold.rs)에서 후보를 고를 무늬 — (무늬, 초성 띠인지). 없으면 전부 훑음
    ///
    /// 맞는 이름은 반드시 이 무늬를 품음(띠는 넉넉히 고르고, 정식 확인은 따로 함).
    /// 여러 낱말이면 가장 긴 것(가장 덜 흔한 것)으로.
    pub fn prefilter(&self) -> Option<(Vec<u8>, bool)> {
        let mut plain: Option<Vec<u8>> = None;
        let mut cho: Option<Vec<u8>> = None;
        let keep = |slot: &mut Option<Vec<u8>>, v: Vec<u8>| {
            if !v.is_empty() && slot.as_ref().map(|x| v.len() > x.len()).unwrap_or(true) {
                *slot = Some(v);
            }
        };
        for t in self.terms.iter().filter(|t| !t.neg) {
            match t.kind {
                TermKind::Path => {}
                TermKind::Phrase | TermKind::Sub | TermKind::Jamo => {
                    let mut st = Vec::new();
                    strip_lower_into(&t.bytes, &mut st);
                    if t.jamo || t.kind == TermKind::Jamo {
                        let mut c = Vec::new();
                        crate::fold::cho_into(&st, &mut c);
                        keep(&mut cho, c);
                    } else {
                        keep(&mut plain, st);
                    }
                }
                TermKind::Glob => {
                    // 와일드카드 사이 글자 덩어리 중 가장 긴 것
                    let pat: String = t.chars.iter().collect();
                    for lit in pat.split(['*', '?']) {
                        let mut st = Vec::new();
                        strip_lower_into(lit.as_bytes(), &mut st);
                        keep(&mut plain, st);
                    }
                }
            }
        }
        // 영문 한 글자처럼 너무 짧으면 띠를 훑어도 후보가 너무 많음 → 그래도 띠가 빠름(복사 없이 확인만)
        plain.map(|p| (p, false)).or(cho.map(|c| (c, true)))
    }

    /// 이전 검색 결과 안에서만 다시 찾아도 되는지 (앞부분이 같고 더 좁아지기만 한 경우)
    pub fn refines(&self, prev: &Query) -> bool {
        if prev.terms.is_empty() || self.phrase != prev.phrase || !self.raw.starts_with(&prev.raw) {
            return false;
        }
        if prev.raw.matches('"').count() % 2 == 1 {
            return false;
        }
        // 이전 검색의 마지막 낱말이 빼기·와일드카드·확장자면 넓어질 수 있음
        if let Some(last) = tokenize(&prev.raw).last() {
            let t = last.0.to_lowercase();
            if t.starts_with('-') || t.starts_with('!') || t.contains('*') || t.contains('?') || t.contains(':') {
                return false;
            }
        }
        // 낱말 모드에서 띄어쓰기가 새로 생기면 새 낱말 — 그래도 좁아지기만 함
        if prev.exts != self.exts || prev.not_exts != self.not_exts || prev.size != self.size || prev.date != self.date || prev.kind != self.kind {
            return false;
        }
        true
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CondOp {
    Ext,
    Size,
    Date,
    Kind,
}

/// `ext:` `size:` `date:` 같은 조건 낱말이면 (종류, 값)
fn cond_op(body: &str) -> Option<(CondOp, &str)> {
    let (key, v) = body.split_once(':')?;
    let op = match key.to_lowercase().as_str() {
        "ext" | "확장자" | "type" => CondOp::Ext,
        "size" | "크기" | "용량" => CondOp::Size,
        "date" | "dm" | "datemodified" | "날짜" | "수정" | "수정일" | "수정한날짜" => CondOp::Date,
        "kind" | "종류" => CondOp::Kind,
        _ => return None,
    };
    Some((op, v))
}

/// '이 시각 전까지' 둘 중 더 이른 것 (0은 끝 없음)
fn min_end(a: u32, b: u32) -> u32 {
    match (a, b) {
        (0, x) | (x, 0) => x,
        (x, y) => x.min(y),
    }
}

/// 따옴표를 지키며 띄어쓰기로 나눔 → (낱말, 따옴표였는지)
fn tokenize(s: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut inq = false;
    for c in s.chars() {
        if c == '"' {
            if inq {
                out.push((std::mem::take(&mut cur), true));
                inq = false;
            } else {
                if !cur.is_empty() {
                    out.push((std::mem::take(&mut cur), false));
                }
                inq = true;
            }
            continue;
        }
        if c.is_whitespace() && !inq {
            if !cur.is_empty() {
                out.push((std::mem::take(&mut cur), false));
            }
            continue;
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        let t = cur.trim().to_string();
        if !t.is_empty() {
            out.push((t, inq));
        }
    }
    out
}

pub fn normalize_sep(s: &str) -> String {
    if cfg!(windows) {
        s.replace('/', "\\")
    } else {
        s.replace('\\', "/")
    }
}

#[inline]
pub fn lower_ascii(s: &str) -> String {
    s.chars().map(|c| c.to_ascii_lowercase()).collect()
}

#[inline]
pub fn lower_into(name: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.extend(name.iter().map(|b| b.to_ascii_lowercase()));
}

#[inline]
pub fn is_jamo_consonant(c: char) -> bool {
    ('\u{3131}'..='\u{314E}').contains(&c)
}

const CHOSUNG: [char; 19] = [
    'ㄱ', 'ㄲ', 'ㄴ', 'ㄷ', 'ㄸ', 'ㄹ', 'ㅁ', 'ㅂ', 'ㅃ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅉ', 'ㅊ', 'ㅋ', 'ㅌ', 'ㅍ', 'ㅎ',
];

#[inline]
pub fn chosung(c: char) -> Option<char> {
    let u = c as u32;
    if (0xAC00..=0xD7A3).contains(&u) {
        Some(CHOSUNG[((u - 0xAC00) / 588) as usize])
    } else {
        None
    }
}

#[inline]
fn char_eq(q: char, c: char) -> bool {
    if q == c.to_ascii_lowercase() {
        return true;
    }
    is_jamo_consonant(q) && chosung(c) == Some(q)
}

/// 초성 섞인 낱말 찾기 → 맞은 위치(바이트). 할당 없이 훑음
fn jamo_find(name: &[u8], q: &[char]) -> Option<usize> {
    if q.is_empty() {
        return Some(0);
    }
    // 빠른 거르기: 초성만 있는 검색어면 한글 음절(UTF-8 첫 바이트 EA~ED)이 있어야 함
    if q.iter().all(|c| is_jamo_consonant(*c)) && !name.iter().any(|b| (0xEA..=0xED).contains(b)) {
        return None;
    }
    let s = std::str::from_utf8(name).ok()?;
    let mut starts = s.char_indices();
    loop {
        let (pos, _) = starts.next()?;
        let mut it = s[pos..].chars();
        let mut ok = true;
        for &qc in q {
            match it.next() {
                Some(c) if char_eq(qc, c) => {}
                Some(_) => {
                    ok = false;
                    break;
                }
                None => return None,
            }
        }
        if ok {
            return Some(pos);
        }
    }
}

#[inline]
fn utf8_len(lead: u8) -> usize {
    match lead {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    }
}

/// 와일드카드 (`*` 아무 글자들, `?` 한 글자) — 이름 전체, 대소문자 무시. 바이트 단위로 할당 없이
pub fn glob_match(name: &[u8], pat: &[char]) -> bool {
    let mut pb = [0u8; 256];
    let mut pl = 0usize;
    for c in pat {
        let mut tmp = [0u8; 4];
        let e = c.encode_utf8(&mut tmp).as_bytes();
        if pl + e.len() > pb.len() {
            return false;
        }
        pb[pl..pl + e.len()].copy_from_slice(e);
        pl += e.len();
    }
    let p = &pb[..pl];
    // 흔한 모양은 바로 처리
    let stars = p.iter().filter(|&&b| b == b'*').count();
    let has_q = p.contains(&b'?');
    if !has_q && stars == 1 {
        if p[0] == b'*' {
            return ends_with_ci(name, &p[1..]);
        }
        if p[pl - 1] == b'*' {
            return starts_with_ci(name, &p[..pl - 1]);
        }
    }
    if !has_q && stars == 2 && p[0] == b'*' && p[pl - 1] == b'*' && pl >= 2 {
        let mid = &p[1..pl - 1];
        if !mid.contains(&b'*') {
            return contains_ci(name, mid);
        }
    }
    let t = name;
    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star, mut mark) = (usize::MAX, 0usize);
    while ti < t.len() {
        if pi < p.len() && p[pi] == b'?' {
            ti += utf8_len(t[ti]);
            pi += 1;
        } else if pi < p.len() && p[pi] != b'*' && p[pi] == t[ti].to_ascii_lowercase() {
            ti += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = pi;
            pi += 1;
            mark = ti;
        } else if star != usize::MAX {
            pi = star + 1;
            mark += utf8_len(t[mark]);
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

#[inline]
fn ends_with_ci(h: &[u8], n: &[u8]) -> bool {
    h.len() >= n.len() && h[h.len() - n.len()..].iter().zip(n).all(|(a, b)| a.to_ascii_lowercase() == *b)
}
#[inline]
fn starts_with_ci(h: &[u8], n: &[u8]) -> bool {
    h.len() >= n.len() && h[..n.len()].iter().zip(n).all(|(a, b)| a.to_ascii_lowercase() == *b)
}
#[inline]
fn contains_ci(h: &[u8], n: &[u8]) -> bool {
    if n.is_empty() {
        return true;
    }
    h.windows(n.len()).any(|w| w.iter().zip(n).all(|(a, b)| a.to_ascii_lowercase() == *b))
}

/// 확장자 (소문자, 점 없음) — 없으면 빈 칸
#[inline]
pub fn ext_of(name: &[u8]) -> &[u8] {
    match memchr::memrchr(b'.', name) {
        Some(p) if p > 0 && name.len() - p - 1 <= 12 => &name[p + 1..],
        _ => b"",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Kind {
    #[default]
    All,
    Folder,
    Doc,
    Image,
    Video,
    Audio,
    Archive,
    App,
}

impl Kind {
    /// `문서`·`doc`·`그림`·`image` … → 종류
    pub fn parse(s: &str) -> Option<Kind> {
        Some(match s.trim().to_lowercase().as_str() {
            "문서" | "doc" | "docs" | "document" | "documents" => Kind::Doc,
            "폴더" | "folder" | "dir" | "directory" => Kind::Folder,
            "그림" | "사진" | "이미지" | "image" | "images" | "img" | "picture" | "photo" => Kind::Image,
            "동영상" | "영상" | "video" | "videos" | "movie" => Kind::Video,
            "음악" | "소리" | "audio" | "music" | "sound" => Kind::Audio,
            "압축" | "압축파일" | "archive" | "zip" => Kind::Archive,
            "프로그램" | "app" | "apps" | "program" | "exe" => Kind::App,
            _ => return None,
        })
    }

    pub const LIST: [Kind; 8] =
        [Kind::All, Kind::Doc, Kind::Folder, Kind::Image, Kind::Video, Kind::Audio, Kind::Archive, Kind::App];
    pub fn label(self) -> &'static str {
        match self {
            Kind::All => "모든 종류",
            Kind::Folder => "폴더",
            Kind::Doc => "문서",
            Kind::Image => "그림",
            Kind::Video => "동영상",
            Kind::Audio => "음악",
            Kind::Archive => "압축 파일",
            Kind::App => "프로그램",
        }
    }
}

pub const DOC_EXTS: &[&str] = &[
    "hwp", "hwpx", "hwt", "hwtx", "hwpml", "doc", "docx", "dotx", "rtf", "odt", "pdf", "ppt", "pptx", "pps", "ppsx",
    "potx", "odp", "show", "xls", "xlsx", "xlsm", "xlsb", "csv", "ods", "cell", "nxl", "txt", "md", "markdown",
    "log", "epub", "key", "pages", "numbers", "xps", "oxps", "html", "htm", "mht", "eml", "msg",
];
const IMG_EXTS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "bmp", "webp", "heic", "heif", "tif", "tiff", "svg", "ico", "raw", "cr2", "cr3",
    "nef", "arw", "dng", "psd", "ai", "avif", "jfif", "emf", "wmf",
];
const VID_EXTS: &[&str] = &[
    "mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "m4v", "ts", "mts", "m2ts", "mpg", "mpeg", "3gp", "vob",
];
const AUD_EXTS: &[&str] = &["mp3", "wav", "flac", "aac", "m4a", "ogg", "wma", "opus", "mid", "midi", "amr"];
const ARC_EXTS: &[&str] = &["zip", "7z", "rar", "alz", "egg", "tar", "gz", "tgz", "bz2", "xz", "cab", "iso", "lzh"];
const APP_EXTS: &[&str] = &["exe", "msi", "lnk", "bat", "cmd", "ps1", "appref-ms", "url", "msix", "appx"];
/// 사람이 찾을 일이 드문 파일
const JUNK_EXTS: &[&str] = &[
    "dll", "sys", "tmp", "mui", "cat", "manifest", "pdb", "obj", "o", "pyc", "class", "etl", "lock", "cache",
    "dat", "db-wal", "db-shm", "idx", "pak", "bin", "nls", "tlb", "ax", "cpl", "drv", "efi", "ocx", "winmd",
];

#[inline]
fn ext_in(ext: &[u8], list: &[&str]) -> bool {
    if ext.is_empty() || ext.len() > 12 {
        return false;
    }
    let mut buf = [0u8; 12];
    for (i, b) in ext.iter().enumerate() {
        buf[i] = b.to_ascii_lowercase();
    }
    let e = &buf[..ext.len()];
    list.iter().any(|x| x.as_bytes() == e)
}

#[inline]
pub fn kind_of(name: &[u8], is_dir: bool) -> Kind {
    if is_dir {
        return Kind::Folder;
    }
    let e = ext_of(name);
    if ext_in(e, DOC_EXTS) {
        Kind::Doc
    } else if ext_in(e, IMG_EXTS) {
        Kind::Image
    } else if ext_in(e, VID_EXTS) {
        Kind::Video
    } else if ext_in(e, AUD_EXTS) {
        Kind::Audio
    } else if ext_in(e, ARC_EXTS) {
        Kind::Archive
    } else if ext_in(e, APP_EXTS) {
        Kind::App
    } else {
        Kind::All
    }
}

#[inline]
pub fn is_junk(name: &[u8]) -> bool {
    ext_in(ext_of(name), JUNK_EXTS)
}

#[inline]
pub fn ext_matches(name: &[u8], exts: &[String]) -> bool {
    let e = ext_of(name);
    exts.iter().any(|x| x.len() == e.len() && x.as_bytes().eq_ignore_ascii_case(e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mm(q: &str, name: &str, phrase: bool) -> bool {
        let q = Query::parse(q, phrase);
        let mut sc = Sc::default();
        q.terms.iter().all(|t| t.match_score(name.as_bytes(), &mut sc).is_some() != t.neg)
    }
    fn m(q: &str, name: &str) -> bool {
        mm(q, name, false)
    }

    #[test]
    fn basic() {
        assert!(m("seed lab", "SEED LAB 결과보고.hwp"));
        assert!(m("seed lab", "lab_seed.pdf"));
        assert!(!m("\"seed lab\"", "lab_seed.pdf"));
        assert!(m("\"seed lab\"", "2026 Seed Lab 발표.pptx"));
        assert!(m("보고서 -초안", "결과 보고서.hwp"));
        assert!(!m("보고서 -초안", "보고서 초안.hwp"));
    }

    #[test]
    fn short_hangul_is_literal() {
        // 두 글자 한글은 낱말 경계를 넘어 맞추지 않음, 긴 말은 띄어쓰기가 달라도
        assert!(!mm("고결", "보고 결과.hwp", true));
        assert!(mm("고결", "고결 계약서.hwp", true));
        assert!(mm("고결", "주식회사고결.pdf", true));
        assert!(mm("기술이전", "기술 이전 계약.hwp", true));
    }

    #[test]
    fn phrase_default() {
        // 띄어 쓴 그대로 (구분 글자 차이는 무시)
        for ok in ["SEED LAB 결과보고.hwp", "seed_lab.pdf", "SEEDLAB.docx", "2026 Seed-Lab 발표.pptx", "x.seed.lab.y"] {
            assert!(mm("SEED LAB", ok, true), "{ok}");
        }
        for no in ["lab_seed.pdf", "seed 보고서 lab.hwp", "seed.hwp"] {
            assert!(!mm("SEED LAB", no, true), "{no}");
        }
        assert!(mm("seed lab -초안", "seed lab 최종.hwp", true));
        assert!(!mm("seed lab -초안", "seed lab 초안.hwp", true));
        assert!(mm("ㅅㅇ ㄱㅎ", "사업계획서.hwp", true));
        assert!(mm("seed *.pdf", "seed lab.pdf", true));
        let q = Query::parse("seed lab \"운영 계획\" -x ext:hwp", true);
        assert_eq!(q.content_terms, vec!["seed lab", "운영 계획"]);
        assert_eq!(q.exts, vec!["hwp"]);
        let t = &q.terms[0];
        assert_eq!(phrase_ranges("2026 SEED_LAB.hwp", t), vec![(5, 13)]);
        // 점수: 이름 그대로 > 이름 앞 > 중간
        let mut sc = Sc::default();
        let s1 = t.match_score(b"SEED_LAB.hwp", &mut sc).unwrap().1;
        let s2 = t.match_score(b"seed lab report.hwp", &mut sc).unwrap().1;
        let s3 = t.match_score(b"myseedlab.hwp", &mut sc).unwrap().1;
        assert!(s1 > s2 && s2 > s3, "{s1} {s2} {s3}");
    }

    #[test]
    fn jamo() {
        assert!(m("ㅅㅇㄱㅎ", "2027 사업계획서.hwp"));
        assert!(m("ㅅ업", "사업계획서.hwp"));
        assert!(!m("ㅅㅇㄱㅎ", "사업보고서.hwp"));
        assert_eq!(chosung('깃'), Some('ㄱ'));
    }

    #[test]
    fn glob() {
        assert!(m("*.pdf", "계약서.PDF"));
        assert!(!m("*.pdf", "계약서.pdf.bak"));
        assert!(m("보고서_??.hwp", "보고서_v2.hwp"));
        assert!(m("*보고*", "결과보고서.hwp"));
        assert!(m("보고*", "보고서 최종.hwp"));
        assert!(m("?고서.hwp", "보고서.hwp"));
        assert!(!m("?고서.hwp", "결보고서.hwp"));
        assert!(m("*최종*.h?p", "보고서 최종본.hwp"));
        assert!(!m("*최종*.h?p", "보고서 최종본.pdf"));
    }

    #[test]
    fn ext_filter() {
        let q = Query::parse("계약 ext:pdf;hwp", false);
        assert_eq!(q.exts, vec!["pdf", "hwp"]);
        assert_eq!(q.terms.len(), 1);
        assert!(ext_matches(b"a.PDF", &q.exts));
        assert_eq!(kind_of(b"x.hwpx", false), Kind::Doc);
        assert!(is_junk(b"kernel32.dll"));
    }

    #[test]
    fn cond_ops() {
        use crate::cond::MB;
        let q = Query::parse("보고서 size:>10mb 크기:<100mb -ext:tmp 확장자:hwp,pdf", true);
        assert_eq!(q.terms.len(), 1);
        assert_eq!(q.content_terms, vec!["보고서"]);
        assert_eq!(q.size, Some((10 * MB + 1, 100 * MB - 1)));
        assert_eq!(q.exts, vec!["hwp", "pdf"]);
        assert_eq!(q.not_exts, vec!["tmp"]);
        // 치는 도중(값이 없거나 틀림)에는 조건도 낱말도 아님 — 결과가 비지 않게
        for raw in ["보고서 size:", "보고서 size:>1x", "보고서 date:", "보고서 날짜:2026.13", "보고서 ext:"] {
            let q = Query::parse(raw, true);
            assert_eq!(q.terms.len(), 1, "{raw}");
            assert!(q.size.is_none() && q.date.is_none() && q.exts.is_empty(), "{raw}");
        }
        let q = Query::parse("date:2026.1.1~2026.3.31", false);
        let (a, b) = q.date.unwrap();
        assert!(a > 0 && b > a && (b - a) as u64 == 90 * 86_400);
        assert!(q.terms.is_empty());
        // 경로·드라이브 글자는 조건이 아님
        let q = Query::parse("c:\\users 보고", false);
        assert_eq!(q.terms.len(), 2);
        // 조건이 바뀌면 이어 치기 안 됨
        assert!(!Query::parse("보고서 size:>10mb", false).refines(&Query::parse("보고서 size:>1mb", false)));
    }

    #[test]
    fn refine() {
        for phrase in [false, true] {
            let a = Query::parse("see", phrase);
            let b = Query::parse("seed", phrase);
            assert!(b.refines(&a));
            let c = Query::parse("seed lab", phrase);
            assert!(c.refines(&b));
            assert!(!Query::parse("-ab", phrase).refines(&Query::parse("-a", phrase)));
            assert!(!Query::parse("*.pd", phrase).refines(&Query::parse("*.p", phrase)));
        }
        assert!(!Query::parse("seed lab", true).refines(&Query::parse("seed", false)));
        assert_eq!(Query::parse("seed lab", false).content_terms, vec!["seed", "lab"]);
        assert_eq!(Query::parse("\"seed lab\" -x", false).content_terms, vec!["seed lab"]);
    }
}
