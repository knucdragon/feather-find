//! 표기 바꾸기 — 회사·기관 이름이 문서마다 다르게 적혀도 찾도록
//!
//! - 영문 약자 ↔ 한글 읽기: YU ↔ 와이유, KT ↔ 케이티 (앞쪽 영문 1~4글자 또는 한글 읽기 2~4글자)
//! - 외래어 표기 차이: 네트웍스 ↔ 네트워크스 ↔ 네트워크 ↔ 네트웍 ↔ networks …
//! - 띄어쓰기·붙임표 차이는 찾을 때 이미 무시함 (여기서는 다루지 않음)
//! - 조금 다른 표기(오타 등)는 fuzzy.rs 가 맡음

/// 영문 글자 → 한글 읽기 (앞이 대표, 뒤는 다른 읽기)
const LETTERS: [(char, &[&str]); 26] = [
    ('a', &["에이"]),
    ('b', &["비"]),
    ('c', &["씨", "시"]),
    ('d', &["디"]),
    ('e', &["이"]),
    ('f', &["에프"]),
    ('g', &["지", "쥐"]),
    ('h', &["에이치", "에치"]),
    ('i', &["아이"]),
    ('j', &["제이"]),
    ('k', &["케이"]),
    ('l', &["엘"]),
    ('m', &["엠"]),
    ('n', &["엔"]),
    ('o', &["오"]),
    ('p', &["피"]),
    ('q', &["큐"]),
    ('r', &["알"]),
    ('s', &["에스"]),
    ('t', &["티"]),
    ('u', &["유"]),
    ('v', &["브이"]),
    ('w', &["더블유"]),
    ('x', &["엑스"]),
    ('y', &["와이"]),
    ('z', &["제트", "지"]),
];

/// 같은 말의 다른 표기 (소문자, 띄어쓰기 없음). 긴 것이 먼저 맞도록 찾을 때 길이로 고름
const LOAN: &[&[&str]] = &[
    &["네트웍스", "네트워크스", "네트워크", "네트웍", "networks", "network"],
    &["테크놀로지", "테크놀러지", "technology", "technologies"],
    &["테크", "텍", "tech"],
    &["솔루션스", "솔루션즈", "솔루션", "solutions", "solution"],
    &["시스템즈", "시스템스", "시스템", "systems", "system"],
    &["코리아", "korea"],
    &["랩스", "랩", "labs", "lab"],
    &["바이오", "bio"],
    &["메디컬", "메디칼", "medical"],
    &["케미컬", "케미칼", "chemical"],
    &["엔지니어링", "engineering"],
    &["소프트웨어", "소프트", "software", "soft"],
    &["인터내셔널", "international"],
    &["글로벌", "global"],
    &["에너지", "energy"],
    &["모빌리티", "mobility"],
    &["로보틱스", "로봇틱스", "robotics"],
    &["파트너스", "partners"],
    &["벤처스", "ventures"],
    &["홀딩스", "holdings"],
    &["머티리얼즈", "머티리얼스", "머티리얼", "materials"],
    &["이노베이션", "innovation"],
    &["커뮤니케이션즈", "커뮤니케이션스", "커뮤니케이션", "communications"],
    &["디지털", "디지탈", "digital"],
    &["플랫폼", "platform"],
    &["사이언스", "science"],
    &["스튜디오", "studio"],
    &["디자인", "design"],
    &["컴퍼니", "company"],
    &["웍스", "워크스", "works"],
];

/// 이만큼까지만 만듦 (찾기 속도)
pub const MAX: usize = 12;

fn is_latin(c: char) -> bool {
    c.is_ascii_alphabetic()
}

fn is_hangul(c: char) -> bool {
    ('\u{AC00}'..='\u{D7A3}').contains(&c)
}

/// 소문자로, 띄어쓰기·붙임표·밑줄·점 뺌
pub fn norm(w: &str) -> String {
    w.chars().filter(|c| !(c.is_whitespace() || matches!(c, '-' | '_' | '.' | '·'))).map(|c| c.to_ascii_lowercase()).collect()
}

