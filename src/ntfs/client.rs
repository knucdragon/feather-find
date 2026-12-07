//! 고속 색인 도우미와 이야기하는 쪽 (보통 권한의 깃털 찾기)

use super::helper::{self, PipeIo, CLIENT_ACCESS, PIPE_NAME, SERVICE_NAME};
use super::mft::{Item, Listing};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Pipes::*;
use windows_sys::Win32::System::Services::*;

pub enum Since {
    /// 바뀐 경로들, 다음 위치
    Paths(Vec<String>, i64),
    /// 저널이 바뀌었거나 너무 오래됨 → 처음부터 다시 읽어야 함
    Reset,
}

/// 도우미 서비스가 등록되어 있나
pub fn installed() -> bool {
    unsafe {
        let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return false;
        }
        let name = helper::wide(SERVICE_NAME);
        let svc = OpenServiceW(scm, name.as_ptr(), SERVICE_QUERY_STATUS);
        let ok = !svc.is_null();
        if ok {
            CloseServiceHandle(svc);
        }
        CloseServiceHandle(scm);
        ok
    }
}

fn start_service() -> bool {
    unsafe {
        let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return false;
        }
        let name = helper::wide(SERVICE_NAME);
        let svc = OpenServiceW(scm, name.as_ptr(), SERVICE_START | SERVICE_QUERY_STATUS);
        let ok = if svc.is_null() {
            false
        } else {
            let r = StartServiceW(svc, 0, null()) != 0 || GetLastError() == ERROR_SERVICE_ALREADY_RUNNING;
            CloseServiceHandle(svc);
            r
        };
        CloseServiceHandle(scm);
        ok
    }
}

struct Conn {
    h: HANDLE,
    r: BufReader<PipeIo>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.h) };
    }
}

impl Conn {
    fn send(&mut self, line: &str) -> io::Result<()> {
        let mut w = PipeIo(self.h);
        w.write_all(line.as_bytes())?;
        w.write_all(b"\n")
    }
    fn line(&mut self) -> io::Result<String> {
        let mut s = String::new();
        if self.r.read_line(&mut s)? == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "도우미가 연결을 끊음"));
        }
        Ok(s.trim_end_matches(['\r', '\n']).to_string())
    }
}

/// 도우미에 붙음 (꺼져 있으면 켬). 진짜 서비스(세션 0)인지 확인
fn connect() -> Result<Conn, String> {
    let name = helper::wide(PIPE_NAME);
    let t0 = Instant::now();
    let mut started = false;
    loop {
        // 도우미가 우리 권한으로 무엇을 하지 못하게 '확인용' 수준만 허락
        const SECURITY_SQOS_PRESENT: u32 = 0x0010_0000;
        const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;
        let h = unsafe { CreateFileW(name.as_ptr(), CLIENT_ACCESS, 0, null(), OPEN_EXISTING, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, null_mut()) };
        if h != INVALID_HANDLE_VALUE {
            // 진짜 도우미가 만든 파이프인가: 주인이 SYSTEM 또는 관리자 그룹 (보통 사용자가 먼저 같은 이름을 만들 수 없음)
            if !owned_by_system(h) {
                unsafe { CloseHandle(h) };
                return Err("도우미가 아닌 프로그램이 같은 이름을 쓰고 있음".into());
            }
            return Ok(Conn { h, r: BufReader::with_capacity(1 << 20, PipeIo(h)) });
        }
        let e = unsafe { GetLastError() };
        if t0.elapsed() > Duration::from_secs(10) {
            return Err(format!("도우미에 연결하지 못함 ({e})"));
        }
        if e == ERROR_PIPE_BUSY {
            unsafe { WaitNamedPipeW(name.as_ptr(), 2000) };
            continue;
        }
        if !started {
            if !start_service() {
                return Err("도우미를 켤 수 없음 (설치되어 있지 않음)".into());
            }
            started = true;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn owned_by_system(h: HANDLE) -> bool {
    use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, GetSecurityInfo, SE_KERNEL_OBJECT};
    use windows_sys::Win32::Security::{OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
    let mut owner: PSID = null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    let r = unsafe { GetSecurityInfo(h, SE_KERNEL_OBJECT, OWNER_SECURITY_INFORMATION, &mut owner, null_mut(), null_mut(), null_mut(), &mut sd) };
    if r != 0 || owner.is_null() {
        return false;
    }
    let mut sp: windows_sys::core::PWSTR = null_mut();
    let mut ok = false;
    if unsafe { ConvertSidToStringSidW(owner, &mut sp) } != 0 && !sp.is_null() {
        let mut n = 0;
        while unsafe { *sp.add(n) } != 0 {
            n += 1;
        }
        let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(sp, n) });
        ok = s == "S-1-5-18" || s == "S-1-5-32-544";
        unsafe { LocalFree(sp as _) };
    }
    unsafe { LocalFree(sd as _) };
    ok
}

/// 도우미 판(주고받는 방식)
pub fn hello() -> Result<u32, String> {
    let mut c = connect()?;
    c.send("HELLO").map_err(|e| e.to_string())?;
    let l = c.line().map_err(|e| e.to_string())?;
    l.strip_prefix("OK FFH ").and_then(|v| v.trim().parse().ok()).ok_or_else(|| format!("이상한 대답: {l}"))
}

fn read_u32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}
fn read_u64(r: &mut impl Read) -> io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

