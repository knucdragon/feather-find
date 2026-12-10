//! 운영 체제 기능 (윈도가 본체, 리눅스는 개발·시험용 대체)

use std::path::PathBuf;

/// 설정·색인 보관 폴더
pub fn data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("FF_DATA") {
        return PathBuf::from(d);
    }
    #[cfg(windows)]
    {
        let base = std::env::var("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
        base.join("FeatherFind")
    }
    #[cfg(not(windows))]
    {
        let base = std::env::var("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into())).join(".local/share"));
        base.join("featherfind")
    }
}

/// 이 스레드의 입출력 우선순위를 낮춤 (훑기·글자 뽑기가 다른 작업을 방해하지 않게)
pub fn background_thread(on: bool) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::*;
        SetThreadPriority(GetCurrentThread(), if on { THREAD_MODE_BACKGROUND_BEGIN } else { THREAD_MODE_BACKGROUND_END });
    }
    #[cfg(not(windows))]
    let _ = on;
}

/// 쓰지 않는 메모리를 운영 체제에 돌려줌 (창을 오래 숨겨 둘 때)
pub fn trim_memory() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapCompact};
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
        HeapCompact(GetProcessHeap(), 0);
        SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// 이 프로그램이 지금 쓰는 실제 메모리 (작업 집합, 바이트)
pub fn mem_usage() -> Option<u64> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) != 0 {
            return Some(c.WorkingSetSize as u64);
        }
        None
    }
    #[cfg(not(windows))]
    {
        let s = std::fs::read_to_string("/proc/self/statm").ok()?;
        let rss: u64 = s.split_whitespace().nth(1)?.parse().ok()?;
        Some(rss * 4096)
    }
}

/// 전체 화면으로 발표·영상·게임 중 (방해 금지)
pub fn fullscreen_busy() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN};
        let mut st = 0;
        if SHQueryUserNotificationState(&mut st) == 0 {
            return st == QUNS_BUSY || st == QUNS_RUNNING_D3D_FULL_SCREEN || st == QUNS_PRESENTATION_MODE;
        }
        false
    }
    #[cfg(not(windows))]
    false
}

/// 전원 없이 배터리로 쓰는 중
pub fn on_battery() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        let mut ps: SYSTEM_POWER_STATUS = std::mem::zeroed();
        if GetSystemPowerStatus(&mut ps) != 0 {
            return ps.ACLineStatus == 0;
        }
        false
    }
    #[cfg(not(windows))]
    false
}

pub fn background_process() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::*;
        SetPriorityClass(GetCurrentProcess(), PROCESS_MODE_BACKGROUND_BEGIN);
    }
}

#[cfg(windows)]
pub struct Job(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for Job {}

#[cfg(windows)]
impl Job {
    /// 작업 프로세스에 메모리 상한을 걸고, 본 프로그램이 끝나면 함께 끝나게 함
    pub fn limit_memory(child: &std::process::Child, bytes: usize) -> Option<Job> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::*;
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            info.ProcessMemoryLimit = bytes;
            SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            AssignProcessToJobObject(h, child.as_raw_handle() as _);
            Some(Job(h))
        }
    }
}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(windows)]
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// 기본 프로그램으로 열기
pub fn open_path(path: &str) -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let verb = wide("open");
        let p = wide(path);
        let r = ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), p.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
        r as isize > 32
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("xdg-open").arg(path).spawn().is_ok()
    }
}

/// 들어 있는 폴더를 열고 그 파일을 골라 둠
pub fn reveal(path: &str) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let win = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        std::process::Command::new(format!("{win}\\explorer.exe")).raw_arg(format!("/select,\"{path}\"")).spawn().is_ok()
    }
    #[cfg(not(windows))]
    {
        let dir = std::path::Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        std::process::Command::new("xdg-open").arg(dir).spawn().is_ok()
    }
}

/// 깃털 탐색기가 깔려 있으면 그 경로
pub fn feather_explorer() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let base = std::env::var("LOCALAPPDATA").ok()?;
        let p = PathBuf::from(base).join("Programs\\FeatherExplorer\\FeatherExplorer.exe");
        p.exists().then_some(p)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// 파일 속성 창
