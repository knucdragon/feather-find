//! 고속 색인 도우미 (윈도 서비스) — 관리자 권한으로 NTFS 디스크 목록·변경 기록을 읽어 넘겨줌
//!
//! - 설치: `FeatherFind.exe --helper-install <깃털 찾기 경로>` (관리자) → `C:\Program Files\FeatherFind\FeatherFindHelper.exe`
//!   로 복사(사용자가 바꿀 수 없는 곳)하고 서비스 등록. 일반 사용자도 서비스를 켤 수 있게 권한을 줌
//! - 실행: 필요할 때 프로그램이 켜고, 5분 동안 요청이 없으면 스스로 꺼짐
//! - 받는 요청: 드라이브 문자 하나뿐 (`LIST C`, `USN C`, `SINCE C <저널> <위치>`, `HELLO`, `BYE`)
//! - 지움: 깃털 찾기를 지우면(`BYE` 후 실행 파일이 없어지면) 스스로 서비스·파일·레지스트리를 정리함

use super::mft::{self, Volume};
use super::usn;
use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Write};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicUsize, Ordering};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Ioctl::*;
use windows_sys::Win32::System::Pipes::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Services::*;
use windows_sys::Win32::System::IO::DeviceIoControl;

pub const SERVICE_NAME: &str = "FeatherFindHelper";
pub const DISPLAY_NAME: &str = "깃털 찾기 고속 색인 도우미";
pub const PIPE_NAME: &str = r"\\.\pipe\FeatherFind.Helper";
/// 주고받는 방식이 바뀌면 올림 (낮은 도우미는 다시 설치 안내)
pub const PROTO: u32 = 1;
const REG_KEY: &str = r"SOFTWARE\FeatherFind\Helper";
/// 인증된 사용자: 읽기 + 쓰기(자료만) — 파이프 인스턴스 만들기(APPEND)는 주지 않음
pub const CLIENT_ACCESS: u32 = 0x0012_008B;
const PIPE_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x0012019B;;;AU)";
/// 서비스: 인증된 사용자도 켜기·상태 보기
const SERVICE_SDDL: &str = "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCSWLORPRC;;;AU)";
const IDLE_SECS: u64 = 300;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn last_err(what: &str) -> String {
    let e = io::Error::last_os_error();
    format!("{what}: {e}")
}

fn now_secs() -> u64 {
    crate::index::now_secs()
}

// ───────────── 드라이브 읽기 ─────────────

pub struct WinVol {
    h: HANDLE,
}

impl WinVol {
    pub fn open(letter: char) -> io::Result<WinVol> {
        let p = wide(&format!(r"\\.\{letter}:"));
        let h = unsafe {
            CreateFileW(p.as_ptr(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, null(), OPEN_EXISTING, 0, null_mut())
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(WinVol { h })
    }
}

impl Drop for WinVol {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.h) };
    }
}

impl Volume for WinVol {
    /// 드라이브는 섹터(최대 4KB) 단위로만 읽히므로 맞춰 읽고 필요한 만큼 떼어 줌
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> io::Result<()> {
        const AL: u64 = 4096;
        let start = off / AL * AL;
        let end = (off + buf.len() as u64).div_ceil(AL) * AL;
        if start == off && end == off + buf.len() as u64 {
            return self.read_raw(start, buf);
        }
        let mut tmp = vec![0u8; (end - start) as usize];
        self.read_raw(start, &mut tmp)?;
        let s = (off - start) as usize;
        let len = buf.len();
        buf.copy_from_slice(&tmp[s..s + len]);
        Ok(())
    }
}

impl WinVol {
    fn read_raw(&mut self, start: u64, target: &mut [u8]) -> io::Result<()> {
        let mut done = 0usize;
        while done < target.len() {
            let mut ov: windows_sys::Win32::System::IO::OVERLAPPED = unsafe { std::mem::zeroed() };
            let pos = start + done as u64;
            ov.Anonymous.Anonymous.Offset = pos as u32;
            ov.Anonymous.Anonymous.OffsetHigh = (pos >> 32) as u32;
            let want = (target.len() - done).min(16 * 1024 * 1024) as u32;
            let mut got = 0u32;
            let ok = unsafe { ReadFile(self.h, target[done..].as_mut_ptr(), want, &mut got, &mut ov) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            if got == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "드라이브 끝"));
            }
            done += got as usize;
        }
        Ok(())
    }
}