/// 앞쪽 영문 약자 → 한글 읽기들 (대표 읽기 + 다른 읽기 한 가지씩)
fn latin_to_hangul(acr: &str) -> Vec<String> {
    let reads: Vec<&[&str]> = acr.chars().filter_map(|c| LETTERS.iter().find(|(l, _)| *l == c).map(|(_, r)| *r)).collect();
    if reads.len() != acr.chars().count() {
        return Vec::new();
    }
    let main: String = reads.iter().map(|r| r[0]).collect();
    let mut out = vec![main];
    // 다른 읽기는 한 글자씩만 바꿔 봄 (가짓수가 너무 늘지 않게)
    for (i, r) in reads.iter().enumerate() {
        for alt in r.iter().skip(1) {
            let s: String = reads.iter().enumerate().map(|(j, rr)| if i == j { *alt } else { rr[0] }).collect();
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    out
}

/// 앞쪽 한글 읽기(와이유…) → 영문 약자, 뒤에 남은 글 — 2~4글자일 때만
fn hangul_to_latin(w: &str) -> Option<(String, String, usize)> {
    let mut acr = String::new();
    let mut rest = w;
    while acr.len() < 4 {
        let mut best: Option<(char, usize)> = None;
        for (l, reads) in LETTERS.iter() {
            for r in reads.iter() {
                if rest.starts_with(r) && best.is_none_or(|(_, n)| r.len() > n) {
                    best = Some((*l, r.len()));
                }
            }
        }
        match best {
            Some((l, n)) => {
                acr.push(l);
                rest = &rest[n..];
            }
            None => break,
        }
    }
    // 2글자 이상, 그리고 뒤에 이름이 이어지거나(와이유네트웍스) 모두 읽기일 때
    if acr.len() >= 2 {
        let used = w.len() - rest.len();
        Some((acr, rest.to_string(), used))
    } else {
        None
    }
}

/// 외래어 부분 → (앞, 표기들, 뒤). 가장 긴 것 하나만
fn loan_split(w: &str) -> Option<(String, &'static [&'static str], String)> {
    let mut best: Option<(usize, usize, &'static [&'static str])> = None;
    for group in LOAN {
        for t in group.iter() {
            if let Some(p) = w.find(t) {
                if best.is_none_or(|(_, n, _)| t.len() > n) {
                    best = Some((p, t.len(), group));
                }
            }
        }
    }
    let (p, n, g) = best?;
    Some((w[..p].to_string(), g, w[p + n..].to_string()))
}

/// 이름 같은 낱말인지 — 영문과 한글이 섞였거나, 앞쪽이 영문 약자 읽기거나, '이름 + 외래어'
pub fn is_name_like(w: &str) -> bool {
    let n = norm(w);
    let has_l = n.chars().any(is_latin);
    let has_h = n.chars().any(is_hangul);
    if has_l && has_h {
        return true;
    }
    if has_h && hangul_to_latin(&n).is_some_and(|(_, rest, _)| !rest.is_empty() && loan_split(&rest).is_some()) {
        return true;
    }
    matches!(loan_split(&n), Some((pre, _, _)) if !pre.is_empty())
}

/// 앞쪽 약자만 글자를 바꾼 표기 하나 (YU네트웍스 → 와이유네트웍스, 와이유네트웍스 → yu네트웍스)
pub fn script_swap(w: &str) -> Option<String> {
    let n = norm(w);
    let lead: String = n.chars().take_while(|c| is_latin(*c)).collect();
    if (1..=4).contains(&lead.len()) && n[lead.len()..].chars().next().is_some_and(is_hangul) {
        return latin_to_hangul(&lead).into_iter().next().map(|h| format!("{h}{}", &n[lead.len()..]));
    }
    let (acr, rest, _) = hangul_to_latin(&n)?;
    if rest.chars().next().is_some_and(is_hangul) && is_name_like(&n) {
        return Some(format!("{acr}{rest}"));
    }
    None
}

