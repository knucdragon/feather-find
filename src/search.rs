//! 이름 검색 — 모든 조각을 여러 코어로 나눠 훑고, 웹 검색처럼 관련도 순으로 줄 세움

use crate::index::{fl, Segment};
use crate::query::{ext_matches, is_junk, kind_of, lower_into, Kind, Query, Sc, TermKind};
use rayon::prelude::*;

pub const M_NAME: u8 = 1;
pub const M_CONTENT: u8 = 2;

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    /// 조각 번호(엔진의 뿌리 목록 순서)
    pub slot: u16,
    pub idx: u32,
    pub score: i32,
    /// 무엇이 맞았나 (M_NAME | M_CONTENT)
    pub m: u8,
    /// 내용 검색 결과 번호(+1), 0이면 없음
    pub extra: u32,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Filter {
    pub kind: Kind,
    /// 이 시각(유닉스 초) 이후에 바뀐 것만, 0이면 제한 없음
    pub since: u32,
    /// 이 조각들만 (비면 모두)
    pub slots: Vec<u16>,
    /// 시스템 영역·숨은 시스템 파일도 보기
    pub show_system: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum SortBy {
    #[default]
    Relevance,
    Name,
    Date,
    Size,
    Path,
}

impl SortBy {
    pub const LIST: [SortBy; 5] = [SortBy::Relevance, SortBy::Date, SortBy::Name, SortBy::Size, SortBy::Path];
    pub fn label(self) -> &'static str {
        match self {
            SortBy::Relevance => "관련도순",
            SortBy::Name => "이름순",
            SortBy::Date => "최근 수정순",
            SortBy::Size => "큰 파일순",
            SortBy::Path => "위치순",
        }
    }
}

const CHUNK: usize = 16 * 1024;

/// 낱말과 상관없는 기본 점수 (종류·위치·최근)
#[inline]
pub fn base_score(seg: &Segment, i: u32, name: &[u8], f: u16, now: u32) -> i32 {
    let mut s = 0i32;
    let is_dir = f & fl::DIR != 0;
    match kind_of(name, is_dir) {
        Kind::Doc => s += 100,
        Kind::Folder => s += 60,
        Kind::App => s += 40,
        Kind::Image | Kind::Video | Kind::Audio => s += 20,
        Kind::Archive => s += 10,
        Kind::All => {
            if is_junk(name) {
                s -= 150;
            }
        }
    }
    if f & fl::USERDOC != 0 {
        s += 120;
    }
    if f & fl::SYSAREA != 0 {
        s -= 300;
    }
    if f & fl::HIDDEN != 0 {
        s -= 60;
    }
    let mt = seg.mtime[i as usize];
    if mt > 0 && now > mt {
        let age = now - mt;
        s += if age < 86_400 {
            150
        } else if age < 7 * 86_400 {
            100
        } else if age < 30 * 86_400 {
            60
        } else if age < 365 * 86_400 {
            20
        } else {
            0
        };
    }
    s -= (name.len() as i32 / 4).min(60);
    s
}

struct Scratch {
    sc: Sc,
    path: Vec<u8>,
    plower: Vec<u8>,
    stack: Vec<u32>,
}

impl Scratch {
    fn new() -> Scratch {
        Scratch { sc: Sc::default(), path: Vec::with_capacity(512), plower: Vec::with_capacity(512), stack: Vec::with_capacity(32) }
    }
}

/// 항목 하나 확인 → 맞으면 점수
#[inline]
fn check(seg: &Segment, i: u32, q: &Query, f: &Filter, now: u32, sc: &mut Scratch) -> Option<i32> {
    let fl_ = seg.flags[i as usize];
    if fl_ & fl::DEAD != 0 || i == 0 {
        return None;
    }
    if !f.show_system && (fl_ & fl::SYSAREA != 0 || (fl_ & fl::HIDDEN != 0 && fl_ & fl::SYSTEM != 0)) {
        return None;
    }
    if f.since > 0 && seg.mtime[i as usize] < f.since {
        return None;
    }
    let name = seg.name(i);
    let is_dir = fl_ & fl::DIR != 0;
    if f.kind != Kind::All && kind_of(name, is_dir) != f.kind {
        return None;
    }
    if !q.exts.is_empty() && (is_dir || !ext_matches(name, &q.exts)) {
        return None;
    }
    let mut score = 0i32;
    for t in &q.terms {
        let hit = if t.kind == TermKind::Path {
            seg.path_into(i, &mut sc.path, &mut sc.stack);
            lower_into(&sc.path, &mut sc.plower);
            t.find_in_lower(&sc.plower).map(|p| (p, 120))
        } else {
            t.match_score(name, &mut sc.sc)
        };
        if t.neg {
            if hit.is_some() {
                return None;
            }
            continue;
        }
        score += hit?.1;
    }
    Some(score + base_score(seg, i, name, fl_, now))
}

