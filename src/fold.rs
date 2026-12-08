//! 접은 이름 띠 — 이름 검색을 CPU 의 SIMD 로 한 번에 훑기 위한 준비물
//!
//! 이름마다 소문자로 바꾸고 띄어쓰기·`_`·`-`·`.` 를 뺀 글(구절 검색이 쓰는 꼴)을 한 줄로 이어 둠.
//! 검색할 때는 파일마다 글을 바꾸는 대신 이 띠 하나를 memchr 의 SIMD 찾기로 훑어
//! 맞은 자리의 항목만 정식으로 확인함 (100만 개 띠 약 25MB → 수 ms).
//! 초성 검색용 띠(한글 음절을 초성으로 바꾼 것)는 처음 초성 검색을 할 때 만듦.
//!
//! 띠를 만든 뒤에 새로 붙은 항목(`n` 이후)은 검색 때 하나씩 확인함. 이름은 바뀌지 않으므로
//! (이름 바꾸기는 지우고 새로 붙임) 띠가 틀릴 일은 없고, 지워진 항목은 확인 단계에서 빠짐.
//!
//! 메모리를 아끼려고 보통 띠는 기본 화면에 보이는 항목만 담음 — 윈도·프로그램·AppData 같은
//! 시스템 영역은 빼고(보통 전체의 절반 이상), '시스템 파일 보이기'를 켰을 때만 전체 띠를 따로 만듦.
//! 시스템 영역 여부가 바뀌면(옮기기·특성 바꾸기) 띠를 버리고 다시 만듦.

use crate::index::{fl, Segment};
use crate::query::{chosung, strip_lower_into};
use memchr::memmem;
use parking_lot::RwLock;
use rayon::prelude::*;
use std::sync::{Arc, OnceLock};

/// 한 덩어리 항목 수 (여러 코어로 나눌 단위)
const CH: usize = 64 * 1024;

struct Band {
    bytes: Vec<u8>,
    /// 항목 i 의 끝 자리 (구분 글자 0 이 있는 곳)
    ends: Vec<u32>,
}

impl Band {
    fn start(&self, i: usize) -> usize {
        if i == 0 {
            0
        } else {
            self.ends[i - 1] as usize + 1
        }
    }

    /// 덩어리마다 따로 만들어 이어 붙임
    fn build(n: usize, each: impl Fn(usize, &mut Vec<u8>) + Sync) -> Band {
        let parts: Vec<(Vec<u8>, Vec<u32>)> = (0..n.div_ceil(CH))
            .into_par_iter()
            .map(|c| {
                let (e0, e1) = (c * CH, ((c + 1) * CH).min(n));
                let mut b = Vec::with_capacity((e1 - e0) * 24);
                let mut ends = Vec::with_capacity(e1 - e0);
                for i in e0..e1 {
                    each(i, &mut b);
                    ends.push(b.len() as u32);
                    b.push(0);
                }
                (b, ends)
            })
            .collect();
        let total: usize = parts.iter().map(|p| p.0.len()).sum();
        let mut bytes = Vec::with_capacity(total);
        let mut ends = Vec::with_capacity(n);
        for (b, e) in parts {
            let off = bytes.len() as u32;
            ends.extend(e.into_iter().map(|x| x + off));
            bytes.extend_from_slice(&b);
        }
        Band { bytes, ends }
    }

    /// 무늬가 든 항목 번호들 (오름차순, 겹침 없음)
    fn find(&self, pat: &[u8]) -> Vec<u32> {
        let n = self.ends.len();
        if pat.is_empty() || n == 0 {
            return Vec::new();
        }
        let finder = memmem::Finder::new(pat);
        (0..n.div_ceil(CH))
            .into_par_iter()
            .flat_map_iter(|c| {
                let (e0, e1) = (c * CH, ((c + 1) * CH).min(n));
                let s = self.start(e0);
                let e = self.ends[e1 - 1] as usize;
                let mut out = Vec::new();
                let mut cur = e0;
                let mut last = usize::MAX;
                for p in finder.find_iter(&self.bytes[s..e]) {
                    let abs = s + p;
                    // 맞은 자리를 품은 항목 (구분 글자 0 은 검색어에 없으므로 항목 경계를 넘지 않음)
                    while (self.ends[cur] as usize) <= abs {
                        cur += 1;
                    }
                    if cur != last {
                        out.push(cur as u32);
                        last = cur;
                    }
                }
                out
            })
            .collect()
    }
}

pub struct Fold {
    /// 띠를 만들 때의 항목 수 — 그 뒤 항목은 하나씩 확인
    pub n: u32,
    /// 띠 자리 → 항목 번호 (전체 띠면 None — 자리가 곧 번호)
    ids: Option<Vec<u32>>,
    plain: Band,
    cho: OnceLock<Band>,
}

