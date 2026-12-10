//! 검색 조건 읽기 — 크기·수정한 날짜·확장자
//!
//! 검색창에 바로 쓰는 조건(`size:>10mb`, `date:2026.1.1~3.31`, `ext:pdf;hwp`, `-ext:tmp`)과
//! '조건' 창의 직접 입력이 같은 규칙으로 읽힘.
//!
//! - 크기: `10mb`(그 이상) · `>10mb` · `<=500kb` · `1mb..10mb` · `1mb~10mb` · `10mb이상` · `1mb미만` · `0`(빈 파일)
//! - 날짜: `2026` · `2026.3` · `2026.3.5` · `20260305` · `260305` · `3.5`(올해) · `2026년 3월 5일`
//!   · `오늘` `어제` `이번주` `지난주` `이번달` `지난달` `올해` `작년` · `최근7일` `최근3개월` `최근1년`
//!   · 범위 `a~b` `a..b` · `>a` `>=a` `<a` `<=a` · `a이후` `a부터` `a이전` `a까지`

use crate::ui::fmt::{civil, local_offset};

pub const KB: u64 = 1024;
pub const MB: u64 = KB * 1024;
pub const GB: u64 = MB * 1024;
pub const TB: u64 = GB * 1024;

/// 확장자 거르기가 서로 엇갈려 아무것도 안 맞을 때 쓰는 자리 (파일 이름에 못 쓰는 글자)
pub const NO_EXT: &str = "<>";

// ───────────── 크기 ─────────────

/// 크기 한 개 → 바이트. 단위가 없으면 `unit` 배 (`1.5gb`, `500k`, `10 MB`, `2,048`)
pub fn parse_size(s: &str, unit: u64) -> Option<u64> {
    let t: String = s.trim().to_lowercase().chars().filter(|c| !c.is_whitespace() && *c != ',').collect();
    let split = t.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(t.len());
    let (num, u) = t.split_at(split);
    if num.is_empty() || num == "." {
        return None;
    }
    let n: f64 = num.parse().ok()?;
    let mul = match u {
        "" => unit,
        "b" | "byte" | "bytes" | "바이트" => 1,
        "k" | "kb" | "kib" | "킬로" | "킬로바이트" => KB,
        "m" | "mb" | "mib" | "메가" | "메가바이트" => MB,
        "g" | "gb" | "gib" | "기가" | "기가바이트" => GB,
        "t" | "tb" | "tib" | "테라" | "테라바이트" => TB,
        _ => return None,
    };
    let v = n * mul as f64;
    if !v.is_finite() || v < 0.0 || v > (u64::MAX / 2) as f64 {
        return None;
    }
    Some(v.round() as u64)
}

/// 크기 조건 → (최소, 최대) — 둘 다 포함, 끝이 열려 있으면 `u64::MAX`
pub fn parse_size_cond(s: &str) -> Option<(u64, u64)> {
    let t = s.trim();
    if matches!(t, "0" | "빈" | "빈파일" | "empty") {
        return Some((0, 0));
    }
    for sep in ["..", "~"] {
        if let Some((a, b)) = t.split_once(sep) {
            let lo = if a.trim().is_empty() { 0 } else { parse_size(a, 1)? };
            let hi = if b.trim().is_empty() { u64::MAX } else { parse_size(b, 1)? };
            return (lo <= hi).then_some((lo, hi));
        }
    }
    if let Some((a, b)) = t.split_once('-') {
        if let (Some(lo), Some(hi)) = (parse_size(a, 1), parse_size(b, 1)) {
            return (lo <= hi).then_some((lo, hi));
        }
    }
    // 0: 이상 1: 이하 2: 초과 3: 미만
    let bound = |v: u64, k: u8| -> Option<(u64, u64)> {
        Some(match k {
            0 => (v, u64::MAX),
            1 => (0, v),
            2 => (v.checked_add(1)?, u64::MAX),
            _ => (0, v.checked_sub(1)?),
        })
    };
    for (op, k) in [(">=", 0u8), ("<=", 1), ("=>", 0), ("=<", 1), (">", 2), ("<", 3)] {
        if let Some(r) = t.strip_prefix(op) {
            return bound(parse_size(r, 1)?, k);
        }
    }
    for (sx, k) in [("이상", 0u8), ("이하", 1), ("초과", 2), ("미만", 3)] {
        if let Some(r) = t.strip_suffix(sx) {
            return bound(parse_size(r, 1)?, k);
        }
    }
    parse_size(t, 1).map(|v| (v, u64::MAX))
}