fn is_ntfs(letter: char) -> bool {
    let root = wide(&format!("{letter}:\\"));
    let mut fs = [0u16; 32];
    let ok = unsafe { GetVolumeInformationW(root.as_ptr(), null_mut(), 0, null_mut(), null_mut(), null_mut(), fs.as_mut_ptr(), fs.len() as u32) };
    ok != 0 && String::from_utf16_lossy(&fs[..fs.iter().position(|&c| c == 0).unwrap_or(0)]).eq_ignore_ascii_case("NTFS")
}

/// (저널 번호, 다음 위치, 가장 오래된 위치). 저널이 없으면 만듦
fn journal(v: &WinVol) -> io::Result<(u64, i64, i64)> {
    let mut d: USN_JOURNAL_DATA_V0 = unsafe { std::mem::zeroed() };
    let mut got = 0u32;
    let q = |d: &mut USN_JOURNAL_DATA_V0, got: &mut u32| unsafe {
        DeviceIoControl(v.h, FSCTL_QUERY_USN_JOURNAL, null(), 0, d as *mut _ as *mut _, std::mem::size_of::<USN_JOURNAL_DATA_V0>() as u32, got, null_mut())
    };
    if q(&mut d, &mut got) == 0 {
        let e = unsafe { GetLastError() };
        if e != ERROR_JOURNAL_NOT_ACTIVE && e != ERROR_JOURNAL_DELETE_IN_PROGRESS {
            return Err(io::Error::from_raw_os_error(e as i32));
        }
        // 변경 기록이 꺼진 드라이브: 32MB 로 켬 (윈도 검색 등도 쓰는 표준 기능)
        let c = CREATE_USN_JOURNAL_DATA { MaximumSize: 32 * 1024 * 1024, AllocationDelta: 8 * 1024 * 1024 };
        let ok = unsafe {
            DeviceIoControl(v.h, FSCTL_CREATE_USN_JOURNAL, &c as *const _ as *const _, std::mem::size_of::<CREATE_USN_JOURNAL_DATA>() as u32, null_mut(), 0, &mut got, null_mut())
        };
        if ok == 0 || q(&mut d, &mut got) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok((d.UsnJournalID, d.NextUsn, d.FirstUsn))
}

/// 저널을 `from` 부터 지금까지 읽음
fn read_journal(v: &WinVol, id: u64, from: i64, until: i64, mut each: impl FnMut(usn::Change)) -> io::Result<i64> {
    let mut start = from;
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        if start >= until {
            return Ok(start);
        }
        let rq = READ_USN_JOURNAL_DATA_V0 { StartUsn: start, ReasonMask: 0xFFFF_FFFF, ReturnOnlyOnClose: 0, Timeout: 0, BytesToWaitFor: 0, UsnJournalID: id };
        let mut got = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                v.h,
                FSCTL_READ_USN_JOURNAL,
                &rq as *const _ as *const _,
                std::mem::size_of::<READ_USN_JOURNAL_DATA_V0>() as u32,
                buf.as_mut_ptr() as *mut _,
                buf.len() as u32,
                &mut got,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let (next, changes) = usn::parse(&buf[..got as usize]);
        let empty = changes.is_empty();
        for c in changes {
            each(c);
        }
        if empty || next <= start {
            return Ok(next.max(start));
        }
        start = next;
    }
}

/// 파일 번호 → 지금 경로 (`C:\…`). 지워졌으면 None
struct Resolver {
    hint: HANDLE,
    cache: HashMap<u64, Option<String>>,
}

impl Resolver {
    fn new(letter: char) -> io::Result<Resolver> {
        let p = wide(&format!("{letter}:\\"));
        let h = unsafe {
            CreateFileW(p.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, null_mut())
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Resolver { hint: h, cache: HashMap::new() })
    }

