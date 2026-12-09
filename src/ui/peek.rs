//! 미리 보기 창의 글 — 고른 파일에서 검색어가 나온 곳 여러 군데, 이름으로만 찾았으면 본문 첫머리
//! (따로 연 읽기 전용 연결로 뒤에서 읽음 — 화면은 멈추지 않음)

use parking_lot::{Condvar, Mutex};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

/// 보여 줄 조각 수
const MAX_PASSAGES: usize = 8;
/// 첫머리 글자 수
const HEAD_CHARS: usize = 600;

#[derive(Clone, Default)]
pub struct PeekData {
    /// 색인에 본문이 있음
    pub indexed: bool,
    /// 글자 출처 (content::src)
    pub src: u8,
    /// 검색어가 나온 횟수
    pub count: u32,
    pub passages: Vec<(String, Vec<(usize, usize)>)>,
    /// 검색어가 안 나올 때 본문 첫머리
    pub head: String,
    /// 마지막으로 저장한 사람 (한글·오피스 문서)
    pub editor: Option<String>,
}

type Key = (String, String);

struct Queue {
    /// 최근 부탁이 맨 뒤 (뒤에서부터 읽음)
    jobs: Mutex<Vec<(Key, Vec<String>, bool)>>,
    cv: Condvar,
}

pub struct Peek {
    cache: HashMap<Key, Option<PeekData>>,
    q: Arc<Queue>,
    done: Arc<Mutex<Vec<(Key, PeekData)>>>,
}

impl Peek {
    pub fn new(repaint: Arc<dyn Fn() + Send + Sync>, content_db: PathBuf) -> Peek {
        let q = Arc::new(Queue { jobs: Mutex::new(Vec::new()), cv: Condvar::new() });
        let done = Arc::new(Mutex::new(Vec::new()));
        {
            let q = q.clone();
            let done = done.clone();
            std::thread::Builder::new()
                .name("peek".into())
                .spawn(move || {
                    let mut conn: Option<rusqlite::Connection> = None;
                    loop {
                        let (key, terms, meta) = {
                            let mut j = q.jobs.lock();
                            while j.is_empty() {
                                q.cv.wait(&mut j);
                            }
                            j.pop().unwrap() // 가장 최근 부탁부터
                        };
                        if conn.is_none() && content_db.exists() {
                            conn = rusqlite::Connection::open_with_flags(
                                &content_db,
                                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
                            )
                            .ok();
                            if let Some(c) = &conn {
                                let _ = c.busy_timeout(std::time::Duration::from_millis(500));
                            }
                        }
                        let mut data = conn.as_ref().map(|c| load(c, &key.0, &terms)).unwrap_or_default();
                        // 고친 사람: 머리 정보만 (클라우드 전용 파일은 내려받게 되므로 읽지 않음)
                        if meta {
                            data.editor = crate::content::editor::last_saved_by(std::path::Path::new(&key.0));
                        }
                        done.lock().push((key, data));
                        repaint();
                    }
                })
                .ok();
        }
        Peek { cache: HashMap::new(), q, done }
    }

    /// 읽어 둔 것 (아직이면 None — 부탁해 둠). `meta`: 고친 사람도 읽음
    pub fn get(&mut self, path: &str, terms: &[String], meta: bool) -> Option<PeekData> {
        for (k, d) in std::mem::take(&mut *self.done.lock()) {
            self.cache.insert(k, Some(d));
        }
        let key = (path.to_string(), terms.join("\u{1}"));
        match self.cache.get(&key) {
            Some(Some(d)) => Some(d.clone()),
            Some(None) => None,
            None => {
                if self.cache.len() > 200 {
                    self.cache.clear();
                }
                self.cache.insert(key.clone(), None);
                let mut j = self.q.jobs.lock();
                j.push((key, terms.to_vec(), meta));
                // 화면에서 지나간 것은 버림 (다음에 보이면 다시 부탁)
                if j.len() > 48 {
                    let n = j.len() - 48;
                    for (k, _, _) in j.drain(..n) {
                        self.cache.remove(&k);
                    }
                }
                drop(j);
                self.q.cv.notify_one();
                None
            }
        }
    }

    /// 모두 비움 (창을 숨길 때)
    pub fn clear(&mut self) {
        self.cache.clear();
        self.q.jobs.lock().clear();
        self.done.lock().clear();
    }

    /// 색인이 바뀌었을 수 있음 — 다음에 다시 읽음
    pub fn forget(&mut self) {
        self.cache.retain(|_, v| v.is_none());
    }
}

fn load(conn: &rusqlite::Connection, path: &str, terms: &[String]) -> PeekData {
    let Some((text, src)) = crate::content::body_of(conn, path) else {
        return PeekData::default();
    };
    let needles: Vec<Vec<u8>> = terms.iter().map(|t| crate::content::norm_term(t).into_bytes()).filter(|t| !t.is_empty()).collect();
    let (count, passages) = if needles.is_empty() { (0, Vec::new()) } else { crate::content::passages(&text, &needles, MAX_PASSAGES) };
    let head = if passages.is_empty() { head_of(&text) } else { String::new() };
    PeekData { indexed: true, src, count, passages, head, editor: None }
}

/// 본문 첫머리 (빈 줄·겹친 빈칸은 줄임)
fn head_of(text: &str) -> String {
    let mut out = String::new();
    let mut n = 0;
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(c);
        n += 1;
        if n >= HEAD_CHARS {
            out.push_str(" …");
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn head() {
        assert_eq!(super::head_of("  가나\n\n다라   마 "), "가나 다라 마");
        assert!(super::head_of(&"가".repeat(700)).ends_with(" …"));
    }
}