/// 짧은 크기 글 — `10MB`, `1.5GB`, `500KB`, `100B`
pub fn size_text(b: u64) -> String {
    let (v, u) = if b >= TB {
        (b as f64 / TB as f64, "TB")
    } else if b >= GB {
        (b as f64 / GB as f64, "GB")
    } else if b >= MB {
        (b as f64 / MB as f64, "MB")
    } else if b >= KB {
        (b as f64 / KB as f64, "KB")
    } else {
        return format!("{b}B");
    };
    let r = (v * 10.0).round() / 10.0;
    if (r - r.round()).abs() < 1e-9 {
        format!("{}{u}", r.round() as u64)
    } else {
        format!("{r:.1}{u}")
    }
}

/// 크기 조건 보이기 — `10MB 이상`, `1MB 미만`, `1MB ~ 10MB`
pub fn size_label(lo: u64, hi: u64) -> String {
    // 끝이 'n 미만'으로 떨어지는 값이면 (단위 경계 - 1) 미만으로 보임
    let upper = |hi: u64| -> (String, bool) {
        if hi != u64::MAX && (hi + 1).is_multiple_of(KB) {
            (size_text(hi + 1), true)
        } else {
            (size_text(hi), false)
        }
    };
    match (lo, hi) {
        (0, u64::MAX) => String::new(),
        (0, 0) => "빈 파일".into(),
        (lo, u64::MAX) => format!("{} 이상", size_text(lo)),
        (0, hi) => {
            let (u, under) = upper(hi);
            format!("{u} {}", if under { "미만" } else { "이하" })
        }
        (lo, hi) => format!("{} ~ {}", size_text(lo), upper(hi).0),
    }
}

// ───────────── 날짜 ─────────────

/// 날 번호 (1970-01-01 = 0) — Howard Hinnant 의 계산
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let (m, d) = (m as i64, d as i64);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// 현지 날짜의 그날 0시 (유닉스 초)
pub fn day_start(day: i64) -> i64 {
    day * 86_400 - local_offset()
}

/// 오늘의 날 번호 (현지)
pub fn today(now: u64) -> i64 {
    (now as i64 + local_offset()).div_euclid(86_400)
}

/// 날 번호 → (년, 월, 일)
pub fn ymd(day: i64) -> (i64, u32, u32) {
    let (y, m, d, ..) = civil(day_start(day));
    (y, m, d)
}

/// 월요일 0 … 일요일 6
pub fn weekday(day: i64) -> i64 {
    (day + 3).rem_euclid(7)
}

fn month_span(y: i64, m: u32) -> (i64, i64) {
    let a = days_from_civil(y, m, 1);
    (a, a + days_in_month(y, m) as i64)
}

/// 몇 달 앞의 같은 날 (말일은 그달 말일로)
fn months_back(day: i64, n: i64) -> i64 {
    let (y, m, d) = ymd(day);
    let total = y * 12 + (m as i64 - 1) - n;
    let (ny, nm) = (total.div_euclid(12), (total.rem_euclid(12) + 1) as u32);
    days_from_civil(ny, nm, d.min(days_in_month(ny, nm)))
}