pub fn properties(path: &str) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::Shell::*;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOW;
        let verb = wide("properties");
        let p = wide(path);
        let mut sei: SHELLEXECUTEINFOW = std::mem::zeroed();
        sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = SEE_MASK_INVOKEIDLIST;
        sei.lpVerb = verb.as_ptr();
        sei.lpFile = p.as_ptr();
        sei.nShow = SW_SHOW;
        ShellExecuteExW(&mut sei);
    }
    #[cfg(not(windows))]
    let _ = path;
}

/// 클립보드에 글자
pub fn copy_text(s: &str) -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::DataExchange::*;
        use windows_sys::Win32::System::Memory::*;
        let w = wide(s);
        let bytes = w.len() * 2;
        if OpenClipboard(crate::win::owner_hwnd()) == 0 {
            return false;
        }
        EmptyClipboard();
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if h.is_null() {
            CloseClipboard();
            return false;
        }
        let p = GlobalLock(h) as *mut u16;
        std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
        GlobalUnlock(h);
        let ok = !SetClipboardData(13 /* CF_UNICODETEXT */, h as _).is_null();
        CloseClipboard();
        ok
    }
    #[cfg(not(windows))]
    {
        let _ = s;
        false
    }
}

/// 파일을 끌어 다른 프로그램(탐색기·메일·클로드 등)에 놓기 — 놓을 때까지 기다림.
/// 복사·바로 가기만 허용 (원본이 옮겨지지 않게). 놓았으면 true
pub fn drag_files(paths: &[String]) -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::core::GUID;
        use windows_sys::Win32::System::Ole::{OleInitialize, OleUninitialize, DROPEFFECT_COPY, DROPEFFECT_LINK};
        use windows_sys::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHCreateDataObject, SHDoDragDrop};
        if paths.is_empty() {
            return false;
        }
        // 화면 스레드는 보통 이미 OLE 준비됨 (아니면 여기서 — 끝나면 짝 맞춰 풂)
        let ole = OleInitialize(std::ptr::null()) >= 0;
        let pidls: Vec<_> = paths.iter().map(|p| ILCreateFromPathW(wide(p).as_ptr())).filter(|p| !p.is_null()).collect();
        if pidls.is_empty() {
            if ole {
                OleUninitialize();
            }
            return false;
        }
        // IDataObject {0000010e-0000-0000-C000-000000000046}
        const IID_IDATAOBJECT: GUID = GUID { data1: 0x0000_010e, data2: 0, data3: 0, data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46] };
        let mut obj: *mut core::ffi::c_void = std::ptr::null_mut();
        let ptrs: Vec<*const _> = pidls.iter().map(|p| *p as *const _).collect();
        let hr = SHCreateDataObject(std::ptr::null(), ptrs.len() as u32, ptrs.as_ptr(), std::ptr::null_mut(), &IID_IDATAOBJECT, &mut obj);
        let mut dropped = false;
        if hr >= 0 && !obj.is_null() {
            let mut eff = 0;
            // 끌기 그림·마우스 모양은 윈도 기본 (드롭 소스 없이)
            let r = SHDoDragDrop(crate::win::main_hwnd(), obj, std::ptr::null_mut(), DROPEFFECT_COPY | DROPEFFECT_LINK, &mut eff);
            dropped = r == 0x0004_0100 /* DRAGDROP_S_DROP */ && eff != 0;
            // IUnknown::Release
            #[repr(C)]
            struct Vtbl {
                _qi: usize,
                _add_ref: usize,
                release: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32,
            }
            let vt = *(obj as *const *const Vtbl);
            ((*vt).release)(obj);
        }
        for p in pidls {
            ILFree(p);
        }
        if ole {
            OleUninitialize();
        }
        dropped
    }
    #[cfg(not(windows))]
    {
        let _ = paths;
        false
    }
}

