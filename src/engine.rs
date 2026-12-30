//! 엔진 — 드라이브마다 색인을 불러오고·훑고·감시하며, 검색 요청을 받아 결과를 만듦

use crate::content::worker::{Job, OutKind, Worker, WorkerError};
use crate::content::{self, ocr, src, ContentHit, Store};
use crate::index::{fl, now_secs, RawEntry, Segment, NONE};
use crate::query::{ext_of, Query};
use crate::scan::{self, DriveKind, ScanProgress};
use crate::search::{self, DirOrder, Filter, Hit, SortBy, M_CONTENT, M_NAME};
use crate::settings::{RootCfg, Settings};
use crossbeam_channel::{Receiver, Sender};
use parking_lot::{Condvar, Mutex, RwLock};
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SlotState {
    Loading = 0,
    /// 처음 훑는 중 (찾으면서 바로 검색됨)
    FirstScan = 1,
    Ready = 2,
    /// 다시 훑어 확인하는 중 (지금 색인으로 검색됨)
    Verifying = 3,
    /// 드라이브가 연결되어 있지 않음
    Offline = 4,
    Disabled = 5,
}

impl SlotState {
    fn from(v: u8) -> SlotState {
        match v {
            0 => SlotState::Loading,
            1 => SlotState::FirstScan,
            2 => SlotState::Ready,
            3 => SlotState::Verifying,
            4 => SlotState::Offline,
            _ => SlotState::Disabled,
        }
    }
}

pub struct Slot {
    pub id: u16,
    pub path: String,
    pub cfg: RwLock<RootCfg>,
    pub seg: RwLock<Segment>,
    state: AtomicU8,
    pub prog: RwLock<Arc<ScanProgress>>,
    pub dirty: AtomicBool,
    pub watch_ok: AtomicBool,
    /// 다시 훑는 동안 들어온 변경 (끝나고 새 색인에 다시 적용)
    replay: Mutex<Option<Vec<String>>>,
    watcher: Mutex<Option<notify::RecommendedWatcher>>,
    last_full: AtomicU64,
    busy: AtomicBool,
    /// 고속 색인: (저널 번호, 안전하게 저장해 둘 위치) — 0 이면 모름
    usn: Mutex<(u64, i64)>,
}

impl Slot {
    pub fn state(&self) -> SlotState {
        SlotState::from(self.state.load(Ordering::Relaxed))
    }
    fn set_state(&self, s: SlotState) {
        self.state.store(s as u8, Ordering::Relaxed);
    }
    pub fn searchable(&self) -> bool {
        !matches!(self.state(), SlotState::Disabled | SlotState::Loading)
    }
    pub fn title(&self) -> String {
        let c = self.cfg.read();
        let name = if !c.provider.is_empty() {
            c.provider.clone()
        } else if !c.label.is_empty() {
            c.label.clone()
        } else {
            c.kind.label().to_string()
        };
        let p = self.path.trim_end_matches(['\\', '/']);
        if c.kind == DriveKind::Folder {
            p.to_string()
        } else {
            format!("{name} ({p})")
        }
    }
}

pub struct SearchReq {
    pub seq: u64,
    pub text: String,
    /// 띄어 쓴 그대로 찾기
    pub phrase: bool,
    pub filter: Filter,
    pub sort: SortBy,
    /// 폴더·파일 차례
    pub dirs: DirOrder,
    pub content: bool,
    /// AI로 찾기 — 검색어 여러 개를 따로 찾아 합침 (비면 `text` 로 보통 검색)
    pub variants: Vec<String>,
    /// 색인이 바뀌어 같은 검색을 다시 함 — 중간 결과는 내보내지 않고 다 찾은 것만 (목록이 들썩이지 않게)
    pub quiet: bool,
}

/// 내용 결과 상한·시간 (찾는 대로 흘려 보내므로 넉넉히 — 결과가 잘리지 않게)
const CONTENT_LIMIT: usize = 5000;
const CONTENT_BUDGET: Duration = Duration::from_secs(4);
/// 자연어 검색의 문서 내용 찾기 전체 시간 — 남은 시간을 남은 묶음에 나눠 씀 (묶음마다 0.4~1.5초)
const ASK_CONTENT_TOTAL: Duration = Duration::from_secs(8);

#[derive(Default, Clone)]
pub struct SearchRes {
    pub seq: u64,
    pub text: String,
    pub hits: Vec<Hit>,
    pub gens: Vec<u32>,
    pub contents: Vec<ContentHit>,
    pub name_count: usize,
    pub content_count: usize,
    pub content_done: bool,
    pub content_truncated: bool,
    pub ms: f32,
    #[allow(dead_code)] // 결과를 만들 때의 색인 변경 횟수 (기록용)
    pub changes: u64,
    /// 검색어 없이 보여 주는 최근 문서
    pub recent: bool,
    pub sort: SortBy,
    pub dirs: DirOrder,
    pub filter: Filter,
    pub phrase: bool,
    /// '최근에 고친 문서'에서 숨긴 수 (내가 고친 것, 다른 사람이 고친 것)
    pub hidden_mine: usize,
    pub hidden_others: usize,
    /// 사용자가 멈춤 — 찾은 데까지만
    pub stopped: bool,
    /// 문서 내용 찾기 진행 (마친 묶음, 전체 묶음) — 자연어 검색
    pub prog: (u16, u16),
}

/// 내용 색인 대기열 항목
#[derive(PartialEq, Eq)]
struct QItem {
    pri: u64,
    path: String,
    ready_at: u64,
    /// 그림·스캔 쪽 판독 (보통 문서를 다 읽은 뒤에)
    ocr: bool,
}
impl Ord for QItem {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.pri.cmp(&o.pri).then_with(|| o.path.cmp(&self.path))
    }
}
impl PartialOrd for QItem {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}

/// 이보다 큰 문서는 맨 나중에 읽음
const BIG_DOC: u64 = 100 * 1024 * 1024;

/// 설정 때문에 내용을 읽지 않는 문서인지 — 크기(크게·작게), 프로그램 파일(코드·설정·로그)
fn rule_skips(st: &Settings, size: u64, ext: &str) -> bool {
    if !st.content_no_max && size > st.content_max_mb as u64 * 1024 * 1024 {
        return true;
    }
    if size < st.content_min_kb as u64 * 1024 {
        return true;
    }
    !st.content_code && content::extract::is_code_ext(ext)
}

/// 속도를 잴 때 보는 최근 시간 (초)
const RATE_WINDOW: f64 = 600.0;

/// 문서 내용 색인 진행 (화면 표시용)
#[derive(Clone, Copy, Debug, Default)]
pub struct ContentProgress {
    /// 처리를 마친 문서 (내용 DB 전체)
    pub done: u64,
    /// 남은 보통 문서
    pub left: u64,
    /// 남은 그림·스캔 판독
    pub ocr_left: u64,
    pub per_min: Option<f64>,
    pub eta_secs: Option<u64>,
}

impl ContentProgress {
    /// 전체 = 마친 것 + 남은 것
    pub fn total(&self) -> u64 {
        self.done + self.left
    }

    /// 진행률 0~100 (소수 첫째 자리까지, 남은 게 있으면 100으로 반올림하지 않음)
    pub fn percent(&self) -> f64 {
        let t = self.total();
        if t == 0 {
            return 100.0;
        }
        let p = self.done as f64 * 100.0 / t as f64;
        if self.left > 0 { (p * 10.0).floor() / 10.0 } else { 100.0 }
    }
}

fn now_f64() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// 최근 처리 시각들로 초당 처리 수 — 최근 10분 안 5개 이상, 10초 넘게 잰 때만
/// (마지막 처리가 오래전이면 지금까지 시간을 넣어 느려진 만큼 반영)
fn rate_of(t: &VecDeque<f64>, now: f64) -> Option<f64> {
    let first = t.iter().copied().find(|x| now - x <= RATE_WINDOW)?;
    let n = t.iter().filter(|x| now - **x <= RATE_WINDOW).count();
    let span = now - first;
    if n < 5 || span < 10.0 {
        return None;
    }
    Some(n as f64 / span)
}

#[derive(Default)]
pub struct ContentStats {
    /// 찾을 수 있는 문서 (글자를 읽어 둔 것)
    pub docs: AtomicU64,
    /// 내용 DB의 전체 문서 (읽음·글자 없음·못 읽음·건너뜀 모두 — 처리를 마친 것)
    pub rows: AtomicU64,
    pub empty: AtomicU64,
    pub failed_db: AtomicU64,
    pub skipped: AtomicU64,
    /// 개수를 마지막으로 센 때 (ms) — 문서마다 세지 않고 1.5초에 한 번까지
    counted_at: AtomicU64,
    /// 내용 DB에 새로 더한 문서 수(누적)와 마지막으로 셀 때의 값 — 세는 사이에도 '마친 문서'가 맞게
    added: AtomicU64,
    added_at_count: AtomicU64,
    /// 최근 보통 문서 처리 시각(초) — 속도·남은 시간 계산
    recent: Mutex<VecDeque<f64>>,
    pub done_now: AtomicU64,
    pub failed: AtomicU64,
    pub current: Mutex<String>,
    /// 대기열 안 판독 일감 수
    pub ocr_pending: AtomicU64,
    /// 판독한 그림·스캔 문서 수 (이번 실행)
    pub ocr_done: AtomicU64,
    /// 윈도 판독 언어 (확인 전 None, 없으면 Some(""))
    pub ocr_lang: Mutex<Option<String>>,
}

pub struct Engine {
    pub dir: PathBuf,
    /// 내가 쓰는 파일 (연 파일·윈도 최근 항목) — 관련도 순위에
    pub usage: crate::usage::Usage,
    /// 최근 문서의 '마지막으로 저장한 사람'
    pub editors: crate::editors::Editors,
    /// 내 이름들 (비교용으로 다듬은 것) — 고친 사람 읽기 스레드가 새로 만듦
    my_names: RwLock<std::collections::HashSet<String>>,
    pub slots: RwLock<Vec<Arc<Slot>>>,
    pub settings: RwLock<Settings>,
    /// 색인이 바뀔 때마다 증가 (결과 다시 계산 판단용)
    pub changes: AtomicU64,
    ev_tx: Sender<WatchMsg>,
    req_tx: Sender<SearchReq>,
    cancel_content: AtomicBool,
    /// 사용자가 '멈춤'을 누름 (지금 검색만)
    stop_flag: AtomicBool,
    result: Mutex<Option<Arc<SearchRes>>>,
    /// 동기화된 클라우드 파일 표 (PC 폴더에도 같은 파일이 있는 것)
    twins: Mutex<Option<Arc<Twins>>>,
    twins_busy: AtomicBool,
    repaint: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    store_w: Mutex<Option<Store>>,
    store_r: Mutex<Option<Store>>,
    queue: Mutex<(BinaryHeap<QItem>, HashSet<String>)>,
    queue_cv: Condvar,
    pub cstats: ContentStats,
    pub content_paused: AtomicBool,
    /// 깃털 캡처 공용 색인을 마지막으로 본 상태
    capture_sig: Mutex<(i64, i64, i64)>,
    /// 저절로 쉬는 까닭 (0 없음 · 1 전체 화면 · 2 배터리 — 배터리는 글자 판독만 쉼)
    pub auto_pause: AtomicU8,
    /// 창이 보이는지, 숨긴 시각(초), 숨겨 둔 동안 메모리를 반납했는지
    visible: AtomicBool,
    hidden_at: AtomicU64,
    trimmed: AtomicBool,
    quitting: AtomicBool,
    /// 고속 색인 상태 (0 모름 · 1 도우미 없음 · 2 쓸 수 있음 · 3 도우미가 낡음)
    pub fast_state: AtomicU8,
    pub fast_busy: AtomicBool,
    pub fast_msg: Mutex<String>,
}

/// 저장해 둔 색인을 변경 기록으로 맞춘 결과
#[cfg_attr(not(windows), allow(dead_code))]
enum CatchUp {
    Done,
    /// 처음부터 다시 읽어야 함 (고속)
    Rebuild,
    /// 고속 색인을 쓸 수 없음 → 보통 방식
    Unavailable,
}

enum WatchMsg {
    Ev(u16, notify::Event),
    Rescan(u16),
}

const VERIFY_AFTER_SECS: u64 = 15 * 60;

impl Engine {
    pub fn start() -> Arc<Engine> {
        let dir = crate::platform::data_dir();
        let _ = std::fs::create_dir_all(dir.join("index"));
        let mut settings = Settings::load(&dir);
        // 드라이브 찾기 — 처음 보는 드라이브는 기본값으로 넣음
        let drives = scan::drives();
        for d in &drives {
            if let Some(r) = settings.roots.iter_mut().find(|r| r.auto && same_path(&r.path, &d.path)) {
                // 드라이브 문자에 다른 장치가 붙었을 수 있음 → 이름·종류는 지금 것으로
                r.label = d.label.clone();
                if r.kind != d.kind {
                    r.kind = d.kind;
                    r.provider = d.provider.clone();
                }
            } else {
                settings.roots.push(Settings::default_root(d));
            }
        }
        settings.save(&dir);
        let (ev_tx, ev_rx) = crossbeam_channel::unbounded();
        let (req_tx, req_rx) = crossbeam_channel::unbounded();
        let db = dir.join("content.db");
        let open_store = |p: &Path| match Store::open(p) {
            Ok(s) => Some(s),
            Err(e) => {
                crate::platform::log(&format!("내용 색인 DB 열기 실패: {e}"));
                None
            }
        };
        let store_w = open_store(&db);
        let store_r = open_store(&db);
        let docs = store_r.as_ref().map(|s| s.count_ok()).unwrap_or(0);
        let eng = Arc::new(Engine {
            usage: crate::usage::Usage::load(&dir),
            editors: crate::editors::Editors::load(&dir),
            my_names: RwLock::new(Default::default()),
            dir: dir.clone(),
            slots: RwLock::new(Vec::new()),
            settings: RwLock::new(settings.clone()),
            changes: AtomicU64::new(1),
            ev_tx,
            req_tx,
            cancel_content: AtomicBool::new(false),
            stop_flag: AtomicBool::new(false),
            result: Mutex::new(None),
            twins: Mutex::new(None),
            twins_busy: AtomicBool::new(false),
            repaint: Mutex::new(None),
            store_w: Mutex::new(store_w),
            store_r: Mutex::new(store_r),
            queue: Mutex::new((BinaryHeap::new(), HashSet::new())),
            queue_cv: Condvar::new(),
            cstats: ContentStats::default(),
            content_paused: AtomicBool::new(false),
            capture_sig: Mutex::new((-1, -1, -1)),
            auto_pause: AtomicU8::new(0),
            visible: AtomicBool::new(true),
            hidden_at: AtomicU64::new(0),
            trimmed: AtomicBool::new(false),
            quitting: AtomicBool::new(false),
            fast_state: AtomicU8::new(0),
            fast_busy: AtomicBool::new(false),
            fast_msg: Mutex::new(String::new()),
        });
        eng.cstats.docs.store(docs, Ordering::Relaxed);
        if let Some(s) = eng.store_w.lock().as_ref() {
            eng.store_counts(s);
        }
        for r in settings.roots.iter() {
            eng.add_slot(r.clone());
        }
        {
            let e = eng.clone();
            std::thread::Builder::new().name("감시".into()).spawn(move || e.watch_loop(ev_rx)).ok();
        }
        {
            let e = eng.clone();
            std::thread::Builder::new().name("검색".into()).spawn(move || e.search_loop(req_rx)).ok();
        }
        {
            let e = eng.clone();
            std::thread::Builder::new().name("내용 색인".into()).spawn(move || e.content_loop()).ok();
        }
        {
            let e = eng.clone();
            std::thread::Builder::new().name("관리".into()).spawn(move || e.maint_loop()).ok();
        }
        {
            let e = eng.clone();
            std::thread::Builder::new().name("쉼 살피기".into()).spawn(move || e.pause_loop()).ok();
        }
        {
            let e = eng.clone();
            std::thread::Builder::new().name("고친 사람".into()).spawn(move || e.editor_loop()).ok();
        }
        eng
    }