/// 날짜 한 개 → [시작 날, 끝 날) — `2026`은 한 해, `2026.3`은 한 달, `2026.3.5`는 하루.
/// `year`: 연도 없이 쓴 `월.일`에 붙일 해 (없으면 올해). 돌려주는 bool 은 `월.일` 꼴이었는지
fn span(s: &str, now: u64, year: Option<i64>) -> Option<(i64, i64, bool)> {
    let t: String = s.trim().to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    if t.is_empty() {
        return None;
    }
    let td = today(now);
    let (ty, tm, _) = ymd(td);
    let wd = weekday(td);
    let kw = match t.as_str() {
        "오늘" | "today" => Some((td, td + 1)),
        "어제" | "yesterday" => Some((td - 1, td)),
        "그제" | "그저께" => Some((td - 2, td - 1)),
        "이번주" | "thisweek" => Some((td - wd, td - wd + 7)),
        "지난주" | "lastweek" => Some((td - wd - 7, td - wd)),
        "이번달" | "thismonth" => Some(month_span(ty, tm)),
        "지난달" | "lastmonth" => Some(if tm == 1 { month_span(ty - 1, 12) } else { month_span(ty, tm - 1) }),
        "올해" | "thisyear" => Some((days_from_civil(ty, 1, 1), days_from_civil(ty + 1, 1, 1))),
        "작년" | "지난해" | "lastyear" => Some((days_from_civil(ty - 1, 1, 1), days_from_civil(ty, 1, 1))),
        _ => None,
    };
    if let Some((a, b)) = kw {
        return Some((a, b, false));
    }
    // 최근 N일·주·개월·년 (오늘 포함)
    if let Some(r) = t.strip_prefix("최근").or_else(|| t.strip_prefix("last")) {
        let split = r.find(|c: char| !c.is_ascii_digit()).unwrap_or(r.len());
        let (num, unit) = r.split_at(split);
        let n: i64 = num.parse().ok().filter(|n| (1..=10_000).contains(n))?;
        let start = match unit {
            "일" | "d" | "day" | "days" => td - n + 1,
            "주" | "w" | "week" | "weeks" => td - 7 * n + 1,
            "개월" | "달" | "m" | "month" | "months" => months_back(td, n) + 1,
            "년" | "y" | "year" | "years" => months_back(td, 12 * n) + 1,
            _ => return None,
        };
        return Some((start, td + 1, false));
    }
    // 숫자 날짜 — 구분은 . - / 년 월 일
    let norm: String = t
        .chars()
        .filter_map(|c| match c {
            '년' | '월' | '-' | '/' | '.' => Some('.'),
            '일' => None,
            c => Some(c),
        })
        .collect();
    let norm = norm.trim_matches('.');
    if norm.is_empty() || !norm.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    let parts: Vec<&str> = norm.split('.').collect();
    if parts.iter().any(|p| p.is_empty() || p.len() > 8) {
        return None;
    }
    let num = |p: &str| p.parse::<i64>().ok();
    let year_of = |p: &str| -> Option<i64> {
        match p.len() {
            4 => num(p),
            2 => num(p).map(|v| 2000 + v),
            _ => None,
        }
    };
    let mut md = false;
    let (y, m, d): (i64, i64, Option<i64>) = match parts.as_slice() {
        [p] => match p.len() {
            8 => (num(&p[..4])?, num(&p[4..6])?, Some(num(&p[6..])?)),
            6 => (2000 + num(&p[..2])?, num(&p[2..4])?, Some(num(&p[4..])?)),
            4 => (num(p)?, 0, None),
            _ => return None,
        },
        [a, b] => {
            if a.len() <= 2 && num(a)? <= 12 && b.len() <= 2 {
                md = true;
                (year.unwrap_or(ty), num(a)?, Some(num(b)?))
            } else {
                (year_of(a)?, num(b)?, None)
            }
        }
        [a, b, c] => (year_of(a)?, num(b)?, Some(num(c)?)),
        _ => return None,
    };
    if !(1900..=2200).contains(&y) {
        return None;
    }
    if m == 0 {
        return Some((days_from_civil(y, 1, 1), days_from_civil(y + 1, 1, 1), false));
    }
    if !(1..=12).contains(&m) {
        return None;
    }
    let m = m as u32;
    match d {
        None => {
            let (a, b) = month_span(y, m);
            Some((a, b, md))
        }
        Some(d) => {
            if d < 1 || d > days_in_month(y, m) as i64 {
                return None;
            }
            let a = days_from_civil(y, m, d as u32);
            Some((a, a + 1, md))
        }
    }
}

/// 날짜 한 개 → [시작 날, 끝 날)
pub fn parse_day_span(s: &str, now: u64) -> Option<(i64, i64)> {
    span(s, now, None).map(|(a, b, _)| (a, b))
}

/// 범위의 끝 날짜 — 연도를 빼고 `월.일`로 쓰면 (2026.1.1~3.31) 시작 날의 해, 그래도 앞서면 다음 해
pub fn parse_end_span(s: &str, now: u64, start: Option<i64>) -> Option<(i64, i64)> {
    let ya = start.map(|a| ymd(a).0);
    let (a, b, md) = span(s, now, ya)?;
    if let (true, Some(st), Some(y)) = (md, start, ya) {
        if b <= st {
            let (a2, b2, _) = span(s, now, Some(y + 1))?;
            return Some((a2, b2));
        }
    }
    Some((a, b))
}

/// 날 번호 → 그날 0시 유닉스 초 (u32 칸에 맞게, 0은 '제한 없음'이라 피함)
pub fn day_secs(day: i64) -> u32 {
    day_start(day).clamp(1, u32::MAX as i64) as u32
}