impl Fold {
    /// `all`: 시스템 영역까지 모두 (아니면 기본 화면에 보이는 것만)
    pub fn build(seg: &Segment, all: bool) -> Fold {
        let n = seg.len();
        let ids: Option<Vec<u32>> = if all {
            None
        } else {
            Some(
                (0..n as u32)
                    .into_par_iter()
                    .filter(|&i| {
                        let f = seg.flags[i as usize];
                        f & fl::DEAD == 0 && !fl::sys_hidden(f)
                    })
                    .collect(),
            )
        };
        let m = ids.as_ref().map(|v| v.len()).unwrap_or(n);
        let plain = match &ids {
            Some(v) => Band::build(m, |k, out| strip_lower_into(seg.name(v[k]), out)),
            None => Band::build(m, |k, out| strip_lower_into(seg.name(k as u32), out)),
        };
        Fold { n: n as u32, ids, plain, cho: OnceLock::new() }
    }

    /// 후보 항목 번호 (`cho`: 초성 띠에서)
    pub fn find(&self, pat: &[u8], cho: bool) -> Vec<u32> {
        let pos = if cho {
            let band = self.cho.get_or_init(|| {
                Band::build(self.plain.ends.len(), |k, out| {
                    let s = self.plain.start(k);
                    let e = self.plain.ends[k] as usize;
                    cho_into(&self.plain.bytes[s..e], out);
                })
            });
            band.find(pat)
        } else {
            self.plain.find(pat)
        };
        match &self.ids {
            Some(ids) => pos.into_iter().map(|k| ids[k as usize]).collect(),
            None => pos,
        }
    }

    /// 쓰는 메모리 (바이트)
    pub fn bytes(&self) -> usize {
        let b = |x: &Band| x.bytes.capacity() + x.ends.capacity() * 4;
        b(&self.plain) + self.cho.get().map(b).unwrap_or(0) + self.ids.as_ref().map(|v| v.capacity() * 4).unwrap_or(0)
    }
}

/// 한글 음절을 초성으로 (나머지는 그대로)
pub fn cho_into(src: &[u8], out: &mut Vec<u8>) {
    match std::str::from_utf8(src) {
        Ok(s) => {
            let mut buf = [0u8; 4];
            for c in s.chars() {
                let c = chosung(c).unwrap_or(c);
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
        Err(_) => out.extend_from_slice(src),
    }
}

/// 조각에 붙여 두는 띠 자리 (색인 파일에는 넣지 않음 — 불러온 뒤 뒤에서 만듦)
/// .0: 보이는 항목 띠, .1: 전체 띠 ('시스템 파일 보이기'를 켰을 때만)
#[derive(Default)]
pub struct FoldCell(RwLock<(Option<Arc<Fold>>, Option<Arc<Fold>>)>);

impl FoldCell {
    pub fn get(&self, all: bool) -> Option<Arc<Fold>> {
        let g = self.0.read();
        if all {
            g.1.clone()
        } else {
            g.0.clone()
        }
    }
    pub fn set(&self, all: bool, f: Arc<Fold>) {
        let mut g = self.0.write();
        if all {
            g.1 = Some(f);
        } else {
            g.0 = Some(f);
        }
    }
    /// 둘 다 버림 (다시 만들 때까지는 띠 없이 찾음)
    pub fn clear(&self) {
        *self.0.write() = (None, None);
    }
    pub fn bytes(&self) -> usize {
        let g = self.0.read();
        g.0.as_ref().map(|f| f.bytes()).unwrap_or(0) + g.1.as_ref().map(|f| f.bytes()).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::RawEntry;

    #[test]
    fn band_find() {
        let mut s = Segment::new(if cfg!(windows) { "C:\\" } else { "/" });
        let mk = |n: &str| RawEntry { name: n.into(), flags: 0, size: 1, mtime: 1 };
        let a = s.add(0, &mk("SEED_LAB 운영계획.hwp"));
        let b = s.add(0, &mk("seedlab.pdf"));
        let c = s.add(0, &mk("사업 계획서.docx"));
        let _d = s.add(0, &RawEntry { name: "폴더".into(), flags: fl::DIR, size: 0, mtime: 0 });
        let e = s.add(0, &mk("seedlab 숨김.sys"));
        s.flags[e as usize] |= fl::SYSAREA;
        let f = Fold::build(&s, false);
        // 시스템 영역은 보통 띠에 없음, 전체 띠에는 있음
        assert_eq!(Fold::build(&s, true).find(b"seedlab", false), vec![a, b, e]);
        assert_eq!(f.find(b"seedlab", false), vec![a, b]);
        assert_eq!(f.find("계획".as_bytes(), false), vec![a, c]);
        // 초성 띠: '사업계획서' → 'ㅅㅇㄱㅎㅅ'
        assert_eq!(f.find("ㅅㅇㄱㅎ".as_bytes(), true), vec![c]);
        // 항목 경계를 넘는 맞음은 없음
        assert!(f.find(b"hwpseed", false).is_empty());
        assert!(f.find(b"", false).is_empty());
    }
}
