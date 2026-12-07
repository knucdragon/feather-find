//! 폴더 훑기와 드라이브 목록
//!
//! 윈도에서는 FindFirstFileExW(기본 정보만, 한 번에 크게 읽기)로 여러 스레드가 동시에 훑음.
//! 클라우드 전용 파일은 목록만 읽고 내용은 건드리지 않음(내려받기 안 일어남).

use crate::index::{fl, RawEntry, Segment, SEP};
use parking_lot::RwLock;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Default)]
pub struct ScanProgress {
    pub dirs: AtomicU64,
    pub files: AtomicU64,
    pub errors: AtomicU64,
    pub cancel: AtomicBool,
}

impl ScanProgress {
    pub fn total(&self) -> u64 {
        self.dirs.load(Ordering::Relaxed) + self.files.load(Ordering::Relaxed)
    }
}

/// 제외 목록 확인 (소문자·구분자 맞춘 경로의 앞부분)
pub fn is_excluded(path: &str, excludes: &[String]) -> bool {
    if excludes.is_empty() {
        return false;
    }
    let p = norm_lower(path);
    excludes.iter().any(|e| {
        let e = norm_lower(e);
        let e = e.trim_end_matches(SEP as char);
        p == e || (p.starts_with(e) && p.as_bytes().get(e.len()) == Some(&SEP))
    })
}