    fn path(&mut self, frn: u64) -> Option<String> {
        if let Some(p) = self.cache.get(&frn) {
            return p.clone();
        }
        let r = self.lookup(frn);
        if self.cache.len() > 200_000 {
            self.cache.clear();
        }
        self.cache.insert(frn, r.clone());
        r
    }

    fn lookup(&self, frn: u64) -> Option<String> {
        let mut id: FILE_ID_DESCRIPTOR = unsafe { std::mem::zeroed() };
        id.dwSize = std::mem::size_of::<FILE_ID_DESCRIPTOR>() as u32;
        id.Type = FileIdType;
        id.Anonymous.FileId = frn as i64;
        let h = unsafe {
            OpenFileById(self.hint, &id, FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, null(), FILE_FLAG_BACKUP_SEMANTICS)
        };
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut n = unsafe { GetFinalPathNameByHandleW(h, buf.as_mut_ptr(), buf.len() as u32, 0) } as usize;
        if n >= buf.len() {
            buf.resize(n + 1, 0);
            n = unsafe { GetFinalPathNameByHandleW(h, buf.as_mut_ptr(), buf.len() as u32, 0) } as usize;
        }
        unsafe { CloseHandle(h) };
        if n == 0 || n >= buf.len() {
            return None;
        }
        let s = String::from_utf16_lossy(&buf[..n]);
        Some(s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s))
    }
}

impl Drop for Resolver {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.hint) };
    }
}

// ───────────── 요청 처리 ─────────────

fn parse_letter(s: Option<&str>) -> Option<char> {
    let s = s?;
    let mut it = s.chars();
    let c = it.next()?.to_ascii_uppercase();
    (it.next().is_none() && c.is_ascii_uppercase()).then_some(c)
}

fn write_line(w: &mut impl Write, s: &str) -> io::Result<()> {
    w.write_all(s.as_bytes())?;
    w.write_all(b"\n")?;
    w.flush()
}