/// 날짜 조건 → (이 시각부터, 이 시각 전까지) 유닉스 초 — 0이면 그쪽 끝 없음
pub fn parse_date_cond(s: &str, now: u64) -> Option<(u32, u32)> {
    let t = s.trim();
    for sep in ["..", "~"] {
        if let Some((a, b)) = t.split_once(sep) {
            let first = if a.trim().is_empty() { None } else { Some(span(a, now, None)?) };
            let since = first.map(|f| day_secs(f.0)).unwrap_or(0);
            let until = if b.trim().is_empty() { 0 } else { day_secs(parse_end_span(b, now, first.map(|f| f.0))?.1) };
            if until != 0 && since >= until {
                return None;
            }
            return Some((since, until));
        }
    }
    // 0: 그날부터 1: 그다음 날부터 2: 그날까지 3: 그날 전까지
    let bound = |x: &str, k: u8| -> Option<(u32, u32)> {
        let (a, b) = parse_day_span(x, now)?;
        Some(match k {
            0 => (day_secs(a), 0),
            1 => (day_secs(b), 0),
            2 => (0, day_secs(b)),
            _ => (0, day_secs(a)),
        })
    };
    for (op, k) in [(">=", 0u8), ("<=", 2), (">", 1), ("<", 3)] {
        if let Some(r) = t.strip_prefix(op) {
            return bound(r, k);
        }
    }
    for (sx, k) in [("이후", 0u8), ("부터", 0), ("까지", 2), ("이전", 3)] {
        if let Some(r) = t.strip_suffix(sx) {
            return bound(r, k);
        }
    }
    let (a, b) = parse_day_span(t, now)?;
    Some((day_secs(a), day_secs(b)))
}

/// 유닉스 초 → `2026.03.05`
pub fn day_text(secs: u32) -> String {
    let (y, m, d, ..) = civil(secs as i64);
    format!("{y}.{m:02}.{d:02}")
}

/// 날짜 조건 보이기 — `2026.01.01 ~ 2026.03.31`, `2026.01.01 이후`, `2026.03.31까지`, 하루면 그날만
pub fn date_label(since: u32, until: u32) -> String {
    match (since, until) {
        (0, 0) => String::new(),
        (s, 0) => format!("{} 이후", day_text(s)),
        (0, u) => format!("{}까지", day_text(u.saturating_sub(1))),
        (s, u) => {
            let (a, b) = (day_text(s), day_text(u.saturating_sub(1)));
            if a == b {
                a
            } else {
                format!("{a} ~ {b}")
            }
        }
    }
}

// ───────────── 확장자 ─────────────

/// 확장자 하나 다듬기 (`*.PDF` → `pdf`) — 쓸 수 없으면 None
pub fn norm_ext(s: &str) -> Option<String> {
    let e = s.trim().trim_start_matches('*').trim_start_matches('.').to_lowercase();
    (!e.is_empty() && e.len() <= 12 && !e.contains(['.', '*', '?', '\\', '/', ':'])).then_some(e)
}

/// `pdf, hwp -tmp` → (넣을 것, 뺄 것) — 쉼표·띄어쓰기·; | 로 나눔, 앞에 - 또는 ! 면 빼기
pub fn parse_ext_list(s: &str) -> (Vec<String>, Vec<String>) {
    let (mut inc, mut exc): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for tok in s.split([',', ';', '|', ' ', '·', '/']) {
        let t = tok.trim();
        let (neg, body) = match t.strip_prefix('-').or_else(|| t.strip_prefix('!')) {
            Some(b) => (true, b),
            None => (false, t),
        };
        if let Some(e) = norm_ext(body) {
            let list = if neg { &mut exc } else { &mut inc };
            if !list.contains(&e) {
                list.push(e);
            }
        }
    }
    (inc, exc)
}