    /// 알림 영역에서 조용히 시작 — 창을 열기 전까지 검색 띠를 만들지 않음 (메모리·부팅 부하 줄임)
    pub fn start_hidden(&self) {
        self.visible.store(false, Ordering::Relaxed);
        self.hidden_at.store(now_secs(), Ordering::Relaxed);
        self.trimmed.store(true, Ordering::Relaxed);
    }

    pub fn set_repaint(&self, f: Arc<dyn Fn() + Send + Sync>) {
        *self.repaint.lock() = Some(f);
    }

    fn repaint(&self) {
        if let Some(f) = self.repaint.lock().clone() {
            f();
        }
    }

    fn bump(&self) {
        self.changes.fetch_add(1, Ordering::Relaxed);
    }

    fn seg_file(&self, root: &str) -> PathBuf {
        let mut h = crate::index::Fnv::new();
        h.update(scan::norm_lower(root).as_bytes());
        let tag: String = root.chars().filter(|c| c.is_ascii_alphanumeric()).take(12).collect();
        self.dir.join("index").join(format!("{tag}-{:016x}.ffi", h.finish()))
    }

    // ───────────── 뿌리(드라이브·폴더) ─────────────

    fn add_slot(self: &Arc<Self>, cfg: RootCfg) -> Arc<Slot> {
        let mut slots = self.slots.write();
        let id = slots.len() as u16;
        let slot = Arc::new(Slot {
            id,
            path: cfg.path.clone(),
            seg: RwLock::new(Segment::new(&cfg.path)),
            state: AtomicU8::new(if cfg.enabled { SlotState::Loading as u8 } else { SlotState::Disabled as u8 }),
            cfg: RwLock::new(cfg.clone()),
            prog: RwLock::new(Arc::new(ScanProgress::default())),
            dirty: AtomicBool::new(false),
            watch_ok: AtomicBool::new(false),
            replay: Mutex::new(None),
            watcher: Mutex::new(None),
            last_full: AtomicU64::new(0),
            busy: AtomicBool::new(false),
            usn: Mutex::new((0, 0)),
        });
        slots.push(slot.clone());
        drop(slots);
        if cfg.enabled {
            let e = self.clone();
            let s = slot.clone();
            std::thread::Builder::new().name("불러오기".into()).spawn(move || e.init_slot(s)).ok();
        }
        slot
    }

    fn root_online(path: &str) -> bool {
        Path::new(path).is_dir()
    }

    fn init_slot(self: &Arc<Self>, slot: Arc<Slot>) {
        let file = self.seg_file(&slot.path);
        let loaded = Segment::load(&file).ok().filter(|s| same_path(&s.root_path, &slot.path));
        let online = Self::root_online(&slot.path);
        match loaded {
            Some(mut seg) => {
                let age = now_secs().saturating_sub(seg.scanned_at);
                {
                    let mut g = slot.seg.write();
                    seg.gen = g.gen.wrapping_add(1).max(1);
                    *g = seg;
                }
                slot.last_full.store(now_secs().saturating_sub(age), Ordering::Relaxed);
                self.bump();
                if !online {
                    slot.set_state(SlotState::Offline);
                    self.repaint();
                    return;
                }
                slot.set_state(SlotState::Ready);
                self.repaint();
                self.start_watch(&slot);
                // 고속 색인: 꺼져 있던 동안 바뀐 것을 변경 기록으로 바로 따라잡음 (다시 훑지 않음)
                // 검색 띠는 따라잡은 뒤에 만듦 (새로 붙은 것까지 띠에 들게)
                match self.catch_up(&slot) {
                    CatchUp::Done => {
                        self.refold(&slot);
                        self.reconcile_content(&slot);
                        return;
                    }
                    CatchUp::Rebuild => {
                        self.refold(&slot);
                        self.verify(&slot);
                        return;
                    }
                    CatchUp::Unavailable => {}
                }
                self.refold(&slot);
                self.reconcile_content(&slot);
                if age > VERIFY_AFTER_SECS {
                    self.verify(&slot);
                }
            }
            None => {
                if !online {
                    slot.set_state(SlotState::Offline);
                    self.repaint();
                    return;
                }
                self.first_scan(&slot);
            }
        }
    }

    fn threads_for(kind: DriveKind) -> usize {
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        match kind {
            DriveKind::Local | DriveKind::Folder => cores.clamp(2, 8),
            DriveKind::Usb | DriveKind::Optical => 2,
            DriveKind::Network | DriveKind::Cloud => 8,
        }
    }