/// 한 요청 처리. 연결을 끊어야 하면 Err
/// `user`: 요청한 사용자의 프로필 폴더 이름 — 다른 사용자 폴더 안 이름은 보내지 않음
pub fn handle_request(line: &str, w: &mut impl Write, user: Option<&str>) -> io::Result<()> {
    let mut it = line.split_ascii_whitespace();
    let cmd = it.next().unwrap_or("");
    match cmd {
        "HELLO" => write_line(w, &format!("OK FFH {PROTO}")),
        "LIST" => {
            let Some(letter) = parse_letter(it.next()) else { return write_err_bin(w, "드라이브 문자가 이상함") };
            if !is_ntfs(letter) {
                return write_err_bin(w, "NTFS 드라이브가 아님");
            }
            let mut vol = match WinVol::open(letter) {
                Ok(v) => v,
                Err(e) => return write_err_bin(w, &format!("드라이브를 열 수 없음: {e}")),
            };
            // 목록을 읽기 전 저널 위치 (읽는 동안 바뀐 것은 다음 따라잡기에서 다시 맞춤)
            let (jid, next) = journal(&vol).map(|(a, b, _)| (a, b)).unwrap_or((0, 0));
            let listing = match mft::read_all(&mut vol, |_| touch()) {
                Ok(l) => l,
                Err(e) => return write_err_bin(w, &format!("디스크 목록을 읽지 못함: {e}")),
            };
            let keep = super::visible(&listing, user);
            let count = keep.iter().filter(|&&k| k).count();
            let mut out = io::BufWriter::with_capacity(1 << 20, w);
            out.write_all(b"K")?;
            out.write_all(&jid.to_le_bytes())?;
            out.write_all(&next.to_le_bytes())?;
            out.write_all(&(count as u64).to_le_bytes())?;
            for (k, x) in listing.items.iter().enumerate() {
                if !keep[k] {
                    continue;
                }
                let name = listing.name(x).as_bytes();
                out.write_all(&x.recno.to_le_bytes())?;
                out.write_all(&x.parent.to_le_bytes())?;
                out.write_all(&x.attrs.to_le_bytes())?;
                out.write_all(&x.reparse_tag.to_le_bytes())?;
                out.write_all(&x.size.to_le_bytes())?;
                out.write_all(&x.mtime.to_le_bytes())?;
                out.write_all(&(name.len() as u16).to_le_bytes())?;
                out.write_all(name)?;
                if k % 65536 == 0 {
                    touch();
                }
            }
            out.write_all(&u32::MAX.to_le_bytes())?;
            out.flush()
        }
        "USN" => {
            let Some(letter) = parse_letter(it.next()) else { return write_line(w, "ERR 드라이브 문자가 이상함") };
            match WinVol::open(letter).and_then(|v| journal(&v)) {
                Ok((id, next, _)) => write_line(w, &format!("OK {id} {next}")),
                Err(e) => write_line(w, &format!("ERR {e}")),
            }
        }
        "SINCE" => {
            let Some(letter) = parse_letter(it.next()) else { return write_line(w, "ERR 드라이브 문자가 이상함") };
            let id: u64 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let from: i64 = it.next().and_then(|s| s.parse().ok()).unwrap_or(-1);
            let vol = match WinVol::open(letter) {
                Ok(v) => v,
                Err(e) => return write_line(w, &format!("ERR {e}")),
            };
            let (jid, next, first) = match journal(&vol) {
                Ok(x) => x,
                Err(e) => return write_line(w, &format!("ERR {e}")),
            };
            if jid != id || from < first || from > next {
                return write_line(w, "RESET");
            }
            let mut res = match Resolver::new(letter) {
                Ok(r) => r,
                Err(e) => return write_line(w, &format!("ERR {e}")),
            };
            let mut paths: Vec<String> = Vec::new();
            let mut seen: HashSet<(u64, String)> = HashSet::new();
            let mut too_many = false;
            let r = read_journal(&vol, jid, from, next, |c| {
                if too_many {
                    return;
                }
                // 같은 파일의 같은 이름은 한 번만 (지금 상태를 다시 읽으므로 충분)
                if !seen.insert((c.parent & 0x0000_FFFF_FFFF_FFFF, c.name.clone())) {
                    return;
                }
                if seen.len() > 400_000 {
                    too_many = true;
                    return;
                }
                if let Some(dir) = res.path(c.parent) {
                    let mut p = dir;
                    if !p.ends_with('\\') {
                        p.push('\\');
                    }
                    p.push_str(&c.name);
                    if !super::other_users_path(&p, user) {
                        paths.push(p);
                    }
                }
                touch();
            });
            match r {
                Err(e) => write_line(w, &format!("ERR {e}")),
                Ok(_) if too_many => write_line(w, "RESET"),
                Ok(_) => {
                    let mut out = io::BufWriter::new(w);
                    for p in paths {
                        out.write_all(b"P\t")?;
                        out.write_all(p.replace(['\n', '\r'], " ").as_bytes())?;
                        out.write_all(b"\n")?;
                    }
                    write_line(&mut out, &format!("END {next}"))
                }
            }
        }
        "BYE" => {
            // 깃털 찾기를 지우는 중: 실행 파일이 없어지면 스스로 정리
            if !BYE.swap(true, Ordering::SeqCst) {
                std::thread::spawn(|| {
                    for _ in 0..90 {
                        std::thread::sleep(std::time::Duration::from_secs(2));
                        if !any_client_exists() {
                            self_remove();
                            stop_server();
                            return;
                        }
                    }
                    BYE.store(false, Ordering::SeqCst);
                });
            }
            write_line(w, "OK")
        }
        _ => write_line(w, "ERR 모르는 요청"),
    }
}

fn write_err_bin(w: &mut impl Write, m: &str) -> io::Result<()> {
    let b = m.as_bytes();
    w.write_all(b"E")?;
    w.write_all(&(b.len().min(60000) as u16).to_le_bytes())?;
    w.write_all(&b[..b.len().min(60000)])?;
    w.flush()
}

// ───────────── 파이프 ─────────────

pub struct PipeIo(pub HANDLE);