pub fn norm_lower(p: &str) -> String {
    let s = crate::query::normalize_sep(p);
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

pub fn join(dir: &str, name: &str) -> String {
    let mut s = String::with_capacity(dir.len() + name.len() + 1);
    s.push_str(dir);
    if !s.ends_with(['\\', '/']) {
        s.push(SEP as char);
    }
    s.push_str(name);
    s
}

/// `start` 항목(경로 `start_path`) 아래를 모두 훑어 조각에 붙임
pub fn scan_into(
    seg: &RwLock<Segment>,
    start: u32,
    start_path: &str,
    threads: usize,
    background: bool,
    prog: &ScanProgress,
    excludes: &[String],
) {
    let pool = match rayon::ThreadPoolBuilder::new()
        .num_threads(threads.max(1))
        .thread_name(|i| format!("훑기-{i}"))
        .start_handler(move |_| {
            if background {
                crate::platform::background_thread(true);
            }
        })
        .build()
    {
        Ok(p) => p,
        Err(_) => return,
    };
    pool.scope(|s| walk(s, seg, start, start_path.to_string(), prog, excludes));
}

fn walk<'s>(
    s: &rayon::Scope<'s>,
    seg: &'s RwLock<Segment>,
    idx: u32,
    path: String,
    prog: &'s ScanProgress,
    excludes: &'s [String],
) {
    if prog.cancel.load(Ordering::Relaxed) {
        return;
    }
    let entries = match list_dir(&path) {
        Ok(e) => e,
        Err(_) => {
            prog.errors.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    let mut subdirs: Vec<(u32, String)> = Vec::new();
    {
        let mut g = seg.write();
        if g.is_dead(idx) {
            return;
        }
        for e in &entries {
            let i = g.add(idx, e);
            if e.flags & fl::DIR != 0 {
                prog.dirs.fetch_add(1, Ordering::Relaxed);
                if e.flags & fl::LINK == 0 {
                    subdirs.push((i, join(&path, &e.name)));
                }
            } else {
                prog.files.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    for (i, p) in subdirs {
        if is_excluded(&p, excludes) {
            continue;
        }
        s.spawn(move |s| walk(s, seg, i, p, prog, excludes));
    }
}

/// 폴더 하나를 다시 읽어 바뀐 만큼만 고침 (이미 있는 항목은 번호를 지킴)
pub fn refresh_dir(seg: &RwLock<Segment>, idx: u32, path: &str, prog: &ScanProgress, excludes: &[String]) -> io::Result<Vec<(u32, String)>> {
    let entries = list_dir(path)?;
    let mut new_dirs = Vec::new();
    let mut g = seg.write();
    if g.is_dead(idx) {
        return Ok(new_dirs);
    }
    // 지금 있는 자식들
    let mut existing: Vec<u32> = Vec::new();
    let mut c = g.first_child[idx as usize];
    while c != crate::index::NONE {
        existing.push(c);
        c = g.next_sib[c as usize];
    }
    let mut seen = vec![false; existing.len()];
    for e in &entries {
        let found = existing.iter().position(|&x| crate::index::name_eq(g.name(x), e.name.as_bytes()));
        match found {
            Some(k) => {
                seen[k] = true;
                let x = existing[k];
                let was_dir = g.is_dir(x);
                if was_dir != (e.flags & fl::DIR != 0) {
                    g.remove(x);
                    let i = g.add(idx, e);
                    if e.flags & fl::DIR != 0 && e.flags & fl::LINK == 0 {
                        new_dirs.push((i, join(path, &e.name)));
                    }
                } else {
                    g.set_meta(x, e);
                }
            }
            None => {
                let i = g.add(idx, e);
                prog.files.fetch_add(1, Ordering::Relaxed);
                if e.flags & fl::DIR != 0 && e.flags & fl::LINK == 0 {
                    let p = join(path, &e.name);
                    if !is_excluded(&p, excludes) {
                        new_dirs.push((i, p));
                    }
                }
            }
        }
    }
    for (k, x) in existing.into_iter().enumerate() {
        if !seen[k] {
            g.remove(x);
        }
    }
    Ok(new_dirs)
}

#[cfg_attr(not(windows), allow(dead_code))]
#[inline]
pub fn filetime_to_unix(ft: u64) -> u32 {
    const EPOCH_DIFF: u64 = 11_644_473_600;
    let secs = ft / 10_000_000;
    if secs <= EPOCH_DIFF {
        return 0;
    }
    (secs - EPOCH_DIFF).min(u32::MAX as u64) as u32
}

// ───────────── 윈도 ─────────────

#[cfg(windows)]
mod sys {
    use super::*;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Storage::FileSystem::*;

    pub const ATTR_CLOUD: u32 = 0x1000 /* OFFLINE */ | 0x40000 /* RECALL_ON_OPEN */ | 0x400000 /* RECALL_ON_DATA_ACCESS */;

    pub fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// 260자를 넘는 경로도 열리게 `\\?\` 붙임
    pub fn long_path(p: &str) -> String {
        if p.len() < 240 || p.starts_with("\\\\?\\") {
            return p.to_string();
        }
        if let Some(unc) = p.strip_prefix("\\\\") {
            format!("\\\\?\\UNC\\{unc}")
        } else {
            format!("\\\\?\\{p}")
        }
    }

    pub fn attrs_to_flags(a: u32, reparse_tag: u32) -> u16 {
        let mut f = 0u16;
        if a & FILE_ATTRIBUTE_DIRECTORY != 0 {
            f |= fl::DIR;
        }
        if a & FILE_ATTRIBUTE_HIDDEN != 0 {
            f |= fl::HIDDEN;
        }
        if a & FILE_ATTRIBUTE_SYSTEM != 0 {
            f |= fl::SYSTEM;
        }
        if a & ATTR_CLOUD != 0 {
            f |= fl::CLOUD;
        }
        // 이름 대리(정션·심볼릭 링크)만 따라가지 않음 — 원드라이브 같은 클라우드 폴더는 따라감
        if a & FILE_ATTRIBUTE_REPARSE_POINT != 0 && reparse_tag & 0x2000_0000 != 0 {
            f |= fl::LINK;
        }
        f
    }

    pub fn list_dir(path: &str) -> io::Result<Vec<RawEntry>> {
        let mut pat = long_path(path);
        if !pat.ends_with('\\') {
            pat.push('\\');
        }
        pat.push('*');
        let w = wide(&pat);
        let mut out = Vec::new();
        unsafe {
            let mut fd: WIN32_FIND_DATAW = std::mem::zeroed();
            let h = FindFirstFileExW(
                w.as_ptr(),
                FindExInfoBasic,
                &mut fd as *mut _ as *mut core::ffi::c_void,
                FindExSearchNameMatch,
                std::ptr::null(),
                FIND_FIRST_EX_LARGE_FETCH,
            );
            if h == INVALID_HANDLE_VALUE {
                let e = GetLastError();
                if e == ERROR_FILE_NOT_FOUND || e == ERROR_NO_MORE_FILES {
                    return Ok(out);
                }
                return Err(io::Error::from_raw_os_error(e as i32));
            }
            loop {
                let len = fd.cFileName.iter().position(|&c| c == 0).unwrap_or(fd.cFileName.len());
                let nm = &fd.cFileName[..len];
                let dot = nm == [b'.' as u16] || nm == [b'.' as u16, b'.' as u16];
                if !dot && len > 0 {
                    let name = String::from_utf16_lossy(nm);
                    let flags = attrs_to_flags(fd.dwFileAttributes, fd.dwReserved0);
                    let size = if flags & fl::DIR != 0 { 0 } else { ((fd.nFileSizeHigh as u64) << 32) | fd.nFileSizeLow as u64 };
                    let ft = ((fd.ftLastWriteTime.dwHighDateTime as u64) << 32) | fd.ftLastWriteTime.dwLowDateTime as u64;
                    out.push(RawEntry { name, flags, size, mtime: filetime_to_unix(ft) });
                }
                if FindNextFileW(h, &mut fd) == 0 {
                    break;
                }
            }
            FindClose(h);
        }
        Ok(out)
    }

    /// 파일을 열지 않고 정보만 (클라우드 파일도 내려받지 않음)
    pub fn stat_path(path: &str) -> Option<RawEntry> {
        let w = wide(&long_path(path));
        unsafe {
            let mut d: WIN32_FILE_ATTRIBUTE_DATA = std::mem::zeroed();
            if GetFileAttributesExW(w.as_ptr(), GetFileExInfoStandard, &mut d as *mut _ as *mut core::ffi::c_void) == 0 {
                return None;
            }
            let name = path.trim_end_matches('\\').rsplit('\\').next().unwrap_or("").to_string();
            // 링크 여부는 FindFirstFile 로만 알 수 있음
            let mut tag = 0u32;
            if d.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                let mut fd: WIN32_FIND_DATAW = std::mem::zeroed();
                let h = FindFirstFileExW(w.as_ptr(), FindExInfoBasic, &mut fd as *mut _ as *mut core::ffi::c_void, FindExSearchNameMatch, std::ptr::null(), 0);
                if h != INVALID_HANDLE_VALUE {
                    tag = fd.dwReserved0;
                    FindClose(h);
                }
            }
            let flags = attrs_to_flags(d.dwFileAttributes, tag);
            let size = if flags & fl::DIR != 0 { 0 } else { ((d.nFileSizeHigh as u64) << 32) | d.nFileSizeLow as u64 };
            let ft = ((d.ftLastWriteTime.dwHighDateTime as u64) << 32) | d.ftLastWriteTime.dwLowDateTime as u64;
            Some(RawEntry { name, flags, size, mtime: filetime_to_unix(ft) })
        }
    }
}

// ───────────── 리눅스(개발·시험용) ─────────────

#[cfg(not(windows))]
mod sys {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    fn to_entry(name: String, md: &std::fs::Metadata) -> RawEntry {
        let mut f = 0u16;
        if md.is_dir() {
            f |= fl::DIR;
        }
        if md.file_type().is_symlink() {
            f |= fl::LINK;
        }
        if name.starts_with('.') {
            f |= fl::HIDDEN;
        }
        RawEntry { name, flags: f, size: if md.is_dir() { 0 } else { md.len() }, mtime: md.mtime().clamp(0, u32::MAX as i64) as u32 }
    }

    pub fn list_dir(path: &str) -> io::Result<Vec<RawEntry>> {
        let mut out = Vec::new();
        for de in std::fs::read_dir(path)? {
            let de = match de {
                Ok(d) => d,
                Err(_) => continue,
            };
            let name = de.file_name().to_string_lossy().into_owned();
            if let Ok(md) = std::fs::symlink_metadata(de.path()) {
                out.push(to_entry(name, &md));
            }
        }
        Ok(out)
    }

    pub fn stat_path(path: &str) -> Option<RawEntry> {
        let md = std::fs::symlink_metadata(path).ok()?;
        let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
        Some(to_entry(name, &md))
    }
}

pub use sys::{list_dir, stat_path};

// ───────────── 드라이브 ─────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
pub enum DriveKind {
    #[default]
    Local,
    Usb,
    Network,
    Cloud,
    Optical,
    Folder,
}

impl DriveKind {
    pub fn label(self) -> &'static str {
        match self {
            DriveKind::Local => "로컬 디스크",
            DriveKind::Usb => "USB·외장 디스크",
            DriveKind::Network => "네트워크 드라이브",
            DriveKind::Cloud => "클라우드 드라이브",
            DriveKind::Optical => "CD·DVD",
            DriveKind::Folder => "폴더",
        }
    }
}

#[derive(Clone, Debug, Default)]
#[allow(dead_code)] // 용량·연결 주소는 설정 화면 다음 판에서 씀
pub struct DriveInfo {
    pub path: String,
    pub kind: DriveKind,
    /// 클라우드 서비스 이름 (네이버 MYBOX 등)
    pub provider: String,
    pub label: String,
    pub fs: String,
    pub serial: u32,
    pub remote: String,
    pub total: u64,
    pub free: u64,
    pub responding: bool,
}

#[cfg_attr(not(windows), allow(dead_code))]
/// 이름·연결 주소로 클라우드 드라이브 알아보기
pub fn cloud_provider(label: &str, remote: &str, fs: &str) -> Option<&'static str> {
    let s = format!("{label} {remote} {fs}").to_lowercase();
    let has = |k: &str| s.contains(k);
    if has("naver works") || has("works drive") || has("네이버웍스") {
        Some("네이버웍스 드라이브")
    } else if has("mybox") || has("네이버") || has("ndrive") || has("n드라이브") || has("naver") {
        Some("네이버 MYBOX")
    } else if has("google drive") || has("구글 드라이브") || has("googledrivefs") {
        Some("구글 드라이브")
    } else if has("onedrive") || has("원드라이브") {
        Some("원드라이브")
    } else if has("dropbox") {
        Some("드롭박스")
    } else if has("raidrive") {
        Some("RaiDrive")
    } else if label.trim().eq_ignore_ascii_case("box") {
        Some("Box")
    } else {
        None
    }
}

#[cfg(windows)]
pub fn drives() -> Vec<DriveInfo> {
    use crate::scan::sys::wide;
    use windows_sys::Win32::NetworkManagement::WNet::WNetGetConnectionW;
    use windows_sys::Win32::Storage::FileSystem::*;
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    let mut waits = Vec::new();
    for k in 0..26u32 {
        if mask & (1 << k) == 0 {
            continue;
        }
        let letter = (b'A' + k as u8) as char;
        let root = format!("{letter}:\\");
        let (tx, rx) = crossbeam_channel::bounded(1);
        let r2 = root.clone();
        // 끊긴 네트워크 드라이브는 오래 멈출 수 있어 따로 물어보고 2초만 기다림
        std::thread::spawn(move || {
            let w = wide(&r2);
            let dtype = unsafe { GetDriveTypeW(w.as_ptr()) };
            let mut label = [0u16; 261];
            let mut fsn = [0u16; 261];
            let mut serial = 0u32;
            let ok = unsafe {
                GetVolumeInformationW(w.as_ptr(), label.as_mut_ptr(), 261, &mut serial, std::ptr::null_mut(), std::ptr::null_mut(), fsn.as_mut_ptr(), 261)
            } != 0;
            let s16 = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]);
            let mut remote = String::new();
            if dtype == 4 /* DRIVE_REMOTE */ {
                let local = wide(&format!("{}:", &r2[..1]));
                let mut buf = [0u16; 1024];
                let mut n = 1024u32;
                if unsafe { WNetGetConnectionW(local.as_ptr(), buf.as_mut_ptr(), &mut n) } == 0 {
                    remote = s16(&buf);
                }
            }
            let (mut total, mut free) = (0u64, 0u64);
            if ok {
                unsafe {
                    GetDiskFreeSpaceExW(w.as_ptr(), std::ptr::null_mut(), &mut total, &mut free);
                }
            }
            let _ = tx.send((dtype, ok, s16(&label), s16(&fsn), serial, remote, total, free));
        });
        waits.push((root, rx));
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2500);
    for (root, rx) in waits {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let mut d = DriveInfo { path: root.clone(), ..Default::default() };
        match rx.recv_timeout(left) {
            Ok((dtype, ok, label, fsn, serial, remote, total, free)) => {
                d.responding = ok;
                d.label = label;
                d.fs = fsn;
                d.serial = serial;
                d.remote = remote;
                d.total = total;
                d.free = free;
                d.kind = match dtype {
                    // 3 고정, 6 램 디스크, 2 이동식, 4 네트워크, 5 CD
                    3 | 6 => DriveKind::Local,
                    2 => DriveKind::Usb,
                    4 => DriveKind::Network,
                    5 => DriveKind::Optical,
                    _ => DriveKind::Local,
                };
                if let Some(p) = cloud_provider(&d.label, &d.remote, &d.fs) {
                    d.kind = DriveKind::Cloud;
                    d.provider = p.to_string();
                }
                // 외장 SSD·HDD 는 고정 디스크로 보이기도 함 — 그대로 로컬로 둠
                if dtype == 1 /* DRIVE_NO_ROOT_DIR */ {
                    continue;
                }
            }
            Err(_) => {
                d.kind = DriveKind::Network;
                d.responding = false;
            }
        }
        out.push(d);
    }
    out
}