    /// 처음 훑기 — 찾는 대로 바로 검색됨
    fn first_scan(self: &Arc<Self>, slot: &Arc<Slot>) {
        if slot.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        slot.set_state(SlotState::FirstScan);
        let prog = Arc::new(ScanProgress::default());
        *slot.prog.write() = prog.clone();
        {
            let mut g = slot.seg.write();
            let gen = g.gen.wrapping_add(1).max(1);
            *g = Segment::new(&slot.path);
            g.gen = gen;
        }
        self.bump();
        *slot.replay.lock() = Some(Vec::new());
        self.start_watch(slot);
        // 고속 색인: 디스크 목록을 통째로 읽어 몇 초 만에
        if let Some(seg) = self.fast_segment(slot, &prog) {
            let replay = {
                let mut g = slot.seg.write();
                let mut seg = seg;
                seg.gen = g.gen.wrapping_add(1).max(1);
                seg.serial = g.serial;
                *g = seg;
                slot.replay.lock().take().unwrap_or_default()
            };
            for p in replay {
                self.apply_path(slot, &p);
            }
            slot.seg.write().scanned_at = now_secs();
            slot.last_full.store(now_secs(), Ordering::Relaxed);
            slot.set_state(SlotState::Ready);
            slot.busy.store(false, Ordering::SeqCst);
            self.bump();
            self.repaint();
            self.save_slot(slot);
            self.refold(slot);
            self.reconcile_content(slot);
            return;
        }
        let excludes = self.excludes();
        let kind = slot.cfg.read().kind;
        // 진행 상황 알림
        let stop = Arc::new(AtomicBool::new(false));
        {
            let e = self.clone();
            let st = stop.clone();
            std::thread::spawn(move || {
                while !st.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(400));
                    e.bump();
                    e.repaint();
                }
            });
        }
        scan::scan_into(&slot.seg, 0, &slot.path, Self::threads_for(kind), false, &prog, &excludes);
        stop.store(true, Ordering::Relaxed);
        if prog.cancel.load(Ordering::Relaxed) {
            *slot.replay.lock() = None;
            self.after_cancel(slot);
            return;
        }
        // 훑는 동안 바뀐 곳을 지금 상태로 맞춤
        let replay = slot.replay.lock().take().unwrap_or_default();
        for p in replay {
            self.apply_path(slot, &p);
        }
        slot.seg.write().scanned_at = now_secs();
        slot.last_full.store(now_secs(), Ordering::Relaxed);
        slot.set_state(SlotState::Ready);
        slot.busy.store(false, Ordering::SeqCst);
        self.bump();
        self.repaint();
        self.save_slot(slot);
        self.refold(slot);
        self.reconcile_content(slot);
    }

    /// 다시 훑어 확인 — 새 색인을 따로 만든 뒤 한 번에 바꿈 (그동안 지금 색인으로 검색됨)
    pub fn verify(self: &Arc<Self>, slot: &Arc<Slot>) {
        if slot.state() == SlotState::Disabled || slot.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        if !Self::root_online(&slot.path) {
            slot.set_state(SlotState::Offline);
            slot.busy.store(false, Ordering::SeqCst);
            self.repaint();
            return;
        }
        slot.set_state(SlotState::Verifying);
        self.repaint();
        *slot.replay.lock() = Some(Vec::new());
        let prog = Arc::new(ScanProgress::default());
        *slot.prog.write() = prog.clone();
        let mut seg = match self.fast_segment(slot, &prog) {
            Some(s) => s,
            None => {
                let fresh = RwLock::new(Segment::new(&slot.path));
                let excludes = self.excludes();
                let kind = slot.cfg.read().kind;
                scan::scan_into(&fresh, 0, &slot.path, Self::threads_for(kind).min(4), true, &prog, &excludes);
                if prog.cancel.load(Ordering::Relaxed) || self.quitting.load(Ordering::Relaxed) {
                    *slot.replay.lock() = None;
                    self.after_cancel(slot);
                    return;
                }
                fresh.into_inner()
            }
        };
        seg.scanned_at = now_secs();
        let replay = {
            let mut g = slot.seg.write();
            seg.gen = g.gen.wrapping_add(1).max(1);
            seg.serial = g.serial;
            *g = seg;
            slot.replay.lock().take().unwrap_or_default()
        };
        for p in replay {
            self.apply_path(slot, &p);
        }
        slot.last_full.store(now_secs(), Ordering::Relaxed);
        slot.set_state(SlotState::Ready);
        slot.busy.store(false, Ordering::SeqCst);
        self.bump();
        self.repaint();
        self.save_slot(slot);
        self.refold(slot);
        self.reconcile_content(slot);
    }

    /// 훑기를 멈춘 뒤 상태 정리 (꺼 둔 위치면 '꺼 둠' 유지)
    fn after_cancel(&self, slot: &Slot) {
        if !slot.cfg.read().enabled {
            slot.set_state(SlotState::Disabled);
        } else if slot.state() == SlotState::FirstScan {
            // 끝까지 못 훑었지만 찾은 만큼은 검색됨 — 다음에 다시 훑음
            slot.set_state(SlotState::Ready);
            slot.last_full.store(0, Ordering::Relaxed);
        } else {
            slot.set_state(SlotState::Ready);
        }
        slot.busy.store(false, Ordering::SeqCst);
        self.repaint();
    }

    pub fn rescan_all(self: &Arc<Self>) {
        for s in self.slots.read().iter() {
            if s.cfg.read().enabled {
                let e = self.clone();
                let s = s.clone();
                std::thread::spawn(move || {
                    if s.seg.read().len() <= 1 {
                        e.first_scan(&s)
                    } else {
                        e.verify(&s)
                    }
                });
            }
        }
    }

    fn start_watch(self: &Arc<Self>, slot: &Arc<Slot>) {
        use notify::Watcher;
        let tx = self.ev_tx.clone();
        let id = slot.id;
        let w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| match res {
            Ok(ev) => {
                if ev.need_rescan() {
                    let _ = tx.send(WatchMsg::Rescan(id));
                } else {
                    let _ = tx.send(WatchMsg::Ev(id, ev));
                }
            }
            Err(_) => {}
        });
        let ok = match w {
            Ok(mut w) => match w.watch(Path::new(&slot.path), notify::RecursiveMode::Recursive) {
                Ok(()) => {
                    *slot.watcher.lock() = Some(w);
                    true
                }
                Err(e) => {
                    crate::platform::log(&format!("감시 실패 {}: {e}", slot.path));
                    false
                }
            },
            Err(_) => false,
        };
        slot.watch_ok.store(ok, Ordering::Relaxed);
    }

    fn stop_watch(&self, slot: &Slot) {
        *slot.watcher.lock() = None;
        slot.watch_ok.store(false, Ordering::Relaxed);
    }

    pub fn excludes(&self) -> Vec<String> {
        let mut v = self.settings.read().excludes.clone();
        v.push(self.dir.to_string_lossy().into_owned());
        v
    }

    // ───────────── 바뀐 파일 반영 ─────────────

    fn watch_loop(self: Arc<Self>, rx: Receiver<WatchMsg>) {
        loop {
            let first = match rx.recv() {
                Ok(m) => m,
                Err(_) => return,
            };
            let mut batch = vec![first];
            let deadline = Instant::now() + Duration::from_millis(350);
            while let Ok(m) = rx.recv_deadline(deadline) {
                batch.push(m);
                if batch.len() > 50_000 {
                    break;
                }
            }
            let mut per: HashMap<u16, (Vec<String>, bool)> = HashMap::new();
            for m in batch {
                match m {
                    WatchMsg::Ev(id, ev) => {
                        let e = per.entry(id).or_default();
                        for p in ev.paths {
                            e.0.push(p.to_string_lossy().into_owned());
                        }
                    }
                    WatchMsg::Rescan(id) => per.entry(id).or_default().1 = true,
                }
            }
            let slots = self.slots.read().clone();
            for (id, (mut paths, rescan)) in per {
                let Some(slot) = slots.get(id as usize).cloned() else { continue };
                if !matches!(slot.state(), SlotState::Ready | SlotState::Verifying | SlotState::FirstScan) {
                    continue;
                }
                if rescan {
                    let e = self.clone();
                    std::thread::spawn(move || e.verify(&slot));
                    continue;
                }
                paths.sort();
                paths.dedup();
                let excludes = self.excludes();
                let first = slot.state() == SlotState::FirstScan;
                for p in paths {
                    if scan::is_excluded(&p, &excludes) {
                        continue;
                    }
                    if let Some(r) = slot.replay.lock().as_mut() {
                        r.push(p.clone());
                    }
                    // 처음 훑는 중이면 훑기가 끝난 뒤 한꺼번에 맞춤 (같은 항목이 두 번 들어가지 않게)
                    if !first {
                        self.apply_path(&slot, &p);
                    }
                }
                slot.dirty.store(true, Ordering::Relaxed);
            }
            self.bump();
            self.repaint();
        }
    }

    /// 경로 하나의 지금 상태를 색인에 맞춤 (있으면 넣거나 고치고, 없으면 지움)
    fn apply_path(self: &Arc<Self>, slot: &Arc<Slot>, path: &str) {
        let st = scan::stat_path(path);
        let existing = slot.seg.read().lookup(path);
        match (existing, st) {
            (Some(0), _) => {}
            (Some(i), Some(e)) => {
                let mut g = slot.seg.write();
                if g.is_dead(i) {
                    return;
                }
                if g.is_dir(i) != (e.flags & fl::DIR != 0) {
                    g.remove(i);
                    drop(g);
                    self.add_path(slot, path, e, 0);
                } else {
                    let changed = g.size[i as usize] != e.size || g.mtime[i as usize] != e.mtime;
                    g.set_meta(i, &e);
                    let f = g.flags[i as usize];
                    drop(g);
                    if changed && e.flags & fl::DIR == 0 {
                        self.enqueue_if_doc(slot, path, &e, f);
                    }
                }
            }
            (Some(i), None) => {
                let was_dir = {
                    let mut g = slot.seg.write();
                    let d = g.is_dir(i);
                    g.remove(i);
                    d
                };
                self.content_forget(path, was_dir);
            }
            (None, Some(e)) => self.add_path(slot, path, e, 0),
            (None, None) => {}
        }
    }

    fn add_path(self: &Arc<Self>, slot: &Arc<Slot>, path: &str, e: RawEntry, depth: u32) {
        let parent_path = match parent_of(path) {
            Some(p) => p,
            None => return,
        };
        let pidx = slot.seg.read().lookup(&parent_path);
        let pidx = match pidx {
            Some(p) => p,
            None => {
                // 부모도 아직 없으면 부모부터 (부모를 훑으면 이 항목도 들어감)
                if depth < 64 && slot.seg.read().relative(&parent_path).is_some() {
                    if let Some(pe) = scan::stat_path(&parent_path) {
                        self.add_path(slot, &parent_path, pe, depth + 1);
                    }
                }
                return;
            }
        };
        let (idx, f) = {
            let mut g = slot.seg.write();
            if g.is_dead(pidx) {
                return;
            }
            if let Some(x) = g.find_child(pidx, e.name.as_bytes()) {
                g.set_meta(x, &e);
                (x, g.flags[x as usize])
            } else {
                let i = g.add(pidx, &e);
                (i, g.flags[i as usize])
            }
        };
        if e.flags & fl::DIR != 0 {
            if e.flags & fl::LINK == 0 && !scan::is_excluded(path, &self.excludes()) {
                // 옮겨 온 폴더는 안이 가득할 수 있음 — 바뀐 만큼만 다시 읽음
                let prog = ScanProgress::default();
                let mut stack = vec![(idx, path.to_string())];
                let excludes = self.excludes();
                while let Some((i, p)) = stack.pop() {
                    if let Ok(sub) = scan::refresh_dir(&slot.seg, i, &p, &prog, &excludes) {
                        stack.extend(sub);
                    }
                }
                self.enqueue_docs_under(slot, idx);
            }
        } else {
            self.enqueue_if_doc(slot, path, &e, f);
        }
    }

    // ───────────── 저장 ─────────────

    fn save_slot(&self, slot: &Slot) {
        let file = self.seg_file(&slot.path);
        {
            let need_compact = {
                let g = slot.seg.read();
                g.dead > 1000 && g.dead * 5 > g.len()
            };
            if need_compact {
                let mut g = slot.seg.write();
                let c = g.compact();
                *g = c;
                drop(g);
                self.bump();
                // 번호가 바뀌어 검색 띠도 새로
                self.refold(slot);
            }
        }
        let g = slot.seg.read();
        if let Err(e) = g.save(&file) {
            crate::platform::log(&format!("색인 저장 실패 {}: {e}", slot.path));
        } else {
            slot.dirty.store(false, Ordering::Relaxed);
            drop(g);
            self.save_usn(slot);
        }
    }

    /// 이름 검색용 접은 이름 띠를 새로 만듦 (읽기 잠금만 — 검색과 함께 돌 수 있음)
    /// 숨겨 두어 메모리를 반납한 동안은 만들지 않음 (창을 열 때 만듦)
    fn refold(&self, slot: &Slot) {
        if self.trimmed.load(Ordering::Relaxed) {
            return;
        }
        let g = slot.seg.read();
        let had_all = g.fold.get(true).is_some();
        g.fold.set(false, Arc::new(crate::fold::Fold::build(&g, false)));
        if had_all {
            g.fold.set(true, Arc::new(crate::fold::Fold::build(&g, true)));
        }
    }

    /// 창을 보이거나 숨김 — 숨긴 뒤 5분이 지나면 메모리를 반납하고, 다시 보이면 바로 검색 띠를 만듦
    pub fn set_visible(self: &Arc<Self>, on: bool) {
        let was = self.visible.swap(on, Ordering::Relaxed);
        if !on {
            if was {
                self.hidden_at.store(now_secs(), Ordering::Relaxed);
            }
            return;
        }
        if self.trimmed.swap(false, Ordering::Relaxed) {
            let e = self.clone();
            std::thread::spawn(move || {
                for s in e.slots.read().clone() {
                    if s.state() == SlotState::Ready {
                        e.refold(&s);
                    }
                }
            });
        }
    }

    /// 깃털 캡처가 판독해 둔 그림 글자를 내용 색인에 바로 넣음 (30초마다, 바뀐 것이 있을 때만)
    /// — 저장 폴더의 '내용' 설정이나 판독 차례와 상관없이 캡처 글자로 곧바로 찾게.
    ///   이름 색인에 있는 파일(켠 위치·제외 안 한 곳·시스템 영역 아님)만, 파일이 기록과 같을 때만
    fn sync_captures(&self) -> usize {
        // ('글자 판독'을 꺼도 깃털 캡처가 읽어 둔 글자는 가져옴 — 스스로 판독만 쉼)
        if !self.settings.read().content_index {
            return 0;
        }
        let last = *self.capture_sig.lock();
        let Some((sig, rows)) = ocr::shared_index_done(last) else { return 0 };
        let enabled: Vec<Arc<Slot>> = self.slots.read().iter().filter(|s| s.cfg.read().enabled).cloned().collect();
        // 아직 목록을 만드는 위치가 있으면 다음에 다시 봄 (그 안의 캡처를 놓치지 않게)
        let all_ready = enabled.iter().all(|s| matches!(s.state(), SlotState::Ready | SlotState::Offline));
        let slots: Vec<Arc<Slot>> = enabled.into_iter().filter(|s| s.state() == SlotState::Ready).collect();
        let mut added = 0;
        for (path, size, mtime_ms) in rows {
            let secs = mtime_ms.div_euclid(1000);
            // 이름 색인에 있는 파일만 (가장 긴 뿌리)
            let Some(slot) = slots.iter().filter(|s| s.seg.read().relative(&path).is_some()).max_by_key(|s| s.path.len()) else { continue };
            // 이름 색인의 경로로 (대소문자가 달라도 같은 파일 하나로)
            let canon = {
                let g = slot.seg.read();
                g.lookup(&path).filter(|&i| i != 0 && !g.is_dead(i) && !fl::sys_hidden(g.flags[i as usize])).map(|i| g.path_of(i))
            };
            let Some(canon) = canon else { continue };
            // 이미 같은 판의 그림 글자가 있으면 건너뜀
            let have = self.store_w.lock().as_ref().and_then(|s| s.lookup(&canon));
            if let Some((_, sz, mt, _, sr)) = have {
                if sz == size && (mt as i64 - secs).abs() <= 2 && sr == src::OCR {
                    continue;
                }
            }
            let Some(e) = scan::stat_path(&canon) else { continue };
            if e.size != size || (e.mtime as i64 - secs).abs() > 2 {
                continue;
            }
            let Some(text) = ocr::from_shared_index(&path, e.size, e.mtime) else { continue };
            let text = content::extract::collapse_ws(&text, content::extract::MAX_CHARS);
            if text.trim().is_empty() {
                continue;
            }
            if let Some(s) = self.store_w.lock().as_ref() {
                if s.put(&canon, e.size, e.mtime, content::ST_OK, &text, "", src::OCR).is_ok() {
                    added += 1;
                }
            }
        }
        if all_ready {
            *self.capture_sig.lock() = sig;
        }
        if added > 0 {
            if let Some(s) = self.store_w.lock().as_ref() {
                self.store_counts(s);
            }
            crate::platform::log(&format!("깃털 캡처 판독 결과 {added}개 가져옴"));
            self.repaint();
        }
        added
    }

    /// 내가 고친 문서인가 — 문서에 적힌 '마지막으로 저장한 사람'이 내 이름이면.
    /// 그 기록이 없거나 아직 못 읽었으면: 공유 드라이브는 내가 연 적 있을 때만, 내 PC 안은 내 것으로
    fn is_mine(&self, seg: &crate::index::Segment, idx: u32, kind: DriveKind, names: &HashSet<String>) -> bool {
        let path = seg.path_of(idx);
        let mt = seg.mtime.get(idx as usize).copied().unwrap_or(0);
        if let Some(Some(who)) = self.editors.get(&path, mt) {
            // 내 이름을 하나도 모르면 가릴 수 없음 → 보임
            return names.is_empty() || names.contains(&crate::editors::norm(&who));
        }
        let f = seg.flags[idx as usize];
        if crate::editors::shared_place(kind, f, &path) {
            self.usage.opened_by_me(&path, seg.name(idx))
        } else {
            true
        }
    }

    /// 이 이름이 내 이름인가
    pub fn is_my_name(&self, n: &str) -> bool {
        self.my_names.read().contains(&crate::editors::norm(n))
    }

        /// 내 이름들 다시 만들기: 오피스·윈도 이름 + 내 문서에 가장 많이 적힌 이름 + 설정에서 더한 것 − 뺀 것
    pub fn refresh_my_names(&self) {
        let slots: Vec<Arc<Slot>> = self.slots.read().iter().filter(|s| s.state() == SlotState::Ready).cloned().collect();
        let learned = self.editors.learned(&|p: &str| {
            slots
                .iter()
                .filter(|s| s.seg.read().relative(p).is_some())
                .max_by_key(|s| s.path.len())
                .map(|s| {
                    let g = s.seg.read();
                    let kind = s.cfg.read().kind;
                    g.lookup(p).map(|i| crate::editors::my_place(&g, i, kind)).unwrap_or(false)
                })
                .unwrap_or(false)
        });
        let st = self.settings.read();
        let not_me: HashSet<String> = st.not_me.iter().map(|n| crate::editors::norm(n)).collect();
        let mut names: HashSet<String> = HashSet::new();
        for n in self.editors.system().iter().chain(learned.iter()).chain(st.my_names.iter()) {
            let k = crate::editors::norm(n);
            if !k.is_empty() && !not_me.contains(&k) {
                names.insert(k);
            }
        }
        *self.my_names.write() = names;
    }

    /// 내 이름들 (보여 주기용): (이름, 어디서 — 0 설정에서 더함 · 1 오피스·윈도 · 2 저절로 배움)
    pub fn my_names_list(&self) -> Vec<(String, u8)> {
        let st = self.settings.read();
        let not_me: HashSet<String> = st.not_me.iter().map(|n| crate::editors::norm(n)).collect();
        let have = self.my_names.read().clone();
        let mut out: Vec<(String, u8)> = Vec::new();
        let mut seen = HashSet::new();
        for n in &st.my_names {
            if seen.insert(crate::editors::norm(n)) {
                out.push((n.clone(), 0));
            }
        }
        for n in self.editors.system() {
            let k = crate::editors::norm(n);
            if !not_me.contains(&k) && seen.insert(k) {
                out.push((n.clone(), 1));
            }
        }
        // 저절로 배운 이름: 내 이름 목록에 있는데 위 둘이 아닌 것 (문서에 적힌 모양으로)
        for (n, _) in self.editors.names_seen() {
            let k = crate::editors::norm(&n);
            if have.contains(&k) && seen.insert(k) {
                out.push((n, 2));
            }
        }
        out
    }

    /// 최근 문서의 '마지막으로 저장한 사람' 읽기 (30초마다, 새로 고쳐진 한글·오피스 문서만, 쉬는 낮은 우선순위)
    fn editor_loop(self: Arc<Self>) {
        crate::platform::background_thread(true);
        let mut tick = 0u64;
        loop {
            if self.quitting.load(Ordering::Relaxed) {
                return;
            }
            let n = self.editor_pass(tick);
            tick += 1;
            std::thread::sleep(Duration::from_secs(if n >= 300 { 2 } else { 30 }));
        }
    }

    /// 한 번 훑기 — 새로 읽은 수
    fn editor_pass(&self, tick: u64) -> usize {
        let now = now_secs() as u32;
        // 최근 30일 문서 중 고친 사람 기록이 있을 수 있는 것 (클라우드 전용 파일은 내려받게 되므로 읽지 않음)
        let slots: Vec<Arc<Slot>> = self.slots.read().iter().filter(|s| s.state() == SlotState::Ready).cloned().collect();
        let mut items: Vec<(String, u32)> = Vec::new();
        for s in &slots {
            // 클라우드 드라이브는 '내용'을 켠 곳만 (읽으면 내려받을 수 있음 — 그 밖은 '내가 연 적 있는지'로 가림)
            {
                let c = s.cfg.read();
                if c.kind == DriveKind::Cloud && !c.content {
                    continue;
                }
            }
            let g = s.seg.read();
            let segs = [(s.id, &*g)];
            for h in search::recent_docs(&segs, &search::Filter::default(), now, 600) {
                let f = g.flags[h.idx as usize];
                let name = g.name_str(h.idx);
                let ext = name.rsplit('.').next().unwrap_or("");
                if f & fl::CLOUD == 0 && crate::content::editor::has_field(ext) && !name.starts_with("~$") {
                    items.push((g.path_of(h.idx), g.mtime[h.idx as usize]));
                }
            }
        }
        items.sort_by(|a, b| b.1.cmp(&a.1));
        let quit = || self.quitting.load(Ordering::Relaxed) || self.auto_pause.load(Ordering::Relaxed) == 1;
        let n = self.editors.fill(&items, 300, &quit);
        if n > 0 || tick % 10 == 0 {
            self.refresh_my_names();
        }
        if n > 0 {
            self.bump();
            self.repaint();
        }
        if tick % 120 == 0 {
            self.editors.prune(now);
        }
        n
    }

    /// 창을 숨긴 지 `after` 초 → 검색 띠를 버리고 메모리 반납 (다시 열면 바로 다시 만듦)
    fn maybe_trim(&self, after: u64) {
        let hidden = !self.visible.load(Ordering::Relaxed);
        if hidden && !self.trimmed.load(Ordering::Relaxed) && now_secs().saturating_sub(self.hidden_at.load(Ordering::Relaxed)) >= after {
            self.trimmed.store(true, Ordering::Relaxed);
            for s in self.slots.read().iter() {
                s.seg.read().fold.clear();
            }
            crate::platform::trim_memory();
        }
    }

    /// 검색 띠가 쓰는 메모리 (바이트)
    pub fn fold_bytes(&self) -> usize {
        self.slots.read().iter().map(|s| s.seg.read().fold.bytes()).sum()
    }

    /// 전체 화면(발표·영상·게임)·배터리를 살펴 내용 읽기를 저절로 쉼 (10초마다)
    fn pause_loop(self: Arc<Self>) {
        loop {
            if self.quitting.load(Ordering::Relaxed) {
                return;
            }
            let v = if crate::platform::fullscreen_busy() {
                1
            } else if crate::platform::on_battery() {
                2
            } else {
                0
            };
            let old = self.auto_pause.swap(v, Ordering::Relaxed);
            if old != v {
                self.queue_cv.notify_all();
                self.repaint();
            }
            std::thread::sleep(Duration::from_secs(10));
        }
    }

    // ───────────── 고속 색인 (NTFS 디스크 목록·변경 기록) ─────────────

    /// 고속 색인을 쓸 드라이브면 드라이브 문자
    fn fast_letter(&self, slot: &Slot) -> Option<char> {
        if !cfg!(windows) || !self.settings.read().fast_index || self.fast_state.load(Ordering::Relaxed) == 1 {
            return None;
        }
        if !matches!(slot.cfg.read().kind, DriveKind::Local | DriveKind::Usb) {
            return None;
        }
        let b = slot.path.as_bytes();
        (b.len() == 3 && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/') && b[0].is_ascii_alphabetic()).then(|| (b[0] as char).to_ascii_uppercase())
    }

    fn usn_file(&self, root: &str) -> PathBuf {
        self.seg_file(root).with_extension("usn")
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    fn load_usn(&self, slot: &Slot) -> Option<(u64, i64)> {
        let t = std::fs::read_to_string(self.usn_file(&slot.path)).ok()?;
        let mut it = t.split_ascii_whitespace();
        let id: u64 = it.next()?.parse().ok()?;
        let pos: i64 = it.next()?.parse().ok()?;
        (id != 0).then_some((id, pos))
    }

    /// 색인과 함께 변경 기록 위치 저장: 지난번에 물어 둔 위치를 씀(그 앞 변경은 이미 색인에 다 들어감)
    fn save_usn(&self, slot: &Slot) {
        let Some(_letter) = self.fast_letter(slot) else { return };
        let (id, safe) = *slot.usn.lock();
        if id == 0 {
            return;
        }
        let _ = std::fs::write(self.usn_file(&slot.path), format!("{id} {safe}"));
        #[cfg(windows)]
        if let Ok((nid, now)) = crate::ntfs::client::usn(_letter) {
            if nid == id {
                *slot.usn.lock() = (id, now);
            }
        }
    }

    /// 도우미로 디스크 목록을 읽어 새 조각을 만듦 (안 되면 None → 보통 훑기)
    #[allow(unused_variables)]
    fn fast_segment(&self, slot: &Slot, prog: &ScanProgress) -> Option<Segment> {
        let letter = self.fast_letter(slot)?;
        #[cfg(windows)]
        {
            let t = Instant::now();
            let (l, id, pos) = match crate::ntfs::client::list(letter, &prog.cancel, |n| prog.files.store(n, Ordering::Relaxed)) {
                Ok(x) => x,
                Err(e) => {
                    crate::platform::log(&format!("고속 색인을 쓰지 못함 {}: {e}", slot.path));
                    *self.fast_msg.lock() = format!("{}: {e}", slot.path);
                    return None;
                }
            };
            let read = t.elapsed();
            let user = crate::ntfs::client::my_profile_name();
            let seg = crate::ntfs::build_segment(&l, &slot.path, &self.excludes(), user.as_deref());
            let dirs = (1..seg.len() as u32).filter(|&i| seg.is_dir(i)).count() as u64;
            prog.dirs.store(dirs, Ordering::Relaxed);
            prog.files.store(seg.live().saturating_sub(1) as u64 - dirs, Ordering::Relaxed);
            *slot.usn.lock() = (id, pos);
            crate::platform::log(&format!("고속 색인 {}: {}개 (읽기 {:?}, 전체 {:?})", slot.path, seg.live().saturating_sub(1), read, t.elapsed()));
            Some(seg)
        }
        #[cfg(not(windows))]
        {
            let _ = letter;
            None
        }
    }

    /// 저장해 둔 색인을 변경 기록으로 지금 상태에 맞춤
    fn catch_up(self: &Arc<Self>, slot: &Arc<Slot>) -> CatchUp {
        let Some(_letter) = self.fast_letter(slot) else { return CatchUp::Unavailable };
        #[cfg(windows)]
        {
            use crate::ntfs::client::{since, Since};
            let Some((id, pos)) = self.load_usn(slot) else { return CatchUp::Rebuild };
            let t = Instant::now();
            match since(_letter, id, pos) {
                Ok(Since::Paths(paths, next)) => {
                    if paths.len() > 150_000 {
                        return CatchUp::Rebuild;
                    }
                    let excludes = self.excludes();
                    let n = paths.len();
                    for p in paths {
                        if !scan::is_excluded(&p, &excludes) {
                            self.apply_path(slot, &p);
                        }
                    }
                    *slot.usn.lock() = (id, next);
                    slot.last_full.store(now_secs(), Ordering::Relaxed);
                    slot.dirty.store(true, Ordering::Relaxed);
                    self.bump();
                    self.repaint();
                    self.save_slot(slot);
                    crate::platform::log(&format!("변경 기록으로 따라잡음 {}: {n}곳 {:?}", slot.path, t.elapsed()));
                    CatchUp::Done
                }
                Ok(Since::Reset) => CatchUp::Rebuild,
                Err(e) => {
                    crate::platform::log(&format!("변경 기록을 읽지 못함 {}: {e}", slot.path));
                    CatchUp::Unavailable
                }
            }
        }
        #[cfg(not(windows))]
        CatchUp::Unavailable
    }

    /// 도우미 상태 확인 (관리 스레드에서)
    fn check_fast(&self) {
        #[cfg(windows)]
        {
            use crate::ntfs::client;
            let st = if !client::installed() {
                1
            } else if client::hello().map(|v| v >= crate::ntfs::helper::PROTO).unwrap_or(false) {
                2
            } else {
                3
            };
            self.fast_state.store(st, Ordering::Relaxed);
        }
        #[cfg(not(windows))]
        self.fast_state.store(1, Ordering::Relaxed);
    }

    /// 고속 색인 켜기·끄기 (관리자 승인 창이 뜸)
    pub fn set_fast(self: &Arc<Self>, on: bool) {
        if self.fast_busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let e = self.clone();
        std::thread::spawn(move || {
            *e.fast_msg.lock() = "관리자 승인을 기다리는 중…".into();
            e.repaint();
            #[cfg(windows)]
            {
                use crate::ntfs::client;
                if on {
                    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                    match client::run_elevated(&format!("--helper-install \"{exe}\"")) {
                        Ok(0) => {
                            e.update_settings(|s| s.fast_index = true);
                            e.check_fast();
                            *e.fast_msg.lock() = "켜짐 — 드라이브 목록을 다시 읽는 중".into();
                            e.repaint();
                            let slots = e.slots.read().clone();
                            for s in slots {
                                if s.cfg.read().enabled && e.fast_letter(&s).is_some() && s.state() == SlotState::Ready {
                                    e.verify(&s);
                                }
                            }
                            *e.fast_msg.lock() = String::new();
                        }
                        Ok(code) => *e.fast_msg.lock() = format!("도우미를 설치하지 못함 (코드 {code})"),
                        Err(m) => *e.fast_msg.lock() = m,
                    }
                } else {
                    e.update_settings(|s| s.fast_index = false);
                    match client::run_elevated("--helper-remove") {
                        Ok(0) => {
                            e.fast_state.store(1, Ordering::Relaxed);
                            *e.fast_msg.lock() = String::new();
                        }
                        Ok(code) => *e.fast_msg.lock() = format!("꺼짐 (도우미는 지우지 못함, 코드 {code})"),
                        Err(m) => *e.fast_msg.lock() = format!("꺼짐 (도우미는 남아 있음: {m})"),
                    }
                }
            }
            #[cfg(not(windows))]
            {
                let _ = on;
                *e.fast_msg.lock() = "윈도에서만 쓸 수 있음".into();
            }
            e.fast_busy.store(false, Ordering::SeqCst);
            e.repaint();
        });
    }

    pub fn save_all(&self) {
        self.editors.save();
        for s in self.slots.read().iter() {
            if s.dirty.load(Ordering::Relaxed) && matches!(s.state(), SlotState::Ready | SlotState::Verifying) {
                self.save_slot(s);
            }
        }
    }

    pub fn shutdown(&self) {
        self.quitting.store(true, Ordering::SeqCst);
        for s in self.slots.read().iter() {
            s.prog.read().cancel.store(true, Ordering::Relaxed);
        }
        self.save_all();
        self.queue_cv.notify_all();
    }

    /// 주기 작업: 저장, 감시가 안 되는 드라이브 다시 훑기, 연결 확인
    fn maint_loop(self: Arc<Self>) {
        // 글자 판독 언어 확인 (화면 스레드가 아닌 여기서 — 판독 기능은 MTA에서 부름)
        let lang = ocr::language().unwrap_or_default();
        let had_none = self.store_r.lock().as_ref().map(|s| s.count_src(src::OCR_NOENGINE)).unwrap_or(0);
        let ok = !lang.is_empty();
        *self.cstats.ocr_lang.lock() = Some(lang);
        self.check_fast();
        if ok && had_none > 0 {
            // 판독 언어가 새로 생김 → 못 읽었던 그림을 다시
            self.rescan_content();
        }
        self.usage.refresh_recent();
        self.repaint();
        let mut tick = 0u64;
        loop {
            std::thread::sleep(Duration::from_secs(30));
            if self.quitting.load(Ordering::Relaxed) {
                return;
            }
            tick += 1;
            if tick % 20 == 0 {
                self.save_all();
            }
            if tick % 10 == 0 {
                self.usage.refresh_recent();
            }
            self.maybe_trim(300);
            self.sync_captures();
            // 접은 이름 띠: 없거나 새로 붙은 항목이 많으면 다시 (검색 때 하나씩 확인할 몫을 줄임)
            if !self.trimmed.load(Ordering::Relaxed) {
                for s in self.slots.read().clone() {
                    if s.state() == SlotState::Ready {
                        let (len, covered) = {
                            let g = s.seg.read();
                            (g.len(), g.fold.get(false).map(|f| f.n as usize))
                        };
                        if covered.map(|c| len - c.min(len) > 20_000.max(len / 20)).unwrap_or(true) {
                            self.refold(&s);
                        }
                    }
                }
            }
            let minutes = self.settings.read().rescan_minutes.max(5) as u64;
            let slots = self.slots.read().clone();
            for s in slots {
                if !s.cfg.read().enabled {
                    continue;
                }
                match s.state() {
                    SlotState::Offline => {
                        if Self::root_online(&s.path) {
                            let e = self.clone();
                            std::thread::spawn(move || {
                                if s.seg.read().len() <= 1 {
                                    e.first_scan(&s);
                                } else {
                                    e.start_watch(&s);
                                    e.verify(&s);
                                }
                            });
                        }
                    }
                    SlotState::Ready => {
                        if !Self::root_online(&s.path) {
                            s.set_state(SlotState::Offline);
                            self.stop_watch(&s);
                            self.repaint();
                            continue;
                        }
                        let age = now_secs().saturating_sub(s.last_full.load(Ordering::Relaxed));
                        // 네트워크·클라우드 드라이브는 감시가 걸려도 알림이 안 올 수 있어 주기적으로 다시 확인
                        let remote = matches!(s.cfg.read().kind, DriveKind::Network | DriveKind::Cloud);
                        if (!s.watch_ok.load(Ordering::Relaxed) || remote) && age > minutes * 60 {
                            let e = self.clone();
                            std::thread::spawn(move || e.verify(&s));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // ───────────── 설정 바꾸기 ─────────────

    pub fn update_settings(&self, f: impl FnOnce(&mut Settings)) {
        let mut s = self.settings.write();
        f(&mut s);
        s.save(&self.dir);
    }

    pub fn set_root_enabled(self: &Arc<Self>, path: &str, on: bool) {
        self.update_settings(|s| {
            if let Some(r) = s.roots.iter_mut().find(|r| same_path(&r.path, path)) {
                r.enabled = on;
            }
        });
        let slot = self.slots.read().iter().find(|s| same_path(&s.path, path)).cloned();
        if let Some(slot) = slot {
            slot.cfg.write().enabled = on;
            if on {
                slot.set_state(SlotState::Loading);
                let e = self.clone();
                std::thread::spawn(move || e.init_slot(slot));
            } else {
                slot.prog.read().cancel.store(true, Ordering::Relaxed);
                self.stop_watch(&slot);
                slot.set_state(SlotState::Disabled);
                // 저장해 둔 색인은 두고 메모리에서만 내림 (다시 켜면 바로 불러옴)
                if slot.dirty.load(Ordering::Relaxed) && !slot.busy.load(Ordering::SeqCst) {
                    self.save_slot(&slot);
                }
                let e = self.clone();
                let s2 = slot.clone();
                std::thread::spawn(move || {
                    // 훑기가 멈출 때까지 기다렸다가 비움
                    for _ in 0..100 {
                        if !s2.busy.load(Ordering::SeqCst) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    if s2.state() == SlotState::Disabled {
                        let mut g = s2.seg.write();
                        let gen = g.gen.wrapping_add(1).max(1);
                        *g = Segment::new(&s2.path);
                        g.gen = gen;
                    }
                    e.bump();
                    e.repaint();
                });
            }
        }
        self.bump();
        self.repaint();
    }

    pub fn set_root_content(self: &Arc<Self>, path: &str, on: bool) {
        self.update_settings(|s| {
            if let Some(r) = s.roots.iter_mut().find(|r| same_path(&r.path, path)) {
                r.content = on;
            }
        });
        let slot = self.slots.read().iter().find(|s| same_path(&s.path, path)).cloned();
        if let Some(slot) = slot {
            slot.cfg.write().content = on;
            if on {
                let e = self.clone();
                std::thread::spawn(move || e.reconcile_content(&slot));
            } else {
                self.drop_queue_under(path);
            }
        }
    }

    /// 폴더 넣기 (네트워크 공유·특정 폴더)
    pub fn add_folder(self: &Arc<Self>, path: &str) -> Result<(), String> {
        let p = path.trim().trim_matches('"').to_string();
        if !Path::new(&p).is_dir() {
            return Err("폴더를 찾을 수 없음".into());
        }
        for s in self.slots.read().iter() {
            if s.cfg.read().enabled && s.seg.read().relative(&p).is_some() {
                return Err(format!("이미 '{}'에 들어 있음", s.title()));
            }
            if same_path(&s.path, &p) {
                return Err("이미 넣은 폴더".into());
            }
        }
        let cfg = RootCfg {
            path: p.clone(),
            enabled: true,
            content: true,
            kind: DriveKind::Folder,
            label: p.rsplit(['\\', '/']).find(|x| !x.is_empty()).unwrap_or(&p).to_string(),
            provider: String::new(),
            auto: false,
        };
        self.update_settings(|s| s.roots.push(cfg.clone()));
        self.add_slot(cfg);
        Ok(())
    }

    /// 내용 대기열만 다시 맞춤 (판독을 켰을 때 등 — 파일 목록은 다시 훑지 않음)
    pub fn rescan_content(self: &Arc<Self>) {
        let e = self.clone();
        std::thread::spawn(move || {
            let slots = e.slots.read().clone();
            for s in slots {
                if s.state() == SlotState::Ready {
                    e.reconcile_content(&s);
                }
            }
        });
    }

    pub fn set_excludes(self: &Arc<Self>, list: Vec<String>) {
        self.update_settings(|s| s.excludes = list);
        self.rescan_all();
    }

    // ───────────── 내용 색인 ─────────────

    fn content_allowed(&self, slot: &Slot, path: &str, size: u64, flags: u16) -> bool {
        let st = self.settings.read();
        if !st.content_index {
            return false;
        }
        let cfg = slot.cfg.read();
        if !cfg.enabled || !cfg.content {
            return false;
        }
        if flags & (fl::DIR | fl::SYSAREA) != 0 || (flags & fl::HIDDEN != 0 && flags & fl::SYSTEM != 0) {
            return false;
        }
        // 클라우드 전용 파일은 클라우드 드라이브에서 내용 색인을 켠 경우에만 (내려받기 생김)
        if flags & fl::CLOUD != 0 && cfg.kind != DriveKind::Cloud {
            return false;
        }
        if size == 0 {
            return false;
        }
        let name = path.rsplit(['\\', '/']).next().unwrap_or("");
        if name.starts_with("~$") || name.starts_with(".~") {
            return false;
        }
        let ext = String::from_utf8_lossy(ext_of(name.as_bytes())).to_string();
        if content::extract::is_content_ext(&ext) {
            return !rule_skips(&st, size, &ext);
        }
        // 그림: 사진 원본보다 작은 것 — 깃털 캡처가 읽어 둔 글자는 판독을 꺼도, 작은 캡처라도 가져옴
        // (스스로 판독은 판독을 켰을 때, 아이콘 크기보다 큰 것만 — 작업 프로세스가 가림)
        ocr::is_image_ext(&ext) && (ocr::TINY_IMAGE_BYTES..=ocr::MAX_IMAGE_BYTES).contains(&size)
    }

    /// 판독 일감 우선순위: 보통 문서보다 늘 뒤, 그 안에서는 최근 것부터
    fn ocr_priority(flags: u16, mtime: u32) -> u64 {
        let mut p = mtime as u64 / 4;
        if flags & fl::USERDOC != 0 {
            p += 1 << 28;
        }
        p
    }

    fn ocr_wanted(&self) -> bool {
        let st = self.settings.read();
        st.content_index && st.ocr
    }

    /// 문서 차례 — 아주 큰 문서(100MB 넘음)는 보통 문서를 다 읽은 뒤에 (판독보다는 앞)
    fn doc_priority(flags: u16, mtime: u32, size: u64) -> u64 {
        if size > BIG_DOC {
            Self::ocr_priority(flags, mtime) + (1 << 29)
        } else {
            Self::priority(flags, mtime)
        }
    }

    fn priority(flags: u16, mtime: u32) -> u64 {
        let mut p = mtime as u64;
        if flags & fl::USERDOC != 0 {
            p += 20 * 365 * 86_400;
        }
        p
    }

    fn enqueue(&self, path: String, pri: u64, delay: u64) {
        self.enqueue_job(path, pri, delay, false);
    }

    fn enqueue_job(&self, path: String, pri: u64, delay: u64, ocr: bool) {
        let mut q = self.queue.lock();
        if q.1.insert(path.clone()) {
            q.0.push(QItem { pri, path, ready_at: now_secs() + delay, ocr });
            if ocr {
                self.cstats.ocr_pending.fetch_add(1, Ordering::Relaxed);
            }
            self.queue_cv.notify_one();
        }
    }

    fn enqueue_if_doc(&self, slot: &Slot, path: &str, e: &RawEntry, flags: u16) {
        if self.content_allowed(slot, path, e.size, flags) {
            // 저장이 끝나도록 잠깐 기다렸다 읽음
            // 새로 생기거나 바뀐 문서는 먼저 (아주 큰 문서는 그대로 맨 나중)
            let pri = if e.size > BIG_DOC { Self::doc_priority(flags, e.mtime, e.size) } else { Self::priority(flags, e.mtime) + 365 * 86_400 * 40 };
            self.enqueue(path.to_string(), pri, 3);
        }
    }

    fn enqueue_docs_under(&self, slot: &Slot, idx: u32) {
        let mut items = Vec::new();
        {
            let g = slot.seg.read();
            let mut stack = vec![idx];
            while let Some(x) = stack.pop() {
                let mut c = g.first_child[x as usize];
                while c != NONE {
                    if g.is_dir(c) {
                        stack.push(c);
                    } else {
                        items.push((g.path_of(c), g.size[c as usize], g.flags[c as usize], g.mtime[c as usize]));
                    }
                    c = g.next_sib[c as usize];
                }
            }
        }
        for (p, size, f, mt) in items {
            if self.content_allowed(slot, &p, size, f) {
                self.enqueue(p, Self::doc_priority(f, mt, size), 2);
            }
        }
    }

    fn content_forget(&self, path: &str, dir: bool) {
        if let Some(s) = self.store_w.lock().as_ref() {
            let _ = if dir { s.remove_under(path).map(|_| ()) } else { s.remove(path) };
        }
        if let Some(s) = self.store_w.lock().as_ref() {
            self.store_counts(s);
        }
    }

    fn drop_queue_under(&self, root: &str) {
        let rl = scan::norm_lower(root);
        let mut q = self.queue.lock();
        let items: Vec<QItem> = std::mem::take(&mut q.0).into_vec();
        let mut keep = BinaryHeap::new();
        for it in items {
            if scan::norm_lower(&it.path).starts_with(&rl) {
                q.1.remove(&it.path);
                if it.ocr {
                    self.cstats.ocr_pending.fetch_sub(1, Ordering::Relaxed);
                }
            } else {
                keep.push(it);
            }
        }
        q.0 = keep;
    }

    /// 색인과 내용 DB를 맞춤: 새·바뀐 문서는 대기열로, 없어진 문서는 지움
    /// (내용 색인을 꺼 둔 동안에는 손대지 않음 — 다시 켰을 때 처음부터 읽지 않게)
    fn reconcile_content(&self, slot: &Slot) {
        if !self.settings.read().content_index || !slot.cfg.read().content || !slot.cfg.read().enabled {
            return;
        }
        let known = match self.store_w.lock().as_ref() {
            Some(s) => s.all_under(&slot.path),
            None => return,
        };
        let mut present: HashSet<String> = HashSet::new();
        let mut todo = Vec::new();
        let mut ocr_todo = Vec::new();
        let ocr_on = self.ocr_wanted();
        let engine_ok = self.cstats.ocr_lang.lock().as_ref().map(|l| !l.is_empty()).unwrap_or(false);
        {
            let g = slot.seg.read();
            for i in 1..g.len() as u32 {
                let f = g.flags[i as usize];
                if f & (fl::DEAD | fl::DIR) != 0 {
                    continue;
                }
                let name = g.name_str(i);
                let ext = String::from_utf8_lossy(ext_of(name.as_bytes())).to_string();
                if !content::extract::is_content_ext(&ext) && !ocr::is_image_ext(&ext) {
                    continue;
                }
                let p = g.path_of(i);
                let size = g.size[i as usize];
                let mt = g.mtime[i as usize];
                // 크기·프로그램 파일 설정으로 이제 읽지 않는 문서는 내용 DB에서 뺌 (아래에서 지움)
                if content::extract::is_content_ext(&ext) && known.contains_key(&p) && rule_skips(&self.settings.read(), size, &ext) {
                    continue;
                }
                if self.content_allowed(slot, &p, size, f) {
                    match known.get(&p) {
                        Some((s, t, _, sr)) if *s == size && *t == mt => {
                            // 판독을 기다리는 것 · 판독 언어가 새로 생겨 다시 판독할 것
                            if ocr_on && (*sr == src::OCR_WAIT || (*sr == src::OCR_NOENGINE && engine_ok)) {
                                ocr_todo.push((p.clone(), Self::ocr_priority(f, mt)));
                            }
                        }
                        _ => todo.push((p.clone(), Self::doc_priority(f, mt, size))),
                    }
                }
                present.insert(p);
            }
        }
        // 지워진 문서만 정리 (뿌리 아래)
        if let Some(s) = self.store_w.lock().as_ref() {
            for p in known.keys() {
                if !present.contains(p) {
                    let _ = s.remove(p);
                }
            }
            self.store_counts(s);
        }
        for (p, pri) in todo {
            self.enqueue(p, pri, 0);
        }
        for (p, pri) in ocr_todo {
            self.enqueue_job(p, pri, 0, true);
        }
        self.repaint();
    }

    pub fn content_pending(&self) -> usize {
        self.queue.lock().0.len()
    }

    /// 내용 DB 상태별 개수를 cstats에 담음
    fn store_counts(&self, s: &content::Store) {
        let c = s.status_counts();
        let cs = &self.cstats;
        cs.rows.store(c[0], Ordering::Relaxed);
        cs.docs.store(c[1], Ordering::Relaxed);
        cs.empty.store(c[2], Ordering::Relaxed);
        cs.failed_db.store(c[3], Ordering::Relaxed);
        cs.skipped.store(c[4], Ordering::Relaxed);
        cs.counted_at.store((now_f64() * 1000.0) as u64, Ordering::Relaxed);
        cs.added_at_count.store(cs.added.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    /// 문서 내용 색인 진행 — 처리를 마친 문서, 남은 보통 문서, 남은 판독, 분당 속도, 남은 시간(초)
    pub fn content_progress(&self) -> ContentProgress {
        let pend = self.content_pending() as u64;
        let ocr = self.cstats.ocr_pending.load(Ordering::Relaxed).min(pend);
        let left = pend - ocr;
        let rate = rate_of(&self.cstats.recent.lock(), now_f64());
        let cs = &self.cstats;
        // 마지막으로 센 뒤에 새로 더한 것까지 (세는 것은 1.5초에 한 번)
        let since = cs.added.load(Ordering::Relaxed).saturating_sub(cs.added_at_count.load(Ordering::Relaxed));
        ContentProgress {
            done: cs.rows.load(Ordering::Relaxed) + since,
            left,
            ocr_left: ocr,
            per_min: rate.map(|r| r * 60.0),
            eta_secs: rate.filter(|_| left > 0).map(|r| (left as f64 / r).ceil() as u64),
        }
    }

    fn content_loop(self: Arc<Self>) {
        crate::platform::background_thread(true);
        let mut worker: Option<Worker> = None;
        loop {
            let item = {
                let mut q = self.queue.lock();
                loop {
                    if self.quitting.load(Ordering::Relaxed) {
                        return;
                    }
                    let auto = self.auto_pause.load(Ordering::Relaxed);
                    if !self.content_paused.load(Ordering::Relaxed) && auto != 1 {
                        if let Some(top) = q.0.peek().filter(|t| !(t.ocr && auto == 2)) {
                            if top.ready_at <= now_secs() {
                                let it = q.0.pop().unwrap();
                                q.1.remove(&it.path);
                                if it.ocr {
                                    self.cstats.ocr_pending.fetch_sub(1, Ordering::Relaxed);
                                }
                                break it;
                            }
                        }
                    }
                    self.queue_cv.wait_for(&mut q, Duration::from_millis(1000));
                }
            };
            *self.cstats.current.lock() = item.path.clone();
            if item.ocr && !self.ocr_wanted() {
                self.cstats.current.lock().clear();
                continue;
            }
            self.index_one(&item.path, item.ocr, &mut worker);
            self.cstats.current.lock().clear();
            if !item.ocr {
                let mut r = self.cstats.recent.lock();
                let t = now_f64();
                r.push_back(t);
                while r.len() > 600 || r.front().is_some_and(|f| t - f > RATE_WINDOW) {
                    r.pop_front();
                }
            }
            if self.content_pending() % 20 == 0 {
                self.repaint();
            }
        }
    }

    fn index_one(&self, path: &str, ocr_job: bool, worker: &mut Option<Worker>) {
        let Some(e) = scan::stat_path(path) else {
            self.content_forget(path, false);
            return;
        };
        if e.flags & fl::DIR != 0 {
            return;
        }
        let max = {
            let st = self.settings.read();
            if st.content_no_max { u64::MAX } else { st.content_max_mb as u64 * 1024 * 1024 }
        };
        let mut job = Job::Text;
        let mut existed = false;
        {
            let guard = self.store_w.lock();
            let Some(s) = guard.as_ref() else { return };
            if let Some((_, size, mtime, _st, sr)) = s.lookup(path) {
                existed = true;
                if size == e.size && mtime == e.mtime {
                    // 그대로임: 판독 일감이고 판독을 기다리는 것만 판독
                    if !(ocr_job && matches!(sr, src::OCR_WAIT | src::OCR_NOENGINE)) {
                        return;
                    }
                    job = Job::Ocr;
                }
            }
            if e.size > max {
                if s.put(path, e.size, e.mtime, content::ST_SKIPPED, "", "너무 큼", src::DOC).is_ok() && !existed {
                    self.cstats.added.fetch_add(1, Ordering::Relaxed);
                }
                return;
            }
            // 폴더를 옮기거나 이름을 바꾼 경우: 다시 뽑지 않고 경로만 바꿈
            if job == Job::Text {
                let name = path.rsplit(['\\', '/']).next().unwrap_or("");
                if let Some((id, _old)) = s.find_moved(name, e.size, e.mtime) {
                    let _ = s.repath(id, path);
                    return;
                }
            }
        }
        // 크기에 따라 넉넉히 (1MB 당 1초 + 기본 40초). 판독은 그림 90초, 스캔 PDF 10분
        let timeout = match job {
            Job::Text => Duration::from_secs(40 + e.size / (1024 * 1024)),
            Job::Ocr if path.to_ascii_lowercase().ends_with(".pdf") => Duration::from_secs(600),
            Job::Ocr => Duration::from_secs(90),
        };
        let mut tries = 0;
        let result = loop {
            if worker.as_mut().map(|w| !w.alive()).unwrap_or(true) {
                *worker = Worker::spawn().ok();
            }
            let Some(w) = worker.as_mut() else { break Err("작업 프로세스를 띄우지 못함".to_string()) };
            match w.run(job, path, timeout) {
                Ok(o) => break Ok(o),
                Err(WorkerError::Failed(m)) => break Err(m),
                Err(WorkerError::Timeout) => {
                    *worker = None;
                    break Err("시간 초과".into());
                }
                Err(WorkerError::Dead) => {
                    *worker = None;
                    tries += 1;
                    if tries >= 2 {
                        break Err("읽다가 멈춤".into());
                    }
                }
            }
        };
        let guard = self.store_w.lock();
        let Some(s) = guard.as_ref() else { return };
        let st_of = |t: &str| if t.is_empty() { content::ST_EMPTY } else { content::ST_OK };
        let mut want_ocr = false;
        match result {
            Ok(o) => {
                let (sr, note) = match o.kind {
                    OutKind::Doc => (src::DOC, ""),
                    OutKind::NeedOcr => {
                        want_ocr = true;
                        (src::OCR_WAIT, "판독 기다림")
                    }
                    OutKind::Ocr => {
                        self.cstats.ocr_done.fetch_add(1, Ordering::Relaxed);
                        (src::OCR, "")
                    }
                    OutKind::NoEngine => {
                        *self.cstats.ocr_lang.lock() = Some(String::new());
                        (src::OCR_NOENGINE, ocr::no_engine_msg())
                    }
                    OutKind::OcrFailed => (src::OCR_FAIL, "판독 실패"),
                };
                let note = if o.text.is_empty() && note.is_empty() { "글자 없음" } else { note };
                let _ = s.put(path, e.size, e.mtime, st_of(&o.text), &o.text, note, sr);
                if let Some(w) = &o.words {
                    let _ = s.put_boxes(path, w);
                }
            }
            Err(m) => {
                if job == Job::Text {
                    self.cstats.failed.fetch_add(1, Ordering::Relaxed);
                    let _ = s.put(path, e.size, e.mtime, content::ST_FAILED, "", &m, src::DOC);
                } else {
                    // 판독만 실패: 문서 글자는 그대로 두고 다시 판독하지 않게 표시
                    let text = s.text_of(path).unwrap_or_default();
                    let _ = s.put(path, e.size, e.mtime, st_of(&text), &text, &m, src::OCR_FAIL);
                }
            }
        }
        self.cstats.done_now.fetch_add(1, Ordering::Relaxed);
        if !existed && job == Job::Text {
            self.cstats.added.fetch_add(1, Ordering::Relaxed);
        }
        // 개수는 1.5초에 한 번까지 (작은 문서가 많을 때 문서마다 세면 읽기가 느려짐) — 대기열이 비면 바로
        let now_ms = (now_f64() * 1000.0) as u64;
        if now_ms.saturating_sub(self.cstats.counted_at.load(Ordering::Relaxed)) > 1500 || self.content_pending() == 0 {
            self.store_counts(s);
        }
        drop(guard);
        if want_ocr && self.ocr_wanted() {
            let no_engine = self.cstats.ocr_lang.lock().as_ref().map(|l| l.is_empty()).unwrap_or(false);
            if !no_engine {
                self.enqueue_job(path.to_string(), Self::ocr_priority(0, e.mtime), 1, true);
            }
        }
    }

    #[allow(dead_code)] // 다음 판: 본문 미리 보기
    pub fn content_text(&self, path: &str) -> Option<String> {
        self.store_r.lock().as_ref()?.text_of(path)
    }

    // ───────────── 검색 ─────────────

    pub fn submit(&self, req: SearchReq) {
        self.cancel_content.store(true, Ordering::SeqCst);
        let _ = self.req_tx.send(req);
    }

    /// 지금 검색을 멈춤 — 문서 내용 찾기를 그만두고 찾은 데까지 결과로 내보냄
    pub fn stop_search(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        self.cancel_content.store(true, Ordering::SeqCst);
    }

    pub fn result(&self) -> Option<Arc<SearchRes>> {
        self.result.lock().clone()
    }

    fn publish(&self, r: SearchRes) {
        *self.result.lock() = Some(Arc::new(r));
        self.repaint();
    }

    /// 클라우드 드라이브 파일 가운데 PC 폴더에도 같은 파일(이름·크기)이 있는 것 — 1:1 동기화한 폴더가 결과에 두 번 나오지 않게.
    /// 다 만든 표를 바로 돌려주고, 색인이 바뀌었으면 (30초에 한 번까지) 뒤에서 새로 만듦. 처음엔 None
    pub fn twins(self: &Arc<Self>) -> Option<Arc<Twins>> {
        let cur = self.twins.lock().clone();
        let changes = self.changes.load(Ordering::Relaxed);
        let stale = match &cur {
            None => true,
            Some(t) => t.changes != changes && t.at.elapsed() >= Duration::from_secs(30),
        };
        if stale && !self.twins_busy.swap(true, Ordering::SeqCst) {
            let me = self.clone();
            std::thread::spawn(move || {
                let t = me.build_twins(changes);
                *me.twins.lock() = Some(Arc::new(t));
                me.twins_busy.store(false, Ordering::SeqCst);
                me.repaint();
            });
        }
        cur
    }

    fn build_twins(&self, changes: u64) -> Twins {
        let slots: Vec<Arc<Slot>> = self.slots.read().clone();
        let n = slots.iter().map(|s| s.id as usize + 1).max().unwrap_or(0);
        let mut gens = vec![u32::MAX; n];
        let mut cloud = vec![false; n];
        for s in &slots {
            cloud[s.id as usize] = s.cfg.read().kind == DriveKind::Cloud;
        }
        let mut local: HashSet<u64> = HashSet::new();
        if cloud.iter().any(|c| *c) {
            for s in slots.iter().filter(|s| !cloud[s.id as usize]) {
                let seg = s.seg.read();
                for i in 1..seg.len() {
                    if seg.flags[i] & (fl::DEAD | fl::DIR) != 0 || seg.size[i] == 0 {
                        continue;
                    }
                    local.insert(twin_key(seg.name(i as u32), seg.size[i]));
                }
            }
        }
        let mut hide: HashSet<(u16, u32)> = HashSet::new();
        for s in slots.iter().filter(|s| cloud[s.id as usize]) {
            let seg = s.seg.read();
            gens[s.id as usize] = seg.gen;
            if local.is_empty() {
                continue;
            }
            for i in 1..seg.len() {
                if seg.flags[i] & (fl::DEAD | fl::DIR) != 0 || seg.size[i] == 0 {
                    continue;
                }
                if local.contains(&twin_key(seg.name(i as u32), seg.size[i])) {
                    hide.insert((s.id, i as u32));
                }
            }
        }
        let version = TWIN_VER.fetch_add(1, Ordering::Relaxed) + 1;
        Twins { at: Instant::now(), changes, version, gens, hide }
    }

    fn search_loop(self: Arc<Self>, rx: Receiver<SearchReq>) {
        let mut prev: Option<(Query, Filter, u64, Vec<Hit>)> = None;
        loop {
            let mut req = match rx.recv() {
                Ok(r) => r,
                Err(_) => return,
            };
            while let Ok(r) = rx.try_recv() {
                req = r;
            }
            self.cancel_content.store(false, Ordering::SeqCst);
            self.stop_flag.store(false, Ordering::SeqCst);
            let t0 = Instant::now();
            if !req.variants.is_empty() {
                self.run_variants(&req, &rx, t0);
                prev = None;
                continue;
            }
            let q = Query::parse(&req.text, req.phrase);
            let now = now_secs() as u32;
            let changes = self.changes.load(Ordering::Relaxed);
            let slots: Vec<Arc<Slot>> = self.slots.read().iter().filter(|s| s.searchable()).cloned().collect();
            // 화면에서 고른 조건 + 검색어 안 조건 (ext: size: date:)
            let eff = req.filter.merged(&q);
            let mut res = SearchRes {
                seq: req.seq,
                text: req.text.clone(),
                sort: req.sort,
                dirs: req.dirs,
                filter: eff.clone(),
                changes,
                phrase: req.phrase,
                ..Default::default()
            };
            {
                let guards: Vec<_> = slots.iter().map(|s| (s.id, s.seg.read())).collect();
                let segs: Vec<(u16, &Segment)> = guards.iter().map(|(id, g)| (*id, &**g)).collect();
                let all = self.slots.read().len();
                res.gens = vec![0; all];
                for (id, g) in &guards {
                    res.gens[*id as usize] = g.gen;
                }
                // 검색어도 조건도 없으면 '최근에 고친 문서', 조건만 있으면 조건에 맞는 파일 모두
                if q.terms.is_empty() && eff.is_plain() {
                    res.hits = search::recent_docs(&segs, &eff, now, 600);
                    // 내가 고친 것·다른 사람이 고친 것을 각각 보일지 (기본: 내 것만 — 검색 결과에는 늘 나옴)
                    let (show_mine, show_others) = {
                        let st = self.settings.read();
                        (st.recent_mine, st.recent_others)
                    };
                    if !(show_mine && show_others) {
                        let names = self.my_names.read().clone();
                        let kinds: HashMap<u16, DriveKind> =
                            self.slots.read().iter().map(|s| (s.id, s.cfg.read().kind)).collect();
                        let (mut hm, mut ho) = (0, 0);
                        res.hits.retain(|h| {
                            let Some((_, seg)) = segs.iter().find(|(i, _)| *i == h.slot) else { return show_mine };
                            let mine = self.is_mine(seg, h.idx, kinds.get(&h.slot).copied().unwrap_or_default(), &names);
                            let keep = if mine { show_mine } else { show_others };
                            if !keep {
                                if mine {
                                    hm += 1;
                                } else {
                                    ho += 1;
                                }
                            }
                            keep
                        });
                        res.hidden_mine = hm;
                        res.hidden_others = ho;
                    }
                    res.hits.truncate(300);
                    res.recent = true;
                    res.content_done = true;
                    prev = None;
                } else {
                    let within = match &prev {
                        Some((pq, pf, pc, ph)) if *pf == eff && *pc == changes && q.refines(pq) => Some(ph.as_slice()),
                        _ => None,
                    };
                    let hits = search::search_names(&segs, &q, &eff, now, within);
                    prev = Some((Query::parse(&req.text, req.phrase), eff.clone(), changes, hits.clone()));
                    res.hits = hits;
                    res.name_count = res.hits.len();
                    let lookup = |id: u16| segs.iter().find(|(i, _)| *i == id).map(|(_, s)| *s);
                    if req.sort == SortBy::Relevance {
                        self.usage.apply(&mut res.hits, &lookup, now);
                    }
                    // 결과가 많으면 위쪽만 먼저 줄 세워 바로 보여 주고, 다 줄 세운 것은 이어서
                    if res.hits.len() > 6000 && req.sort != SortBy::Path {
                        search::sort_top(&mut res.hits, req.sort, req.dirs, &lookup, 1500);
                        let mut early = res.clone();
                        early.ms = t0.elapsed().as_secs_f32() * 1000.0;
                        early.content_done = !(req.content && !q.content_terms.is_empty());
                        if !req.quiet {
                            self.publish(early);
                        }
                        if !rx.is_empty() {
                            continue;
                        }
                    }
                    search::sort_hits(&mut res.hits, req.sort, req.dirs, &lookup);
                }
            }
            res.ms = t0.elapsed().as_secs_f32() * 1000.0;
            let want_content = req.content && !q.content_terms.is_empty() && !res.recent;
            res.content_done = !want_content;
            if !want_content {
                self.publish(res);
                continue;
            }
            // 이름 결과 먼저 보여 주고, 내용 결과를 더함 (다시 찾기면 다 찾은 뒤 한 번에)
            if !req.quiet {
                self.publish(res.clone());
            }
            // 내용 결과는 찾는 대로 흘려 보냄 (최근 문서부터) — 첫 묶음은 바로, 그다음은 0.12초마다
            let mut chits: Vec<ContentHit> = Vec::new();
            let mut shown = 0usize;
            let mut last = Instant::now();
            let mut where_cache = HashMap::new();
            let truncated = match self.store_r.lock().as_ref() {
                Some(s) => s.search_stream(&q.content_terms, CONTENT_LIMIT, CONTENT_BUDGET, &self.cancel_content, &mut |b| {
                    chits.extend_from_slice(b);
                    if !req.quiet && chits.len() > shown && (shown == 0 || last.elapsed() > Duration::from_millis(120)) {
                        let mut part = res.clone();
                        self.merge_content(&mut part, chits.clone(), now, &mut where_cache);
                        part.ms = t0.elapsed().as_secs_f32() * 1000.0;
                        self.publish(part);
                        shown = chits.len();
                        last = Instant::now();
                    }
                    rx.is_empty()
                }),
                None => false,
            };
            if !rx.is_empty() {
                continue;
            }
            self.merge_content(&mut res, chits, now, &mut where_cache);
            res.stopped = self.stop_flag.load(Ordering::SeqCst);
            res.content_truncated = truncated || res.stopped;
            res.content_done = true;
            res.ms = t0.elapsed().as_secs_f32() * 1000.0;
            self.publish(res);
        }
    }

    /// AI로 찾기 — 낱말 묶음마다 따로 찾아 합침 (같은 파일은 한 줄로, 여러 묶음에 걸리면 위로)
    fn run_variants(&self, req: &SearchReq, rx: &Receiver<SearchReq>, t0: Instant) {
        // `~낱말 …조건` 은 이름만 비슷한 글자로 찾는 묶음 (자연어 검색의 회사·기관 이름)
        let (fuzzy_v, plain_v): (Vec<&String>, Vec<&String>) = req.variants.iter().partition(|v| v.starts_with('~'));
        // 낱말 하나 묶음은 띄어쓰기·붙임표가 달라도 맞게 (YU 네트워크 = yu네트워크)
        let qs: Vec<Query> = plain_v
            .iter()
            .map(|v| Query::parse(v, v.split_whitespace().filter(|w| !w.contains(':')).count() == 1))
            .collect();
        // 조건이 같은 것끼리 모아 이름을 한 번만 훑음 (패턴 여러 개를 한꺼번에)
        let mut fz: Vec<(String, Vec<crate::fuzzy::Pattern>)> = Vec::new();
        for v in &fuzzy_v {
            let mut it = v[1..].splitn(2, ' ');
            let (Some(w), cond) = (it.next(), it.next().unwrap_or("").to_string()) else { continue };
            let Some(pat) = crate::fuzzy::Pattern::new(w) else { continue };
            match fz.iter_mut().find(|(c, _)| *c == cond) {
                Some((_, ps)) => ps.push(pat),
                None => fz.push((cond, vec![pat])),
            }
        }
        let Some(first) = qs.first() else { return };
        let now = now_secs() as u32;
        let changes = self.changes.load(Ordering::Relaxed);
        let slots: Vec<Arc<Slot>> = self.slots.read().iter().filter(|s| s.searchable()).cloned().collect();
        // 조건은 묶음마다 같음 — 첫 묶음 것으로 (내용 결과 거르기에도 씀)
        let eff = req.filter.merged(first);
        // 형광펜: 묶음들의 낱말 모두
        let mut words: Vec<&str> = Vec::new();
        for v in &plain_v {
            for w in v.split_whitespace().filter(|w| !w.contains(':')) {
                if !words.contains(&w) {
                    words.push(w);
                }
            }
        }
        let mut res = SearchRes {
            seq: req.seq,
            text: words.join(" "),
            sort: req.sort,
            dirs: req.dirs,
            filter: eff.clone(),
            changes,
            phrase: false,
            ..Default::default()
        };
        {
            let guards: Vec<_> = slots.iter().map(|s| (s.id, s.seg.read())).collect();
            let segs: Vec<(u16, &Segment)> = guards.iter().map(|(id, g)| (*id, &**g)).collect();
            res.gens = vec![0; self.slots.read().len()];
            for (id, g) in &guards {
                if let Some(x) = res.gens.get_mut(*id as usize) {
                    *x = g.gen;
                }
            }
            let mut at: HashMap<(u16, u32), usize> = HashMap::new();
            let mut hits: Vec<Hit> = Vec::new();
            for q in &qs {
                // 낱말도 조건도 없으면 모든 파일이 걸리므로 건너뜀
                if q.terms.is_empty() && req.filter.merged(q).is_plain() {
                    continue;
                }
                for h in search::search_names(&segs, q, &req.filter, now, None) {
                    match at.get(&(h.slot, h.idx)) {
                        Some(&k) => {
                            let e = &mut hits[k];
                            e.score = e.score.max(h.score) + 30;
                            e.m |= h.m;
                        }
                        None => {
                            at.insert((h.slot, h.idx), hits.len());
                            hits.push(h);
                        }
                    }
                }
            }
            // 비슷한 글자로 이름 찾기 — 이미 걸린 것은 점수만 조금 더함
            for (cond, pats) in &fz {
                let cq = Query::parse(cond, false);
                for h in search::search_fuzzy_names(&segs, pats, &cq, &req.filter, now) {
                    match at.get(&(h.slot, h.idx)) {
                        Some(&k) => hits[k].score += 10,
                        None => {
                            at.insert((h.slot, h.idx), hits.len());
                            hits.push(h);
                        }
                    }
                }
            }
            res.hits = hits;
            res.name_count = res.hits.len();
            let lookup = |id: u16| segs.iter().find(|(i, _)| *i == id).map(|(_, s)| *s);
            if req.sort == SortBy::Relevance {
                self.usage.apply(&mut res.hits, &lookup, now);
            }
            search::sort_hits(&mut res.hits, req.sort, req.dirs, &lookup);
        }
        let want = req.content && qs.iter().any(|q| !q.content_terms.is_empty());
        res.content_done = !want;
        res.ms = t0.elapsed().as_secs_f32() * 1000.0;
        // 내용: 묶음마다 차례로 — 같은 파일은 나온 횟수를 더함
        let n = qs.iter().filter(|q| !q.content_terms.is_empty()).count().max(1) as u32;
        res.prog = (0, n as u16);
        if !want {
            self.publish(res);
            return;
        }
        if !req.quiet {
            self.publish(res.clone());
        }
        let c0 = Instant::now();
        let mut all: Vec<ContentHit> = Vec::new();
        let mut at: HashMap<String, usize> = HashMap::new();
        let mut where_cache = HashMap::new();
        let mut truncated = false;
        for (k, q) in qs.iter().filter(|q| !q.content_terms.is_empty()).enumerate() {
            // 멈춤 — 남은 묶음은 건너뜀
            if self.stop_flag.load(Ordering::SeqCst) {
                break;
            }
            let left = n.saturating_sub(k as u32).max(1);
            let budget = (ASK_CONTENT_TOTAL.saturating_sub(c0.elapsed()) / left).clamp(Duration::from_millis(400), Duration::from_millis(1500));
            let found = match self.store_r.lock().as_ref() {
                Some(s) => s.search(&q.content_terms, CONTENT_LIMIT, budget, &self.cancel_content),
                None => (Vec::new(), false),
            };
            truncated |= found.1;
            for h in found.0 {
                match at.get(&h.path) {
                    Some(&k) => all[k].count += h.count,
                    None => {
                        at.insert(h.path.clone(), all.len());
                        all.push(h);
                    }
                }
            }
            if !rx.is_empty() {
                return;
            }
            if !req.quiet && !self.stop_flag.load(Ordering::SeqCst) {
                let mut part = res.clone();
                self.merge_content(&mut part, all.clone(), now, &mut where_cache);
                part.prog = ((k + 1) as u16, n as u16);
                part.ms = t0.elapsed().as_secs_f32() * 1000.0;
                self.publish(part);
            }
        }
        self.merge_content(&mut res, all, now, &mut where_cache);
        res.stopped = self.stop_flag.load(Ordering::SeqCst);
        res.prog = (n as u16, n as u16);
        res.content_truncated = truncated || res.stopped;
        res.content_done = true;
        res.ms = t0.elapsed().as_secs_f32() * 1000.0;
        self.publish(res);
    }

    /// 바로 답하는 검색 (깃털 탐색기 통로용) — 관련도 순, 설정의 '시스템 파일 보이기'를 따름
    pub fn query_sync(&self, text: &str, phrase: bool, content: bool) -> SearchRes {
        let t0 = Instant::now();
        let q = Query::parse(text, phrase);
        let now = now_secs() as u32;
        let filter = Filter { show_system: self.settings.read().show_system, ..Default::default() }.merged(&q);
        let mut res = SearchRes {
            text: text.to_string(),
            sort: SortBy::Relevance,
            filter: filter.clone(),
            changes: self.changes.load(Ordering::Relaxed),
            phrase,
            ..Default::default()
        };
        if q.terms.is_empty() && filter.is_plain() {
            res.content_done = true;
            return res;
        }
        {
            let slots: Vec<Arc<Slot>> = self.slots.read().iter().filter(|s| s.searchable()).cloned().collect();
            let guards: Vec<_> = slots.iter().map(|s| (s.id, s.seg.read())).collect();
            let segs: Vec<(u16, &Segment)> = guards.iter().map(|(id, g)| (*id, &**g)).collect();
            res.hits = search::search_names(&segs, &q, &filter, now, None);
            res.name_count = res.hits.len();
            let lookup = |id: u16| segs.iter().find(|(i, _)| *i == id).map(|(_, s)| *s);
            self.usage.apply(&mut res.hits, &lookup, now);
            search::sort_hits(&mut res.hits, SortBy::Relevance, DirOrder::Mixed, &lookup);
        }
        if content && !q.content_terms.is_empty() {
            let cancel = AtomicBool::new(false);
            let (chits, truncated) = match self.store_r.lock().as_ref() {
                Some(s) => s.search(&q.content_terms, 400, Duration::from_millis(1500), &cancel),
                None => (Vec::new(), false),
            };
            self.merge_content(&mut res, chits, now, &mut HashMap::new());
            res.content_truncated = truncated;
        }
        res.content_done = true;
        res.ms = t0.elapsed().as_secs_f32() * 1000.0;
        res
    }

    /// 내용 결과를 이름 결과에 합침 (같은 파일이면 '제목·내용 모두')
    /// `cache`: 경로 → (조각 id, 항목) — 찾는 대로 여러 번 합칠 때 다시 찾지 않게
    fn merge_content(&self, res: &mut SearchRes, chits: Vec<ContentHit>, now: u32, cache: &mut HashMap<String, Option<(u16, u32)>>) {
        let slots: Vec<Arc<Slot>> = self.slots.read().iter().filter(|s| s.searchable()).cloned().collect();
        let guards: Vec<_> = slots.iter().map(|s| (s.id, s.seg.read())).collect();
        let mut pos: HashMap<(u16, u32), usize> = HashMap::with_capacity(res.hits.len());
        for (k, h) in res.hits.iter().enumerate() {
            pos.insert((h.slot, h.idx), k);
        }
        let f = &res.filter;
        let mut kept = Vec::new();
        let mut fresh: Vec<Hit> = Vec::new();
        let mut seen: HashSet<(u16, u32)> = HashSet::new();
        for ch in chits {
            // 가장 긴 뿌리 경로에 속하는 조각
            let best = *cache.entry(ch.path.clone()).or_insert_with(|| {
                let mut best: Option<(usize, u32)> = None;
                for (k, (_, g)) in guards.iter().enumerate() {
                    if g.relative(&ch.path).is_some() {
                        if let Some(i) = g.lookup(&ch.path) {
                            let better = best.map(|(b, _)| g.root_path.len() > guards[b].1.root_path.len()).unwrap_or(true);
                            if better {
                                best = Some((k, i));
                            }
                        }
                    }
                }
                best.map(|(k, i)| (guards[k].0, i))
            });
            // 그사이 위치 목록이 바뀌었을 수 있어 조각은 id 로 다시 찾음
            let Some((sid0, idx)) = best else { continue };
            let Some(k) = guards.iter().position(|(id, _)| *id == sid0) else { continue };
            if idx as usize >= guards[k].1.len() {
                continue;
            }
            let (sid, g) = (&guards[k].0, &guards[k].1);
            if !f.slots.is_empty() && !f.slots.contains(sid) {
                continue;
            }
            let flags = g.flags[idx as usize];
            if flags & fl::DEAD != 0 {
                continue;
            }
            // 종류·날짜·크기·확장자 (검색어 안 조건은 res.filter 에 이미 합쳐 둠)
            if !f.passes(g, idx) {
                continue;
            }
            // 같은 파일이 두 번 오면 (경로 대소문자만 다른 옛 기록 등) 한 줄로
            if !seen.insert((*sid, idx)) {
                continue;
            }
            kept.push(ch);
            let ci = kept.len() as u32;
            let c = &kept[ci as usize - 1];
            let cscore = 220 + (c.count.min(20) as i32) * 8;
            match pos.get(&(*sid, idx)) {
                Some(&p) => {
                    let h = &mut res.hits[p];
                    h.m |= M_CONTENT;
                    h.extra = ci;
                    h.score += 250 + (c.count.min(20) as i32) * 5;
                }
                None => {
                    let base = search::base_score(g, idx, g.name(idx), flags, now);
                    fresh.push(Hit { slot: *sid, idx, score: cscore + base, m: M_CONTENT, extra: ci });
                }
            }
        }
        res.content_count = kept.len();
        res.contents = kept;
        let lookup = |id: u16| guards.iter().find(|(i, _)| *i == id).map(|(_, s)| &**s);
        if res.sort == SortBy::Relevance {
            self.usage.apply(&mut fresh, &lookup, now);
        }
        res.hits.extend(fresh);
        search::sort_hits(&mut res.hits, res.sort, res.dirs, &lookup);
        let _ = M_NAME;
    }

    // ───────────── 화면용 정보 ─────────────

    pub fn total_entries(&self) -> u64 {
        self.slots.read().iter().filter(|s| s.searchable()).map(|s| s.seg.read().live().saturating_sub(1) as u64).sum()
    }
}

pub fn same_path(a: &str, b: &str) -> bool {
    scan::norm_lower(a).trim_end_matches(['\\', '/']) == scan::norm_lower(b).trim_end_matches(['\\', '/'])
}

pub fn parent_of(path: &str) -> Option<String> {
    let t = path.trim_end_matches(['\\', '/']);
    let p = t.rfind(['\\', '/'])?;
    let parent = &t[..p];
    if parent.is_empty() {
        return Some(t[..p + 1].to_string());
    }
    // `C:` → `C:\`
    if parent.len() == 2 && parent.ends_with(':') {
        return Some(format!("{parent}\\"));
    }
    Some(parent.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parents() {
        assert_eq!(parent_of("C:\\a\\b.txt").as_deref(), Some("C:\\a"));
        assert_eq!(parent_of("C:\\a").as_deref(), Some("C:\\"));
        assert_eq!(parent_of("/home/x").as_deref(), Some("/home"));
        assert_eq!(parent_of("/home").as_deref(), Some("/"));
        assert!(same_path("C:\\Users\\", "c:\\users") || !cfg!(windows));
    }

    #[test]
    fn content_rules() {
        let mut st = Settings::default();
        // 기본: 크기 제한 없음, 작은 문서도 읽음, 프로그램 파일은 안 읽음
        assert!(!rule_skips(&st, 5 << 30, "pdf"));
        assert!(!rule_skips(&st, 1, "hwp"));
        assert!(rule_skips(&st, 2048, "json") && rule_skips(&st, 2048, "LOG"));
        assert!(!rule_skips(&st, 2048, "txt") && !rule_skips(&st, 2048, "csv"));
        st.content_code = true;
        assert!(!rule_skips(&st, 2048, "json"));
        st.content_no_max = false;
        st.content_max_mb = 100;
        assert!(rule_skips(&st, 101 << 20, "pdf") && !rule_skips(&st, 99 << 20, "pdf"));
        st.content_min_kb = 10;
        assert!(rule_skips(&st, 9 * 1024, "hwp") && !rule_skips(&st, 10 * 1024, "hwp"));
        // 아주 큰 문서는 보통 문서보다 뒤, 판독보다는 앞
        let t = 1_790_000_000u32;
        let big = Engine::doc_priority(0, t, 200 << 20);
        assert!(big < Engine::priority(0, 1_100_000_000) && big > Engine::ocr_priority(fl::USERDOC, t));
        assert_eq!(Engine::doc_priority(0, t, 1 << 20), Engine::priority(0, t));
    }

    #[test]
    fn content_rate_and_percent() {
        let now = 10_000.0;
        // 30초 동안 30개 → 초당 1개
        let t: VecDeque<f64> = (0..30).map(|i| now - 30.0 + i as f64).collect();
        let r = rate_of(&t, now).unwrap();
        assert!((r - 1.0).abs() < 0.01, "{r}");
        // 너무 적거나 짧으면 재지 않음
        let few: VecDeque<f64> = (0..4).map(|i| now - 40.0 + i as f64).collect();
        assert!(rate_of(&few, now).is_none());
        let short: VecDeque<f64> = (0..10).map(|i| now - 5.0 + i as f64 * 0.4).collect();
        assert!(rate_of(&short, now).is_none());
        // 10분 넘은 것은 빼고 셈
        let mut old: VecDeque<f64> = (0..50).map(|i| now - 2000.0 + i as f64).collect();
        old.extend((0..30).map(|i| now - 30.0 + i as f64));
        assert!((rate_of(&old, now).unwrap() - 1.0).abs() < 0.01);
        // 진행률: 남은 게 있으면 100%로 올리지 않음
        let p = ContentProgress { done: 9_999, left: 1, ..Default::default() };
        assert_eq!(p.total(), 10_000);
        assert!(p.percent() < 100.0 && p.percent() >= 99.9);
        let p = ContentProgress { done: 1_234, left: 766, ..Default::default() };
        assert!((p.percent() - 61.7).abs() < 1e-9);
        assert_eq!(ContentProgress::default().percent(), 100.0);
    }

    /// 엔진 전체: 첫 색인 → 검색 띠 → 숨겨 두면 반납 → 다시 열면 다시 만듦
    #[test]
    #[cfg(not(windows))]
    fn engine_fold_lifecycle() {
        let base = std::env::temp_dir().join(format!("ffeng-{}", std::process::id()));
        let docs = base.join("docs");
        std::fs::create_dir_all(docs.join("sub")).unwrap();
        std::fs::write(docs.join("SEED LAB 운영계획.txt"), "첫 줄\n기술 이전 성과 보고 — seed-lab 운영").unwrap();
        for i in 0..50 {
            std::fs::write(docs.join("sub").join(format!("file{i}.txt")), format!("내용 {i}")).unwrap();
        }
        std::env::set_var("FF_DATA", base.join("data"));
        std::env::set_var("FF_ROOT", &docs);
        let eng = Engine::start();
        let wait = |f: &dyn Fn() -> bool| {
            let t = Instant::now();
            while !f() && t.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(50));
            }
            f()
        };
        assert!(wait(&|| eng.slots.read().iter().all(|s| s.state() == SlotState::Ready)), "색인 준비");
        assert!(wait(&|| eng.fold_bytes() > 0), "검색 띠 만듦");
        assert_eq!(eng.query_sync("seed lab", true, false).hits.len(), 1);
        // 조건만 써도 조건에 맞는 파일 모두 (검색어 없이), 조건이 엇갈리면 없음
        assert_eq!(eng.query_sync("ext:txt", true, false).hits.len(), 51);
        assert_eq!(eng.query_sync("file1 ext:txt size:<1kb date:오늘", true, false).hits.len(), 11);
        assert_eq!(eng.query_sync("file1 size:>1mb", true, false).hits.len(), 0);
        assert_eq!(eng.query_sync("seed lab date:작년", true, false).hits.len(), 0);
        assert!(eng.query_sync("size:", true, false).hits.is_empty());
        // AI로 찾기: 낱말 묶음마다 찾아 합침 — 한 묶음만 맞아도 나오고, 같은 파일은 한 줄
        let req = |seq: u64, v: &[&str]| SearchReq {
            seq,
            text: String::new(),
            phrase: true,
            filter: Filter::default(),
            sort: SortBy::Relevance,
            dirs: DirOrder::Mixed,
            content: false,
            variants: v.iter().map(|x| x.to_string()).collect(),
            quiet: false,
        };
        eng.submit(req(900, &["seed lab", "운영계획 ext:txt", "없는낱말"]));
        assert!(wait(&|| eng.result().map(|r| r.seq == 900 && r.content_done).unwrap_or(false)), "묶음 검색");
        let r = eng.result().unwrap();
        assert_eq!(r.hits.len(), 1);
        assert!(!r.phrase && r.text.contains("운영계획") && !r.text.contains("ext:"));
        eng.submit(req(901, &["file1", "file2 date:작년"]));
        assert!(wait(&|| eng.result().map(|r| r.seq == 901).unwrap_or(false)));
        // 조건은 첫 묶음 것이 함께 걸리지 않음 — 묶음마다 자기 조건 (file1·file1x 11개, file2 는 작년 것 없음)
        assert_eq!(eng.result().unwrap().hits.len(), 11);
        // 멈춤은 그때 검색에만 — 다음 검색(조용히 다시 찾기)은 멈추지 않고 다 찾은 것 하나만 내보냄
        eng.stop_search();
        let mut q = req(902, &["seed lab"]);
        q.quiet = true;
        eng.submit(q);
        assert!(wait(&|| eng.result().map(|r| r.seq == 902).unwrap_or(false)), "조용히 다시 찾기");
        let r = eng.result().unwrap();
        assert!(r.content_done && !r.stopped);
        assert_eq!(r.hits.len(), 1);
        // 숨겨 두면 반납, 그동안도 검색은 됨 (띠 없이)
        eng.set_visible(false);
        eng.maybe_trim(0);
        assert_eq!(eng.fold_bytes(), 0);
        assert_eq!(eng.query_sync("seed lab", true, false).hits.len(), 1);
        eng.set_visible(true);
        assert!(wait(&|| eng.fold_bytes() > 0), "다시 열면 다시 만듦");
        // 최근에 고친 문서: 문서에 적힌 '마지막으로 저장한 사람'으로 내 것·남의 것 가리기
        let mkdocx = |name: &str, who: &str| {
            use std::io::Write;
            let f = std::fs::File::create(docs.join(name)).unwrap();
            let mut z = zip::ZipWriter::new(f);
            z.start_file("docProps/core.xml", zip::write::SimpleFileOptions::default()).unwrap();
            write!(z, "<cp:coreProperties xmlns:cp=\"c\"><cp:lastModifiedBy>{who}</cp:lastModifiedBy></cp:coreProperties>").unwrap();
            z.finish().unwrap();
        };
        mkdocx("내가 고친 보고서.docx", "창용");
        mkdocx("남이 고친 보고서.docx", "김선미");
        assert!(wait(&|| eng.query_sync("고친 보고서", true, false).hits.len() == 2), "문서 이름 색인");
        eng.update_settings(|s| s.my_names = vec!["창용".into()]);
        assert!(eng.editor_pass(1) >= 2);
        assert!(eng.is_my_name(" 창용 ") && !eng.is_my_name("김선미"));
        let mine = |n: &str| {
            let s = eng.slots.read()[0].clone();
            let g = s.seg.read();
            let i = g.lookup(&docs.join(n).to_string_lossy()).unwrap();
            let kind = s.cfg.read().kind;
            let names = eng.my_names.read().clone();
            eng.is_mine(&g, i, kind, &names)
        };
        assert!(mine("내가 고친 보고서.docx"));
        assert!(!mine("남이 고친 보고서.docx"));
        assert!(mine("SEED LAB 운영계획.txt"), "기록이 없는 내 PC 문서는 내 것");
        assert_eq!(eng.editor_pass(2), 0, "바뀐 것이 없으면 다시 읽지 않음");
        // 이름을 빼면 내 것이 아님
        eng.update_settings(|s| s.my_names.clear());
        eng.refresh_my_names();
        let has_system = !eng.editors.system().is_empty();
        if !has_system {
            assert!(mine("남이 고친 보고서.docx"), "내 이름을 하나도 모르면 가리지 않음");
        }
        // 깃털 캡처 공용 색인 → 내용 색인 (저장 폴더 설정·판독 차례와 상관없이 그림 글자로 찾음)
        let cap = docs.join("캡처 2026-12-08.png");
        std::fs::write(&cap, vec![0u8; 9000]).unwrap(); // 판독 대상 크기(20KB)보다 작음 → 깃털파인더가 스스로 읽지 않음
        let cdb = base.join("image-text.db");
        let _env = ocr::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("FF_IMAGE_INDEX", &cdb);
        {
            // 깃털 캡처가 만드는 것과 같은 표 (feather-capture src/index.cpp)
            let c = rusqlite::Connection::open(&cdb).unwrap();
            c.execute_batch(
                "CREATE TABLE images(id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE COLLATE NOCASE, size INTEGER DEFAULT 0, mtime INTEGER DEFAULT 0,
                  width INTEGER DEFAULT 0, height INTEGER DEFAULT 0, captured_at INTEGER DEFAULT 0, app TEXT DEFAULT '', title TEXT DEFAULT '',
                  url TEXT DEFAULT '', source TEXT DEFAULT '', ocr_state INTEGER DEFAULT 0, ocr_lang TEXT DEFAULT '', text TEXT DEFAULT '',
                  words TEXT DEFAULT '', original TEXT DEFAULT '', sha256 TEXT DEFAULT '');
                 CREATE VIRTUAL TABLE images_fts USING fts5(text, title, app, url, path, content='images', content_rowid='id', tokenize='trigram');
                 CREATE TRIGGER images_ai AFTER INSERT ON images BEGIN
                   INSERT INTO images_fts(rowid,text,title,app,url,path) VALUES(new.id,new.text,new.title,new.app,new.url,new.path); END;",
            )
            .unwrap();
            let md = std::fs::metadata(&cap).unwrap();
            let ms = md.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
            let words = r#"{"v":1,"lang":"ko","w":[[1,2,30,12,0,"회의"],[32,2,60,12,0,"자료"],[1,20,40,30,1,"씨드-랩"]]}"#;
            c.execute(
                "INSERT INTO images(path,size,mtime,captured_at,app,source,ocr_state,text,words) VALUES(?1,?2,?3,?3,'chrome','feather-capture',1,?4,?5)",
                rusqlite::params![cap.to_string_lossy(), md.len() as i64, ms, "회의 자료\n씨드-랩 운영", words],
            )
            .unwrap();
            // 판독이 안 끝난 것은 가져오지 않음
            c.execute("INSERT INTO images(path,size,mtime,ocr_state,text) VALUES('/없는/그림.png',1,1,0,'씨드랩')", []).unwrap();
        }
        // 파일 쪽에서 바로 읽기 (작업 프로세스가 쓰는 것) + 형광펜용 낱말 자리·출처
        let md = std::fs::metadata(&cap).unwrap();
        let secs = md.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as u32;
        assert_eq!(ocr::from_shared_index(&cap.to_string_lossy(), md.len(), secs).as_deref(), Some("회의 자료\n씨드-랩 운영"));
        assert!(ocr::from_shared_index(&cap.to_string_lossy(), md.len() + 1, secs).is_none(), "파일이 바뀌었으면 쓰지 않음");
        let cd = ocr::capture_data(&cap).expect("공용 색인의 낱말 자리");
        assert!(cd.from_capture && cd.app == "chrome" && cd.words.len() == 3);
        // 이름 색인에 들어온 뒤 가져옴
        assert!(wait(&|| eng.query_sync("캡처 2026", true, false).hits.len() == 1), "캡처 파일 이름 색인");
        assert_eq!(eng.sync_captures(), 1);
        assert_eq!(eng.sync_captures(), 0, "바뀐 것이 없으면 다시 보지 않음");
        let r = eng.query_sync("씨드랩", true, true);
        assert_eq!(r.contents.len(), 1, "그림 속 글자로 찾음 (붙임표 무시)");
        assert_eq!(r.contents[0].src, src::OCR);
        assert!(r.hits.iter().any(|h| h.m & crate::search::M_CONTENT != 0));
        std::env::remove_var("FF_IMAGE_INDEX");
        eng.shutdown();
        std::env::remove_var("FF_DATA");
        std::env::remove_var("FF_ROOT");
        std::fs::remove_dir_all(&base).ok();
    }
}

/// 동기화된 클라우드 파일 표
pub struct Twins {
    at: Instant,
    changes: u64,
    /// 표를 새로 만들 때마다 늘어남 (화면이 다시 거를지 판단)
    pub version: u64,
    /// 슬롯마다 표를 만들 때의 색인 세대 (클라우드 슬롯만, 나머지는 u32::MAX)
    pub gens: Vec<u32>,
    /// 숨길 클라우드 항목 (슬롯, 번호)
    pub hide: HashSet<(u16, u32)>,
}

static TWIN_VER: AtomicU64 = AtomicU64::new(0);

/// 같은 파일인지 볼 열쇠 — 이름(영문 대소문자 무시)과 크기
fn twin_key(name: &[u8], size: u64) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in name {
        h ^= b.to_ascii_lowercase() as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^ size.wrapping_mul(0x9E37_79B9_7F4A_7C15)
}