/// 클립보드에 파일 (탐색기·메일에 붙여넣기 하면 파일이 복사됨)
pub fn copy_files(paths: &[String]) -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::DataExchange::*;
        use windows_sys::Win32::System::Memory::*;
        if paths.is_empty() {
            return false;
        }
        let mut list: Vec<u16> = Vec::new();
        for p in paths {
            list.extend(p.encode_utf16());
            list.push(0);
        }
        list.push(0);
        let head = 20usize; // DROPFILES 크기
        let bytes = head + list.len() * 2;
        if OpenClipboard(crate::win::owner_hwnd()) == 0 {
            return false;
        }
        EmptyClipboard();
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if h.is_null() {
            CloseClipboard();
            return false;
        }
        let p = GlobalLock(h) as *mut u8;
        std::ptr::write_bytes(p, 0, head);
        // pFiles(=20), pt(0,0), fNC(0), fWide(1)
        std::ptr::copy_nonoverlapping((head as u32).to_le_bytes().as_ptr(), p, 4);
        std::ptr::copy_nonoverlapping(1u32.to_le_bytes().as_ptr(), p.add(16), 4);
        std::ptr::copy_nonoverlapping(list.as_ptr() as *const u8, p.add(head), list.len() * 2);
        GlobalUnlock(h);
        let ok = !SetClipboardData(15 /* CF_HDROP */, h as _).is_null();
        // 복사(1)로 표시 — 붙여넣기 때 이동이 되지 않게
        let fmt = RegisterClipboardFormatW(wide("Preferred DropEffect").as_ptr());
        let h2 = GlobalAlloc(GMEM_MOVEABLE, 4);
        if !h2.is_null() {
            let p2 = GlobalLock(h2) as *mut u8;
            std::ptr::copy_nonoverlapping(1u32.to_le_bytes().as_ptr(), p2, 4);
            GlobalUnlock(h2);
            SetClipboardData(fmt, h2 as _);
        }
        CloseClipboard();
        ok
    }
    #[cfg(not(windows))]
    {
        let _ = paths;
        false
    }
}

/// 현재 사용자 레지스트리의 글자 값
#[cfg(windows)]
pub fn reg_string_hkcu(key: &str, val: &str) -> Option<String> {
    unsafe {
        use windows_sys::Win32::System::Registry::*;
        let k = wide(key);
        let v = wide(val);
        let mut buf = vec![0u16; 512];
        let mut size: u32 = (buf.len() * 2) as u32;
        let r = RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), v.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr() as *mut _, &mut size);
        if r != 0 {
            return None;
        }
        let n = (size as usize / 2).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..n]).trim_end_matches('\0').trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}

/// 윈도에 표시되는 내 이름 (회사 계정이면 '홍길동' 같은 이름)
#[cfg(windows)]
pub fn user_display_name() -> Option<String> {
    unsafe {
        use windows_sys::Win32::Security::Authentication::Identity::{GetUserNameExW, NameDisplay};
        let mut buf = vec![0u16; 256];
        let mut n: u32 = buf.len() as u32;
        if !GetUserNameExW(NameDisplay, buf.as_mut_ptr(), &mut n) {
            return None;
        }
        let s = String::from_utf16_lossy(&buf[..(n as usize).min(buf.len())]).trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}

/// 윈도가 어두운 테마인가
pub fn system_dark() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Registry::*;
        let key = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        let val = wide("AppsUseLightTheme");
        let mut data: u32 = 1;
        let mut size: u32 = 4;
        let r = RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut data as *mut u32 as *mut core::ffi::c_void,
            &mut size,
        );
        r == 0 && data == 0
    }
    #[cfg(not(windows))]
    {
        std::env::var("FF_DARK").is_ok()
    }
}

/// 윈도 시작할 때 실행 (알림 영역에 조용히)
pub fn set_autostart(on: bool) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Registry::*;
        let key = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let name = wide("FeatherFind");
        if on {
            let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            let cmd = wide(&format!("\"{exe}\" --background"));
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                cmd.as_ptr() as *const core::ffi::c_void,
                (cmd.len() * 2) as u32,
            );
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr());
        }
    }
    #[cfg(not(windows))]
    let _ = on;
}

/// 간단한 기록 (문제 확인용, 1MB 넘으면 새로)
pub fn log(msg: &str) {
    use std::io::Write;
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let p = dir.join("log.txt");
    if std::fs::metadata(&p).map(|m| m.len() > 1_000_000).unwrap_or(false) {
        let _ = std::fs::rename(&p, dir.join("log.old.txt"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "[{}] {msg}", crate::index::now_secs());
    }
}
