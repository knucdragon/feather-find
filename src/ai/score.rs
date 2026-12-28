//! 자연어 검색 관련도 (%) — PC 안에서만 계산
//!
//! - 질문 속 개념(같은 뜻 표기 여러 개 + 중요도 1~3)이 파일 이름·본문에 얼마나 들어 있는지
//! - 개념마다: 이름에 있으면 1.0(비슷한 글자면 0.97), 본문에만 있으면 0.80 + 나온 횟수에 따라 최대 0.15 더함, 없으면 0
//! - 회사·기관 이름은 다른 표기(YU↔와이유, 네트웍스↔네트워크 …)도 같은 개념으로 봄 (spell.rs)
//! - 관련도 = 중요도로 가중한 평균 × 100 (소수 첫째 자리)
//! - 2단계(AI 판단)를 켜면 위쪽 후보는 AI 점수 65% + 이 점수 35%로 섞음

use super::plan::Concept;
use crate::content;
use std::path::Path;

/// 이만큼 위쪽 결과까지 관련도를 매김
pub const TOP_K: usize = 200;
/// 본문은 앞쪽 이만큼만 봄 (아주 큰 문서에서 느려지지 않게)
const BODY_MAX: usize = 4 << 20;

/// 찾기 좋게 바꾼 개념
pub struct Prepared {
    syn: Vec<Vec<Vec<u8>>>,
    /// 이름을 비슷한 글자로 맞춰 볼 패턴 (회사·기관 이름)
    fz: Vec<Vec<crate::fuzzy::Pattern>>,
    w: Vec<f32>,
}

impl Prepared {
    pub fn new(concepts: &[Concept]) -> Prepared {
        let mut syn = Vec::new();
        let mut fz = Vec::new();
        let mut w = Vec::new();
        for c in concepts {
            let mut words: Vec<String> = c.words.clone();
            let mut pats: Vec<crate::fuzzy::Pattern> = Vec::new();
            for x in &c.words {
                if super::spell::is_name_like(x) {
                    let n = super::spell::norm(x);
                    let vs = super::spell::variants(x);
                    // 비슷한 글자 패턴: 쓴 표기 + 약자 글자만 바꾼 표기 (YU네트웍스 → 와이유네트웍스)
                    let other = super::spell::script_swap(&n);
                    for w in std::iter::once(n).chain(other) {
                        if let Some(p) = crate::fuzzy::Pattern::new(&w) {
                            pats.push(p);
                        }
                    }
                    words.extend(vs);
                }
            }
            pats.truncate(4);
            let mut s: Vec<Vec<u8>> = Vec::new();
            for x in &words {
                let b = content::norm_term(x).into_bytes();
                if !b.is_empty() && !s.contains(&b) {
                    s.push(b);
                }
            }
            if !s.is_empty() {
                syn.push(s);
                fz.push(pats);
                w.push(c.w.clamp(1, 3) as f32);
            }
        }
        Prepared { syn, fz, w }
    }

    pub fn is_empty(&self) -> bool {
        self.syn.is_empty()
    }

    /// 이름과 (바꾼) 본문 → 관련도 0~100
    pub fn score(&self, name: &str, body: Option<&[u8]>) -> f32 {
        if self.syn.is_empty() {
            return 0.0;
        }
        let nname = content::norm_term(name).into_bytes();
        let mut jamo: Vec<u32> = Vec::new();
        let mut sum = 0.0f32;
        let mut tot = 0.0f32;
        for ((s, fz), &w) in self.syn.iter().zip(&self.fz).zip(&self.w) {
            tot += w;
            let mut fuzzy_name = || {
                if fz.is_empty() {
                    return false;
                }
                if jamo.is_empty() {
                    crate::fuzzy::jamo(name, &mut jamo);
                }
                fz.iter().any(|p| p.is_match(&jamo))
            };
            let p = if s.iter().any(|t| memchr::memmem::find(&nname, t).is_some()) {
                1.0
            } else if fuzzy_name() {
                0.97
            } else {
                let cnt: usize = match body {
                    Some(b) => s.iter().map(|t| memchr::memmem::find_iter(b, t).take(50).count()).sum(),
                    None => 0,
                };
                if cnt == 0 {
                    0.0
                } else {
                    0.80 + 0.15 * ((1.0 + cnt as f32).ln() / 11f32.ln()).min(1.0)
                }
            };
            sum += w * p;
        }
        (sum / tot * 1000.0).round() / 10.0
    }
}