/// 다른 표기들 (자기 자신 빼고, 소문자·띄어쓰기 없음)
pub fn variants(w: &str) -> Vec<String> {
    let n = norm(w);
    if n.chars().count() < 2 || !is_name_like(&n) {
        return Vec::new();
    }
    // 1) 앞쪽 약자 읽기들
    let lead_latin: String = n.chars().take_while(|c| is_latin(*c)).collect();
    let mut heads: Vec<String> = Vec::new();
    let tail: String;
    if (1..=4).contains(&lead_latin.len()) && n[lead_latin.len()..].chars().next().is_some_and(is_hangul) {
        heads.push(lead_latin.clone());
        heads.extend(latin_to_hangul(&lead_latin));
        tail = n[lead_latin.len()..].to_string();
    } else if let Some((acr, rest, _)) = hangul_to_latin(&n).filter(|(_, rest, _)| !rest.is_empty() && rest.chars().next().is_some_and(is_hangul)) {
        let used = &n[..n.len() - rest.len()];
        heads.push(used.to_string());
        heads.push(acr.clone());
        for h in latin_to_hangul(&acr) {
            if !heads.contains(&h) {
                heads.push(h);
            }
        }
        tail = rest;
    } else {
        heads.push(String::new());
        tail = n.clone();
    }
    // 2) 뒤쪽 외래어 표기들
    let tails: Vec<String> = match loan_split(&tail) {
        Some((pre, group, post)) => group.iter().map(|t| format!("{pre}{t}{post}")).collect(),
        None => vec![tail.clone()],
    };
    let mut out: Vec<String> = Vec::new();
    for h in &heads {
        let h_hangul = h.chars().any(is_hangul);
        for t in &tails {
            // 한글 읽기 + 영문 외래어(와이유networks)처럼 실제로 안 쓰는 조합은 뺌
            if h_hangul && t.chars().next().is_some_and(is_latin) {
                continue;
            }
            let v = format!("{h}{t}");
            if v != n && !out.contains(&v) {
                out.push(v);
            }
        }
    }
    // 대표 표기(약자 그대로 + 원래 외래어)가 앞에 오게 — 원래 낱말과 가까운 것부터
    out.sort_by_key(|v| (v.chars().filter(|c| is_hangul(*c)).count() as i64 - n.chars().filter(|c| is_hangul(*c)).count() as i64).abs());
    out.truncate(MAX);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_variants() {
        let v = variants("YU네트웍스");
        for want in ["yu네트워크", "yu네트워크스", "yu네트웍", "와이유네트웍스", "와이유네트워크", "yunetworks"] {
            assert!(v.contains(&want.to_string()), "{want} 없음: {v:?}");
        }
        assert!(!v.iter().any(|x| x == "yu네트웍스"));
        assert!(!v.iter().any(|x| x.starts_with("와이유") && x.ends_with("networks")));
        assert!(v.len() <= MAX);
        // 한글 읽기에서 거꾸로
        let v = variants("와이유네트워크");
        assert!(v.contains(&"yu네트워크".to_string()) && v.contains(&"yu네트웍스".to_string()) && v.contains(&"와이유네트웍스".to_string()), "{v:?}");
        // 띄어 쓴 것도
        assert!(variants("YU 네트웍스").contains(&"와이유네트웍스".to_string()));
        // '이름 + 외래어'
        assert!(variants("한빛테크").contains(&"한빛텍".to_string()));
        // 흔한 낱말은 그대로
        assert!(variants("겸직").is_empty());
        assert!(variants("대표이사").is_empty());
        assert!(variants("네트워크").is_empty());
        assert!(variants("이유서").is_empty());
        assert!(is_name_like("KT스카이라이프") && !is_name_like("보고서"));
        assert!(variants("KT스카이라이프").contains(&"케이티스카이라이프".to_string()));
        assert_eq!(script_swap("YU네트웍스").as_deref(), Some("와이유네트웍스"));
        assert_eq!(script_swap("와이유네트워크").as_deref(), Some("yu네트워크"));
        assert_eq!(script_swap("한빛테크"), None);
    }
}
