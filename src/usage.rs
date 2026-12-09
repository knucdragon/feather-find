//! 내가 실제로 쓰는 파일 — 깃털파인더로 연 파일과 윈도 '최근 항목' → 관련도 순위를 올림
//!
//! - 깃털파인더로 연 파일: 경로·연 횟수·마지막으로 연 때 (데이터 폴더 opened.json, 최근 400개)
//! - 윈도 최근 항목: `%APPDATA%\Microsoft\Windows\Recent` 의 바로 가기 이름 (= 대상 파일 이름)
//! - 검색 때는 결과의 이름만 보고(빠름) 맞는 것이 있을 때만 경로를 확인함

use crate::index::Segment;
use crate::search::Hit;
use parking_lot::RwLock;
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::PathBuf;

const KEEP: usize = 400;

#[derive(Default)]
struct Book {
    /// 소문자 경로 → (연 횟수, 마지막으로 연 때)
    opened: HashMap<String, (u32, u32)>,
    /// 소문자 이름 → (윈도 최근 항목 시각, 깃털파인더로 연 적 있음)
    names: HashMap<Vec<u8>, (u32, bool)>,
}

pub struct Usage {
    book: RwLock<Book>,
    file: PathBuf,
}

fn lower(s: &[u8]) -> Vec<u8> {
    s.iter().map(|b| b.to_ascii_lowercase()).collect()
}

fn name_of(path: &str) -> &str {
    path.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or(path)
}

impl Usage {
    pub fn load(dir: &std::path::Path) -> Usage {
        let file = dir.join("opened.json");
        let opened: HashMap<String, (u32, u32)> = std::fs::read_to_string(&file).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let u = Usage { book: RwLock::new(Book { opened, names: HashMap::new() }), file };
        u.reindex(&mut u.book.write());
        u
    }

    fn reindex(&self, b: &mut Book) {
        b.names.retain(|_, v| {
            v.1 = false;
            v.0 > 0
        });
        let keys: Vec<Vec<u8>> = b.opened.keys().map(|p| lower(name_of(p).as_bytes())).collect();
        for k in keys {
            b.names.entry(k).or_insert((0, false)).1 = true;
        }
    }

    /// 깃털파인더에서 열었음
    pub fn note_open(&self, path: &str, now: u32) {
        let snapshot = {
            let mut b = self.book.write();
            let e = b.opened.entry(path.to_lowercase()).or_insert((0, 0));
            e.0 = e.0.saturating_add(1);
            e.1 = now;
            if b.opened.len() > KEEP {
                let mut v: Vec<(String, (u32, u32))> = b.opened.drain().collect();
                v.sort_by(|a, b| b.1 .1.cmp(&a.1 .1));
                v.truncate(KEEP);
                b.opened = v.into_iter().collect();
            }
            let mut tmp = std::mem::take(&mut *b);
            self.reindex(&mut tmp);
            *b = tmp;
            serde_json::to_string(&b.opened).unwrap_or_default()
        };
        let tmp = self.file.with_extension("json.tmp");
        if std::fs::write(&tmp, snapshot).is_ok() {
            let _ = std::fs::rename(&tmp, &self.file);
        }
    }

    /// 윈도 최근 항목 다시 읽기 (몇 분마다)
    pub fn refresh_recent(&self) {
        let Some(dir) = recent_dir() else { return };
        let Ok(rd) = std::fs::read_dir(&dir) else { return };
        let mut items: Vec<(Vec<u8>, u32)> = Vec::new();
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            let Some(stem) = n.strip_suffix(".lnk").or_else(|| n.strip_suffix(".LNK")) else { continue };
            let t = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as u32)
                .unwrap_or(0);
            items.push((lower(stem.as_bytes()), t));
        }
        items.sort_by(|a, b| b.1.cmp(&a.1));
        items.truncate(2000);
        let mut b = self.book.write();
        for v in b.names.values_mut() {
            v.0 = 0;
        }
        for (k, t) in items {
            let e = b.names.entry(k).or_insert((0, false));
            e.0 = e.0.max(t);
        }
        b.names.retain(|_, v| v.0 > 0 || v.1);
    }

    /// 내가 연 적 있는 파일 (깃털파인더로 열었거나 윈도 최근 항목에 있음)
    pub fn opened_by_me(&self, path: &str, name: &[u8]) -> bool {
        let b = self.book.read();
        if b.opened.contains_key(&path.to_lowercase()) {
            return true;
        }
        b.names.get(&lower(name)).map(|v| v.0 > 0).unwrap_or(false)
    }

    /// 관련도 점수 올리기 (결과에 맞는 이름이 있을 때만 경로를 만듦)
    pub fn apply<'a>(&self, hits: &mut [Hit], seg_of: &'a (dyn Fn(u16) -> Option<&'a Segment> + Sync), now: u32) {
        let b = self.book.read();
        if b.names.is_empty() {
            return;
        }
        hits.par_iter_mut().for_each_init(Vec::new, |buf: &mut Vec<u8>, h| {
            let Some(seg) = seg_of(h.slot) else { return };
            buf.clear();
            buf.extend(seg.name(h.idx).iter().map(|c| c.to_ascii_lowercase()));
            let Some(&(recent, opened)) = b.names.get(buf.as_slice()) else { return };
            let mut add = 0;
            if recent > 0 && now > recent {
                let age = now - recent;
                add += if age < 7 * 86_400 {
                    150
                } else if age < 30 * 86_400 {
                    80
                } else {
                    30
                };
            }
            if opened {
                if let Some(&(n, last)) = b.opened.get(&seg.path_of(h.idx).to_lowercase()) {
                    let fresh = if now.saturating_sub(last) < 30 * 86_400 { 250 } else { 120 };
                    add += fresh + 30 * n.min(5) as i32;
                }
            }
            h.score += add;
        });
    }
}

fn recent_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let a = std::env::var("APPDATA").ok()?;
        Some(PathBuf::from(a).join("Microsoft").join("Windows").join("Recent"))
    }
    #[cfg(not(windows))]
    {
        std::env::var("FF_RECENT").ok().map(PathBuf::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::RawEntry;

    #[test]
    fn boosts_opened_and_recent() {
        let dir = std::env::temp_dir().join(format!("ffusage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Segment::new(if cfg!(windows) { "C:\\" } else { "/" });
        let mk = |n: &str| RawEntry { name: n.into(), flags: 0, size: 1, mtime: 1 };
        let a = s.add(0, &mk("보고서.hwp"));
        let d = s.add(0, &RawEntry { name: "폴더".into(), flags: crate::index::fl::DIR, size: 0, mtime: 0 });
        let b2 = s.add(d, &mk("보고서.hwp"));
        let c = s.add(0, &mk("기타.pdf"));
        let u = Usage::load(&dir);
        let now = 2_000_000_000;
        u.note_open(&s.path_of(b2), now - 100);
        let mut hits: Vec<Hit> = [a, b2, c].iter().map(|&i| Hit { slot: 0, idx: i, score: 0, m: 0, extra: 0 }).collect();
        u.apply(&mut hits, &|_| Some(&s), now);
        assert_eq!(hits[0].score, 0, "같은 이름이어도 연 파일만");
        assert!(hits[1].score > 250);
        assert_eq!(hits[2].score, 0);
        // 다시 불러와도 남음
        let u2 = Usage::load(&dir);
        let mut h = vec![Hit { slot: 0, idx: b2, score: 0, m: 0, extra: 0 }];
        u2.apply(&mut h, &|_| Some(&s), now);
        assert!(h[0].score > 250);
        std::fs::remove_dir_all(&dir).ok();
    }
}