/// 후보 하나 (경로, 이름, 폴더인지)
pub struct Item {
    pub path: String,
    pub name: String,
    pub dir: bool,
}

/// 색인해 둔 본문으로 관련도를 매김 (뒤 스레드에서) — 파일을 새로 열지 않음
pub fn score_all(db: &Path, concepts: &[Concept], items: &[Item]) -> Vec<(String, f32)> {
    let prep = Prepared::new(concepts);
    if prep.is_empty() {
        return Vec::new();
    }
    let conn = if db.exists() {
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()
    } else {
        None
    };
    if let Some(c) = &conn {
        let _ = c.busy_timeout(std::time::Duration::from_millis(800));
    }
    let mut buf: Vec<u8> = Vec::new();
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        let body = if it.dir {
            None
        } else {
            conn.as_ref().and_then(|c| content::body_of(c, &it.path)).map(|(t, _)| {
                let cut = if t.len() > BODY_MAX { floor(&t, BODY_MAX) } else { t.len() };
                content::normalize(&t[..cut], &mut buf);
            })
        };
        let s = prep.score(&it.name, body.map(|_| buf.as_slice()));
        out.push((it.path.clone(), s));
    }
    out
}

fn floor(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// 2단계 AI 점수와 섞은 관련도
pub fn blend(local: f32, ai: Option<f32>) -> f32 {
    match ai {
        Some(a) => ((a.clamp(0.0, 100.0) * 0.65 + local * 0.35) * 10.0).round() / 10.0,
        None => local,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(words: &[&str], w: u8) -> Concept {
        Concept { words: words.iter().map(|s| s.to_string()).collect(), w }
    }

    #[test]
    fn scoring() {
        let cs = vec![c(&["YU네트웍스", "와이유네트웍스"], 3), c(&["겸직", "겸업"], 3), c(&["대표이사"], 2), c(&["교원"], 1)];
        let p = Prepared::new(&cs);
        let norm = |t: &str| {
            let mut b = Vec::new();
            content::normalize(t, &mut b);
            b
        };
        // 이름에 다 있으면 100
        assert_eq!(p.score("YU네트웍스 대표이사 교원 겸직 허가 공문.hwp", None), 100.0);
        // 본문에만 — 띄어쓰기·대소문자가 달라도
        let b = norm("yu 네트웍스 대표이사 김OO 교수의 겸직 허가 요청. 교원 겸직 규정에 따라 …");
        let s = p.score("겸직 허가 요청.hwp", Some(&b));
        assert!(s > 85.0 && s < 100.0, "{s}");
        // 회사 이름만 스친 문서는 낮게
        let b2 = norm("협력 기관: 와이유네트웍스, 기타 업체 목록");
        let s2 = p.score("협력기관 목록.xlsx", Some(&b2));
        assert!(s2 > 20.0 && s2 < 40.0, "{s2}");
        assert!(s > s2);
        // 아무것도 없으면 0, 개념이 없으면 0
        assert_eq!(p.score("사진.jpg", None), 0.0);
        assert_eq!(Prepared::new(&[]).score("x", None), 0.0);
        // 소수 첫째 자리
        assert_eq!((s * 10.0).fract(), 0.0);
        // 다른 표기·비슷한 글자도 같은 회사로
        let one = vec![c(&["YU네트웍스"], 3), c(&["겸직"], 3)];
        let q = Prepared::new(&one);
        assert_eq!(q.score("와이유네트워크 겸직 허가.hwp", None), 100.0);
        assert_eq!(q.score("yu네트웍 겸직.pdf", None), 100.0);
        let s3 = q.score("와이유넷웍스 겸직.hwp", None);
        assert!(s3 > 98.0 && s3 < 100.0, "{s3}");
        let b3 = norm("주식회사 와이유네트워크 대표이사의 겸직 건");
        assert!(q.score("공문.hwp", Some(&b3)) > 80.0);
        // 섞기
        assert_eq!(blend(80.0, Some(90.0)), 86.5);
        assert_eq!(blend(80.0, None), 80.0);
        assert_eq!(blend(50.0, Some(150.0)), 82.5);
    }
}
