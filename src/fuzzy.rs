//! 비슷한 글자 찾기 — 자모 단위 편집 거리 (자연어 검색에서 회사·기관 이름 표기가 조금 달라도 찾기)
//!
//! - 한글 음절은 초·중·종성으로 풀고 영문은 소문자로 (띄어쓰기·붙임표·밑줄·점은 뺌)
//! - Myers 비트 병렬 방식으로 '글 안 어딘가에 패턴이 편집 거리 k 이하로 있는지'를 글 길이에 비례해 확인
//! - 예: 와이유네트웍스 ≈ 와이유네트워크 ≈ 와이유넷웍스 (거리 2), YU네트웍스 ≈ YU네트웍 (거리 1)

const CHO: [char; 19] = ['ㄱ', 'ㄲ', 'ㄴ', 'ㄷ', 'ㄸ', 'ㄹ', 'ㅁ', 'ㅂ', 'ㅃ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅉ', 'ㅊ', 'ㅋ', 'ㅌ', 'ㅍ', 'ㅎ'];
const JUNG: [char; 21] = ['ㅏ', 'ㅐ', 'ㅑ', 'ㅒ', 'ㅓ', 'ㅔ', 'ㅕ', 'ㅖ', 'ㅗ', 'ㅘ', 'ㅙ', 'ㅚ', 'ㅛ', 'ㅜ', 'ㅝ', 'ㅞ', 'ㅟ', 'ㅠ', 'ㅡ', 'ㅢ', 'ㅣ'];
const JONG: [char; 28] = [
    '\0', 'ㄱ', 'ㄲ', 'ㄳ', 'ㄴ', 'ㄵ', 'ㄶ', 'ㄷ', 'ㄹ', 'ㄺ', 'ㄻ', 'ㄼ', 'ㄽ', 'ㄾ', 'ㄿ', 'ㅀ', 'ㅁ', 'ㅂ', 'ㅄ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅊ', 'ㅋ', 'ㅌ', 'ㅍ',
    'ㅎ',
];

/// 글 → 자모 (받침은 첫소리와 같은 글자로 — '넷'의 ㅅ 과 '스'의 ㅅ 이 같게)
pub fn jamo(s: &str, out: &mut Vec<u32>) {
    out.clear();
    for c in s.chars() {
        let u = c as u32;
        if (0xAC00..=0xD7A3).contains(&u) {
            let i = u - 0xAC00;
            out.push(CHO[(i / 588) as usize] as u32);
            out.push(JUNG[((i % 588) / 28) as usize] as u32);
            let j = (i % 28) as usize;
            if j > 0 {
                out.push(JONG[j] as u32);
            }
        } else if c.is_whitespace() || matches!(c, '-' | '_' | '.' | '·' | '‧' | '・' | '(' | ')' | '[' | ']' | '㈜') {
            continue;
        } else {
            out.push(c.to_ascii_lowercase() as u32);
        }
    }
}

/// 찾을 패턴 (자모 64개까지)
#[derive(Clone, Debug)]
pub struct Pattern {
    peq: Vec<(u32, u64)>,
    m: usize,
    pub k: u32,
}

impl Pattern {
    /// 낱말 → 패턴. 짧으면 (자모 7개 미만) 비슷한 글자 찾기를 하지 않음 — 엉뚱한 것이 많이 걸림
    pub fn new(word: &str) -> Option<Pattern> {
        let mut v = Vec::new();
        jamo(word, &mut v);
        let m = v.len();
        if !(7..=64).contains(&m) {
            return None;
        }
        let k = if m >= 14 { 2 } else { 1 };
        let mut peq: Vec<(u32, u64)> = Vec::new();
        for (i, &c) in v.iter().enumerate() {
            match peq.iter_mut().find(|(x, _)| *x == c) {
                Some(e) => e.1 |= 1u64 << i,
                None => peq.push((c, 1u64 << i)),
            }
        }
        Some(Pattern { peq, m, k })
    }

    #[inline]
    fn eq(&self, c: u32) -> u64 {
        for &(x, b) in &self.peq {
            if x == c {
                return b;
            }
        }
        0
    }

    /// 글(자모) 안 어딘가와의 가장 작은 편집 거리
    pub fn best(&self, text: &[u32]) -> u32 {
        let m = self.m;
        let high = 1u64 << (m - 1);
        let mut pv: u64 = if m == 64 { !0 } else { (1u64 << m) - 1 };
        let mut mv: u64 = 0;
        let mut score = m as u32;
        let mut best = score;
        for &c in text {
            let eq = self.eq(c);
            let xv = eq | mv;
            let xh = ((eq & pv).wrapping_add(pv) ^ pv) | eq;
            let mut ph = mv | !(xh | pv);
            let mut mh = pv & xh;
            if ph & high != 0 {
                score += 1;
            } else if mh & high != 0 {
                score -= 1;
            }
            ph <<= 1;
            mh <<= 1;
            pv = mh | !(xv | ph);
            mv = ph & xv;
            if score < best {
                best = score;
                if best == 0 {
                    break;
                }
            }
        }
        best
    }

    /// 글(자모) 안에 이 패턴이 k 이하 거리로 있나
    #[inline]
    pub fn is_match(&self, text: &[u32]) -> bool {
        text.len() + self.k as usize >= self.m && self.best(text) <= self.k
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(p: &str, t: &str) -> u32 {
        let pat = Pattern::new(p).unwrap();
        let mut v = Vec::new();
        jamo(t, &mut v);
        pat.best(&v)
    }

    #[test]
    fn distances() {
        assert_eq!(d("와이유네트웍스", "2026 와이유네트웍스 겸직.hwp"), 0);
        assert_eq!(d("와이유네트웍스", "와이유 네트웍스 대표이사"), 0);
        assert_eq!(d("와이유네트웍스", "와이유네트워크 겸직"), 2);
        assert_eq!(d("와이유네트웍스", "와이유넷웍스"), 2);
        assert!(d("와이유네트웍스", "와이파이 네트워크 설정") > 2);
        assert_eq!(d("yu네트웍스", "YU-네트웍 공문"), 2);
        assert_eq!(d("yu네트웍스", "YU네트웍 공문"), 2);
        // 패턴 길이에 따라 허용 거리
        assert!(Pattern::new("겸직").is_none());
        assert_eq!(Pattern::new("yu네트웍스").unwrap().k, 1);
        assert_eq!(Pattern::new("와이유네트웍스").unwrap().k, 2);
        let p = Pattern::new("와이유네트웍스").unwrap();
        let mut v = Vec::new();
        jamo("와이유네트워크 겸직 허가.hwp", &mut v);
        assert!(p.is_match(&v));
        jamo("협력기관 목록.xlsx", &mut v);
        assert!(!p.is_match(&v));
    }
}