impl io::Read for PipeIo {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut got = 0u32;
        let ok = unsafe { ReadFile(self.0, buf.as_mut_ptr(), buf.len().min(1 << 30) as u32, &mut got, null_mut()) };
        if ok == 0 {
            let e = unsafe { GetLastError() };
            if e == ERROR_BROKEN_PIPE || e == ERROR_PIPE_NOT_CONNECTED {
                return Ok(0);
            }
            if e != ERROR_MORE_DATA {
                return Err(io::Error::from_raw_os_error(e as i32));
            }
        }
        Ok(got as usize)
    }
}

impl io::Write for PipeIo {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut put = 0u32;
        let ok = unsafe { WriteFile(self.0, buf.as_ptr(), buf.len().min(1 << 30) as u32, &mut put, null_mut()) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(put as usize)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// SDDL → 보안 특성 (프로세스가 끝날 때까지 둠)
pub fn security_attrs(sddl: &str) -> Option<SECURITY_ATTRIBUTES> {
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    let w = wide(sddl);
    let ok = unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(w.as_ptr(), SDDL_REVISION_1, &mut sd, null_mut()) };
    if ok == 0 {
        return None;
    }
    Some(SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 })
}

static STOP: AtomicBool = AtomicBool::new(false);
static BYE: AtomicBool = AtomicBool::new(false);
static LAST: AtomicU64 = AtomicU64::new(0);
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static STATUS: AtomicIsize = AtomicIsize::new(0);

fn touch() {
    LAST.store(now_secs(), Ordering::Relaxed);
}

/// 서버를 멈춤 — 연결을 기다리는 곳을 깨우려고 자기 파이프에 한 번 붙음
fn stop_server() {
    STOP.store(true, Ordering::SeqCst);
    let p = wide(PIPE_NAME);
    let h = unsafe { CreateFileW(p.as_ptr(), CLIENT_ACCESS, 0, null(), OPEN_EXISTING, 0, null_mut()) };
    if h != INVALID_HANDLE_VALUE {
        unsafe { CloseHandle(h) };
    }
}

/// 파이프 서버 (서비스 안, 또는 시험용으로 직접)
pub fn serve() -> Result<(), String> {
    let sa = security_attrs(PIPE_SDDL).ok_or_else(|| last_err("보안 설정"))?;
    let name = wide(PIPE_NAME);
    touch();
    {
        std::thread::spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_secs(15));
            if STOP.load(Ordering::SeqCst) {
                return;
            }
            if ACTIVE.load(Ordering::SeqCst) == 0 && !BYE.load(Ordering::SeqCst) && now_secs().saturating_sub(LAST.load(Ordering::Relaxed)) > IDLE_SECS {
                stop_server();
                return;
            }
        });
    }
    let mut first = true;
    loop {
        if STOP.load(Ordering::SeqCst) {
            return Ok(());
        }
        let open = PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
        let h = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                open,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                1 << 20,
                64 * 1024,
                0,
                &sa,
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(last_err("파이프 만들기"));
        }
        first = false;
        let ok = unsafe { ConnectNamedPipe(h, null_mut()) } != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
        if !ok || STOP.load(Ordering::SeqCst) {
            unsafe { CloseHandle(h) };
            continue;
        }
        touch();
        ACTIVE.fetch_add(1, Ordering::SeqCst);
        let hv = h as usize;
        std::thread::spawn(move || {
            let h = hv as HANDLE;
            let user = client_profile_name(h);
            let mut r = BufReader::new(PipeIo(h));
            let mut w = PipeIo(h);
            let mut line = String::new();
            loop {
                line.clear();
                match (&mut r).take(4096).read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                touch();
                if handle_request(line.trim(), &mut w, user.as_deref()).is_err() {
                    break;
                }
                touch();
            }
            unsafe {
                FlushFileBuffers(h);
                DisconnectNamedPipe(h);
                CloseHandle(h);
            }
            ACTIVE.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

use std::io::Read as _;

// ───────────── 사용자 확인 ─────────────

/// 토큰의 사용자 SID 글 (S-1-5-21-…)
pub fn token_sid(tok: HANDLE) -> Option<String> {
    let mut len = 0u32;
    unsafe { GetTokenInformation(tok, TokenUser, null_mut(), 0, &mut len) };
    if len == 0 || len > 4096 {
        return None;
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    if unsafe { GetTokenInformation(tok, TokenUser, buf.as_mut_ptr() as *mut _, len, &mut len) } == 0 {
        return None;
    }
    let tu = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let mut sp: windows_sys::core::PWSTR = null_mut();
    if unsafe { ConvertSidToStringSidW(tu.User.Sid, &mut sp) } == 0 || sp.is_null() {
        return None;
    }
    let mut n = 0;
    while unsafe { *sp.add(n) } != 0 {
        n += 1;
    }
    let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(sp, n) });
    unsafe { LocalFree(sp as _) };
    Some(s)
}

/// 지금 프로세스 사용자의 SID
pub fn current_sid() -> Option<String> {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut tok: HANDLE = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) } == 0 {
        return None;
    }
    let s = token_sid(tok);
    unsafe { CloseHandle(tok) };
    s
}