#[cfg(not(windows))]
pub fn drives() -> Vec<DriveInfo> {
    // 개발용: 집 폴더를 하나의 '드라이브'로
    let home = std::env::var("FF_ROOT").unwrap_or_else(|_| std::env::var("HOME").unwrap_or_else(|_| "/".into()));
    vec![DriveInfo { path: home, kind: DriveKind::Local, label: "시험".into(), fs: "ext4".into(), responding: true, ..Default::default() }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_temp_tree() {
        let base = std::env::temp_dir().join(format!("ffscan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("a/b/c")).unwrap();
        std::fs::write(base.join("a/seed lab.txt"), b"x").unwrap();
        std::fs::write(base.join("a/b/c/deep.hwp"), b"yy").unwrap();
        std::fs::create_dir_all(base.join("skip/me")).unwrap();
        std::fs::write(base.join("skip/me/no.txt"), b"z").unwrap();
        let root = base.to_string_lossy().to_string();
        let seg = RwLock::new(Segment::new(&root));
        let prog = ScanProgress::default();
        let ex = vec![join(&root, "skip")];
        scan_into(&seg, 0, &root, 4, false, &prog, &ex);
        let g = seg.read();
        assert!(g.lookup(&join(&join(&join(&join(&root, "a"), "b"), "c"), "deep.hwp")).is_some());
        assert!(g.lookup(&join(&root, "skip")).is_some());
        assert!(g.lookup(&join(&join(&root, "skip"), "me")).is_none());
        let i = g.lookup(&join(&join(&root, "a"), "seed lab.txt")).unwrap();
        assert_eq!(g.size[i as usize], 1);
        drop(g);
        // 바뀐 것만 다시 읽기
        std::fs::remove_file(base.join("a/seed lab.txt")).unwrap();
        std::fs::write(base.join("a/new.txt"), b"abc").unwrap();
        let a = seg.read().lookup(&join(&root, "a")).unwrap();
        let b_before = seg.read().lookup(&join(&join(&root, "a"), "b")).unwrap();
        refresh_dir(&seg, a, &join(&root, "a"), &prog, &[]).unwrap();
        let g = seg.read();
        assert!(g.lookup(&join(&join(&root, "a"), "seed lab.txt")).is_none());
        assert_eq!(g.size[g.lookup(&join(&join(&root, "a"), "new.txt")).unwrap() as usize], 3);
        assert_eq!(g.lookup(&join(&join(&root, "a"), "b")), Some(b_before));
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn provider() {
        assert_eq!(cloud_provider("네이버 MYBOX", "", ""), Some("네이버 MYBOX"));
        assert_eq!(cloud_provider("Google Drive", "", "FAT32"), Some("구글 드라이브"));
        assert_eq!(cloud_provider("로컬 디스크", "", "NTFS"), None);
        assert_eq!(cloud_provider("NAVER WORKS Drive", "", ""), Some("네이버웍스 드라이브"));
    }
}
