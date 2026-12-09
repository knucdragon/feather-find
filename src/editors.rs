//! 최근에 고친 문서를 '내가 고쳤는지' 가리기
//!
//! - 한글·오피스 문서: 파일 안 '마지막으로 저장한 사람'을 내 이름과 비교 (확실함)
//! - 그 기록이 없는 문서(PDF·그림·텍스트) 또는 아직 못 읽은 문서:
//!   공유 드라이브(네트워크·클라우드·동기화 폴더)에 있으면 내가 연 적 있을 때만 내 것, 내 PC 안이면 내 것
//! - 읽은 결과는 경로·고친 시각과 함께 데이터 폴더 editors.json 에 (최근 문서만 — 작음)
//! - 내 이름 = 오피스·윈도 사용자 이름 + 내 PC 문서에 가장 많이 적힌 이름(저절로) + 설정에서 더한 이름 − 뺀 이름

use crate::index::{fl, Segment};
use crate::scan::DriveKind;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// 오래된 기록은 버림 (고친 시각 기준, 초)
const KEEP_SECS: u32 = 60 * 86_400;

#[derive(Default)]
struct Book {
    /// 경로 → (고친 시각, 마지막으로 저장한 사람 — 기록이 없으면 None)
    seen: HashMap<String, (u32, Option<String>)>,
}

pub struct Editors {
    book: RwLock<Book>,
    file: PathBuf,
    dirty: AtomicBool,
    /// 오피스·윈도에서 찾은 내 이름 (시작할 때 한 번)
    system: Vec<String>,
}

/// 이름 비교용 (앞뒤 빈칸·대소문자 무시)
pub fn norm(n: &str) -> String {
    n.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

impl Editors {
    pub fn load(dir: &Path) -> Editors {
        let file = dir.join("editors.json");
        let seen: HashMap<String, (u32, Option<String>)> =
            std::fs::read_to_string(&file).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        Editors { book: RwLock::new(Book { seen }), file, dirty: AtomicBool::new(false), system: system_names() }
    }

    pub fn save(&self) {
        if !self.dirty.swap(false, Ordering::Relaxed) {
            return;
        }
        let s = serde_json::to_string(&self.book.read().seen).unwrap_or_default();
        let tmp = self.file.with_extension("json.tmp");
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(&tmp, &self.file);
        }
    }

    /// 읽어 둔 것: None = 아직 모름, Some(None) = 기록 없음, Some(Some(이름))
    pub fn get(&self, path: &str, mtime: u32) -> Option<Option<String>> {
        let b = self.book.read();
        let (mt, who) = b.seen.get(path)?;
        (*mt == mtime).then(|| who.clone())
    }

    /// 아직 안 읽은(또는 바뀐) 것만 읽음 — 읽은 개수
    pub fn fill(&self, items: &[(String, u32)], max: usize, stop: &dyn Fn() -> bool) -> usize {
        let todo: Vec<&(String, u32)> = {
            let b = self.book.read();
            items.iter().filter(|(p, mt)| b.seen.get(p).map(|(m, _)| m != mt).unwrap_or(true)).take(max).collect()
        };
        let mut n = 0;
        for (p, mt) in todo {
            if stop() {
                break;
            }
            let who = crate::content::editor::last_saved_by(Path::new(p));
            self.book.write().seen.insert(p.clone(), (*mt, who));
            n += 1;
        }
        if n > 0 {
            self.dirty.store(true, Ordering::Relaxed);
        }
        n
    }

    /// 오래된 기록 버리기
    pub fn prune(&self, now: u32) {
        let mut b = self.book.write();
        let before = b.seen.len();
        b.seen.retain(|_, (mt, _)| now.saturating_sub(*mt) < KEEP_SECS);
        if b.seen.len() != before {
            self.dirty.store(true, Ordering::Relaxed);
        }
    }

    /// 문서에 적힌 이름과 횟수 (많은 순) — 설정에서 '내 이름' 고를 때
    pub fn names_seen(&self) -> Vec<(String, usize)> {
        let b = self.book.read();
        let mut c: HashMap<String, (String, usize)> = HashMap::new();
        for (_, who) in b.seen.values() {
            if let Some(w) = who {
                c.entry(norm(w)).or_insert_with(|| (w.clone(), 0)).1 += 1;
            }
        }
        let mut v: Vec<(String, usize)> = c.into_values().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v
    }

    /// 내 PC 안 내 문서 폴더(바탕 화면·문서)에 가장 많이 적힌 이름 — 3개 이상이고 40% 넘으면
    pub fn learned(&self, is_my_place: &dyn Fn(&str) -> bool) -> Option<String> {
        let b = self.book.read();
        let mut c: HashMap<String, (String, usize)> = HashMap::new();
        let mut total = 0;
        for (p, (_, who)) in b.seen.iter() {
            if let Some(w) = who {
                if is_my_place(p) {
                    total += 1;
                    c.entry(norm(w)).or_insert_with(|| (w.clone(), 0)).1 += 1;
                }
            }
        }
        let (name, n) = c.into_values().max_by_key(|x| x.1)?;
        (n >= 3 && n * 10 >= total * 4).then_some(name)
    }

    pub fn system(&self) -> &[String] {
        &self.system
    }
}