/// SID → 프로필 폴더 이름 (C:\Users\<이것>)
pub fn profile_name_of(sid: &str) -> Option<String> {
    let key = wide(&format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\{sid}"));
    let val = wide("ProfileImagePath");
    let mut buf = vec![0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), val.as_ptr(), RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND, null_mut(), buf.as_mut_ptr() as *mut _, &mut len) };
    if r != 0 {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
    let p = String::from_utf16_lossy(&buf[..n]);
    p.trim_end_matches('\\').rsplit('\\').next().map(str::to_string).filter(|s| !s.is_empty())
}

/// 파이프로 붙은 사용자의 프로필 폴더 이름
fn client_profile_name(pipe: HANDLE) -> Option<String> {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};
    if unsafe { ImpersonateNamedPipeClient(pipe) } == 0 {
        return None;
    }
    let mut tok: HANDLE = null_mut();
    let ok = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut tok) } != 0;
    unsafe { RevertToSelf() };
    if !ok {
        return None;
    }
    let sid = token_sid(tok);
    unsafe { CloseHandle(tok) };
    profile_name_of(&sid?)
}

// ───────────── 서비스 ─────────────

fn set_status(state: u32, exit: u32) {
    let h = STATUS.load(Ordering::SeqCst) as SERVICE_STATUS_HANDLE;
    if h.is_null() {
        return;
    }
    let st = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING { SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN } else { 0 },
        dwWin32ExitCode: exit,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: if state == SERVICE_RUNNING || state == SERVICE_STOPPED { 0 } else { 5000 },
    };
    unsafe { SetServiceStatus(h, &st) };
}

unsafe extern "system" fn ctrl_handler(ctrl: u32, _ev: u32, _data: *mut core::ffi::c_void, _ctx: *mut core::ffi::c_void) -> u32 {
    match ctrl {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            set_status(SERVICE_STOP_PENDING, 0);
            std::thread::spawn(stop_server);
            NO_ERROR
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR,
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut windows_sys::core::PWSTR) {
    let name = wide(SERVICE_NAME);
    let h = unsafe { RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(ctrl_handler), null()) };
    STATUS.store(h as isize, Ordering::SeqCst);
    set_status(SERVICE_RUNNING, 0);
    // 깃털 찾기가 모두 지워졌으면 스스로 정리하고 끝냄
    if !any_client_exists() {
        self_remove();
        set_status(SERVICE_STOPPED, 0);
        return;
    }
    let r = serve();
    set_status(SERVICE_STOPPED, if r.is_ok() { 0 } else { 1 });
}

/// `--helper-service` (서비스 관리자가 띄움)
pub fn run_service() -> i32 {
    let mut name = wide(SERVICE_NAME);
    let table = [SERVICE_TABLE_ENTRYW { lpServiceName: name.as_mut_ptr(), lpServiceProc: Some(service_main) }, SERVICE_TABLE_ENTRYW::default()];
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        return 1;
    }
    0
}

// ───────────── 설치·지우기 ─────────────

pub fn program_dir() -> std::path::PathBuf {
    let base = std::env::var_os("ProgramW6432").or_else(|| std::env::var_os("ProgramFiles")).unwrap_or_else(|| r"C:\Program Files".into());
    std::path::Path::new(&base).join("FeatherFind")
}