/// 이름 검색. `within`이 있으면 그 결과 안에서만 다시 찾음 (이어 치기)
pub fn search_names(segs: &[(u16, &Segment)], q: &Query, f: &Filter, now: u32, within: Option<&[Hit]>) -> Vec<Hit> {
    let mut out: Vec<Hit> = Vec::new();
    for &(slot, seg) in segs {
        if !f.slots.is_empty() && !f.slots.contains(&slot) {
            continue;
        }
        let part: Vec<Hit> = if let Some(prev) = within {
            prev.par_iter()
                .filter(|h| h.slot == slot && (h.idx as usize) < seg.len())
                .map_init(Scratch::new, |sc, h| {
                    check(seg, h.idx, q, f, now, sc).map(|s| Hit { slot, idx: h.idx, score: s, m: M_NAME, extra: 0 })
                })
                .flatten()
                .collect()
        } else {
            let n = seg.len();
            let chunks = n.div_ceil(CHUNK);
            (0..chunks)
                .into_par_iter()
                .flat_map_iter(|c| {
                    let start = c * CHUNK;
                    let end = (start + CHUNK).min(n);
                    let mut sc = Scratch::new();
                    let mut local = Vec::new();
                    for i in start..end {
                        if let Some(s) = check(seg, i as u32, q, f, now, &mut sc) {
                            local.push(Hit { slot, idx: i as u32, score: s, m: M_NAME, extra: 0 });
                        }
                    }
                    local
                })
                .collect()
        };
        out.extend(part);
    }
    out
}

/// 검색어가 비었을 때 첫 화면 — 최근에 고친 문서
pub fn recent_docs(segs: &[(u16, &Segment)], f: &Filter, now: u32, limit: usize) -> Vec<Hit> {
    let since = if f.since > 0 { f.since } else { now.saturating_sub(30 * 86_400) };
    let kind = if f.kind == Kind::All { Kind::Doc } else { f.kind };
    let mut out: Vec<Hit> = Vec::new();
    for &(slot, seg) in segs {
        if !f.slots.is_empty() && !f.slots.contains(&slot) {
            continue;
        }
        let n = seg.len();
        let chunks = n.div_ceil(CHUNK);
        let part: Vec<Hit> = (0..chunks)
            .into_par_iter()
            .flat_map_iter(|c| {
                let start = c * CHUNK;
                let end = (start + CHUNK).min(n);
                let mut local = Vec::new();
                for i in start..end {
                    let fl_ = seg.flags[i];
                    if i == 0 || fl_ & (fl::DEAD | fl::SYSAREA | fl::HIDDEN) != 0 {
                        continue;
                    }
                    let mt = seg.mtime[i];
                    if mt < since || mt > now + 86_400 {
                        continue;
                    }
                    let name = seg.name(i as u32);
                    if kind_of(name, fl_ & fl::DIR != 0) != kind || name.starts_with(b"~$") {
                        continue;
                    }
                    local.push(Hit { slot, idx: i as u32, score: mt as i32, m: 0, extra: 0 });
                }
                local
            })
            .collect();
        out.extend(part);
    }
    out.par_sort_unstable_by(|a, b| b.score.cmp(&a.score));
    out.truncate(limit);
    out
}

fn name_cmp(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    let la = a.iter().map(|c| c.to_ascii_lowercase());
    let lb = b.iter().map(|c| c.to_ascii_lowercase());
    la.cmp(lb)
}

