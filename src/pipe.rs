//! 다른 프로그램(깃털 탐색기)이 깃털 찾기 색인으로 검색하는 통로 — 이름 있는 파이프
//!
//! - 이름: `\\.\pipe\FeatherFind.Query.<세션 번호>` (같은 로그인 세션의 같은 사용자만 열 수 있음)
//! - 요청 한 줄(UTF-8):
//!   - `Q\t<표시>\t<최대 개수>\t<검색어>` — 표시: `c` 문서 내용도, `n` 이름만, `p` 띄어 쓴 그대로, `w` 낱말 따로 (없으면 설정대로)
//!   - `S\t<검색어>` — 깃털 찾기 창을 그 검색어로 띄움
//!   - `P` — 살아 있는지
//! - 답(Q): `H\t<모두>\t<이름>\t<내용>\t<ms>` 다음 `R\t<맞은 곳 N|C|B>\t<출처 d|o>\t<폴더 0|1>\t<크기>\t<고친 시각(유닉스 초)>\t<경로>\t<미리 보기>` 여러 줄, 끝에 `E`
#![cfg_attr(not(windows), allow(dead_code))]

use crate::engine::Engine;
use crate::search::{M_CONTENT, M_NAME};
use parking_lot::Mutex;
use std::sync::Arc;

static PENDING: Mutex<Option<String>> = Mutex::new(None);

/// 창을 띄우며 넣을 검색어 (화면 스레드가 가져감)
pub fn take_query() -> Option<String> {
    PENDING.lock().take()
}

/// 한 줄로 안전하게 (탭·줄바꿈 → 띄어쓰기)
fn clean(s: &str) -> String {
    s.chars().map(|c| if c == '\t' || c == '\n' || c == '\r' { ' ' } else { c }).collect()
}

/// 요청 하나 → 답 글
pub fn answer(eng: &Arc<Engine>, line: &str) -> String {
    let mut it = line.splitn(4, '\t');
    match it.next() {
        Some("P") => format!("OK {}\n", env!("CARGO_PKG_VERSION")),
        Some("S") => {
            let q = line.get(2..).unwrap_or("").trim().to_string();
            *PENDING.lock() = Some(q);
            #[cfg(windows)]
            crate::win::request_show();
            "OK\n".into()
        }
        Some("Q") => {
            let flags = it.next().unwrap_or("");
            let limit: usize = it.next().and_then(|s| s.parse().ok()).unwrap_or(500).clamp(1, 5000);
            let text = clean(it.next().unwrap_or("").trim());
            let st = eng.settings.read().clone();
            let content = if flags.contains('c') {
                true
            } else if flags.contains('n') {
                false
            } else {
                st.content_search
            };
            let phrase = if flags.contains('p') {
                true
            } else if flags.contains('w') {
                false
            } else {
                st.phrase
            };
            // 막 켜진 참이면 색인을 불러올 때까지 잠깐 기다림
            let t0 = std::time::Instant::now();
            while !eng.slots.read().iter().any(|s| s.searchable()) && t0.elapsed() < std::time::Duration::from_secs(8) {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let res = eng.query_sync(&text, phrase, content);
            let mut out = String::with_capacity(64 * 1024);
            let total = res.hits.len();
            out.push_str(&format!("H\t{total}\t{}\t{}\t{:.0}\n", res.name_count, res.content_count, res.ms));
            let slots = eng.slots.read().clone();
            for h in res.hits.iter().take(limit) {
                let Some(slot) = slots.get(h.slot as usize) else { continue };
                let g = slot.seg.read();
                if h.idx as usize >= g.len() || g.is_dead(h.idx) {
                    continue;
                }
                let path = g.path_of(h.idx);
                let dir = g.is_dir(h.idx);
                let size = g.size[h.idx as usize];
                let mtime = g.mtime[h.idx as usize];
                drop(g);
                let m = match (h.m & M_NAME != 0, h.m & M_CONTENT != 0) {
                    (true, true) => 'B',
                    (false, true) => 'C',
                    _ => 'N',
                };
                let (src, snip) = match h.extra.checked_sub(1).and_then(|k| res.contents.get(k as usize)) {
                    Some(c) => (if c.src == crate::content::src::OCR { 'o' } else { 'd' }, clean(&c.snippet)),
                    None => ('d', String::new()),
                };
                out.push_str(&format!("R\t{m}\t{src}\t{}\t{size}\t{mtime}\t{}\t{snip}\n", dir as u8, clean(&path)));
            }
            out.push_str("E\n");
            out
        }
        _ => "ERR 모르는 요청\n".into(),
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use crate::ntfs::helper::{security_attrs, wide, PipeIo};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::Pipes::*;

    pub fn pipe_name() -> String {
        let mut sess = 0u32;
        unsafe { windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId(std::process::id(), &mut sess) };
        format!(r"\\.\pipe\FeatherFind.Query.{sess}")
    }

    pub fn start(eng: Arc<Engine>) {
        std::thread::Builder::new()
            .name("탐색기 통로".into())
            .spawn(move || {
                let Some(sid) = crate::ntfs::helper::current_sid() else { return };
                // 이 사용자와 시스템만
                let Some(sa) = security_attrs(&format!("D:P(A;;GA;;;SY)(A;;GA;;;{sid})")) else { return };
                let name = wide(&pipe_name());
                let mut first = true;
                loop {
                    let open = PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
                    let h = unsafe {
                        CreateNamedPipeW(name.as_ptr(), open, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, PIPE_UNLIMITED_INSTANCES, 1 << 20, 8192, 0, &sa)
                    };
                    if h == INVALID_HANDLE_VALUE {
                        crate::platform::log("탐색기 통로를 만들지 못함");
                        return;
                    }
                    first = false;
                    let ok = unsafe { ConnectNamedPipe(h, null_mut()) } != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
                    if !ok {
                        unsafe { CloseHandle(h) };
                        continue;
                    }
                    let e = eng.clone();
                    let hv = h as usize;
                    std::thread::spawn(move || {
                        let h = hv as HANDLE;
                        let mut r = BufReader::new(PipeIo(h));
                        let mut w = PipeIo(h);
                        let mut line = String::new();
                        loop {
                            line.clear();
                            match (&mut r).take(16 * 1024).read_line(&mut line) {
                                Ok(0) | Err(_) => break,
                                Ok(_) => {}
                            }
                            let a = answer(&e, line.trim_end_matches(['\r', '\n']));
                            if w.write_all(a.as_bytes()).is_err() {
                                break;
                            }
                        }
                        unsafe {
                            FlushFileBuffers(h);
                            DisconnectNamedPipe(h);
                            CloseHandle(h);
                        }
                    });
                }
            })
            .ok();
    }

    /// 이미 떠 있는 깃털 찾기에 요청을 보냄 (떠 있지 않으면 None)
    pub fn ask(line: &str) -> Option<String> {
        let name = wide(&pipe_name());
        let h = unsafe { CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), OPEN_EXISTING, 0, null_mut()) };
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut w = PipeIo(h);
        let mut out = String::new();
        if w.write_all(line.as_bytes()).and_then(|_| w.write_all(b"\n")).is_ok() {
            let mut r = BufReader::new(PipeIo(h));
            let mut l = String::new();
            while r.read_line(&mut l).map(|n| n > 0).unwrap_or(false) {
                out.push_str(&l);
                if l == "E\n" || l.starts_with("OK") || l.starts_with("ERR") {
                    break;
                }
                l.clear();
            }
        }
        unsafe { CloseHandle(h) };
        Some(out)
    }
}

#[cfg(windows)]
pub use win::{ask, start};
