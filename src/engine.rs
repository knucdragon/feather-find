//! 엔진 — 드라이브마다 색인을 불러오고·훑고·감시하며, 검색 요청을 받아 결과를 만듦

use crate::content::{self, worker::Worker, worker::WorkerError, ContentHit, Store};
use crate::index::{fl, now_secs, RawEntry, Segment, NONE};
use crate::query::{ext_of, Query};
use crate::scan::{self, DriveKind, ScanProgress};
use crate::search::{self, Filter, Hit, SortBy, M_CONTENT, M_NAME};
use crate::settings::{RootCfg, Settings};
use crossbeam_channel::{Receiver, Sender};
use parking_lot::{Condvar, Mutex, RwLock};
use std::collections::{BinaryHeap, HashMap, HashSet};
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
    pub content: bool,
}

#[derive(Default)]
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
    pub changes: u64,
    /// 검색어 없이 보여 주는 최근 문서
    pub recent: bool,
    pub sort: SortBy,
    pub filter: Filter,
    pub content_on: bool,
    pub phrase: bool,
}

/// 내용 색인 대기열 항목
#[derive(PartialEq, Eq)]
struct QItem {
    pri: u64,
    path: String,
    ready_at: u64,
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

#[derive(Default)]
pub struct ContentStats {
    pub docs: AtomicU64,
    pub done_now: AtomicU64,
    pub failed: AtomicU64,
    pub current: Mutex<String>,
}

pub struct Engine {
    pub dir: PathBuf,
    pub slots: RwLock<Vec<Arc<Slot>>>,
    pub settings: RwLock<Settings>,
    /// 색인이 바뀔 때마다 증가 (결과 다시 계산 판단용)
    pub changes: AtomicU64,
    ev_tx: Sender<WatchMsg>,
    req_tx: Sender<SearchReq>,
    cancel_content: AtomicBool,
    result: Mutex<Option<Arc<SearchRes>>>,
    repaint: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    store_w: Mutex<Option<Store>>,
    store_r: Mutex<Option<Store>>,
    queue: Mutex<(BinaryHeap<QItem>, HashSet<String>)>,
    queue_cv: Condvar,
    pub cstats: ContentStats,
    pub content_paused: AtomicBool,
    quitting: AtomicBool,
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
            dir: dir.clone(),
            slots: RwLock::new(Vec::new()),
            settings: RwLock::new(settings.clone()),
            changes: AtomicU64::new(1),
            ev_tx,
            req_tx,
            cancel_content: AtomicBool::new(false),
            result: Mutex::new(None),
            repaint: Mutex::new(None),
            store_w: Mutex::new(store_w),
            store_r: Mutex::new(store_r),
            queue: Mutex::new((BinaryHeap::new(), HashSet::new())),
            queue_cv: Condvar::new(),
            cstats: ContentStats::default(),
            content_paused: AtomicBool::new(false),
            quitting: AtomicBool::new(false),
        });
        eng.cstats.docs.store(docs, Ordering::Relaxed);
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
        eng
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
        let fresh = RwLock::new(Segment::new(&slot.path));
        let excludes = self.excludes();
        let kind = slot.cfg.read().kind;
        scan::scan_into(&fresh, 0, &slot.path, Self::threads_for(kind).min(4), true, &prog, &excludes);
        if prog.cancel.load(Ordering::Relaxed) || self.quitting.load(Ordering::Relaxed) {
            *slot.replay.lock() = None;
            self.after_cancel(slot);
            return;
        }
        let mut seg = fresh.into_inner();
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
            }
        }
        let g = slot.seg.read();
        if let Err(e) = g.save(&file) {
            crate::platform::log(&format!("색인 저장 실패 {}: {e}", slot.path));
        } else {
            slot.dirty.store(false, Ordering::Relaxed);
        }
    }

    pub fn save_all(&self) {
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
        if size > st.content_max_mb as u64 * 1024 * 1024 || size == 0 {
            return false;
        }
        let name = path.rsplit(['\\', '/']).next().unwrap_or("");
        if name.starts_with("~$") || name.starts_with(".~") {
            return false;
        }
        let ext = String::from_utf8_lossy(ext_of(name.as_bytes())).to_string();
        content::extract::is_content_ext(&ext)
    }

    fn priority(flags: u16, mtime: u32) -> u64 {
        let mut p = mtime as u64;
        if flags & fl::USERDOC != 0 {
            p += 20 * 365 * 86_400;
        }
        p
    }

    fn enqueue(&self, path: String, pri: u64, delay: u64) {
        let mut q = self.queue.lock();
        if q.1.insert(path.clone()) {
            q.0.push(QItem { pri, path, ready_at: now_secs() + delay });
            self.queue_cv.notify_one();
        }
    }

    fn enqueue_if_doc(&self, slot: &Slot, path: &str, e: &RawEntry, flags: u16) {
        if self.content_allowed(slot, path, e.size, flags) {
            // 저장이 끝나도록 잠깐 기다렸다 읽음
            self.enqueue(path.to_string(), Self::priority(flags, e.mtime) + 365 * 86_400 * 40, 3);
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
                self.enqueue(p, Self::priority(f, mt), 2);
            }
        }
    }

    fn content_forget(&self, path: &str, dir: bool) {
        if let Some(s) = self.store_w.lock().as_ref() {
            let _ = if dir { s.remove_under(path).map(|_| ()) } else { s.remove(path) };
        }
        self.cstats.docs.store(self.store_w.lock().as_ref().map(|s| s.count_ok()).unwrap_or(0), Ordering::Relaxed);
    }

    fn drop_queue_under(&self, root: &str) {
        let rl = scan::norm_lower(root);
        let mut q = self.queue.lock();
        let items: Vec<QItem> = std::mem::take(&mut q.0).into_vec();
        let mut keep = BinaryHeap::new();
        for it in items {
            if scan::norm_lower(&it.path).starts_with(&rl) {
                q.1.remove(&it.path);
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
        {
            let g = slot.seg.read();
            for i in 1..g.len() as u32 {
                let f = g.flags[i as usize];
                if f & (fl::DEAD | fl::DIR) != 0 {
                    continue;
                }
                let name = g.name_str(i);
                let ext = String::from_utf8_lossy(ext_of(name.as_bytes())).to_string();
                if !content::extract::is_content_ext(&ext) {
                    continue;
                }
                let p = g.path_of(i);
                let size = g.size[i as usize];
                let mt = g.mtime[i as usize];
                if self.content_allowed(slot, &p, size, f) {
                    match known.get(&p) {
                        Some((s, t, _)) if *s == size && *t == mt => {}
                        _ => todo.push((p.clone(), Self::priority(f, mt))),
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
            self.cstats.docs.store(s.count_ok(), Ordering::Relaxed);
        }
        for (p, pri) in todo {
            self.enqueue(p, pri, 0);
        }
        self.repaint();
    }

    pub fn content_pending(&self) -> usize {
        self.queue.lock().0.len()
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
                    if !self.content_paused.load(Ordering::Relaxed) {
                        if let Some(top) = q.0.peek() {
                            if top.ready_at <= now_secs() {
                                let it = q.0.pop().unwrap();
                                q.1.remove(&it.path);
                                break it;
                            }
                        }
                    }
                    self.queue_cv.wait_for(&mut q, Duration::from_millis(1000));
                }
            };
            *self.cstats.current.lock() = item.path.clone();
            self.index_one(&item.path, &mut worker);
            self.cstats.current.lock().clear();
            if self.content_pending() % 20 == 0 {
                self.repaint();
            }
        }
    }

    fn index_one(&self, path: &str, worker: &mut Option<Worker>) {
        let Some(e) = scan::stat_path(path) else {
            self.content_forget(path, false);
            return;
        };
        if e.flags & fl::DIR != 0 {
            return;
        }
        let max = self.settings.read().content_max_mb as u64 * 1024 * 1024;
        {
            let guard = self.store_w.lock();
            let Some(s) = guard.as_ref() else { return };
            if let Some((_, size, mtime, _st)) = s.lookup(path) {
                if size == e.size && mtime == e.mtime {
                    return;
                }
            }
            if e.size > max {
                let _ = s.put(path, e.size, e.mtime, content::ST_SKIPPED, "", "너무 큼");
                return;
            }
            // 폴더를 옮기거나 이름을 바꾼 경우: 다시 뽑지 않고 경로만 바꿈
            let name = path.rsplit(['\\', '/']).next().unwrap_or("");
            if let Some((id, _old)) = s.find_moved(name, e.size, e.mtime) {
                let _ = s.repath(id, path);
                return;
            }
        }
        // 크기에 따라 넉넉히 (1MB 당 1초 + 기본 40초)
        let timeout = Duration::from_secs(40 + e.size / (1024 * 1024));
        let mut tries = 0;
        let result = loop {
            if worker.as_mut().map(|w| !w.alive()).unwrap_or(true) {
                *worker = Worker::spawn().ok();
            }
            let Some(w) = worker.as_mut() else { break Err("작업 프로세스를 띄우지 못함".to_string()) };
            match w.extract(path, timeout) {
                Ok(t) => break Ok(t),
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
        match result {
            Ok(t) if !t.is_empty() => {
                let _ = s.put(path, e.size, e.mtime, content::ST_OK, &t, "");
            }
            Ok(_) => {
                let _ = s.put(path, e.size, e.mtime, content::ST_EMPTY, "", "글자 없음");
            }
            Err(m) => {
                self.cstats.failed.fetch_add(1, Ordering::Relaxed);
                let _ = s.put(path, e.size, e.mtime, content::ST_FAILED, "", &m);
            }
        }
        self.cstats.done_now.fetch_add(1, Ordering::Relaxed);
        self.cstats.docs.store(s.count_ok(), Ordering::Relaxed);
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

    pub fn result(&self) -> Option<Arc<SearchRes>> {
        self.result.lock().clone()
    }

    fn publish(&self, r: SearchRes) {
        *self.result.lock() = Some(Arc::new(r));
        self.repaint();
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
            let t0 = Instant::now();
            let q = Query::parse(&req.text, req.phrase);
            let now = now_secs() as u32;
            let changes = self.changes.load(Ordering::Relaxed);
            let slots: Vec<Arc<Slot>> = self.slots.read().iter().filter(|s| s.searchable()).cloned().collect();
            let mut res = SearchRes {
                seq: req.seq,
                text: req.text.clone(),
                sort: req.sort,
                filter: req.filter.clone(),
                changes,
                content_on: req.content,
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
                if q.is_empty() {
                    res.hits = search::recent_docs(&segs, &req.filter, now, 300);
                    res.recent = true;
                    res.content_done = true;
                    prev = None;
                } else {
                    let within = match &prev {
                        Some((pq, pf, pc, ph)) if *pf == req.filter && *pc == changes && q.refines(pq) => Some(ph.as_slice()),
                        _ => None,
                    };
                    let hits = search::search_names(&segs, &q, &req.filter, now, within);
                    prev = Some((Query::parse(&req.text, req.phrase), req.filter.clone(), changes, hits.clone()));
                    res.hits = hits;
                    res.name_count = res.hits.len();
                    let lookup = |id: u16| segs.iter().find(|(i, _)| *i == id).map(|(_, s)| *s);
                    search::sort_hits(&mut res.hits, req.sort, &lookup);
                }
            }
            res.ms = t0.elapsed().as_secs_f32() * 1000.0;
            let want_content = req.content && !q.content_terms.is_empty() && !res.recent;
            res.content_done = !want_content;
            if !want_content {
                self.publish(res);
                continue;
            }
            // 이름 결과 먼저 보여 주고, 내용 결과를 더함
            let quick = SearchRes {
                seq: res.seq,
                text: res.text.clone(),
                hits: res.hits.clone(),
                gens: res.gens.clone(),
                name_count: res.name_count,
                ms: res.ms,
                changes: res.changes,
                sort: res.sort,
                filter: res.filter.clone(),
                content_on: true,
                content_done: false,
                phrase: res.phrase,
                ..Default::default()
            };
            self.publish(quick);
            let (chits, truncated) = match self.store_r.lock().as_ref() {
                Some(s) => s.search(&q.content_terms, 600, Duration::from_millis(1500), &self.cancel_content),
                None => (Vec::new(), false),
            };
            if self.cancel_content.load(Ordering::SeqCst) && !rx.is_empty() {
                continue;
            }
            self.merge_content(&mut res, chits, &q, now);
            res.content_truncated = truncated;
            res.content_done = true;
            res.ms = t0.elapsed().as_secs_f32() * 1000.0;
            self.publish(res);
        }
    }

    /// 내용 결과를 이름 결과에 합침 (같은 파일이면 '제목·내용 모두')
    fn merge_content(&self, res: &mut SearchRes, chits: Vec<ContentHit>, q: &Query, now: u32) {
        let slots: Vec<Arc<Slot>> = self.slots.read().iter().filter(|s| s.searchable()).cloned().collect();
        let guards: Vec<_> = slots.iter().map(|s| (s.id, s.seg.read())).collect();
        let mut pos: HashMap<(u16, u32), usize> = HashMap::with_capacity(res.hits.len());
        for (k, h) in res.hits.iter().enumerate() {
            pos.insert((h.slot, h.idx), k);
        }
        let f = &res.filter;
        let mut kept = Vec::new();
        for ch in chits {
            // 가장 긴 뿌리 경로에 속하는 조각
            let mut best: Option<(usize, u32)> = None;
            for (k, (_, g)) in guards.iter().enumerate() {
                if let Some(rel) = g.relative(&ch.path) {
                    let _ = rel;
                    if let Some(i) = g.lookup(&ch.path) {
                        let better = best.map(|(b, _)| g.root_path.len() > guards[b].1.root_path.len()).unwrap_or(true);
                        if better {
                            best = Some((k, i));
                        }
                    }
                }
            }
            let Some((k, idx)) = best else { continue };
            let (sid, g) = (&guards[k].0, &guards[k].1);
            if !f.slots.is_empty() && !f.slots.contains(sid) {
                continue;
            }
            let flags = g.flags[idx as usize];
            if flags & fl::DEAD != 0 {
                continue;
            }
            if f.kind != crate::query::Kind::All && crate::query::kind_of(g.name(idx), false) != f.kind {
                continue;
            }
            if f.since > 0 && g.mtime[idx as usize] < f.since {
                continue;
            }
            if !q.exts.is_empty() && !crate::query::ext_matches(g.name(idx), &q.exts) {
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
                    res.hits.push(Hit { slot: *sid, idx, score: cscore + base, m: M_CONTENT, extra: ci });
                }
            }
        }
        res.content_count = kept.len();
        res.contents = kept;
        let lookup = |id: u16| guards.iter().find(|(i, _)| *i == id).map(|(_, s)| &**s);
        search::sort_hits(&mut res.hits, res.sort, &lookup);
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
}