/// 줄 세우기
pub fn sort_hits<'a>(hits: &mut Vec<Hit>, by: SortBy, seg_of: &(dyn Fn(u16) -> Option<&'a Segment> + Sync)) {
    let mt = |h: &Hit| seg_of(h.slot).map(|s| s.mtime.get(h.idx as usize).copied().unwrap_or(0)).unwrap_or(0);
    let sz = |h: &Hit| seg_of(h.slot).map(|s| s.size.get(h.idx as usize).copied().unwrap_or(0)).unwrap_or(0);
    match by {
        SortBy::Relevance => hits.par_sort_unstable_by(|a, b| b.score.cmp(&a.score).then_with(|| mt(b).cmp(&mt(a)))),
        SortBy::Date => hits.par_sort_unstable_by(|a, b| mt(b).cmp(&mt(a))),
        SortBy::Size => hits.par_sort_unstable_by(|a, b| sz(b).cmp(&sz(a)).then_with(|| b.score.cmp(&a.score))),
        SortBy::Name => hits.par_sort_unstable_by(|a, b| {
            let na = seg_of(a.slot).map(|s| s.name(a.idx)).unwrap_or(b"");
            let nb = seg_of(b.slot).map(|s| s.name(b.idx)).unwrap_or(b"");
            name_cmp(na, nb)
        }),
        SortBy::Path => {
            // 경로는 계산이 비싸므로 30만 개까지만
            if hits.len() > 300_000 {
                return sort_hits(hits, SortBy::Name, seg_of);
            }
            let mut keyed: Vec<(Vec<u8>, Hit)> = hits
                .par_iter()
                .map_init(
                    || (Vec::new(), Vec::new()),
                    |(p, st), h| {
                        if let Some(s) = seg_of(h.slot) {
                            s.path_into(h.idx, p, st);
                        } else {
                            p.clear();
                        }
                        (p.iter().map(|c| c.to_ascii_lowercase()).collect(), *h)
                    },
                )
                .collect();
            keyed.par_sort_unstable_by(|a, b| a.0.cmp(&b.0));
            *hits = keyed.into_iter().map(|x| x.1).collect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{RawEntry, Segment};

    fn e(name: &str, dir: bool, mtime: u32) -> RawEntry {
        RawEntry { name: name.into(), flags: if dir { fl::DIR } else { 0 }, size: 1000, mtime }
    }

    #[test]
    fn ranking_prefers_exact_and_docs() {
        let mut s = Segment::new(if cfg!(windows) { "C:\\" } else { "/" });
        let users = s.add(0, &e("Users", true, 0));
        let me = s.add(users, &e("me", true, 0));
        let docs = s.add(me, &e("Documents", true, 0));
        let a = s.add(docs, &e("seed lab.hwp", false, 1_000_000));
        let b = s.add(docs, &e("myseedlabel.dll", false, 1_000_000));
        let w = s.add(0, &e("Windows", true, 0));
        let c = s.add(w, &e("seed lab.hwp", false, 1_000_000));
        let q = Query::parse("seed lab", false);
        let segs = [(0u16, &s)];
        let hits = search_names(&segs, &q, &Filter::default(), 2_000_000, None);
        // 시스템 영역은 기본으로 숨김
        assert!(hits.iter().all(|h| h.idx != c));
        let mut hits = hits;
        sort_hits(&mut hits, SortBy::Relevance, &|_| Some(&s));
        assert_eq!(hits[0].idx, a);
        let _ = b;
        let f = Filter { show_system: true, ..Default::default() };
        let all = search_names(&segs, &q, &f, 2_000_000, None);
        assert!(all.iter().any(|h| h.idx == c));
        // 이어 치기
        let q2 = Query::parse("seed lab.h", false);
        let r = search_names(&segs, &q2, &f, 2_000_000, Some(&all));
        assert_eq!(r.len(), 2);
    }

    /// 100만 개 속도 확인: cargo test --release bench_million -- --nocapture --ignored
    #[test]
    #[ignore]
    fn bench_million() {
        let words = [
            "사업계획서", "보고서", "seed", "lab", "계약서", "결과", "2026", "invoice", "photo", "회의록", "견적서",
            "data", "final", "최종", "수정본", "report", "image", "발표", "자료", "기술이전",
        ];
        let exts = ["hwp", "pdf", "docx", "jpg", "png", "xlsx", "dll", "txt", "pptx", "zip"];
        let mut s = Segment::new(if cfg!(windows) { "C:\\" } else { "/" });
        let mut dirs = vec![0u32];
        let mut x: u64 = 12345;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for k in 0..1_000_000u32 {
            let p = dirs[(rnd() as usize) % dirs.len()];
            let is_dir = k % 12 == 0;
            let name = format!(
                "{} {}_{}{}",
                words[(rnd() % 20) as usize],
                words[(rnd() % 20) as usize],
                k,
                if is_dir { String::new() } else { format!(".{}", exts[(rnd() % 10) as usize]) }
            );
            let i = s.add(p, &RawEntry { name, flags: if is_dir { fl::DIR } else { 0 }, size: k as u64, mtime: k });
            if is_dir {
                dirs.push(i);
            }
        }
        let segs = [(0u16, &s)];
        for qs in ["seed lab", "ㅅㅇㄱㅎ", "*.pdf", "2026 보고서 -최종", "e", "기술이전 ext:hwp"] {
            let q = Query::parse(qs, true);
            let t = std::time::Instant::now();
            let mut h = search_names(&segs, &q, &Filter::default(), 2_000_000, None);
            let t1 = t.elapsed();
            sort_hits(&mut h, SortBy::Relevance, &|_| Some(&s));
            println!("{qs:>20}: {:>7}개, 찾기 {:?}, 정렬 포함 {:?}", h.len(), t1, t.elapsed());
        }
        println!("names {} MB", s.names.len() / 1_000_000);
    }
}
