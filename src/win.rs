//! 윈도 연동 — 한 번만 실행, 알림 영역 아이콘, 어디서든 Ctrl+Alt+F, 창 숨기기·보이기

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

static MAIN: AtomicIsize = AtomicIsize::new(0);
static TRAY: AtomicIsize = AtomicIsize::new(0);
static QUIT: AtomicBool = AtomicBool::new(false);
static SHOWN: AtomicBool = AtomicBool::new(false);
/// 단축키로 숨기기 — 화면 쪽에서 캐시를 비우고 숨김
static HIDE_REQ: AtomicBool = AtomicBool::new(false);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static CTX: OnceLock<egui::Context> = OnceLock::new();

const CLASS: &str = "FeatherFindTray";
const WM_TRAY: u32 = WM_APP + 1;
const WM_SHOW: u32 = WM_APP + 2;
const WM_SETHOTKEY: u32 = WM_APP + 3;
const WM_QUITAPP: u32 = WM_APP + 4;
const ID_OPEN: usize = 1;
const ID_QUIT: usize = 2;
const HOTKEY_ID: i32 = 1;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn existing_tray() -> HWND {
    let cls = wide(CLASS);
    unsafe { FindWindowW(cls.as_ptr(), std::ptr::null()) }
}

/// 깃털파인더 창 (없으면 null)
pub fn main_hwnd() -> HWND {
    MAIN.load(Ordering::SeqCst) as HWND
}

/// 클립보드 주인으로 쓸 창 (없으면 null)
pub fn owner_hwnd() -> HWND {
    let t = TRAY.load(Ordering::SeqCst);
    if t != 0 {
        return t as HWND;
    }
    MAIN.load(Ordering::SeqCst) as HWND
}

/// 처음 실행이면 true. 이미 떠 있으면 그 창을 불러오고(show) false
pub fn single_instance(show_existing: bool) -> bool {
    let name = wide("Local\\FeatherFind.Instance");
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
        if h.is_null() || GetLastError() == ERROR_ALREADY_EXISTS {
            if show_existing {
                // 앞의 프로그램이 알림 영역 창을 만들 때까지 잠깐 기다림
                for _ in 0..30 {
                    let t = existing_tray();
                    if !t.is_null() {
                        let mut pid = 0u32;
                        GetWindowThreadProcessId(t, &mut pid);
                        AllowSetForegroundWindow(pid);
                        PostMessageW(t, WM_SHOW, 0, 0);
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
            return false;
        }
        // 뮤텍스 손잡이는 닫지 않음 — 프로그램이 끝날 때까지 쥐고 있음
        let _ = h;
    }
    true
}

/// 떠 있는 깃털파인더가 끝날 때까지 기다림 (최대 `ms`)
pub fn wait_exit(ms: u64) {
    use windows_sys::Win32::System::Threading::OpenMutexW;
    let name = wide("Local\\FeatherFind.Instance");
    let start = std::time::Instant::now();
    loop {
        let h = unsafe { OpenMutexW(0x0010_0000 /* SYNCHRONIZE */, 0, name.as_ptr()) };
        if h.is_null() {
            return;
        }
        unsafe {
            CloseHandle(h);
        }
        if start.elapsed().as_millis() as u64 > ms {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

/// 떠 있는 깃털파인더를 끝냄 (설치·제거 때)
pub fn quit_existing() {
    let t = existing_tray();
    if !t.is_null() {
        unsafe {
            PostMessageW(t, WM_QUITAPP, 0, 0);
        }
    }
}

pub fn attach(cc: &eframe::CreationContext<'_>, st: &crate::settings::Settings) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(h) = cc.window_handle() {
        if let RawWindowHandle::Win32(w) = h.as_raw() {
            let hwnd = w.hwnd.get();
            MAIN.store(hwnd, Ordering::SeqCst);
            unsafe {
                // 윈도 11 둥근 모서리
                let pref: u32 = 2;
                windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(hwnd as HWND, 33, &pref as *const u32 as *const core::ffi::c_void, 4);
            }
        }
    }
    let _ = CTX.set(cc.egui_ctx.clone());
    let hotkey = st.hotkey;
    std::thread::Builder::new().name("알림 영역".into()).spawn(move || tray_thread(hotkey)).ok();
}

pub fn take_quit() -> bool {
    QUIT.load(Ordering::SeqCst)
}

pub fn take_shown() -> bool {
    SHOWN.swap(false, Ordering::SeqCst)
}

pub fn take_hide_req() -> bool {
    HIDE_REQ.swap(false, Ordering::SeqCst)
}

pub fn set_hotkey(on: bool) {
    let t = TRAY.load(Ordering::SeqCst);
    if t != 0 {
        unsafe {
            PostMessageW(t as HWND, WM_SETHOTKEY, on as usize, 0);
        }
    }
}

/// 다른 스레드에서: 알림 영역 창을 거쳐 화면 스레드가 창을 띄우게 함
pub fn request_show() {
    let t = TRAY.load(Ordering::SeqCst);
    if t != 0 {
        unsafe {
            PostMessageW(t as HWND, WM_SHOW, 0, 0);
        }
    }
}

pub fn show_main() {
    let h = MAIN.load(Ordering::SeqCst) as HWND;
    if h.is_null() {
        return;
    }
    unsafe {
        if IsIconic(h) != 0 {
            ShowWindow(h, SW_RESTORE);
        } else {
            ShowWindow(h, SW_SHOW);
        }
        SetForegroundWindow(h);
    }
    SHOWN.store(true, Ordering::SeqCst);
    if let Some(c) = CTX.get() {
        c.request_repaint();
    }
}

pub fn hide_main() {
    let h = MAIN.load(Ordering::SeqCst) as HWND;
    if !h.is_null() {
        unsafe {
            ShowWindow(h, SW_HIDE);
        }
    }
}

fn main_visible_front() -> bool {
    let h = MAIN.load(Ordering::SeqCst) as HWND;
    unsafe { !h.is_null() && IsWindowVisible(h) != 0 && GetForegroundWindow() == h && IsIconic(h) == 0 }
}

fn request_quit() {
    QUIT.store(true, Ordering::SeqCst);
    // 숨어 있어도 logic() 이 불리도록
    if let Some(c) = CTX.get() {
        c.request_repaint();
    }
    // 화면 쪽이 응답하지 않아도 6초 뒤에는 반드시 끝남 (설치·제거가 막히지 않게)
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(6));
        remove_tray();
        std::process::exit(0);
    });
}

unsafe fn tray_icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid
}

