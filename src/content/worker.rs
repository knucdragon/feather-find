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
    rx: crossbeam_channel::Receiver<(u8, String)>,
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
            if tx.send((head[0], s)).is_err() {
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

    /// 글자 뽑기(`Job::Text`) 또는 판독(`Job::Ocr`). 시간이 넘으면 Err 와 함께 작업 프로세스를 끝냄(다음에 새로 띄움)
    pub fn run(&mut self, job: Job, path: &str, timeout: Duration) -> Result<Out, WorkerError> {
        let (kind, budget) = match job {
            Job::Text => ('T', 0),
            Job::Ocr => ('O', timeout.as_secs().saturating_sub(15).max(10)),
        };
        if writeln!(self.stdin, "{kind}\t{budget}\t{path}").and_then(|_| self.stdin.flush()).is_err() {
            return Err(WorkerError::Dead);
        }
        let deadline = std::time::Instant::now() + timeout;
        let mut words = None;
        loop {
            match self.rx.recv_deadline(deadline) {
                // 낱말 자리는 결과 앞에 따로 옴
                Ok((b'W', w)) => words = Some(w),
                Ok((b'E', e)) => return Err(WorkerError::Failed(e)),
                Ok((tag, t)) => return Ok(Out { kind: OutKind::from(tag), text: t, words }),
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                    let _ = self.child.kill();
                    return Err(WorkerError::Timeout);
                }
                Err(_) => return Err(WorkerError::Dead),
            }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    /// 문서 글자 뽑기 (그림은 깃털 캡처가 남긴 판독 결과만)
    Text,
    /// 그림·스캔 쪽 판독
    Ocr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutKind {
    /// 문서 글자
    Doc,
    /// 문서 글자(없을 수도 있음) + 판독할 그림·스캔 쪽이 있음
    NeedOcr,
    /// 판독한 글자
    Ocr,
    /// 윈도에 판독 언어가 없어 판독 못 함 (글은 문서 글자만)
    NoEngine,
    /// 판독하다 실패 (글은 문서 글자만)
    OcrFailed,
}

impl OutKind {
    fn from(tag: u8) -> OutKind {
        match tag {
            b'P' => OutKind::NeedOcr,
            b'R' => OutKind::Ocr,
            b'N' => OutKind::NoEngine,
            b'F' => OutKind::OcrFailed,
            _ => OutKind::Doc,
        }
    }
    fn tag(self) -> u8 {
        match self {
            OutKind::Doc => b'O',
            OutKind::NeedOcr => b'P',
            OutKind::Ocr => b'R',
            OutKind::NoEngine => b'N',
            OutKind::OcrFailed => b'F',
        }
    }
}

pub struct Out {
    pub kind: OutKind,
    pub text: String,
    /// 그림 판독일 때 낱말 자리 (결과 미리보기의 형광펜용 JSON)
    pub words: Option<String>,
}

#[derive(Debug)]
pub enum WorkerError {
    /// 문서 문제 (암호·손상 등)
    Failed(String),
    Timeout,
    /// 작업 프로세스가 죽음 (문서 때문에 터졌을 가능성)
    Dead,
}

/// `--extract` 로 띄워졌을 때: 한 줄에 `종류\t시간\t경로` 하나를 받아 결과를 돌려줌
pub fn serve() {
    crate::platform::background_process();
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim_end_matches('\r');
        let mut it = line.splitn(3, '\t');
        let (kind, budget, path) = match (it.next(), it.next(), it.next()) {
            (Some(k), Some(b), Some(p)) => (k, b.parse::<u64>().unwrap_or(60), p),
            // 예전 방식(경로만)
            _ => ("T", 0, line),
        };
        let path = std::path::Path::new(path);
        let r = if kind == "O" { ocr_job(path, Duration::from_secs(budget)) } else { text_job(path) };
        let (tag, body, words) = match r {
            Ok(o) => (o.kind.tag(), o.text, o.words),
            Err(e) => (b'E', e, None),
        };
        let mut send = |tag: u8, body: &str| {
            let mut head = [0u8; 5];
            head[0] = tag;
            head[1..5].copy_from_slice(&(body.len() as u32).to_le_bytes());
            out.write_all(&head).and_then(|_| out.write_all(body.as_bytes())).and_then(|_| out.flush())
        };
        if let Some(w) = words {
            if send(b'W', &w).is_err() {
                break;
            }
        }
        if send(tag, &body).is_err() {
            break;
        }
    }
}

fn ext_of(path: &std::path::Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

fn tidy(t: &str) -> String {
    super::extract::collapse_ws(t, super::extract::MAX_CHARS)
}

/// 글자 뽑기: 그림은 깃털 캡처가 남긴 판독 결과가 있으면 그것을, 없으면 '판독 필요'
fn text_job(path: &std::path::Path) -> Result<Out, String> {
    use super::ocr;
    let ext = ext_of(path);
    if ocr::is_image_ext(&ext) {
        if let Some(t) = ocr::embedded(path) {
            return Ok(Out { kind: OutKind::Ocr, text: tidy(&t), words: None });
        }
        if let Ok(md) = std::fs::metadata(path) {
            let mt = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as u32)
                .unwrap_or(0);
            if let Some(t) = ocr::from_shared_index(&path.to_string_lossy(), md.len(), mt) {
                return Ok(Out { kind: OutKind::Ocr, text: tidy(&t), words: None });
            }
        }
        return Ok(Out { kind: OutKind::NeedOcr, text: String::new(), words: None });
    }
    if ext == "pdf" {
        let pages = super::pdf::extract_pages(path)?;
        let text = tidy(&pages.join("\n"));
        let kind = if ocr::pdf_is_scanned(&pages) { OutKind::NeedOcr } else { OutKind::Doc };
        return Ok(Out { kind, text, words: None });
    }
    super::extract::extract(path).map(|text| Out { kind: OutKind::Doc, text, words: None })
}

/// 판독: 그림 한 장, 또는 스캔 PDF의 글자 없는 쪽
fn ocr_job(path: &std::path::Path, budget: Duration) -> Result<Out, String> {
    use super::ocr;
    let is_pdf = ext_of(path) == "pdf";
    let r = if is_pdf { ocr::pdf(path, budget).map(|t| (t, None)) } else { ocr::image(path) };
    match r {
        Ok((t, words)) => Ok(Out { kind: OutKind::Ocr, text: tidy(&t), words }),
        Err(e) => {
            // 판독을 못 해도 PDF는 문서 글자는 남김
            let doc = if is_pdf { super::pdf::extract(path).map(|t| tidy(&t)).unwrap_or_default() } else { String::new() };
            let kind = if e == ocr::no_engine_msg() { OutKind::NoEngine } else { OutKind::OcrFailed };
            Ok(Out { kind, text: doc, words: None })
        }
    }
}