pub fn helper_exe() -> std::path::PathBuf {
    program_dir().join("FeatherFindHelper.exe")
}

struct Sc(SC_HANDLE);
impl Drop for Sc {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseServiceHandle(self.0) };
        }
    }
}

fn stop_and_wait(svc: SC_HANDLE) {
    let mut st: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    unsafe { ControlService(svc, SERVICE_CONTROL_STOP, &mut st) };
    for _ in 0..50 {
        if unsafe { QueryServiceStatus(svc, &mut st) } == 0 || st.dwCurrentState == SERVICE_STOPPED {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

fn reg_clients() -> Vec<String> {
    let key = wide(REG_KEY);
    let val = wide("Clients");
    let mut hk: HKEY = null_mut();
    if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, key.as_ptr(), 0, KEY_READ | KEY_WOW64_64KEY, &mut hk) } != 0 {
        return Vec::new();
    }
    let mut ty = 0u32;
    let mut len = 0u32;
    unsafe { RegQueryValueExW(hk, val.as_ptr(), null(), &mut ty, null_mut(), &mut len) };
    let mut buf = vec![0u16; (len as usize / 2) + 2];
    let mut blen = (buf.len() * 2) as u32;
    let ok = unsafe { RegQueryValueExW(hk, val.as_ptr(), null(), &mut ty, buf.as_mut_ptr() as *mut u8, &mut blen) } == 0;
    unsafe { RegCloseKey(hk) };
    if !ok || ty != REG_MULTI_SZ {
        return Vec::new();
    }
    buf.split(|&c| c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
}

fn reg_set_clients(list: &[String]) -> Result<(), String> {
    let key = wide(REG_KEY);
    let mut hk: HKEY = null_mut();
    let r = unsafe { RegCreateKeyExW(HKEY_LOCAL_MACHINE, key.as_ptr(), 0, null(), 0, KEY_WRITE | KEY_WOW64_64KEY, null(), &mut hk, null_mut()) };
    if r != 0 {
        return Err(format!("레지스트리를 쓸 수 없음 ({r})"));
    }
    let mut data: Vec<u16> = Vec::new();
    for s in list {
        data.extend(s.encode_utf16());
        data.push(0);
    }
    data.push(0);
    let val = wide("Clients");
    let ver = wide("Proto");
    unsafe {
        RegSetValueExW(hk, val.as_ptr(), 0, REG_MULTI_SZ, data.as_ptr() as *const u8, (data.len() * 2) as u32);
        RegSetValueExW(hk, ver.as_ptr(), 0, REG_DWORD, &PROTO as *const u32 as *const u8, 4);
        RegCloseKey(hk);
    }
    Ok(())
}

fn any_client_exists() -> bool {
    let list = reg_clients();
    list.iter().any(|p| std::path::Path::new(p).exists())
}

/// 관리자로 실행됨: 도우미를 Program Files 에 넣고 서비스 등록
pub fn install(client: &str) -> Result<(), String> {
    let dir = program_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("폴더를 만들 수 없음: {e}"))?;
    let scm = Sc(unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS) });
    if scm.0.is_null() {
        return Err(last_err("서비스 관리자를 열 수 없음 (관리자 권한 필요)"));
    }
    let name = wide(SERVICE_NAME);
    // 이미 있으면 멈추고 바꿈
    let old = Sc(unsafe { OpenServiceW(scm.0, name.as_ptr(), SERVICE_ALL_ACCESS) });
    if !old.0.is_null() {
        stop_and_wait(old.0);
    }
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let dst = helper_exe();
    let mut copied = Err(io::Error::other("복사 안 함"));
    for _ in 0..20 {
        copied = std::fs::copy(&me, &dst).map(|_| ());
        if copied.is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    copied.map_err(|e| format!("도우미 파일을 넣을 수 없음: {e}"))?;
    let bin = wide(&format!("\"{}\" --helper-service", dst.display()));
    let disp = wide(DISPLAY_NAME);
    let svc = if old.0.is_null() {
        let h = unsafe {
            CreateServiceW(
                scm.0,
                name.as_ptr(),
                disp.as_ptr(),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_DEMAND_START,
                SERVICE_ERROR_NORMAL,
                bin.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            )
        };
        if h.is_null() {
            return Err(last_err("서비스를 등록할 수 없음"));
        }
        Sc(h)
    } else {
        let ok = unsafe {
            ChangeServiceConfigW(old.0, SERVICE_NO_CHANGE, SERVICE_DEMAND_START, SERVICE_NO_CHANGE, bin.as_ptr(), null(), null_mut(), null(), null(), null(), disp.as_ptr())
        };
        if ok == 0 {
            return Err(last_err("서비스 설정을 바꿀 수 없음"));
        }
        old
    };
    let mut desc = wide("깃털 찾기가 NTFS 디스크 목록(MFT)과 변경 기록을 빠르게 읽도록 돕는 도우미 · 필요할 때만 켜지고 쉬면 꺼짐 · 깃털 찾기를 지우면 스스로 정리됨");
    let d = SERVICE_DESCRIPTIONW { lpDescription: desc.as_mut_ptr() };
    unsafe { ChangeServiceConfig2W(svc.0, SERVICE_CONFIG_DESCRIPTION, &d as *const _ as *const _) };
    if let Some(sa) = security_attrs(SERVICE_SDDL) {
        unsafe { SetServiceObjectSecurity(svc.0, DACL_SECURITY_INFORMATION, sa.lpSecurityDescriptor) };
    }
    let mut list = reg_clients();
    list.retain(|p| std::path::Path::new(p).exists() && !p.eq_ignore_ascii_case(client));
    list.push(client.to_string());
    reg_set_clients(&list)?;
    Ok(())
}