/// 드라이브 전체 목록 + (저널 번호, 읽기 전 위치)
pub fn list(letter: char, cancel: &AtomicBool, progress: impl Fn(u64)) -> Result<(Listing, u64, i64), String> {
    let mut c = connect()?;
    c.send(&format!("LIST {letter}")).map_err(|e| e.to_string())?;
    let r = &mut c.r;
    let mut tag = [0u8; 1];
    r.read_exact(&mut tag).map_err(|e| e.to_string())?;
    if tag[0] == b'E' {
        let mut lb = [0u8; 2];
        r.read_exact(&mut lb).map_err(|e| e.to_string())?;
        let mut m = vec![0u8; u16::from_le_bytes(lb) as usize];
        r.read_exact(&mut m).map_err(|e| e.to_string())?;
        return Err(String::from_utf8_lossy(&m).into_owned());
    }
    if tag[0] != b'K' {
        return Err("이상한 대답".into());
    }
    let io_err = |e: io::Error| e.to_string();
    let jid = read_u64(r).map_err(io_err)?;
    let next = read_u64(r).map_err(io_err)? as i64;
    let count = read_u64(r).map_err(io_err)?;
    let mut l = Listing::default();
    l.items.reserve(count.min(10_000_000) as usize);
    let mut name = Vec::with_capacity(256);
    let mut k = 0u64;
    loop {
        let recno = read_u32(r).map_err(io_err)?;
        if recno == u32::MAX {
            break;
        }
        let parent = read_u32(r).map_err(io_err)?;
        let attrs = read_u32(r).map_err(io_err)?;
        let reparse_tag = read_u32(r).map_err(io_err)?;
        let size = read_u64(r).map_err(io_err)?;
        let mtime = read_u64(r).map_err(io_err)?;
        let mut nl = [0u8; 2];
        r.read_exact(&mut nl).map_err(io_err)?;
        name.resize(u16::from_le_bytes(nl) as usize, 0);
        r.read_exact(&mut name).map_err(io_err)?;
        let s = String::from_utf8_lossy(&name);
        l.push(Item { recno, parent, attrs, reparse_tag, size, mtime, name_off: 0, name_len: 0 }, &s);
        k += 1;
        if k % 50_000 == 0 {
            progress(k);
            if cancel.load(Ordering::Relaxed) {
                return Err("멈춤".into());
            }
        }
    }
    Ok((l, jid, next))
}

/// 지금 저널 (번호, 다음 위치)
pub fn usn(letter: char) -> Result<(u64, i64), String> {
    let mut c = connect()?;
    c.send(&format!("USN {letter}")).map_err(|e| e.to_string())?;
    let l = c.line().map_err(|e| e.to_string())?;
    let mut it = l.split_ascii_whitespace();
    match (it.next(), it.next().and_then(|s| s.parse().ok()), it.next().and_then(|s| s.parse().ok())) {
        (Some("OK"), Some(id), Some(next)) => Ok((id, next)),
        _ => Err(l),
    }
}

/// `from` 뒤로 바뀐 경로들
pub fn since(letter: char, id: u64, from: i64) -> Result<Since, String> {
    let mut c = connect()?;
    c.send(&format!("SINCE {letter} {id} {from}")).map_err(|e| e.to_string())?;
    let mut paths = Vec::new();
    loop {
        let l = c.line().map_err(|e| e.to_string())?;
        if let Some(p) = l.strip_prefix("P\t") {
            paths.push(p.to_string());
        } else if let Some(n) = l.strip_prefix("END ") {
            return Ok(Since::Paths(paths, n.trim().parse().unwrap_or(from)));
        } else if l == "RESET" {
            return Ok(Since::Reset);
        } else {
            return Err(l);
        }
    }
}

/// 깃털 찾기를 지우는 중임을 알림 → 도우미가 실행 파일이 없어진 뒤 스스로 정리
pub fn bye() {
    if !installed() {
        return;
    }
    if let Ok(mut c) = connect() {
        let _ = c.send("BYE");
        let _ = c.line();
    }
}

/// 관리자 권한으로 이 프로그램을 실행 (사용자 계정 컨트롤 확인 창이 뜸) → 끝난 코드
pub fn run_elevated(params: &str) -> Result<u32, String> {
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SEE_MASK_NO_CONSOLE, SHELLEXECUTEINFOW};
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let file = helper::wide(&exe.to_string_lossy());
    let verb = helper::wide("runas");
    let p = helper::wide(params);
    let mut sei: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    sei.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NO_CONSOLE;
    sei.hwnd = crate::win::owner_hwnd();
    sei.lpVerb = verb.as_ptr();
    sei.lpFile = file.as_ptr();
    sei.lpParameters = p.as_ptr();
    sei.nShow = 0;
    if unsafe { ShellExecuteExW(&mut sei) } == 0 {
        let e = unsafe { GetLastError() };
        return Err(if e == ERROR_CANCELLED { "관리자 승인을 취소함".into() } else { format!("관리자 권한으로 실행하지 못함 ({e})") });
    }
    if sei.hProcess.is_null() {
        return Err("실행 결과를 알 수 없음".into());
    }
    let mut code = 1u32;
    unsafe {
        WaitForSingleObject(sei.hProcess, INFINITE);
        GetExitCodeProcess(sei.hProcess, &mut code);
        CloseHandle(sei.hProcess);
    }
    Ok(code)
}

/// 지금 사용자의 프로필 폴더 이름 (C:\Users\<이것>) — 다른 사용자 폴더를 색인에서 뺄 때 씀
pub fn my_profile_name() -> Option<String> {
    helper::current_sid().and_then(|s| helper::profile_name_of(&s)).or_else(|| {
        std::env::var("USERPROFILE").ok().and_then(|p| p.trim_end_matches('\\').rsplit('\\').next().map(str::to_string))
    })
}