/// 공유 드라이브에 있는 파일 (다른 사람이 고칠 수 있는 곳)
pub fn shared_place(kind: DriveKind, flags: u16, path: &str) -> bool {
    if matches!(kind, DriveKind::Network | DriveKind::Cloud) || flags & fl::CLOUD != 0 || path.starts_with("\\\\") {
        return true;
    }
    // 내 PC 안 동기화 폴더 (MYBOX·원드라이브·구글 드라이브·드롭박스)
    let l = path.to_lowercase();
    l.split(['\\', '/']).any(|c| {
        c.contains("mybox") || c.contains("onedrive") || c.contains("google drive") || c.contains("dropbox") || c.contains("works drive") || c.contains("네이버")
    })
}

/// 내 문서 자리 (이름 배우기용): 공유가 아니고 바탕 화면·문서·다운로드 안
pub fn my_place(seg: &Segment, idx: u32, kind: DriveKind) -> bool {
    let f = seg.flags[idx as usize];
    f & fl::USERDOC != 0 && !shared_place(kind, f, &seg.root_path)
}

/// 오피스 사용자 이름·윈도 사용자 이름
fn system_names() -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    #[cfg(windows)]
    {
        if let Some(n) = crate::platform::reg_string_hkcu("Software\\Microsoft\\Office\\Common\\UserInfo", "UserName") {
            v.push(n);
        }
        if let Some(n) = crate::platform::user_display_name() {
            v.push(n);
        }
    }
    if let Ok(n) = std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }) {
        v.push(n);
    }
    let mut seen = std::collections::HashSet::new();
    v.retain(|n| !n.trim().is_empty() && seen.insert(norm(n)));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_places() {
        assert!(shared_place(DriveKind::Network, 0, "Z:\\자료\\a.pdf"));
        assert!(shared_place(DriveKind::Local, 0, "\\\\서버\\공유\\a.pdf"));
        assert!(shared_place(DriveKind::Local, fl::CLOUD, "C:\\a.pdf"));
        assert!(shared_place(DriveKind::Local, 0, "C:\\Users\\IT\\MYBOX\\팀\\a.pdf"));
        assert!(shared_place(DriveKind::Local, 0, "C:\\Users\\IT\\OneDrive - 회사\\a.pdf"));
        assert!(!shared_place(DriveKind::Local, 0, "C:\\Users\\IT\\Documents\\a.pdf"));
    }

    #[test]
    fn cache_and_names() {
        let dir = std::env::temp_dir().join(format!("ffeds-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let e = Editors::load(&dir);
        {
            let mut b = e.book.write();
            for k in 0..5 {
                b.seen.insert(format!("C:\\Users\\IT\\Documents\\{k}.hwpx"), (100, Some("창용 ".into())));
            }
            b.seen.insert("C:\\Users\\IT\\Documents\\x.hwpx".into(), (100, Some("김선미".into())));
            b.seen.insert("Z:\\공유\\y.docx".into(), (100, Some("김선미".into())));
            b.seen.insert("Z:\\공유\\z.pdf".into(), (100, None));
        }
        e.dirty.store(true, Ordering::Relaxed);
        assert_eq!(e.get("Z:\\공유\\y.docx", 100), Some(Some("김선미".into())));
        assert_eq!(e.get("Z:\\공유\\y.docx", 101), None, "고친 시각이 바뀌면 다시 읽어야 함");
        assert_eq!(e.get("Z:\\공유\\z.pdf", 100), Some(None));
        assert_eq!(e.learned(&|p: &str| p.starts_with("C:")).as_deref(), Some("창용 "));
        assert_eq!(e.names_seen()[0].1, 5);
        e.save();
        let e2 = Editors::load(&dir);
        assert_eq!(e2.get("C:\\Users\\IT\\Documents\\x.hwpx", 100), Some(Some("김선미".into())));
        // 바뀐 것만 다시 읽음 (없는 파일 → 기록 없음)
        let n = e2.fill(&[("C:\\Users\\IT\\Documents\\x.hwpx".into(), 100), ("/없음/a.docx".into(), 5)], 10, &|| false);
        assert_eq!(n, 1);
        assert_eq!(e2.get("/없음/a.docx", 5), Some(None));
        e2.prune(100 + KEEP_SECS + 1);
        assert_eq!(e2.get("Z:\\공유\\y.docx", 100), None);
        assert_eq!(norm("  홍  길동 "), "홍 길동");
        std::fs::remove_dir_all(&dir).ok();
    }
}
