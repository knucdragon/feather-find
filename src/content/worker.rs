//! 글자 뽑기 작업 프로세스
//!
//! 깨진 문서·아주 큰 PDF가 본 프로그램을 멈추거나 죽이지 않게 따로 돌림.
//! 낮은 우선순위로 돌고, 시간이 너무 걸리면 끊고 다시 띄움. 윈도에서는 메모리 상한(작업 개체)도 걸어 둠.

use std::io::{BufRead, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::Duration;

pub struct Worker {
    child: Child,
    stdin: ChildStdin,
    rx: crossbeam_channel::Receiver<Result<String, String>>,
    #[cfg(windows)]
    _job: Option<crate::platform::Job>,
}

impl Worker {
    pub fn spawn() -> std::io::Result<Worker> {
        let exe = std::env::current_exe()?;
        let mut cmd = Command::new(exe);
        cmd.arg("--extract").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
            cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
        }
        let mut child = cmd.spawn()?;
        #[cfg(windows)]
        let job = crate::platform::Job::limit_memory(&child, 1536 * 1024 * 1024);
        let stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("stdin"))?;
        let mut stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("stdout"))?;
        let (tx, rx) = crossbeam_channel::unbounded();
        std::thread::Builder::new().name("뽑기-받기".into()).spawn(move || loop {
            let mut head = [0u8; 5];
            if stdout.read_exact(&mut head).is_err() {
                break;
            }
            let len = u32::from_le_bytes(head[1..5].try_into().unwrap()) as usize;
            let mut body = vec![0u8; len];
            if stdout.read_exact(&mut body).is_err() {
                break;
            }
            let s = String::from_utf8(body).unwrap_or_default();
            let msg = if head[0] == b'O' { Ok(s) } else { Err(s) };
            if tx.send(msg).is_err() {
                break;
            }
        })?;
        Ok(Worker {
            child,
            stdin,
            rx,
            #[cfg(windows)]
            _job: job,
        })
    }

    /// 글자 뽑기. 시간이 넘으면 Err 와 함께 작업 프로세스를 끝냄(다음에 새로 띄움)
    pub fn extract(&mut self, path: &str, timeout: Duration) -> Result<String, WorkerError> {
        if writeln!(self.stdin, "{path}").and_then(|_| self.stdin.flush()).is_err() {
            return Err(WorkerError::Dead);
        }
        match self.rx.recv_timeout(timeout) {
            Ok(Ok(t)) => Ok(t),
            Ok(Err(e)) => Err(WorkerError::Failed(e)),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                let _ = self.child.kill();
                Err(WorkerError::Timeout)
            }
            Err(_) => Err(WorkerError::Dead),
        }
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Debug)]
pub enum WorkerError {
    /// 문서 문제 (암호·손상 등)
    Failed(String),
    Timeout,
    /// 작업 프로세스가 죽음 (문서 때문에 터졌을 가능성)
    Dead,
}

/// `--extract` 로 띄워졌을 때: 한 줄에 경로 하나를 받아 결과를 돌려줌
pub fn serve() {
    crate::platform::background_process();
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(path) = line else { break };
        let path = path.trim_end_matches('\r');
        let r = super::extract::extract(std::path::Path::new(path));
        let (tag, body) = match r {
            Ok(t) => (b'O', t),
            Err(e) => (b'E', e),
        };
        let mut head = [0u8; 5];
        head[0] = tag;
        head[1..5].copy_from_slice(&(body.len() as u32).to_le_bytes());
        if out.write_all(&head).and_then(|_| out.write_all(body.as_bytes())).and_then(|_| out.flush()).is_err() {
            break;
        }
    }
}
