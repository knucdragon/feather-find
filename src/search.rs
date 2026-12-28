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
    /// 이 시각 전에 바뀐 것만, 0이면 제한 없음
    pub until: u32,
    /// 크기 (최소, 최대) — 둘 다 포함, 폴더는 빠짐
    pub size: Option<(u64, u64)>,
    /// 이 확장자만 (소문자, 비면 모두) — 폴더는 빠짐
    pub exts: Vec<String>,
    /// 이 확장자는 빼기
    pub not_exts: Vec<String>,
    /// 이 조각들만 (비면 모두)
    pub slots: Vec<u16>,
    /// 시스템 영역·숨은 시스템 파일도 보기
    pub show_system: bool,
}

impl Filter {
    /// 화면에서 고른 조건에 검색어 안 조건(`ext:` `size:` `date:`)을 더함 — 둘 다 맞아야 함
    pub fn merged(&self, q: &Query) -> Filter {
        let mut f = self.clone();
        if let Some((a, b)) = q.date {
            f.since = f.since.max(a);
            f.until = match (f.until, b) {
                (0, x) | (x, 0) => x,
                (x, y) => x.min(y),
            };
        }
        if let Some((lo, hi)) = q.size {
            f.size = Some(match f.size {
                Some((a, b)) => (a.max(lo), b.min(hi)),
                None => (lo, hi),
            });
        }
        if !q.exts.is_empty() {
            if f.exts.is_empty() {
                f.exts = q.exts.clone();
            } else {
                f.exts.retain(|e| q.exts.contains(e));
                if f.exts.is_empty() {
                    // 서로 엇갈림 → 아무것도 안 맞게
                    f.exts.push(crate::cond::NO_EXT.to_string());
                }
            }
        }
        for e in &q.not_exts {
            if !f.not_exts.contains(e) {
                f.not_exts.push(e.clone());
            }
        }
        if let Some(k) = q.kind {
            if f.kind == Kind::All {
                f.kind = k;
            } else if f.kind != k && !f.exts.iter().any(|e| e == crate::cond::NO_EXT) {
                // 화면 종류와 검색어 종류가 엇갈림 → 아무것도 안 맞게
                f.exts = vec![crate::cond::NO_EXT.to_string()];
            }
        }
        f
    }

    /// 이름과 상관없는 조건이 하나도 없음 (검색어가 비면 '최근에 고친 문서'를 보임)
    pub fn is_plain(&self) -> bool {
        self.kind == Kind::All && self.since == 0 && self.until == 0 && self.size.is_none() && self.exts.is_empty() && self.not_exts.is_empty()
    }

    /// 수치 조건 (날짜·크기) — 이름을 읽기 전에 먼저 봄
    #[inline]
    fn pass_num(&self, seg: &Segment, i: usize, is_dir: bool) -> bool {
        if self.since > 0 || self.until > 0 {
            // 날짜를 모르는 항목(0)은 날짜 조건에 안 맞음
            let mt = seg.mtime[i];
            if mt == 0 || mt < self.since || (self.until > 0 && mt >= self.until) {
                return false;
            }
        }
        if let Some((lo, hi)) = self.size {
            if is_dir {
                return false;
            }
            let s = seg.size[i];
            if s < lo || s > hi {
                return false;
            }
        }
        true
    }

    /// 이름으로 보는 조건 (종류·확장자)
    #[inline]
    fn pass_name(&self, name: &[u8], is_dir: bool) -> bool {
        if self.kind != Kind::All && kind_of(name, is_dir) != self.kind {
            return false;
        }
        if !self.exts.is_empty() && (is_dir || !ext_matches(name, &self.exts)) {
            return false;
        }
        if !self.not_exts.is_empty() && !is_dir && ext_matches(name, &self.not_exts) {
            return false;
        }
        true
    }

    /// 항목 하나가 조건에 맞는지 (이름 검색 밖에서 — 내용 결과 거르기)
    pub fn passes(&self, seg: &Segment, i: u32) -> bool {
        let iu = i as usize;
        if iu >= seg.len() {
            return false;
        }
        let is_dir = seg.flags[iu] & fl::DIR != 0;
        self.pass_num(seg, iu, is_dir) && self.pass_name(seg.name(i), is_dir)
    }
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

/// 폴더와 파일 차례 — 정렬 기준보다 먼저 봄
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum DirOrder {
    /// 정렬 기준대로 섞어서
    #[default]
    Mixed,
    DirsFirst,
    FilesFirst,
}

impl DirOrder {
    pub const LIST: [DirOrder; 3] = [DirOrder::Mixed, DirOrder::DirsFirst, DirOrder::FilesFirst];
    pub fn label(self) -> &'static str {
        match self {
            DirOrder::Mixed => "폴더·파일 섞어서",
            DirOrder::DirsFirst => "폴더 먼저",
            DirOrder::FilesFirst => "파일 먼저",
        }
    }
}