unsafe fn add_tray(hwnd: HWND) {
    let mut nid = tray_icon_data(hwnd);
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    let cx = GetSystemMetrics(SM_CXSMICON);
    let cy = GetSystemMetrics(SM_CYSMICON);
    nid.hIcon = LoadImageW(GetModuleHandleW(std::ptr::null()), 1 as _, IMAGE_ICON, cx, cy, LR_DEFAULTCOLOR) as HICON;
    let tip = wide("깃털파인더 — Ctrl+Alt+F");
    let n = tip.len().min(nid.szTip.len());
    nid.szTip[..n].copy_from_slice(&tip[..n]);
    Shell_NotifyIconW(NIM_ADD, &nid);
}

pub fn remove_tray() {
    let t = TRAY.load(Ordering::SeqCst);
    if t != 0 {
        unsafe {
            let nid = tray_icon_data(t as HWND);
            Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }
}

unsafe fn tray_menu(hwnd: HWND) {
    let m = CreatePopupMenu();
    let open = wide("깃털파인더 열기\tCtrl+Alt+F");
    let quit = wide("끝내기");
    AppendMenuW(m, MF_STRING, ID_OPEN, open.as_ptr());
    AppendMenuW(m, MF_SEPARATOR, 0, std::ptr::null());
    AppendMenuW(m, MF_STRING, ID_QUIT, quit.as_ptr());
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    TrackPopupMenu(m, TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, std::ptr::null());
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(m);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            if main_visible_front() {
                // 창이 보이는 동안 화면 쪽이 받아 캐시를 비우고 숨김
                HIDE_REQ.store(true, Ordering::SeqCst);
                match CTX.get() {
                    Some(c) => c.request_repaint(),
                    None => hide_main(),
                }
            } else {
                show_main();
            }
            0
        }
        WM_TRAY => {
            let ev = (lp as u32) & 0xFFFF;
            if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                show_main();
            } else if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
                tray_menu(hwnd);
            }
            0
        }
        WM_SHOW => {
            show_main();
            0
        }
        WM_SETHOTKEY => {
            UnregisterHotKey(hwnd, HOTKEY_ID);
            if wp != 0 {
                RegisterHotKey(hwnd, HOTKEY_ID, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, b'F' as u32);
            }
            0
        }
        WM_QUITAPP => {
            request_quit();
            0
        }
        WM_COMMAND => {
            match wp & 0xFFFF {
                ID_OPEN => show_main(),
                ID_QUIT => request_quit(),
                _ => {}
            }
            0
        }
        _ => {
            let tc = TASKBAR_CREATED.load(Ordering::Relaxed);
            if tc != 0 && msg == tc {
                // 탐색기가 다시 켜지면 아이콘도 다시
                add_tray(hwnd);
                return 0;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }
}

fn tray_thread(hotkey: bool) {
    unsafe {
        let cls = wide(CLASS);
        let inst = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: inst,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: cls.as_ptr(),
        };
        RegisterClassW(&wc);
        let title = wide("깃털파인더");
        // 보이지 않는 창 (알림 영역 메뉴가 제대로 닫히려면 메시지 전용 창이 아닌 보통 창이어야 함)
        let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW, cls.as_ptr(), title.as_ptr(), WS_POPUP, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
        if hwnd.is_null() {
            return;
        }
        TRAY.store(hwnd as isize, Ordering::SeqCst);
        TASKBAR_CREATED.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), Ordering::Relaxed);
        add_tray(hwnd);
        if hotkey && RegisterHotKey(hwnd, HOTKEY_ID, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, b'F' as u32) == 0 {
            crate::platform::log("Ctrl+Alt+F 단축키를 다른 프로그램이 쓰고 있음");
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