/// 확장자 조건 보이기 — `pdf·hwp`, `tmp 빼기`
pub fn ext_label(inc: &[String], exc: &[String]) -> String {
    let mut parts = Vec::new();
    if !inc.is_empty() {
        parts.push(inc.join("·"));
    }
    if !exc.is_empty() {
        parts.push(format!("{} 빼기", exc.join("·")));
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-10 12:00 KST
    fn now() -> u64 {
        (day_start(days_from_civil(2026, 12, 10)) + 12 * 3600) as u64
    }

    fn d(y: i64, m: u32, dd: u32) -> u32 {
        day_secs(days_from_civil(y, m, dd))
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("10mb", 1), Some(10 * MB));
        assert_eq!(parse_size("1.5 GB", 1), Some(GB + GB / 2));
        assert_eq!(parse_size("500k", 1), Some(500 * KB));
        assert_eq!(parse_size("2,048", 1), Some(2048));
        assert_eq!(parse_size("3", MB), Some(3 * MB));
        assert_eq!(parse_size("10메가", 1), Some(10 * MB));
        assert_eq!(parse_size("1.2.3mb", 1), None);
        assert_eq!(parse_size("mb", 1), None);
        assert_eq!(parse_size("10xb", 1), None);
        assert_eq!(parse_size_cond(">10mb"), Some((10 * MB + 1, u64::MAX)));
        assert_eq!(parse_size_cond(">=10mb"), Some((10 * MB, u64::MAX)));
        assert_eq!(parse_size_cond("<1mb"), Some((0, MB - 1)));
        assert_eq!(parse_size_cond("<=1mb"), Some((0, MB)));
        assert_eq!(parse_size_cond("1mb..10mb"), Some((MB, 10 * MB)));
        assert_eq!(parse_size_cond("1mb~10mb"), Some((MB, 10 * MB)));
        assert_eq!(parse_size_cond("1mb-10mb"), Some((MB, 10 * MB)));
        assert_eq!(parse_size_cond("10mb~"), Some((10 * MB, u64::MAX)));
        assert_eq!(parse_size_cond("~1gb"), Some((0, GB)));
        assert_eq!(parse_size_cond("100mb이상"), Some((100 * MB, u64::MAX)));
        assert_eq!(parse_size_cond("1mb미만"), Some((0, MB - 1)));
        assert_eq!(parse_size_cond("10mb"), Some((10 * MB, u64::MAX)));
        assert_eq!(parse_size_cond("0"), Some((0, 0)));
        assert_eq!(parse_size_cond("<0"), None);
        assert_eq!(parse_size_cond("10mb~1mb"), None);
        assert_eq!(parse_size_cond(">"), None);
        assert_eq!(parse_size_cond(""), None);
        assert_eq!(size_text(10 * MB), "10MB");
        assert_eq!(size_text(GB + GB / 2), "1.5GB");
        assert_eq!(size_text(1000), "1000B");
        assert_eq!(size_label(10 * MB, u64::MAX), "10MB 이상");
        assert_eq!(size_label(0, MB - 1), "1MB 미만");
        assert_eq!(size_label(0, MB), "1MB 이하");
        assert_eq!(size_label(MB, 10 * MB - 1), "1MB ~ 10MB");
        assert_eq!(size_label(0, 0), "빈 파일");
    }

    #[test]
    fn calendar() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        for day in [-1000i64, 0, 11_016, 20_000, 20_797, 21_000, 30_000] {
            let (y, m, dd) = ymd(day);
            assert_eq!(days_from_civil(y, m, dd), day);
        }
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2100, 2), 28);
        assert_eq!(days_in_month(2000, 2), 29);
        // 2026-12-10 은 목요일
        assert_eq!(weekday(days_from_civil(2026, 12, 10)), 3);
    }

    #[test]
    fn dates() {
        let n = now();
        let day = |y, m, dd| days_from_civil(y, m, dd);
        assert_eq!(parse_day_span("2026.3.5", n), Some((day(2026, 3, 5), day(2026, 3, 6))));
        assert_eq!(parse_day_span("2026-03-05", n), Some((day(2026, 3, 5), day(2026, 3, 6))));
        assert_eq!(parse_day_span("2026/3/5", n), Some((day(2026, 3, 5), day(2026, 3, 6))));
        assert_eq!(parse_day_span("20260305", n), Some((day(2026, 3, 5), day(2026, 3, 6))));
        assert_eq!(parse_day_span("260305", n), Some((day(2026, 3, 5), day(2026, 3, 6))));
        assert_eq!(parse_day_span("2026년 3월 5일", n), Some((day(2026, 3, 5), day(2026, 3, 6))));
        assert_eq!(parse_day_span("3.5", n), Some((day(2026, 3, 5), day(2026, 3, 6))));
        assert_eq!(parse_day_span("3월 5일", n), Some((day(2026, 3, 5), day(2026, 3, 6))));
        assert_eq!(parse_day_span("2026.3", n), Some((day(2026, 3, 1), day(2026, 4, 1))));
        assert_eq!(parse_day_span("26.3", n), Some((day(2026, 3, 1), day(2026, 4, 1))));
        assert_eq!(parse_day_span("2026년 2월", n), Some((day(2026, 2, 1), day(2026, 3, 1))));
        assert_eq!(parse_day_span("2025", n), Some((day(2025, 1, 1), day(2026, 1, 1))));
        assert_eq!(parse_day_span("2026.2.30", n), None);
        assert_eq!(parse_day_span("2026.13", n), None);
        assert_eq!(parse_day_span("abc", n), None);
        assert_eq!(parse_day_span("2026..3", n), None);
        let td = day(2026, 12, 10);
        assert_eq!(parse_day_span("오늘", n), Some((td, td + 1)));
        assert_eq!(parse_day_span("어제", n), Some((td - 1, td)));
        assert_eq!(parse_day_span("이번주", n), Some((day(2026, 12, 7), day(2026, 12, 14))));
        assert_eq!(parse_day_span("지난주", n), Some((day(2026, 11, 30), day(2026, 12, 7))));
        assert_eq!(parse_day_span("이번달", n), Some((day(2026, 12, 1), day(2027, 1, 1))));
        assert_eq!(parse_day_span("지난달", n), Some((day(2026, 11, 1), day(2026, 12, 1))));
        assert_eq!(parse_day_span("올해", n), Some((day(2026, 1, 1), day(2027, 1, 1))));
        assert_eq!(parse_day_span("작년", n), Some((day(2025, 1, 1), day(2026, 1, 1))));
        assert_eq!(parse_day_span("최근7일", n), Some((td - 6, td + 1)));
        assert_eq!(parse_day_span("최근 3개월", n), Some((day(2026, 9, 11), td + 1)));
        assert_eq!(parse_day_span("최근1년", n), Some((day(2025, 12, 11), td + 1)));

        assert_eq!(parse_date_cond("2026.1.1~2026.3.31", n), Some((d(2026, 1, 1), d(2026, 4, 1))));
        assert_eq!(parse_date_cond("2026.1.1..3.31", n), Some((d(2026, 1, 1), d(2026, 4, 1))));
        assert_eq!(parse_date_cond("2025.12.1~1.31", n), Some((d(2025, 12, 1), d(2026, 2, 1))));
        assert_eq!(parse_date_cond("2026.3", n), Some((d(2026, 3, 1), d(2026, 4, 1))));
        assert_eq!(parse_date_cond(">=2026.3.1", n), Some((d(2026, 3, 1), 0)));
        assert_eq!(parse_date_cond(">2026.3.1", n), Some((d(2026, 3, 2), 0)));
        assert_eq!(parse_date_cond("<2026.3.1", n), Some((0, d(2026, 3, 1))));
        assert_eq!(parse_date_cond("<=2026.3.1", n), Some((0, d(2026, 3, 2))));
        assert_eq!(parse_date_cond("2026.3.1이후", n), Some((d(2026, 3, 1), 0)));
        assert_eq!(parse_date_cond("2026.3.1까지", n), Some((0, d(2026, 3, 2))));
        assert_eq!(parse_date_cond("2026.3.1~", n), Some((d(2026, 3, 1), 0)));
        assert_eq!(parse_date_cond("~2026.3.1", n), Some((0, d(2026, 3, 2))));
        assert_eq!(parse_date_cond("2026.3.1~2026.1.1", n), None);
        assert_eq!(parse_date_cond("지난달", n), Some((d(2026, 11, 1), d(2026, 12, 1))));
        assert_eq!(parse_date_cond("", n), None);
        assert_eq!(parse_date_cond(">", n), None);

        assert_eq!(date_label(d(2026, 1, 1), d(2026, 4, 1)), "2026.01.01 ~ 2026.03.31");
        assert_eq!(date_label(d(2026, 1, 1), 0), "2026.01.01 이후");
        assert_eq!(date_label(0, d(2026, 4, 1)), "2026.03.31까지");
        assert_eq!(date_label(d(2026, 3, 5), d(2026, 3, 6)), "2026.03.05");
    }

    #[test]
    fn exts() {
        assert_eq!(parse_ext_list("pdf, HWP;*.xlsx -tmp !log .md"), (vec!["pdf".into(), "hwp".into(), "xlsx".into(), "md".into()], vec!["tmp".into(), "log".into()]));
        assert_eq!(parse_ext_list("pdf pdf"), (vec!["pdf".into()], vec![]));
        assert_eq!(parse_ext_list(" , - "), (vec![], vec![]));
        assert_eq!(norm_ext("tar.gz"), None);
        assert_eq!(ext_label(&["pdf".into(), "hwp".into()], &["tmp".into()]), "pdf·hwp · tmp 빼기");
    }
}