/// 폴더·파일 묶음 번호 (작을수록 앞)
fn dir_group<'a>(dirs: DirOrder, seg_of: &'a (dyn Fn(u16) -> Option<&'a Segment> + Sync), h: &Hit) -> u8 {
    if dirs == DirOrder::Mixed {
        return 0;
    }
    let is_dir = seg_of(h.slot).and_then(|s| s.flags.get(h.idx as usize)).map(|f| f & fl::DIR != 0).unwrap_or(false);
    match (dirs, is_dir) {
        (DirOrder::DirsFirst, false) | (DirOrder::FilesFirst, true) => 1,
        _ => 0,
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
    if !f.show_system && fl::sys_hidden(fl_) {
        return None;
    }
    let is_dir = fl_ & fl::DIR != 0;
    if !f.pass_num(seg, i as usize, is_dir) {
        return None;
    }
    let name = seg.name(i);
    if !f.pass_name(name, is_dir) {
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
    // 검색어 안 조건도 함께 (이미 합친 것을 넘겨도 같음)
    let merged = f.merged(q);
    let f = &merged;
    let mut out: Vec<Hit> = Vec::new();
    for &(slot, seg) in segs {
        if !f.slots.is_empty() && !f.slots.contains(&slot) {
            continue;
        }
        // 접은 이름 띠가 있으면 SIMD 로 띠만 훑어 후보만 확인 (이어 치기보다도 빠름)
        let pre = q.prefilter();
        let fold = match pre {
            // 전체 띠는 '시스템 파일 보이기'를 처음 켜고 찾을 때 만듦 (보통 띠가 있을 때만 — 쉬는 중이면 띠 없이)
            Some(_) if f.show_system => seg.fold.get(true).or_else(|| {
                seg.fold.get(false)?;
                let fd = std::sync::Arc::new(crate::fold::Fold::build(seg, true));
                seg.fold.set(true, fd.clone());
                Some(fd)
            }),
            Some(_) => seg.fold.get(false),
            None => None,
        };
        if let (Some((pat, cho)), Some(fold)) = (pre, fold) {
            let n = seg.len();
            let cands = fold.find(&pat, cho);
            let tail: Vec<u32> = (fold.n as usize..n).map(|i| i as u32).collect();
            let part: Vec<Hit> = cands
                .par_chunks(4096)
                .chain(tail.par_chunks(4096))
                .flat_map_iter(|ch| {
                    let mut sc = Scratch::new();
                    let mut local = Vec::new();
                    for &i in ch {
                        if (i as usize) < n {
                            if let Some(s) = check(seg, i, q, f, now, &mut sc) {
                                local.push(Hit { slot, idx: i, score: s, m: M_NAME, extra: 0 });
                            }
                        }
                    }
                    local
                })
                .collect();
            out.extend(part);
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

/// 이름을 비슷한 글자로 찾기 (자모 편집 거리) — 자연어 검색에서 회사·기관 이름 표기가 조금 달라도
pub fn search_fuzzy_names(segs: &[(u16, &Segment)], pats: &[crate::fuzzy::Pattern], cq: &Query, f: &Filter, now: u32) -> Vec<Hit> {
    if pats.is_empty() {
        return Vec::new();
    }
    let merged = f.merged(cq);
    let f = &merged;
    let mut out: Vec<Hit> = Vec::new();
    for &(slot, seg) in segs {
        if !f.slots.is_empty() && !f.slots.contains(&slot) {
            continue;
        }
        let n = seg.len();
        let part: Vec<Hit> = (0..n.div_ceil(CHUNK))
            .into_par_iter()
            .flat_map_iter(|c| {
                let start = c * CHUNK;
                let end = (start + CHUNK).min(n);
                let mut buf: Vec<u32> = Vec::with_capacity(128);
                let mut local = Vec::new();
                for i in start..end {
                    let i = i as u32;
                    let fl_ = seg.flags[i as usize];
                    if fl_ & fl::DEAD != 0 || i == 0 || (!f.show_system && fl::sys_hidden(fl_)) {
                        continue;
                    }
                    let is_dir = fl_ & fl::DIR != 0;
                    if !f.pass_num(seg, i as usize, is_dir) {
                        continue;
                    }
                    let name = seg.name(i);
                    if !f.pass_name(name, is_dir) {
                        continue;
                    }
                    let Ok(s) = std::str::from_utf8(name) else { continue };
                    crate::fuzzy::jamo(s, &mut buf);
                    if pats.iter().any(|p| p.is_match(&buf)) {
                        local.push(Hit { slot, idx: i, score: 60 + base_score(seg, i, name, fl_, now), m: M_NAME, extra: 0 });
                    }
                }
                local
            })
            .collect();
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
/// 줄 세우기 비교 (같으면 항목 번호로 — 늘 같은 차례가 되게)
fn hit_cmp<'a>(by: SortBy, dirs: DirOrder, seg_of: &'a (dyn Fn(u16) -> Option<&'a Segment> + Sync)) -> impl Fn(&Hit, &Hit) -> std::cmp::Ordering + Sync + 'a {
    let mt = move |h: &Hit| seg_of(h.slot).map(|s| s.mtime.get(h.idx as usize).copied().unwrap_or(0)).unwrap_or(0);
    let sz = move |h: &Hit| seg_of(h.slot).map(|s| s.size.get(h.idx as usize).copied().unwrap_or(0)).unwrap_or(0);
    move |a: &Hit, b: &Hit| {
        let g = dir_group(dirs, seg_of, a).cmp(&dir_group(dirs, seg_of, b));
        if g != std::cmp::Ordering::Equal {
            return g;
        }
        let o = match by {
            SortBy::Relevance | SortBy::Path => b.score.cmp(&a.score).then_with(|| mt(b).cmp(&mt(a))),
            SortBy::Date => mt(b).cmp(&mt(a)),
            SortBy::Size => sz(b).cmp(&sz(a)).then_with(|| b.score.cmp(&a.score)),
            SortBy::Name => {
                let na = seg_of(a.slot).map(|s| s.name(a.idx)).unwrap_or(b"");
                let nb = seg_of(b.slot).map(|s| s.name(b.idx)).unwrap_or(b"");
                name_cmp(na, nb)
            }
        };
        o.then_with(|| a.slot.cmp(&b.slot)).then_with(|| a.idx.cmp(&b.idx))
    }
}

/// 위쪽 `k` 개만 줄 세움 (나머지는 차례 없이 뒤에) — 결과가 많을 때 첫 화면을 먼저 보여 주려고
pub fn sort_top<'a>(hits: &mut [Hit], by: SortBy, dirs: DirOrder, seg_of: &'a (dyn Fn(u16) -> Option<&'a Segment> + Sync), k: usize) {
    let cmp = hit_cmp(by, dirs, seg_of);
    if hits.len() > k {
        hits.select_nth_unstable_by(k, &cmp);
        hits[..k].sort_unstable_by(&cmp);
    } else {
        hits.sort_unstable_by(&cmp);
    }
}

pub fn sort_hits<'a>(hits: &mut Vec<Hit>, by: SortBy, dirs: DirOrder, seg_of: &'a (dyn Fn(u16) -> Option<&'a Segment> + Sync)) {
    match by {
        SortBy::Relevance | SortBy::Date | SortBy::Size | SortBy::Name => {
            let cmp = hit_cmp(by, dirs, seg_of);
            hits.par_sort_unstable_by(&cmp)
        }
        SortBy::Path => {
            // 경로는 계산이 비싸므로 30만 개까지만
            if hits.len() > 300_000 {
                return sort_hits(hits, SortBy::Name, dirs, seg_of);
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
            keyed.par_sort_unstable_by(|a, b| dir_group(dirs, seg_of, &a.1).cmp(&dir_group(dirs, seg_of, &b.1)).then_with(|| a.0.cmp(&b.0)));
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
        sort_hits(&mut hits, SortBy::Relevance, DirOrder::Mixed, &|_| Some(&s));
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

    #[test]
    fn conditions() {
        use crate::cond::{KB, MB};
        let mut s = Segment::new(if cfg!(windows) { "C:\\" } else { "/" });
        let users = s.add(0, &e("Users", true, 1_500_000));
        let mut add = |name: &str, size: u64, mtime: u32| s.add(users, &RawEntry { name: name.into(), flags: 0, size, mtime });
        let small = add("보고서 초안.hwp", 10 * KB, 1_000_000);
        let big = add("보고서 원본.pdf", 50 * MB, 1_200_000);
        let tmp = add("보고서.tmp", 5 * KB, 1_300_000);
        let pic = add("현장 사진.jpg", 3 * MB, 1_400_000);
        let empty = add("빈 보고서.txt", 0, 1_100_000);
        let segs = [(0u16, &s)];
        let ids = |q: &str, f: &Filter| -> Vec<u32> {
            let mut v: Vec<u32> = search_names(&segs, &Query::parse(q, false), f, 2_000_000, None).iter().map(|h| h.idx).collect();
            v.sort();
            v
        };
        let none = Filter::default();
        assert_eq!(ids("보고서", &none), vec![small, big, tmp, empty]);
        // 크기 (폴더는 빠짐)
        assert_eq!(ids("보고서 size:>1mb", &none), vec![big]);
        assert_eq!(ids("size:<1mb", &none), vec![small, tmp, empty]);
        assert_eq!(ids("size:0", &none), vec![empty]);
        let f = Filter { size: Some((MB, 10 * MB)), ..Default::default() };
        assert_eq!(ids("", &f), vec![pic]);
        // 날짜 [since, until)
        let f = Filter { since: 1_100_000, until: 1_300_000, ..Default::default() };
        assert_eq!(ids("", &f), vec![big, empty]);
        // 확장자 넣기·빼기, 화면 조건과 검색어 조건이 둘 다 맞아야 함
        assert_eq!(ids("보고서 -ext:tmp", &none), vec![small, big, empty]);
        let f = Filter { exts: vec!["hwp".into(), "pdf".into()], ..Default::default() };
        assert_eq!(ids("보고서", &f), vec![small, big]);
        assert_eq!(ids("보고서 ext:pdf", &f), vec![big]);
        assert_eq!(ids("보고서 ext:jpg", &f), Vec::<u32>::new());
        let f = Filter { not_exts: vec!["tmp".into()], kind: Kind::Doc, ..Default::default() };
        assert_eq!(ids("보고서", &f), vec![small, big, empty]);
        // 합친 조건은 다시 합쳐도 같음
        let q = Query::parse("보고서 ext:pdf size:>1kb date:2026", false);
        let m1 = f.merged(&q);
        assert_eq!(m1.merged(&q), m1);
        assert!(!m1.is_plain() && Filter::default().is_plain());
        // passes = 이름 검색 안 거르기와 같음
        for i in 1..s.len() as u32 {
            let f = Filter { size: Some((0, MB)), not_exts: vec!["tmp".into()], ..Default::default() };
            let named = search_names(&segs, &Query::parse("", false), &f, 2_000_000, None).iter().any(|h| h.idx == i);
            assert_eq!(f.passes(&s, i), named, "{i}");
        }
    }

    /// 100만 개 속도 확인: cargo test --release bench_million -- --nocapture --ignored
    /// 위쪽만 줄 세우기 = 다 줄 세운 것의 앞부분, 보이는 항목 띠 = 띠 없이 찾은 결과
    #[test]
    fn top_sort_and_band_match_full() {
        let mut s = Segment::new(if cfg!(windows) { "C:\\" } else { "/" });
        let words = ["보고서", "seed", "lab", "계획", "최종", "data", "사진"];
        let mut x = 99u64;
        let mut rnd = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let mut dirs = vec![0u32];
        for k in 0..20_000u32 {
            let p = dirs[rnd(dirs.len() as u64) as usize];
            let is_dir = k % 9 == 0;
            let name = format!("{} {}_{}{}", words[rnd(7) as usize], words[rnd(7) as usize], k % 97, if is_dir { "" } else { ".hwp" });
            let i = s.add(p, &RawEntry { name, flags: if is_dir { fl::DIR } else { 0 }, size: rnd(1000), mtime: rnd(100) as u32 });
            if is_dir {
                dirs.push(i);
            }
            if rnd(4) == 0 {
                s.flags[i as usize] |= fl::SYSAREA;
            }
        }
        // 몇 개는 지움
        for i in (5..20_000).step_by(37) {
            s.remove(i);
        }
        // 여러 꼴의 검색어: 띠로 찾은 것 = 띠 없이 찾은 것
        let qs = [("seed lab", true), ("SEED_LAB", true), ("ㅂㄱㅅ", true), ("보ㄱ", true), ("*.hwp", true), ("data_9*", true), ("보고 최종", false), ("lab -seed", false), ("계획 ext:hwp", true), ("사진 data", true)];
        let f = Filter::default();
        let before: Vec<Vec<u32>> = qs
            .iter()
            .map(|(t, ph)| {
                let segs = [(0u16, &s)];
                let mut v: Vec<u32> = search_names(&segs, &Query::parse(t, *ph), &f, 1000, None).iter().map(|h| h.idx).collect();
                v.sort_unstable();
                v
            })
            .collect();
        s.fold.set(false, std::sync::Arc::new(crate::fold::Fold::build(&s, false)));
        for (k, (t, ph)) in qs.iter().enumerate() {
            let segs = [(0u16, &s)];
            let mut v: Vec<u32> = search_names(&segs, &Query::parse(t, *ph), &f, 1000, None).iter().map(|h| h.idx).collect();
            v.sort_unstable();
            assert_eq!(v, before[k], "{t}");
            assert!(*t == "lab -seed" || !v.is_empty() || t.starts_with("data_9"), "{t}: 결과가 있어야 시험이 됨");
        }
        s.fold.clear();
        let segs = [(0u16, &s)];
        let q = Query::parse("보고서", true);
        let plain = search_names(&segs, &q, &f, 1000, None);
        s.fold.set(false, std::sync::Arc::new(crate::fold::Fold::build(&s, false)));
        // 띠를 만든 뒤 붙은 항목도 찾아야 함
        let late = s.add(0, &RawEntry { name: "늦게 온 보고서.hwp".into(), flags: 0, size: 1, mtime: 1 });
        let segs = [(0u16, &s)];
        let banded = search_names(&segs, &q, &f, 1000, None);
        let ids = |v: &[Hit]| {
            let mut a: Vec<u32> = v.iter().map(|h| h.idx).collect();
            a.sort_unstable();
            a
        };
        let mut want = ids(&plain);
        want.push(late);
        want.sort_unstable();
        assert_eq!(ids(&banded), want);
        // 시스템 파일까지 — 전체 띠
        let fa = Filter { show_system: true, ..Default::default() };
        let all_banded = search_names(&segs, &q, &fa, 1000, None);
        s.fold.clear();
        let segs = [(0u16, &s)];
        assert_eq!(ids(&all_banded), ids(&search_names(&segs, &q, &fa, 1000, None)));
        for by in [SortBy::Relevance, SortBy::Date, SortBy::Size, SortBy::Name] {
            for order in DirOrder::LIST {
                let mut full = banded.clone();
                sort_hits(&mut full, by, order, &|_| Some(&s));
                let mut top = banded.clone();
                sort_top(&mut top, by, order, &|_| Some(&s), 100);
                let a: Vec<(u32, i32)> = full[..100].iter().map(|h| (h.idx, h.score)).collect();
                let b: Vec<(u32, i32)> = top[..100].iter().map(|h| (h.idx, h.score)).collect();
                assert_eq!(a, b, "{by:?} {order:?}");
            }
        }
    }

    #[test]
    fn folders_first_or_last() {
        let mut s = Segment::new(if cfg!(windows) { "C:\\" } else { "/" });
        let root = s.add(0, &e("자료", true, 100));
        // 폴더가 더 최근에 바뀜 (안의 파일이 바뀌면 폴더 시각도 바뀜)
        let d_new = s.add(root, &e("보고서 묶음", true, 900));
        let f_mid = s.add(root, &RawEntry { name: "보고서 최종.hwp".into(), flags: 0, size: 5000, mtime: 800 });
        let d_old = s.add(root, &e("보고서 옛날", true, 300));
        let f_old = s.add(root, &RawEntry { name: "보고서 초안.hwp".into(), flags: 0, size: 9000, mtime: 200 });
        let segs = [(0u16, &s)];
        let hits = search_names(&segs, &Query::parse("보고서", false), &Filter::default(), 1000, None);
        let order = |by: SortBy, dirs: DirOrder| -> Vec<u32> {
            let mut h = hits.clone();
            sort_hits(&mut h, by, dirs, &|_| Some(&s));
            h.iter().map(|x| x.idx).collect()
        };
        assert_eq!(order(SortBy::Date, DirOrder::Mixed), vec![d_new, f_mid, d_old, f_old]);
        assert_eq!(order(SortBy::Date, DirOrder::DirsFirst), vec![d_new, d_old, f_mid, f_old]);
        assert_eq!(order(SortBy::Date, DirOrder::FilesFirst), vec![f_mid, f_old, d_new, d_old]);
        assert_eq!(order(SortBy::Size, DirOrder::FilesFirst)[..2], [f_old, f_mid]);
        let p = order(SortBy::Path, DirOrder::FilesFirst);
        assert!(p[..2].contains(&f_mid) && p[..2].contains(&f_old));
        let p = order(SortBy::Path, DirOrder::DirsFirst);
        assert!(p[..2].contains(&d_new) && p[..2].contains(&d_old));
    }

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
        // 실제 PC 처럼 60% 는 시스템 영역 (윈도·프로그램·AppData)
        for i in 1..s.len() {
            if i % 5 < 3 {
                s.flags[i] |= fl::SYSAREA;
            }
        }
        let qs_list = ["seed lab", "ㅅㅇㄱㅎ", "*.pdf", "2026 보고서 -최종", "e", "기술이전 ext:hwp", "보고서", "invoice 99", "size:>900kb", "ext:pdf;hwp -ext:tmp"];
        let mut before = Vec::new();
        {
            let segs = [(0u16, &s)];
            for qs in qs_list {
                let q = Query::parse(qs, true);
                let t = std::time::Instant::now();
                let mut h = search_names(&segs, &q, &Filter::default(), 2_000_000, None);
                let t1 = t.elapsed();
                sort_hits(&mut h, SortBy::Relevance, DirOrder::Mixed, &|_| Some(&s));
                println!("[띠 없이] {qs:>20}: {:>7}개, 찾기 {:?}, 정렬 포함 {:?}", h.len(), t1, t.elapsed());
                let mut ids: Vec<u32> = h.iter().map(|x| x.idx).collect();
                ids.sort_unstable();
                before.push(ids);
            }
        }
        let t = std::time::Instant::now();
        let f = crate::fold::Fold::build(&s, false);
        println!("띠 만들기 {:?}, {} MB (보이는 항목만)", t.elapsed(), f.bytes() / 1_000_000);
        s.fold.set(false, std::sync::Arc::new(f));
        let segs = [(0u16, &s)];
        for (k, qs) in qs_list.iter().enumerate() {
            let q = Query::parse(qs, true);
            for round in 0..2 {
                let t = std::time::Instant::now();
                let mut h = search_names(&segs, &q, &Filter::default(), 2_000_000, None);
                let t1 = t.elapsed();
                sort_hits(&mut h, SortBy::Relevance, DirOrder::Mixed, &|_| Some(&s));
                if round == 1 {
                    println!("[띠 SIMD] {qs:>20}: {:>7}개, 찾기 {:?}, 정렬 포함 {:?}", h.len(), t1, t.elapsed());
                }
                let mut ids: Vec<u32> = h.iter().map(|x| x.idx).collect();
                ids.sort_unstable();
                assert_eq!(ids, before[k], "{qs}: 띠로 찾은 결과가 같아야 함");
            }
        }
        // 시스템 파일까지 (전체 띠를 그때 만듦) — 결과는 띠 없이 찾은 것과 같아야 함
        let f_all = Filter { show_system: true, ..Default::default() };
        for qs in ["seed lab", "ㅅㅇㄱㅎ"] {
            let q = Query::parse(qs, true);
            let t = std::time::Instant::now();
            let h = search_names(&segs, &q, &f_all, 2_000_000, None);
            let t1 = t.elapsed();
            let t = std::time::Instant::now();
            let h2 = search_names(&segs, &q, &f_all, 2_000_000, None);
            println!("[시스템까지] {qs:>12}: {:>7}개, 처음(전체 띠 만들기 포함) {t1:?}, 다음 {:?}", h.len(), t.elapsed());
            assert_eq!(h.len(), h2.len());
        }
        println!("띠 전체 {} MB, names {} MB", s.fold.bytes() / 1_000_000, s.names.len() / 1_000_000);
    }
}