/// 관리자로 실행됨: 서비스·파일·레지스트리 지움
pub fn remove() -> Result<(), String> {
    let scm = Sc(unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS) });
    if scm.0.is_null() {
        return Err(last_err("서비스 관리자를 열 수 없음 (관리자 권한 필요)"));
    }
    let name = wide(SERVICE_NAME);
    let svc = Sc(unsafe { OpenServiceW(scm.0, name.as_ptr(), SERVICE_ALL_ACCESS) });
    if !svc.0.is_null() {
        stop_and_wait(svc.0);
        unsafe { DeleteService(svc.0) };
    }
    drop(svc);
    remove_files_and_key(false);
    Ok(())
}

fn remove_files_and_key(from_service: bool) {
    let key = wide(r"SOFTWARE\FeatherFind");
    unsafe {
        let mut hk: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, key.as_ptr(), 0, KEY_ALL_ACCESS | KEY_WOW64_64KEY, &mut hk) == 0 {
            let sub = wide("Helper");
            RegDeleteTreeW(hk, sub.as_ptr());
            RegCloseKey(hk);
            RegDeleteKeyExW(HKEY_LOCAL_MACHINE, key.as_ptr(), KEY_WOW64_64KEY, 0);
        }
    }
    let exe = helper_exe();
    let dir = program_dir();
    if !from_service && std::fs::remove_file(&exe).is_ok() {
        let _ = std::fs::remove_dir(&dir);
        return;
    }
    // 실행 중인 자신은 지울 수 없음 → 끝난 뒤 지우게 함 (안 되면 다시 켤 때)
    let e = wide(&exe.to_string_lossy());
    unsafe { MoveFileExW(e.as_ptr(), null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
    let cmd = format!("/c ping -n 4 127.0.0.1 >nul & del /f /q \"{}\" & rmdir \"{}\"", exe.display(), dir.display());
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("cmd.exe").raw_arg(cmd).creation_flags(0x0800_0000 | 0x0000_0008).spawn();
}

/// 서비스 안에서: 서비스 등록을 지우고(멈추면 사라짐) 파일 정리
fn self_remove() {
    let scm = Sc(unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) });
    if !scm.0.is_null() {
        let name = wide(SERVICE_NAME);
        let svc = Sc(unsafe { OpenServiceW(scm.0, name.as_ptr(), DELETE) });
        if !svc.0.is_null() {
            unsafe { DeleteService(svc.0) };
        }
    }
    remove_files_and_key(true);
}
