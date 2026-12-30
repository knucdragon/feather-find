//! 화면 — 제목 줄 가운데 검색창, 웹 검색처럼 보이는 결과(또는 촘촘한 목록), 설정, 처음 화면

pub mod ask;
pub mod conds;
pub mod fmt;
pub mod icons;
pub mod peek;
pub mod theme;
pub mod thumbs;

use crate::content::ContentHit;
use crate::engine::{Engine, SearchReq, SearchRes, Slot, SlotState};
use crate::index::{fl, now_secs};
use crate::query::{Query, TermKind};
use crate::scan::DriveKind;
use crate::search::{DirOrder, Filter, Hit, SortBy, M_CONTENT, M_NAME};
use crate::settings::{CloudShow, Theme, ViewMode};
use egui::text::{LayoutJob, TextFormat};
use egui::{Align2, Color32, CornerRadius, Frame, Key, Margin, Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use icons::Icons;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use theme::Pal;

const CARD_H: f32 = 86.0;
const ROW_H: f32 = 28.0;
/// 설정 화면: 맨 위 띠 높이, 내용 너비
const SETTINGS_HEAD_H: f32 = 56.0;
const SETTINGS_W: f32 = 820.0;
/// 목록에서 날짜·크기 칸 너비
const DATE_W: f32 = 132.0;
const SIZE_W: f32 = 84.0;
/// 미리 보기 창을 띄울 만한 결과 칸 너비
const PANE_MIN_AREA: f32 = 820.0;
/// 그림 결과 미리보기 너비
const THUMB_W: f32 = 116.0;
const TITLE_H: f32 = 60.0;
const TOOLS_H: f32 = 46.0;
/// 켜진 조건 칩 줄
const CONDS_H: f32 = 42.0;
const STATUS_H: f32 = 30.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    All,
    Name,
    Content,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Search,
    Settings,
    Welcome,
}

#[derive(Clone)]
struct Row {
    name: String,
    dir: String,
    path: String,
    size: u64,
    mtime: u32,
    flags: u16,
    /// 클라우드 드라이브(또는 클라우드 전용 파일)
    cloud: Option<String>,
    offline: bool,
}

/// 엔진에 보낸 검색 (같으면 다시 보내지 않음)
#[derive(Clone, PartialEq)]
struct SentKey {
    text: String,
    filter: Filter,
    sort: SortBy,
    dirs: DirOrder,
    content: bool,
    phrase: bool,
    variants: Vec<String>,
}

pub struct App {
    eng: Arc<Engine>,
    /// ChatGPT 연결 (AI로 찾기)
    ai: Arc<crate::ai::ChatGpt>,
    /// AI 질문으로 찾는 중 (검색창이 질문 칸)
    ask_mode: bool,
    /// 마지막 질문과 그 계획
    ask: Option<ask::AskRun>,
    /// 로그인 실패 등 한 번 보일 말
    ai_note: Option<crate::ai::AiError>,
    /// 첫 로그인 안내 창
    ai_welcome: bool,
    /// 2단계를 켤지 묻는 창
    rr_confirm: bool,
    /// 관련도 순으로 다시 줄 세운 결과 (원래 결과 주소, 바꾼 결과)
    rel_view: Option<(usize, Arc<SearchRes>)>,
    /// 동기화된 클라우드 파일을 뺀 결과 (원래 결과 주소, 표 판, 설정, 바꾼 결과)
    cloud_view: Option<(usize, u64, CloudShow, Arc<SearchRes>)>,
    /// 자연어 검색 빛이 한 바퀴 돌기 시작한 때 (egui 시각)
    glow_t0: f64,
    query: String,
    sent: Option<(SentKey, u64)>,
    seq: u64,
    tab: Tab,
    /// 종류·확장자·크기·수정한 날짜 조건
    conds: conds::Conds,
    /// 이번 화면을 그리기 전에 떠 있던 작은 창(조건·고르기) — 그동안 단축키는 쉼
    popup_open: bool,
    /// 조건 창이 지난 화면에 열려 있었음 (닫히면 검색창으로 초점)
    cond_open: bool,
    place: Option<u16>,
    sort: SortBy,
    /// 폴더·파일 차례
    dirs: DirOrder,
    view: ViewMode,
    /// 오른쪽 미리 보기 창 (Alt+P)
    preview: bool,
    preview_w: f32,
    /// 이번 화면에 미리 보기 창이 떠 있음
    pane_on: bool,
    /// 목록에서 이름 칸 몫
    name_col: f32,
    /// 미리 보기 창 글 (뒤에서 읽음)
    peek: peek::Peek,
    content_on: bool,
    /// 띄어 쓴 그대로 찾기
    phrase: bool,
    show_system: bool,
    sel: usize,
    list_focus: bool,
    scroll_to_sel: bool,
    page: Page,
    icons: Icons,
    /// 그림 결과 미리보기 (형광펜)
    thumbs: thumbs::Thumbs,
    pal: Pal,
    theme: Theme,
    res: Option<Arc<SearchRes>>,
    /// 탭에 맞게 거른 결과 번호 (전체 탭은 None)
    view_idx: Option<(u64, Tab, Vec<u32>)>,
    rows: HashMap<(u16, u32), Option<Row>>,
    rows_seq: u64,
    focus_search: bool,
    toast: Option<(String, f64)>,
    /// 파일을 끌어 놓은 뒤 — 놓을 때 뗀 단추를 화면이 못 봤으므로 다음 차례에 알려 줌
    drag_release: Option<egui::Pos2>,
    folder_input: String,
    /// 설정: 내 이름 더하기 칸
    name_input: String,
    exclude_input: String,
    /// 지금 보이는 결과를 다 찾은 때 (검색 번호, 시각) — 색인이 바뀌면 이때부터 잠시 뒤 다시 찾음
    done_at: (u64, f64),
    /// 조용히 다시 찾는 검색 번호 (멈춤 단추·'찾는 중' 표시를 띄우지 않음)
    live_seq: u64,
    /// 사용자가 멈춤 — 검색어·조건을 바꾸기 전까지 저절로 다시 찾지 않음
    halted: bool,
    /// 설정에서 읽을 문서 조건을 끌어 바꾸는 중 — 손을 떼면 한 번 맞춰 봄
    rescan_pending: bool,
    /// 이번 화면 시각, 찾기 시작한 시각 (멈춤 단추는 잠시 넘게 걸릴 때만)
    frame_t: f64,
    busy_since: Option<f64>,
    scroll_off: f32,
    view_h: f32,
    want_scroll: Option<f32>,
    quit: bool,
    qcache: Option<(String, bool, Query)>,
    /// 고른 항목 (결과가 이어서 들어와 차례가 바뀌어도 같은 항목을 계속 고르게)
    sel_key: Option<(u64, u16, u32)>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, eng: Arc<Engine>) -> App {
        theme::install_fonts(&cc.egui_ctx);
        let st = eng.settings.read().clone();
        let dark = match st.theme {
            Theme::System => crate::platform::system_dark(),
            Theme::Light => false,
            Theme::Dark => true,
        };
        let pal = theme::pal(dark);
        theme::apply(&cc.egui_ctx, &pal);
        {
            let ctx = cc.egui_ctx.clone();
            eng.set_repaint(Arc::new(move || ctx.request_repaint()));
        }
        let thumbs = {
            let ctx = cc.egui_ctx.clone();
            thumbs::Thumbs::new(Arc::new(move || ctx.request_repaint()), Some(eng.dir.join("content.db")))
        };
        let peek = {
            let ctx = cc.egui_ctx.clone();
            peek::Peek::new(Arc::new(move || ctx.request_repaint()), eng.dir.join("content.db"))
        };
        #[cfg(windows)]
        crate::win::attach(cc, &st);
        App {
            ai: crate::ai::ChatGpt::load(&crate::platform::data_dir()),
            ask_mode: st.ai_mode,
            ask: None,
            ai_note: None,
            ai_welcome: false,
            rr_confirm: false,
            rel_view: None,
            cloud_view: None,
            glow_t0: 0.0,
            eng,
            // 개발·시험용: 시작할 때 검색어 채우기
            query: std::env::var("FF_QUERY").unwrap_or_default(),
            sent: None,
            seq: 0,
            tab: Tab::All,
            conds: conds::Conds::default(),
            popup_open: false,
            cond_open: false,
            place: None,
            sort: st.sort,
            dirs: st.dirs,
            view: st.view,
            preview: st.preview,
            preview_w: st.preview_w,
            pane_on: false,
            name_col: st.name_col,
            peek,
            content_on: st.content_search,
            phrase: st.phrase,
            show_system: st.show_system,
            sel: 0,
            list_focus: false,
            scroll_to_sel: false,
            page: if st.first_run_done { Page::Search } else { Page::Welcome },
            icons: Icons::new(),
            thumbs,
            pal,
            theme: st.theme,
            res: None,
            view_idx: None,
            rows: HashMap::new(),
            rows_seq: 0,
            focus_search: true,
            toast: None,
            folder_input: String::new(),
            name_input: String::new(),
            drag_release: None,
            exclude_input: String::new(),
            done_at: (0, 0.0),
            live_seq: 0,
            halted: false,
            frame_t: 0.0,
            busy_since: None,
            rescan_pending: false,
            scroll_off: 0.0,
            view_h: 400.0,
            want_scroll: None,
            quit: false,
            qcache: None,
            sel_key: None,
        }
    }

    fn filter(&self) -> Filter {
        let mut f = Filter { slots: self.place.map(|p| vec![p]).unwrap_or_default(), show_system: self.show_system, ..Default::default() };
        self.conds.apply(&mut f, now_secs());
        f
    }

    /// 검색 결과를 보이는 중 (검색어나 조건이 있음) — 아니면 '최근에 고친 문서'
    fn is_search(&self) -> bool {
        let typed = if self.ask_mode { !self.ask_variants().is_empty() } else { !self.query.trim().is_empty() };
        typed || self.conds.active(now_secs())
    }

    fn set_theme(&mut self, ctx: &egui::Context, t: Theme) {
        self.theme = t;
        let dark = match t {
            Theme::System => crate::platform::system_dark(),
            Theme::Light => false,
            Theme::Dark => true,
        };
        self.pal = theme::pal(dark);
        theme::apply(ctx, &self.pal);
        self.eng.update_settings(|s| s.theme = t);
    }

    /// 검색 요청 (바뀐 경우에만)
    fn maybe_search(&mut self, now_t: f64) {
        let f = self.filter();
        let changes = self.eng.changes.load(Ordering::Relaxed);
        // AI 질문 중이면 질문 글이 아니라 계획(낱말 묶음)으로 찾음
        let variants = self.ask_variants();
        let key = SentKey {
            text: if self.ask_mode { String::new() } else { self.query.clone() },
            filter: f,
            sort: self.sort,
            dirs: self.dirs,
            content: self.content_on,
            phrase: self.phrase,
            variants,
        };
        let same = |s: &(SentKey, u64)| s.0 == key;
        let mut need = match &self.sent {
            Some(s) => !same(s),
            None => true,
        };
        // 검색어·조건이 바뀌면 멈춤도 풀림
        if need {
            self.halted = false;
        }
        // 색인이 바뀌면 결과를 새로 (새로 생긴 파일이 곧 보임) — 지금 검색을 다 마친 뒤에만, 잠시 쉬었다가.
        // 찾는 도중에 다시 시작하면 PC 파일이 쉬지 않고 바뀔 때 검색이 끝나지 않음
        let mut quiet = false;
        if !need && !self.halted && self.is_search() {
            if let (Some(s), Some(r)) = (&self.sent, &self.res) {
                let settled = r.seq == self.seq && r.content_done && self.done_at.0 == self.seq;
                // 자연어 검색은 묶음이 많아 무거움 — 30초에 한 번까지
                let gap = if self.ask_mode { 30.0 } else { (r.ms as f64 / 1000.0 * 4.0).max(2.5) };
                if settled && s.1 != changes && now_t - self.done_at.1 > gap {
                    need = true;
                    quiet = true;
                }
            }
        }
        // 결과가 옛 색인 번호를 들고 있으면 바로 다시
        if !need {
            if let Some(r) = &self.res {
                if r.seq == self.seq && self.stale(r) {
                    need = true;
                }
            }
        }
        if need {
            let text_changed = self.sent.as_ref().map(|s| !same(s)).unwrap_or(true);
            self.seq += 1;
            if quiet {
                self.live_seq = self.seq;
            }
            self.eng.submit(SearchReq {
                seq: self.seq,
                text: key.text.clone(),
                phrase: key.phrase,
                filter: key.filter.clone(),
                sort: key.sort,
                dirs: key.dirs,
                content: key.content,
                variants: key.variants.clone(),
                quiet,
            });
            self.sent = Some((key, changes));
            // 색인이 바뀌었을 수 있음 — 미리 보기 글은 다시 읽음
            self.peek.forget();
            if text_changed {
                self.sel = 0;
                self.want_scroll = Some(0.0);
            }
        }
    }

    /// 보이는 검색이 아직 도는 중인지 (조용히 다시 찾기는 빼고) — 멈춤 단추를 띄움
    fn search_busy(&self) -> bool {
        if !self.is_search() || self.page != Page::Search {
            return false;
        }
        let engine = match &self.res {
            Some(r) if r.seq == self.seq => !r.content_done,
            Some(_) => self.sent.is_some() && self.seq != self.live_seq,
            None => self.sent.is_some(),
        };
        engine || self.ai_busy()
    }

    /// 검색 멈춤 — 문서 내용 찾기·ChatGPT 질문·2단계를 그만두고 찾은 데까지만
    fn stop_search(&mut self) {
        self.eng.stop_search();
        self.halted = true;
        self.stop_ai();
        self.say("검색 멈춤 — 찾은 데까지만 보여 줌");
    }

    fn stale(&self, r: &SearchRes) -> bool {
        let slots = self.eng.slots.read();
        r.gens.iter().enumerate().any(|(i, g)| *g != 0 && slots.get(i).map(|s| s.seg.read().gen != *g).unwrap_or(false))
    }

    /// 지금 탭에 보이는 결과 개수
    fn view_len(&mut self) -> usize {
        let Some(r) = self.res.clone() else { return 0 };
        if self.tab == Tab::All {
            return r.hits.len();
        }
        let ok = matches!(&self.view_idx, Some((s, t, _)) if *s == r.seq && *t == self.tab && Arc::strong_count(&r) > 0);
        if !ok || self.view_idx.as_ref().map(|v| v.0 != r.seq || v.2.len() > r.hits.len()).unwrap_or(true) {
            let want = if self.tab == Tab::Name { M_NAME } else { M_CONTENT };
            let idx: Vec<u32> = r.hits.iter().enumerate().filter(|(_, h)| h.m & want != 0).map(|(i, _)| i as u32).collect();
            self.view_idx = Some((r.seq, self.tab, idx));
        }
        self.view_idx.as_ref().map(|v| v.2.len()).unwrap_or(0)
    }

    fn hit_at(&self, i: usize) -> Option<Hit> {
        let r = self.res.as_ref()?;
        if self.tab == Tab::All {
            return r.hits.get(i).copied();
        }
        let (_, _, idx) = self.view_idx.as_ref()?;
        r.hits.get(*idx.get(i)? as usize).copied()
    }

    fn content_of(&self, h: &Hit) -> Option<&ContentHit> {
        if h.extra == 0 {
            return None;
        }
        self.res.as_ref()?.contents.get(h.extra as usize - 1)
    }

    fn row(&mut self, h: &Hit) -> Option<Row> {
        let seq = self.res.as_ref().map(|r| r.seq).unwrap_or(0);
        if self.rows_seq != seq || self.rows.len() > 4000 {
            self.rows.clear();
            self.rows_seq = seq;
        }
        if let Some(r) = self.rows.get(&(h.slot, h.idx)) {
            return r.clone();
        }
        let gen = self.res.as_ref().and_then(|r| r.gens.get(h.slot as usize).copied()).unwrap_or(0);
        let slot = self.eng.slots.read().get(h.slot as usize).cloned();
        let row = slot.and_then(|s| {
            let g = s.seg.read();
            if g.gen != gen || h.idx as usize >= g.len() || g.is_dead(h.idx) {
                return None;
            }
            let f = g.flags[h.idx as usize];
            let cfg = s.cfg.read();
            let cloud = if cfg.kind == DriveKind::Cloud {
                Some(if cfg.provider.is_empty() { "클라우드".to_string() } else { cfg.provider.clone() })
            } else if f & fl::CLOUD != 0 {
                Some("클라우드 전용".to_string())
            } else {
                None
            };
            Some(Row {
                name: g.name_str(h.idx).to_string(),
                dir: g.dir_of(h.idx),
                path: g.path_of(h.idx),
                size: g.size[h.idx as usize],
                mtime: g.mtime[h.idx as usize],
                flags: f,
                cloud,
                offline: s.state() == SlotState::Offline,
            })
        });
        self.rows.insert((h.slot, h.idx), row.clone());
        row
    }

    fn selected_rows(&mut self) -> Vec<Row> {
        let Some(h) = self.hit_at(self.sel) else { return Vec::new() };
        self.row(&h).into_iter().collect()
    }

    fn open_sel(&mut self, how: u8) {
        for r in self.selected_rows() {
            if how <= 1 {
                // 자주 여는 파일은 다음 검색에서 위로
                self.eng.usage.note_open(&r.path, now_secs() as u32);
            }
            match how {
                0 => {
                    if !crate::platform::open_path(&r.path) {
                        self.say("열 수 없어요");
                    }
                }
                1 => {
                    crate::platform::reveal(&r.path);
                }
                2 => crate::platform::properties(&r.path),
                3 => {
                    crate::platform::copy_text(&r.path);
                    self.say("경로를 복사했어요");
                }
                4 => {
                    if crate::platform::copy_files(&[r.path.clone()]) {
                        self.say("파일을 복사했어요 — 붙여넣기 하면 됨");
                    }
                }
                _ => {}
            }
        }
    }

    /// 같은 검색의 결과가 더 들어와 차례가 바뀌면, 고르던 항목을 따라감 (맨 위를 보던 중이면 그대로)
    fn keep_selection(&mut self, old: Option<Arc<SearchRes>>) {
        let changed = match (&old, &self.res) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            _ => true,
        };
        if changed {
            if let (Some((seq, slot, idx)), Some(r)) = (self.sel_key, self.res.clone()) {
                if r.seq == seq && (self.sel > 0 || self.list_focus) {
                    let n = self.view_len().min(50_000);
                    if let Some(i) = (0..n).find(|&i| self.hit_at(i).map(|h| h.slot == slot && h.idx == idx).unwrap_or(false)) {
                        if i != self.sel {
                            self.sel = i;
                            self.scroll_to_sel = true;
                        }
                    }
                }
            }
        }
        let seq = self.res.as_ref().map(|r| r.seq).unwrap_or(0);
        self.sel_key = self.hit_at(self.sel).map(|h| (seq, h.slot, h.idx));
    }

    fn toggle_preview(&mut self) {
        self.preview = !self.preview;
        let on = self.preview;
        self.eng.update_settings(|s| s.preview = on);
    }

    fn set_phrase(&mut self, on: bool) {
        self.phrase = on;
        self.eng.update_settings(|s| s.phrase = on);
        self.focus_search = true;
    }

    fn say(&mut self, s: &str) {
        self.toast = Some((s.to_string(), 0.0));
    }

    // ───────────── 그리기 ─────────────

    /// 설정에 따라 클라우드 드라이브(네이버웍스 W: 등) 결과를 숨김 — PC 폴더에 동기화된 것만, 또는 모두
    fn apply_cloud_hide(&mut self) {
        let Some(src) = self.res.clone() else { return };
        let mode = self.eng.settings.read().cloud_results;
        if mode == CloudShow::All || src.hits.is_empty() {
            self.cloud_view = None;
            return;
        }
        let cloud: Vec<bool> = {
            let slots = self.eng.slots.read();
            let n = slots.iter().map(|s| s.id as usize + 1).max().unwrap_or(0);
            let mut v = vec![false; n];
            for s in slots.iter() {
                v[s.id as usize] = s.cfg.read().kind == crate::scan::DriveKind::Cloud;
            }
            v
        };
        let is_cloud = |slot: u16| cloud.get(slot as usize).copied().unwrap_or(false);
        if !src.hits.iter().any(|h| is_cloud(h.slot)) {
            return;
        }
        let twins = if mode == CloudShow::HideSynced {
            match self.eng.twins() {
                Some(t) => Some(t),
                // 표를 만드는 중 — 다 되면 다시 그림
                None => return,
            }
        } else {
            None
        };
        let ver = twins.as_ref().map(|t| t.version).unwrap_or(0);
        let ptr = Arc::as_ptr(&src) as usize;
        if let Some((p, v, m, view)) = &self.cloud_view {
            if *p == ptr && *v == ver && *m == mode {
                self.res = Some(view.clone());
                return;
            }
        }
        let keep = |h: &Hit| -> bool {
            if !is_cloud(h.slot) {
                return true;
            }
            match &twins {
                None => false,
                Some(t) => {
                    let same_gen = t.gens.get(h.slot as usize) == src.gens.get(h.slot as usize);
                    !(same_gen && t.hide.contains(&(h.slot, h.idx)))
                }
            }
        };
        let hits: Vec<Hit> = src.hits.iter().copied().filter(|h| keep(h)).collect();
        let view = if hits.len() == src.hits.len() {
            src.clone()
        } else {
            let content_before = src.hits.iter().filter(|h| h.m & M_CONTENT != 0).count();
            let content_after = hits.iter().filter(|h| h.m & M_CONTENT != 0).count();
            let name_count = src.name_count.min(hits.len());
            Arc::new(SearchRes {
                content_count: src.content_count.saturating_sub(content_before - content_after),
                name_count,
                hits,
                ..(*src).clone()
            })
        };
        self.view_idx = None;
        self.cloud_view = Some((ptr, ver, mode, view.clone()));
        self.res = Some(view);
    }

    fn title_bar(&mut self, ui: &mut Ui) {
        let p = self.pal;
        let full = ui.max_rect();
        // 빈 곳을 끌면 창이 움직임
        let drag = ui.interact(full, ui.scope_id().with("drag"), Sense::click_and_drag());
        if drag.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if drag.double_clicked() {
            let max = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
        }
        let wide = full.width() > 820.0;
        // 왼쪽: 깃털 + 이름
        let mut x = full.left() + 18.0;
        let cy = full.center().y;
        self.icons.paint(ui, "app", Rect::from_center_size(egui::pos2(x + 13.0, cy), Vec2::splat(30.0)));
        x += 32.0;
        if wide {
            let g = ui.painter().layout_no_wrap("깃털파인더".into(), theme::title(17.0), p.text);
            ui.painter().galley(egui::pos2(x, cy - g.size().y / 2.0), g.clone(), p.text);
            x += g.size().x + 20.0;
        }
        // 오른쪽: 창 단추
        let bw = 44.0;
        let right = full.right();
        let btn_rects = [
            Rect::from_min_size(egui::pos2(right - bw * 3.0, full.top()), Vec2::new(bw, 40.0)),
            Rect::from_min_size(egui::pos2(right - bw * 2.0, full.top()), Vec2::new(bw, 40.0)),
            Rect::from_min_size(egui::pos2(right - bw, full.top()), Vec2::new(bw, 40.0)),
        ];
        for (k, r) in btn_rects.iter().enumerate() {
            let resp = ui.interact(*r, ui.scope_id().with(("wb", k)), Sense::click());
            let hov = resp.hovered();
            if hov {
                ui.painter().rect_filled(*r, 0, if k == 2 { p.danger } else { p.hover_strong });
            }
            let c = if hov && k == 2 { Color32::WHITE } else { p.text2 };
            let m = r.center();
            let st = Stroke::new(1.2, c);
            match k {
                0 => {
                    ui.painter().line_segment([m + Vec2::new(-5.0, 0.0), m + Vec2::new(5.0, 0.0)], st);
                }
                1 => {
                    ui.painter().rect_stroke(Rect::from_center_size(m, Vec2::splat(10.0)), 1, st, StrokeKind::Inside);
                }
                _ => {
                    ui.painter().line_segment([m + Vec2::new(-5.0, -5.0), m + Vec2::new(5.0, 5.0)], st);
                    ui.painter().line_segment([m + Vec2::new(5.0, -5.0), m + Vec2::new(-5.0, 5.0)], st);
                }
            }
            if resp.clicked() {
                match k {
                    0 => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
                    1 => {
                        let max = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
                    }
                    _ => self.close_window(ui.ctx()),
                }
            }
        }
        // 내용 검색 켜고 끄기
        let chip_w = 128.0;
        let chip = Rect::from_center_size(egui::pos2(right - bw * 3.0 - 16.0 - chip_w / 2.0, cy), Vec2::new(chip_w, 34.0));
        let cresp = ui.interact(chip, ui.scope_id().with("content-chip"), Sense::click());
        let on = self.content_on;
        ui.painter().rect_filled(chip, 17, if on { p.accent_soft } else if cresp.hovered() { p.hover_strong } else { p.bg_bar });
        self.icons.paint(ui, "1F4C4", Rect::from_center_size(egui::pos2(chip.left() + 20.0, cy), Vec2::splat(18.0)));
        ui.painter().text(egui::pos2(chip.left() + 34.0, cy), Align2::LEFT_CENTER, "문서 내용", theme::bold(13.0), if on { p.accent } else { p.text2 });
        // 작은 스위치
        let sw = Rect::from_center_size(egui::pos2(chip.right() - 22.0, cy), Vec2::new(26.0, 16.0));
        toggle_paint(ui, sw, on, &p);
        if cresp.clicked() {
            self.content_on = !self.content_on;
            let v = self.content_on;
            self.eng.update_settings(|s| s.content_search = v);
            self.focus_search = true;
        }
        cresp.on_hover_text(if on { "문서 안 글자까지 찾는 중 — 누르면 파일 이름만" } else { "누르면 문서 안 글자까지 찾음" });
        // 자연어 검색 켜고 끄기
        let ask_w = 136.0;
        let ask_chip = Rect::from_center_size(egui::pos2(chip.left() - 8.0 - ask_w / 2.0, cy), Vec2::new(ask_w, 34.0));
        self.ask_chip(ui, ask_chip);
        // 가운데 검색창
        let left = x.max(full.left() + 60.0);
        let right_edge = ask_chip.left() - 14.0;
        let w = (right_edge - left).clamp(200.0, 760.0);
        let sx = if right_edge - left > 760.0 { left + ((right_edge - left) - 760.0) * 0.35 } else { left };
        let sbox = Rect::from_min_size(egui::pos2(sx, cy - 21.0), Vec2::new(w, 42.0));
        self.search_box(ui, sbox);
    }

    fn search_box(&mut self, ui: &mut Ui, r: Rect) {
        let p = self.pal;
        let id = egui::Id::unique("search-box");
        let focused = ui.ctx().memory(|m| m.has_focus(id));
        if self.ask_mode {
            // 자연어 검색: 영남대 색 빛이 검색창을 감쌈
            self.paint_glow_under(ui, r, 21.0);
            ui.painter().rect_filled(r, 21, p.bg);
            self.paint_glow_border(ui, r.shrink(0.9), 20.0);
        } else {
            ui.painter().rect_filled(r, 21, if focused { p.bg } else { p.bg_bar });
            if focused {
                ui.painter().rect_stroke(r, 21, Stroke::new(1.5, p.accent), StrokeKind::Inside);
            }
        }
        self.icons.paint(ui, if self.ask_mode { "2728" } else { "1F50D" }, Rect::from_center_size(egui::pos2(r.left() + 24.0, r.center().y), Vec2::splat(19.0)));
        let has = !self.query.is_empty();
        // 찾는 중이면 '멈춤' 단추 (잠깐 만에 끝나는 검색에는 띄우지 않음)
        let busy = self.busy_since.is_some_and(|t| self.frame_t - t > 0.35);
        let stop_w = if busy { 70.0 } else { 0.0 };
        let text_rect = Rect::from_min_max(
            egui::pos2(r.left() + 44.0, r.top() + 4.0),
            egui::pos2(r.right() - if has { 40.0 } else { 16.0 } - stop_w, r.bottom() - 4.0),
        );
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(text_rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
        let hint_text = if self.ask_mode { "말로 찾아보세요 — 예: 작년 가을 투자심의 때 올린 발표자료 (Enter)" } else { "파일 이름이나 문서 속 글자를 찾아보세요" };
        let hint = egui::RichText::new(hint_text).color(p.text3).font(theme::body(15.5));
        let te = egui::TextEdit::singleline(&mut self.query)
            .id(id)
            .frame(Frame::NONE)
            .font(theme::body(16.0))
            .text_color(p.text)
            .hint_text(hint)
            .desired_width(text_rect.width())
            .margin(Margin::symmetric(0, 6));
        let resp = child.add(te);
        if self.focus_search {
            resp.request_focus();
            self.focus_search = false;
            // 초점이 검색창으로 옮겨 감 — 목록 초점이 남아 있으면 Enter 가 두 번 먹힘
            self.list_focus = false;
        }
        if resp.changed() {
            self.list_focus = false;
        }
        if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            let m = ui.input(|i| i.modifiers);
            // 자연어 검색: 새 질문이면 묻고, 같은 질문이면 고른 파일 열기
            let asked = self.ask.as_ref().map(|r| r.question == self.query.trim()).unwrap_or(false);
            if self.ask_mode && !asked && !self.query.trim().is_empty() {
                self.start_ask(ui.ctx());
            } else {
                self.open_sel(if m.ctrl { 1 } else if m.alt { 2 } else { 0 });
            }
            self.focus_search = true;
        }
        if busy {
            let right = r.right() - if has { 40.0 } else { 12.0 };
            let br = Rect::from_min_max(egui::pos2(right - 64.0, r.center().y - 13.0), egui::pos2(right, r.center().y + 13.0));
            let resp = ui.interact(br, ui.scope_id().with("stop-search"), Sense::click());
            ui.painter().rect_filled(br, 13, p.accent_soft);
            if resp.hovered() {
                ui.painter().rect_stroke(br, 13, Stroke::new(1.0, p.accent), StrokeKind::Inside);
            }
            let sq = Rect::from_center_size(egui::pos2(br.left() + 17.0, br.center().y), Vec2::splat(9.0));
            ui.painter().rect_filled(sq, 2, p.accent);
            ui.painter().text(egui::pos2(br.left() + 27.0, br.center().y), Align2::LEFT_CENTER, "멈춤", theme::bold(12.5), p.accent);
            if resp.on_hover_text("검색 멈춤 (Esc) — 지금까지 찾은 것만 보여 줌").clicked() {
                self.stop_search();
                self.focus_search = true;
            }
        }
        if has {
            let c = Rect::from_center_size(egui::pos2(r.right() - 22.0, r.center().y), Vec2::splat(24.0));
            let cr = ui.interact(c, ui.scope_id().with("clear"), Sense::click());
            ui.painter().circle_filled(c.center(), 10.0, if cr.hovered() { p.text3 } else { p.disabled });
            let st = Stroke::new(1.6, p.bg);
            ui.painter().line_segment([c.center() + Vec2::new(-3.5, -3.5), c.center() + Vec2::new(3.5, 3.5)], st);
            ui.painter().line_segment([c.center() + Vec2::new(3.5, -3.5), c.center() + Vec2::new(-3.5, 3.5)], st);
            if cr.clicked() {
                self.query.clear();
                self.focus_search = true;
            }
        }
    }

    fn tools_bar(&mut self, ui: &mut Ui) {
        let p = self.pal;
        let full = ui.max_rect();
        let cy = full.center().y;
        ui.painter().line_segment([egui::pos2(full.left(), full.bottom() - 0.5), egui::pos2(full.right(), full.bottom() - 0.5)], Stroke::new(1.0, p.line));
        // 탭
        let r = self.res.clone();
        let (all, name, cont) = match &r {
            Some(r) if !r.recent => (r.hits.len(), r.hits.iter().filter(|h| h.m & M_NAME != 0).count(), r.content_count),
            _ => (0, 0, 0),
        };
        let searching = self.is_search();
        let tabs: [(Tab, &str, usize); 3] = [(Tab::All, "전체", all), (Tab::Name, "파일 이름", name), (Tab::Content, "문서 내용", cont)];
        let mut x = full.left() + 20.0;
        for (t, label, n) in tabs {
            let sel = self.tab == t;
            let txt = if searching { format!("{label} {}", fmt::num(n as u64)) } else { label.to_string() };
            let g = ui.painter().layout_no_wrap(txt, if sel { theme::bold(14.0) } else { theme::body(14.0) }, if sel { p.text } else { p.text3 });
            let rr = Rect::from_min_size(egui::pos2(x - 6.0, full.top() + 4.0), Vec2::new(g.size().x + 12.0, full.height() - 8.0));
            let resp = ui.interact(rr, ui.scope_id().with(("tab", label)), Sense::click());
            if resp.hovered() && !sel {
                ui.painter().rect_filled(rr, 8, p.hover);
            }
            ui.painter().galley(egui::pos2(x, cy - g.size().y / 2.0), g.clone(), p.text);
            if sel {
                ui.painter().rect_filled(Rect::from_min_size(egui::pos2(x, full.bottom() - 3.0), Vec2::new(g.size().x, 3.0)), 1, p.text);
            }
            if t == Tab::Content && !self.content_on {
                resp.clone().on_hover_text("위쪽 '문서 내용'을 켜면 문서 안 글자까지 찾음");
            }
            if resp.clicked() {
                self.tab = t;
                self.sel = 0;
                self.want_scroll = Some(0.0);
                if t == Tab::Content && !self.content_on {
                    self.content_on = true;
                    self.eng.update_settings(|s| s.content_search = true);
                }
                self.focus_search = true;
            }
            x += g.size().x + 26.0;
        }
        // 오른쪽 거르기
        let mut rx = full.right() - 16.0;
        // 미리 보기 창 (Alt+P)
        {
            let br = Rect::from_center_size(egui::pos2(rx - 16.0, cy), Vec2::splat(32.0));
            let resp = ui.interact(br, ui.scope_id().with("pane"), Sense::click());
            let on = self.preview;
            if on || resp.hovered() {
                ui.painter().rect_filled(br, 8, if on { p.accent_soft } else { p.hover });
            }
            let c = if on { p.accent } else { p.text3 };
            let m = br.center();
            let fr = Rect::from_center_size(m, Vec2::new(16.0, 13.0));
            ui.painter().rect_stroke(fr, 2, Stroke::new(1.5, c), StrokeKind::Inside);
            ui.painter().rect_filled(Rect::from_min_max(egui::pos2(m.x + 1.5, fr.top() + 1.5), fr.max - Vec2::splat(1.5)), 1, c);
            if resp.clicked() {
                self.toggle_preview();
            }
            resp.on_hover_text("오른쪽에 미리 보기 창 (Alt+P) — 찾은 곳 여러 군데·그림·바로 열기");
            rx -= 36.0;
            ui.painter().line_segment([egui::pos2(rx - 2.0, cy - 9.0), egui::pos2(rx - 2.0, cy + 9.0)], Stroke::new(1.0, p.line));
            rx -= 6.0;
        }
        // 보기 (목록·카드) — 직접 그린 작은 그림
        for (mode, tip) in [(ViewMode::Cards, "앞뒤 문장과 함께 크게 보기"), (ViewMode::List, "탐색기처럼 한 줄 목록 — 이름 옆에 위치")] {
            let br = Rect::from_center_size(egui::pos2(rx - 16.0, cy), Vec2::splat(32.0));
            let resp = ui.interact(br, ui.scope_id().with(("view", mode == ViewMode::List)), Sense::click());
            let on = self.view == mode;
            if on || resp.hovered() {
                ui.painter().rect_filled(br, 8, if on { p.accent_soft } else { p.hover });
            }
            let c = if on { p.accent } else { p.text3 };
            let m = br.center();
            if mode == ViewMode::List {
                for k in 0..4 {
                    let y = m.y - 6.0 + k as f32 * 4.0;
                    ui.painter().line_segment([egui::pos2(m.x - 7.0, y), egui::pos2(m.x + 7.0, y)], Stroke::new(1.6, c));
                }
            } else {
                for k in 0..2 {
                    let r = Rect::from_center_size(egui::pos2(m.x, m.y - 4.0 + k as f32 * 8.0), Vec2::new(15.0, 6.0));
                    ui.painter().rect_stroke(r, 2, Stroke::new(1.5, c), StrokeKind::Inside);
                }
            }
            if resp.clicked() {
                self.view = mode;
                self.eng.update_settings(|s| s.view = mode);
                self.want_scroll = Some(self.sel as f32 * if mode == ViewMode::Cards { CARD_H } else { ROW_H });
            }
            resp.on_hover_text(tip);
            rx -= 36.0;
        }
        rx -= 8.0;
        // 정렬·위치·기간·종류 (오른쪽부터)
        let sort_label = match self.dirs {
            DirOrder::Mixed => self.sort.label().to_string(),
            d => format!("{} · {}", self.sort.label(), d.label()),
        };
        rx = self.dropdown(ui, rx, cy, "sort", &sort_label, |app, ui| {
            for s in SortBy::LIST {
                if menu_item(ui, &app.pal, s.label(), app.sort == s) {
                    app.sort = s;
                    app.eng.update_settings(|st| st.sort = s);
                }
            }
            menu_heading(ui, &app.pal, "폴더와 파일");
            for d in DirOrder::LIST {
                if menu_item(ui, &app.pal, d.label(), app.dirs == d) {
                    app.dirs = d;
                    app.eng.update_settings(|st| st.dirs = d);
                }
            }
        });
        let place_label = match self.place {
            None => "모든 위치".to_string(),
            Some(id) => self.eng.slots.read().get(id as usize).map(|s| short_title(s)).unwrap_or_default(),
        };
        rx = self.dropdown(ui, rx, cy, "place", &place_label, |app, ui| {
            if menu_item(ui, &app.pal, "모든 위치", app.place.is_none()) {
                app.place = None;
            }
            let slots = app.eng.slots.read().clone();
            for s in slots.iter().filter(|s| s.cfg.read().enabled) {
                if menu_item(ui, &app.pal, &s.title(), app.place == Some(s.id)) {
                    app.place = Some(s.id);
                }
            }
        });
        rx = self.cond_button(ui, rx, cy);
        let pl = if self.phrase { "띄어 쓴 그대로" } else { "낱말 따로" };
        let _ = self.dropdown(ui, rx, cy, "phrase", pl, |app, ui| {
            if menu_item(ui, &app.pal, "띄어 쓴 그대로 — 'SEED LAB'이 붙은 것만", app.phrase) {
                app.set_phrase(true);
            }
            if menu_item(ui, &app.pal, "낱말 따로 — SEED·LAB이 각각 들어간 것", !app.phrase) {
                app.set_phrase(false);
            }
        });
    }

    /// 오른쪽 끝(rx)에서 왼쪽으로 붙는 고르기 단추 → 새 오른쪽 끝
    fn dropdown(&mut self, ui: &mut Ui, rx: f32, cy: f32, id: &str, label: &str, body: impl FnOnce(&mut App, &mut Ui)) -> f32 {
        let p = self.pal;
        let g = ui.painter().layout_no_wrap(label.to_string(), theme::body(13.0), p.text2);
        let w = g.size().x + 34.0;
        let r = Rect::from_min_size(egui::pos2(rx - w, cy - 15.0), Vec2::new(w, 30.0));
        let resp = ui.interact(r, ui.scope_id().with(("dd", id)), Sense::click());
        let active = match id {
            "place" => self.place.is_some(),
            "phrase" => !self.phrase,
            _ => false,
        };
        ui.painter().rect_filled(r, 15, if active { p.accent_soft } else if resp.hovered() { p.hover_strong } else { p.bg_bar });
        ui.painter().galley(egui::pos2(r.left() + 12.0, cy - g.size().y / 2.0), g, if active { p.accent } else { p.text2 });
        let ax = r.right() - 14.0;
        let c = if active { p.accent } else { p.text3 };
        ui.painter().line_segment([egui::pos2(ax - 4.0, cy - 2.0), egui::pos2(ax, cy + 2.0)], Stroke::new(1.4, c));
        ui.painter().line_segment([egui::pos2(ax, cy + 2.0), egui::pos2(ax + 4.0, cy - 2.0)], Stroke::new(1.4, c));
        let mut chosen = false;
        egui::Popup::menu(&resp).gap(6.0).show(|ui| {
            ui.set_min_width(170.0);
            let before = (self.place, self.sort, self.dirs, self.phrase);
            body(self, ui);
            if before != (self.place, self.sort, self.dirs, self.phrase) {
                chosen = true;
            }
        });
        if chosen {
            self.focus_search = true;
        }
        rx - w - 8.0
    }

    /// '조건' 단추 — 종류·확장자·크기·수정한 날짜 창을 엶 → 새 오른쪽 끝
    fn cond_button(&mut self, ui: &mut Ui, rx: f32, cy: f32) -> f32 {
        let p = self.pal;
        let now = now_secs();
        let n = self.conds.chips(now).len();
        let label = if n > 0 { format!("조건 {n}") } else { "조건".to_string() };
        let active = n > 0;
        let g = ui.painter().layout_no_wrap(label, if active { theme::bold(13.0) } else { theme::body(13.0) }, p.text2);
        let w = g.size().x + 42.0;
        let r = Rect::from_min_size(egui::pos2(rx - w, cy - 15.0), Vec2::new(w, 30.0));
        let resp = ui.interact(r, ui.scope_id().with("cond-btn"), Sense::click());
        let fill = if active {
            p.accent_soft
        } else if resp.hovered() || self.cond_open {
            p.hover_strong
        } else {
            p.bg_bar
        };
        ui.painter().rect_filled(r, 15, fill);
        // 깔때기
        let c = if active { p.accent } else { p.text3 };
        let ic = egui::pos2(r.left() + 17.0, cy);
        let pts: Vec<Pos2> = [(-6.0, -5.0), (6.0, -5.0), (1.5, 0.5), (1.5, 5.5), (-1.5, 4.0), (-1.5, 0.5)].iter().map(|&(x, y)| ic + Vec2::new(x, y)).collect();
        ui.painter().add(egui::Shape::closed_line(pts, Stroke::new(1.4, c)));
        ui.painter().galley(egui::pos2(r.left() + 29.0, cy - g.size().y / 2.0), g, if active { p.accent } else { p.text2 });
        let frame = Frame::popup(ui.style()).inner_margin(Margin::same(14));
        let resize = std::mem::take(&mut self.conds.resized);
        let shown = egui::Popup::from_toggle_button_response(&resp)
            .sizing_pass(resize)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .align(egui::RectAlign::BOTTOM_END)
            .gap(6.0)
            .frame(frame)
            .show(|ui| self.conds.panel(ui, &p, now));
        let open = shown.is_some();
        if self.cond_open && !open {
            self.focus_search = true;
        }
        self.cond_open = open;
        if !open {
            resp.on_hover_text("종류·확장자·크기·수정한 날짜로 좁히기\n검색창에 바로 써도 됨: ext:pdf  size:>10mb  date:지난달");
        }
        rx - w - 8.0
    }

    /// 켜진 조건 칩 줄 — 칩을 누르면 그 조건만 풂
    fn cond_chips(&mut self, ui: &mut Ui) {
        let p = self.pal;
        let full = ui.max_rect();
        let cy = full.center().y;
        let now = now_secs();
        ui.painter().line_segment([egui::pos2(full.left(), full.bottom() - 0.5), egui::pos2(full.right(), full.bottom() - 0.5)], Stroke::new(1.0, p.line));
        let mut x = full.left() + 20.0;
        let g = ui.painter().layout_no_wrap("조건".into(), theme::bold(12.5), p.text3);
        ui.painter().galley(egui::pos2(x, cy - g.size().y / 2.0), g.clone(), p.text3);
        x += g.size().x + 12.0;
        let mut clear: Option<Option<conds::Which>> = None;
        let chips = self.conds.chips(now);
        let room = full.right() - 130.0;
        for (w, label) in chips {
            let head = match w {
                conds::Which::Kind => "종류",
                conds::Which::Ext => "확장자",
                conds::Which::Size => "크기",
                conds::Which::Date => "날짜",
            };
            let max = (room - x - 40.0).max(60.0);
            let job = single_line(&format!("{head}  {label}"), theme::body(12.5), p.accent, max, false);
            let lg = ui.painter().layout_job(job);
            let br = Rect::from_min_size(egui::pos2(x, cy - 14.0), Vec2::new(lg.size().x + 38.0, 28.0));
            let resp = ui.interact(br, ui.scope_id().with(("cond-chip", w as u8)), Sense::click());
            ui.painter().rect_filled(br, 14, p.accent_soft);
            if resp.hovered() {
                ui.painter().rect_stroke(br, 14, Stroke::new(1.0, p.accent), StrokeKind::Inside);
            }
            ui.painter().galley(egui::pos2(br.left() + 12.0, cy - lg.size().y / 2.0), lg, p.accent);
            let xc = egui::pos2(br.right() - 14.0, cy);
            let st = Stroke::new(1.4, p.accent);
            ui.painter().line_segment([xc + Vec2::new(-3.5, -3.5), xc + Vec2::new(3.5, 3.5)], st);
            ui.painter().line_segment([xc + Vec2::new(3.5, -3.5), xc + Vec2::new(-3.5, 3.5)], st);
            if resp.on_hover_text("누르면 이 조건을 뺌").clicked() {
                clear = Some(Some(w));
            }
            x = br.right() + 8.0;
            if x > room {
                break;
            }
        }
        let g = ui.painter().layout_no_wrap("모두 지우기".into(), theme::body(12.5), p.text3);
        let br = Rect::from_min_size(egui::pos2(x + 2.0, cy - 14.0), Vec2::new(g.size().x + 20.0, 28.0));
        let resp = ui.interact(br, ui.scope_id().with("cond-clear"), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(br, 14, p.hover_strong);
        }
        ui.painter().galley(egui::pos2(br.left() + 10.0, cy - g.size().y / 2.0), g, if resp.hovered() { p.danger } else { p.text3 });
        if resp.clicked() {
            clear = Some(None);
        }
        if let Some(w) = clear {
            self.conds.clear(w);
            self.focus_search = true;
        }
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        let p = self.pal;
        let full = ui.max_rect();
        let cy = full.center().y;
        ui.painter().line_segment([egui::pos2(full.left(), full.top() + 0.5), egui::pos2(full.right(), full.top() + 0.5)], Stroke::new(1.0, p.line));
        // 설정 단추
        let br = Rect::from_min_size(egui::pos2(full.left() + 8.0, full.top() + 3.0), Vec2::new(64.0, full.height() - 6.0));
        let resp = ui.interact(br, ui.scope_id().with("settings"), Sense::click());
        let on = self.page == Page::Settings;
        if resp.hovered() || on {
            ui.painter().rect_filled(br, 6, if on { p.accent_soft } else { p.hover_strong });
        }
        self.icons.paint(ui, "2699", Rect::from_center_size(egui::pos2(br.left() + 14.0, cy), Vec2::splat(15.0)));
        ui.painter().text(egui::pos2(br.left() + 26.0, cy), Align2::LEFT_CENTER, "설정", theme::body(12.5), if on { p.accent } else { p.text2 });
        if resp.clicked() {
            self.page = if on { Page::Search } else { Page::Settings };
            self.focus_search = true;
        }
        let mut x = br.right() + 12.0;
        let small = theme::body(12.0);
        let track = p.line;
        let mut put = |ui: &mut Ui, s: String, c: Color32, bar: Option<(f32, Color32)>| {
            // 진행 막대가 있으면 글 앞에 작은 막대
            if let Some((f, fc)) = bar {
                paint_progress(ui.painter(), Rect::from_min_size(egui::pos2(x, cy - 3.0), Vec2::new(56.0, 6.0)), f, fc, track);
                x += 64.0;
            }
            let g = ui.painter().layout_no_wrap(s, small.clone(), c);
            ui.painter().galley(egui::pos2(x, cy - g.size().y / 2.0), g.clone(), c);
            x += g.size().x + 14.0;
        };
        let total = self.eng.total_entries();
        put(ui, format!("파일·폴더 {}개", fmt::num(total)), p.text3, None);
        let slots = self.eng.slots.read().clone();
        let mut busy = false;
        for s in &slots {
            match s.state() {
                SlotState::FirstScan => {
                    busy = true;
                    let n = s.prog.read().total();
                    put(ui, format!("{} 훑는 중 {}개", short_title(s), fmt::num(n)), p.accent, None);
                }
                SlotState::Verifying => put(ui, format!("{} 확인 중", short_title(s)), p.text3, None),
                SlotState::Loading => put(ui, format!("{} 불러오는 중", short_title(s)), p.text3, None),
                SlotState::Offline if s.cfg.read().enabled => put(ui, format!("{} 연결 안 됨", short_title(s)), p.warn, None),
                _ => {}
            }
        }
        let docs = self.eng.cstats.docs.load(Ordering::Relaxed);
        let auto = self.eng.auto_pause.load(Ordering::Relaxed);
        if self.eng.settings.read().content_index {
            let pr = self.eng.content_progress();
            let paused = self.eng.content_paused.load(Ordering::Relaxed);
            if pr.left > 0 {
                // 문서 색인 진행: 작은 막대 + 진행률 · 마친/전체 · 남은 시간
                let pct = pr.percent();
                let tail = if paused {
                    "멈춤".to_string()
                } else if auto == 1 {
                    "전체 화면이라 쉬는 중".to_string()
                } else if let Some(e) = pr.eta_secs {
                    format!("{} 남음", fmt::eta(e))
                } else {
                    "남은 시간 재는 중".to_string()
                };
                let txt = format!("문서 색인 {pct:.1}% · {} / {}개 · {tail}", fmt::num(pr.done), fmt::num(pr.total()));
                let fc = if paused { p.warn } else { p.accent };
                put(ui, txt, if paused { p.warn } else { p.text2 }, Some(((pct / 100.0) as f32, fc)));
            } else if pr.ocr_left > 0 {
                let why = if paused {
                    " · 멈춤"
                } else if auto == 1 {
                    " · 전체 화면이라 쉬는 중"
                } else if auto == 2 {
                    " · 배터리라 쉬는 중"
                } else {
                    ""
                };
                put(ui, format!("문서 내용 {}개 · 그림 글자 판독 {}개 남음{why}", fmt::num(docs), fmt::num(pr.ocr_left)), if paused { p.warn } else { p.text3 }, None);
            } else {
                put(ui, format!("문서 내용 {}개", fmt::num(docs)), p.text3, None);
            }
        }
        let _ = busy;
        if let Some(r) = &self.res {
            if !r.recent && self.is_search() {
                let (s, c) = if r.stopped {
                    ("멈춤 — 찾은 데까지만".to_string(), p.warn)
                } else if r.content_done {
                    (format!("{:.1}ms", r.ms), p.text3)
                } else if r.prog.1 > 1 {
                    (format!("문서 내용 찾는 중… {}/{}", r.prog.0, r.prog.1), p.text3)
                } else {
                    ("문서 내용 찾는 중…".to_string(), p.text3)
                };
                ui.painter().text(egui::pos2(full.right() - 14.0, cy), Align2::RIGHT_CENTER, s, small, c);
            }
        }
    }

    fn results(&mut self, ui: &mut Ui) {
        let p = self.pal;
        let n = self.view_len();
        let res = self.res.clone();
        let full = ui.max_rect();
        let searching = self.is_search();
        // 색인이 아직 없음
        if self.eng.total_entries() == 0 {
            self.center_msg(ui, "23F3", "검색할 파일 목록을 만들고 있어요", "드라이브를 처음 훑는 중 — 잠시 뒤 바로 찾을 수 있음");
            return;
        }
        let Some(res) = res else { return };
        let (show_mine, show_others) = {
            let st = self.eng.settings.read();
            (st.recent_mine, st.recent_others)
        };
        if !searching && res.recent && n == 0 && res.hidden_others == 0 && res.hidden_mine == 0 && show_mine && !show_others {
            self.home_tips(ui);
            return;
        }
        if searching && n == 0 {
            let multi = self.query.split_whitespace().filter(|w| !w.starts_with('-') && !w.contains(':')).count() > 1;
            // AI 질문은 낱말 묶음을 띄어 쓴 그대로 찾지 않으므로 이 안내가 맞지 않음
            if !self.ask_mode && (res.content_done || self.tab != Tab::Content) && self.phrase && multi {
                self.center_msg(ui, "1F50E", "띄어 쓴 그대로 붙은 파일은 없어요", "낱말이 떨어져 있어도 되면 아래 단추를 누르세요");
                let c = ui.max_rect().center() + Vec2::new(0.0, 40.0);
                let r = Rect::from_center_size(c, Vec2::new(250.0, 40.0));
                let resp = ui.interact(r, ui.scope_id().with("try-and"), Sense::click());
                ui.painter().rect_filled(r, 20, if resp.hovered() { p.accent_hover } else { p.accent });
                ui.painter().text(r.center(), Align2::CENTER_CENTER, "낱말이 따로 있어도 찾기", theme::bold(14.0), p.on_accent);
                if resp.clicked() {
                    self.set_phrase(false);
                }
                return;
            }
            if res.content_done || self.tab != Tab::Content {
                let conds_on = self.conds.active(now_secs()) || res.filter != self.filter();
                let (title, sub) = if self.ask_mode && self.ask.as_ref().is_some_and(|a| a.only.is_some()) {
                    ("이 묶음으로 찾은 파일은 없어요", "위쪽 묶음 칩을 다시 누르면 전체 결과로 돌아감")
                } else if self.ask_mode && self.ask.is_some() {
                    if self.content_on {
                        ("찾는 파일이 없어요", "질문을 바꿔 보거나 위쪽 조건 칩을 눌러 조건을 풀어 보세요")
                    } else {
                        ("찾는 파일이 없어요", "질문을 바꿔 보거나 위쪽 '문서 내용'을 켜면 문서 속 글자도 찾음")
                    }
                } else if self.query.trim().is_empty() {
                    ("조건에 맞는 파일이 없어요", "위쪽 칩을 눌러 조건을 하나씩 풀어 보세요")
                } else if conds_on {
                    ("찾는 파일이 없어요", "조건(종류·확장자·크기·날짜)이나 위치를 풀어 보세요")
                } else if !self.content_on {
                    ("찾는 파일이 없어요", "위쪽 '문서 내용'을 켜면 문서 속 글자도 찾음")
                } else {
                    ("찾는 파일이 없어요", "철자를 바꿔 보세요")
                };
                self.center_msg(ui, "1F50E", title, sub);
            }
            return;
        }
        let mut top = full.top();
        if !searching {
            let g = ui.painter().layout_no_wrap("최근에 고친 문서".into(), theme::title(15.0), p.text);
            let tw = g.size().x;
            ui.painter().galley(egui::pos2(full.left() + 24.0, top + 14.0), g, p.text);
            // 내가 고친 것·다른 사람이 고친 것 각각 보이기·숨기기 (검색 결과에는 늘 나옴)
            let mut x = full.left() + 24.0 + tw + 14.0;
            let chips = [
                (
                    show_mine,
                    if show_mine { "내가 고친 문서".to_string() } else { format!("내가 고친 문서 {}개 숨김", fmt::num(res.hidden_mine as u64)) },
                    "내가 고친 문서를 여기 보일지 — 끄면 창을 열어도 목록이 안 보임 (검색하면 나옴)",
                ),
                (
                    show_others,
                    if show_others || res.hidden_others == 0 {
                        "다른 사람이 고친 문서".to_string()
                    } else {
                        format!("다른 사람이 고친 문서 {}개 숨김", fmt::num(res.hidden_others as u64))
                    },
                    "한글·워드·엑셀·파워포인트는 문서에 적힌 '마지막으로 저장한 사람'이 내 이름인지로,\n\
                     그 기록이 없는 공유 드라이브(MYBOX·네트워크) 문서는 내가 연 적 있는지로 가림\n\
                     내 이름은 설정 → 화면과 편의에서 고칠 수 있음 · 검색 결과에는 늘 다 나옴",
                ),
            ];
            let galleys: Vec<_> = chips
                .into_iter()
                .map(|(on, label, tip)| (on, ui.painter().layout_no_wrap(label, if on { theme::bold(12.5) } else { theme::body(12.5) }, if on { p.accent } else { p.text3 }), tip))
                .collect();
            // 제목 옆에 안 들어가면 (미리 보기 창이 있는 좁은 창) 한 줄 아래로
            let pane_w = if self.preview && full.width() >= PANE_MIN_AREA { self.preview_w.clamp(300.0, (full.width() * 0.5).max(300.0)) } else { 0.0 };
            let need: f32 = galleys.iter().map(|(_, g, _)| g.size().x + 30.0).sum();
            let mut cy = top + 12.0;
            if x + need > full.right() - pane_w - 12.0 {
                x = full.left() + 24.0;
                cy = top + 44.0;
                top += 34.0;
            }
            for (k, (on, lg, tip)) in galleys.into_iter().enumerate() {
                let br = Rect::from_min_size(egui::pos2(x, cy), lg.size() + Vec2::new(22.0, 10.0));
                let resp = ui.interact(br, ui.scope_id().with(("recent-chip", k)), Sense::click());
                ui.painter().rect_filled(br, 12, if on { p.accent_soft } else if resp.hovered() { p.hover_strong } else { p.bg_bar });
                if !on {
                    ui.painter().rect_stroke(br, 12, Stroke::new(1.0, p.line), StrokeKind::Inside);
                }
                ui.painter().galley(br.min + Vec2::new(11.0, 5.0), lg, if on { p.accent } else { p.text3 });
                if resp.on_hover_text(tip).clicked() {
                    if k == 0 {
                        self.eng.update_settings(|s| s.recent_mine = !on);
                    } else {
                        self.eng.update_settings(|s| s.recent_others = !on);
                    }
                    self.sent = None;
                }
                x = br.right() + 8.0;
            }
            top += 44.0;
            if n == 0 {
                let m = if !show_mine && !show_others {
                    "최근에 고친 문서를 숨겨 둠 — 위 단추를 누르면 다시 보임"
                } else if !show_mine {
                    "다른 사람이 최근에 고친 문서가 없어요"
                } else if show_others {
                    "최근 30일 동안 고친 문서가 없어요"
                } else {
                    "최근에 내가 고친 문서가 없어요 — 위 단추로 다른 사람이 고친 문서도 볼 수 있음"
                };
                ui.painter().text(egui::pos2(full.left() + 24.0, top + 20.0), Align2::LEFT_CENTER, m, theme::body(13.0), p.text3);
                return;
            }
        }
        let area = Rect::from_min_max(egui::pos2(full.left(), top), full.max);
        // 오른쪽 미리 보기 창 (넓을 때만)
        self.pane_on = self.preview && full.width() >= PANE_MIN_AREA;
        let area = if self.pane_on {
            let pw = self.preview_w.clamp(300.0, (full.width() * 0.5).max(300.0));
            let pane = Rect::from_min_max(egui::pos2(full.right() - pw, full.top()), full.max);
            let mut pui = ui.new_child(egui::UiBuilder::new().max_rect(pane));
            self.preview_pane(&mut pui, pane, !searching);
            // 경계를 끌어 너비 바꾸기
            let hr = Rect::from_center_size(egui::pos2(pane.left(), pane.center().y), Vec2::new(8.0, pane.height()));
            let hresp = ui.interact(hr, ui.scope_id().with("pane-split"), Sense::drag());
            if hresp.hovered() || hresp.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                ui.painter().line_segment([egui::pos2(pane.left(), pane.top()), egui::pos2(pane.left(), pane.bottom())], Stroke::new(2.0, p.accent));
            }
            if hresp.dragged() {
                self.preview_w = (pw - hresp.drag_delta().x).clamp(300.0, (full.width() * 0.6).max(300.0));
            }
            if hresp.drag_stopped() {
                let w = self.preview_w;
                self.eng.update_settings(|s| s.preview_w = w);
            }
            Rect::from_min_max(area.min, egui::pos2(pane.left(), area.bottom()))
        } else {
            area
        };
        let row_h = if self.view == ViewMode::Cards { CARD_H } else { ROW_H };
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
        let mut header_h = 0.0;
        if self.view == ViewMode::List {
            header_h = 30.0;
            self.list_header(&mut child, Rect::from_min_size(area.min, Vec2::new(area.width(), header_h)));
        }
        let list_rect = Rect::from_min_max(egui::pos2(area.left(), area.top() + header_h), area.max);
        let mut lui = child.new_child(egui::UiBuilder::new().max_rect(list_rect));
        let mut sa = egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt(("results", self.view == ViewMode::Cards));
        if let Some(o) = self.want_scroll.take() {
            sa = sa.vertical_scroll_offset(o);
        }
        let pending = if self.eng.settings.read().content_index { self.eng.content_pending() } else { 0 };
        // 줄 위아래 여백 맞추기용
        let out = sa.show_rows(&mut lui, row_h, n + 1, |ui, range| {
            for i in range {
                if i >= n {
                    // 끝 표시
                    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::hover());
                    if res.content_truncated && self.tab != Tab::Name {
                        ui.painter().text(r.center(), Align2::CENTER_CENTER, "문서 내용 결과가 많아 최근 문서부터 일부만 보여 줌 — 낱말을 더 넣어 좁혀 보세요", theme::body(12.0), p.text3);
                    } else if searching && self.content_on && self.tab != Tab::Name && pending > 0 {
                        let s = format!("아직 읽지 못한 문서 {}개 — 다 읽으면 결과가 더 늘 수 있음", fmt::num(pending as u64));
                        ui.painter().text(r.center(), Align2::CENTER_CENTER, s, theme::body(12.0), p.text3);
                    }
                    continue;
                }
                let Some(h) = self.hit_at(i) else { continue };
                if self.view == ViewMode::Cards {
                    self.card(ui, i, &h, !searching);
                } else {
                    self.list_row(ui, i, &h);
                }
            }
        });
        self.scroll_off = out.state.clamped_offset().y;
        self.view_h = out.inner_rect.height();
        if self.scroll_to_sel {
            self.scroll_to_sel = false;
            let y = self.sel as f32 * row_h;
            if y < self.scroll_off {
                self.want_scroll = Some(y);
            } else if y + row_h > self.scroll_off + self.view_h {
                self.want_scroll = Some(y + row_h - self.view_h);
            }
            ui.ctx().request_repaint();
        }
    }

    fn center_msg(&mut self, ui: &mut Ui, icon: &'static str, title: &str, sub: &str) {
        let p = self.pal;
        let c = ui.max_rect().center() - Vec2::new(0.0, 40.0);
        self.icons.paint(ui, icon, Rect::from_center_size(c - Vec2::new(0.0, 46.0), Vec2::splat(56.0)));
        ui.painter().text(c + Vec2::new(0.0, 6.0), Align2::CENTER_CENTER, title, theme::title(18.0), p.text);
        ui.painter().text(c + Vec2::new(0.0, 36.0), Align2::CENTER_CENTER, sub, theme::body(13.5), p.text3);
    }

    fn home_tips(&mut self, ui: &mut Ui) {
        let p = self.pal;
        let r = ui.max_rect();
        let c = egui::pos2(r.center().x, r.top() + r.height() * 0.32);
        self.icons.paint(ui, "app", Rect::from_center_size(c, Vec2::splat(72.0)));
        ui.painter().text(c + Vec2::new(0.0, 52.0), Align2::CENTER_CENTER, "무엇이든 찾아보세요", theme::title(20.0), p.text);
        let tips = [
            ("SEED LAB", "띄어 쓴 그대로 — SEED_LAB·seedlab 도 찾음"),
            ("ㅅㅇㄱㅎ", "초성만 쳐도 '사업계획서'"),
            ("*.pdf", "와일드카드 · ext:hwp;pdf 로 확장자 거르기"),
            ("size:>10mb", "크기 · date:지난달 로 수정한 날짜 — 위쪽 '조건'에서 골라도 됨"),
            ("보고서 -초안", "앞에 - 를 붙이면 그 낱말은 빼기"),
            ("문서\\계약", "\\ 가 들어가면 경로에서 찾기"),
            ("낱말 따로", "위쪽 '띄어 쓴 그대로'를 바꾸면 떨어진 낱말도 찾음"),
        ];
        let mut y = c.y + 96.0;
        for (k, d) in tips {
            let kg = ui.painter().layout_no_wrap(k.into(), theme::bold(13.0), p.accent);
            let dg = ui.painter().layout_no_wrap(d.into(), theme::body(13.0), p.text2);
            let total = 150.0 + dg.size().x;
            let x0 = c.x - total / 2.0;
            let chip = Rect::from_min_size(egui::pos2(x0, y - 12.0), Vec2::new(kg.size().x + 18.0, 24.0));
            ui.painter().rect_filled(chip, 12, p.accent_soft);
            ui.painter().galley(egui::pos2(x0 + 9.0, y - kg.size().y / 2.0), kg, p.accent);
            ui.painter().galley(egui::pos2(x0 + 150.0, y - dg.size().y / 2.0), dg, p.text2);
            y += 34.0;
        }
        ui.painter().text(
            egui::pos2(c.x, y + 18.0),
            Align2::CENTER_CENTER,
            "어디서든 Ctrl+Alt+F 로 불러오기 · Enter 열기 · Ctrl+Enter 폴더 열기 · Alt+P 미리 보기 창 · 파일은 끌어서 다른 프로그램에 놓거나 Ctrl+C 로 복사",
            theme::body(12.0),
            p.text3,
        );
    }

    /// 지금 결과를 낸 검색어 (해석해 둔 것)
    fn shown_query(&mut self) -> &Query {
        let (qtext, phrase) = self.res.as_ref().map(|r| (r.text.clone(), r.phrase)).unwrap_or_default();
        let fresh = matches!(&self.qcache, Some((t, p, _)) if *t == qtext && *p == phrase);
        if !fresh {
            let q = Query::parse(&qtext, phrase);
            self.qcache = Some((qtext, phrase, q));
        }
        &self.qcache.as_ref().expect("방금 채움").2
    }

    /// 이름에서 검색어 자리 찾기 (바이트 범위)
    fn name_marks(&mut self, name: &str) -> Vec<(usize, usize)> {
        let q = self.shown_query();
        let mut out = Vec::new();
        let lower: Vec<u8> = name.bytes().map(|b| b.to_ascii_lowercase()).collect();
        for t in q.terms.iter().filter(|t| !t.neg) {
            match t.kind {
                TermKind::Sub if !t.bytes.is_empty() => {
                    for p in memchr::memmem::find_iter(&lower, &t.bytes) {
                        out.push((p, p + t.bytes.len()));
                    }
                }
                TermKind::Phrase => out.extend(crate::query::phrase_ranges(name, t)),
                TermKind::Jamo => {
                    let mut sc = crate::query::Sc::default();
                    if let Some((p, _)) = t.match_score(name.as_bytes(), &mut sc) {
                        let n = t.chars.len();
                        let e = name[p..].char_indices().nth(n).map(|(k, _)| p + k).unwrap_or(name.len());
                        out.push((p, e));
                    }
                }
                _ => {}
            }
        }
        out.sort();
        // 겹친 자리는 하나로 (다른 표기 'yu네트웍'과 'YU네트웍스'가 함께 맞을 때 끝까지 칠함)
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(out.len());
        for (s, e) in out {
            match merged.last_mut() {
                Some(last) if s <= last.1 => last.1 = last.1.max(e),
                _ => merged.push((s, e)),
            }
        }
        merged
    }

    fn card(&mut self, ui: &mut Ui, i: usize, h: &Hit, recent: bool) {
        let p = self.pal;
        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, CARD_H), Sense::click_and_drag());
        let Some(row) = self.row(h) else {
            return;
        };
        let inner = rect.shrink2(Vec2::new(10.0, 3.0));
        let sel = i == self.sel;
        if sel {
            ui.painter().rect_filled(inner, 12, p.select);
        } else if resp.hovered() {
            ui.painter().rect_filled(inner, 12, p.hover);
        }
        let is_dir = row.flags & fl::DIR != 0;
        let icon = icons::for_file(&row.name, is_dir);
        self.icons.paint(ui, icon, Rect::from_min_size(inner.min + Vec2::new(16.0, 14.0), Vec2::splat(30.0)));
        let x0 = inner.left() + 62.0;
        let mut c = self.content_of(h).cloned();
        // 앞뒤 문장을 아직 안 만든 결과 (검색 때는 앞쪽 결과만 만듦) — 보일 때 읽어 옴
        if let Some(cc) = c.as_mut() {
            if cc.snippet.is_empty() {
                let terms = self.content_terms();
                if let Some((snip, marks)) = self.peek.get(&cc.path, &terms, false).and_then(|d| d.passages.into_iter().next()) {
                    cc.snippet = snip;
                    cc.marks = marks;
                }
            }
        }
        // 그림 속 글자로 찾은 그림: 오른쪽에 작은 그림 + 형광펜
        let thumb = !recent
            && c.as_ref().map(|c| c.src == crate::content::src::OCR).unwrap_or(false)
            && thumbs::can_preview(&row.name)
            && inner.width() > 520.0;
        let right = if thumb { inner.right() - 16.0 - THUMB_W - 12.0 } else { inner.right() - 16.0 };
        let maxw = right - x0;
        // 1줄: 이름 + 맞은 곳 표시
        let marks = if recent { Vec::new() } else { self.name_marks(&row.name) };
        let name_job = marked_job(&row.name, &marks, theme::bold(15.5), theme::bold(15.5), p.text, p.accent, None, maxw - 120.0);
        let ng = ui.painter().layout_job(name_job);
        let ny = inner.top() + 10.0;
        ui.painter().galley(egui::pos2(x0, ny), ng.clone(), p.text);
        let mut bx = x0 + ng.size().x + 10.0;
        let rel = if recent { None } else { self.rel_of(&row.path) };
        if let Some((v, _, _)) = &rel {
            let (bg, fg) = self.rel_colors(*v);
            bx = badge(ui, egui::pos2(bx, ny + ng.size().y / 2.0), &rel_text(*v), bg, fg);
        }
        if !recent {
            let both = h.m & M_NAME != 0 && h.m & M_CONTENT != 0;
            let ocr = c.as_ref().map(|c| c.src == crate::content::src::OCR).unwrap_or(false);
            let (label, bg, fg) = if both {
                (if ocr { "제목·그림 글자" } else { "제목·내용" }, p.accent_soft, p.accent)
            } else if h.m & M_CONTENT != 0 {
                (if ocr { "그림 글자" } else { "내용" }, if p.dark { Color32::from_rgb(0x1E, 0x3A, 0x2C) } else { Color32::from_rgb(0xE5, 0xF8, 0xEE) }, p.ok)
            } else {
                ("제목", p.bg_bar, p.text2)
            };
            bx = badge(ui, egui::pos2(bx, ny + ng.size().y / 2.0), label, bg, fg);
            if let Some(c) = &c {
                if c.count > 1 {
                    bx = badge(ui, egui::pos2(bx, ny + ng.size().y / 2.0), &format!("{}곳", c.count.min(999)), p.bg_bar, p.text3);
                }
            }
        }
        if row.offline {
            bx = badge(ui, egui::pos2(bx, ny + ng.size().y / 2.0), "연결 안 됨", p.danger_soft, p.danger);
        }
        // AI가 본 까닭 (남은 자리에)
        if let Some((_, _, why)) = rel.as_ref().filter(|(_, _, w)| !w.is_empty()) {
            if right - bx > 80.0 {
                let wg = ui.painter().layout_job(single_line(why, theme::body(12.5), p.accent, right - bx, false));
                ui.painter().galley(egui::pos2(bx + 2.0, ny + (ng.size().y - wg.size().y) / 2.0), wg, p.accent);
            }
        }
        // 2줄: 위치 (빵 부스러기)
        let crumbs = crumb(&row.dir);
        let meta = meta_line(&row, now_secs());
        let mg = ui.painter().layout_no_wrap(meta.clone(), theme::body(12.0), p.text3);
        let path_w = if c.is_some() { maxw - mg.size().x - 16.0 } else { maxw };
        let pg = ui.painter().layout_job(single_line(&crumbs, theme::body(12.5), p.text3, path_w, true));
        let py = inner.top() + 36.0;
        ui.painter().galley(egui::pos2(x0, py), pg, p.text3);
        if let Some(c) = &c {
            ui.painter().galley(egui::pos2(right - mg.size().x, py + 1.0), mg, p.text3);
            // 3줄: 앞뒤 문장
            let job = marked_job(&c.snippet, &c.marks, theme::body(13.0), theme::bold(13.0), p.text2, p.text, Some(p.mark_bg), maxw);
            let sg = ui.painter().layout_job(job);
            ui.painter().galley(egui::pos2(x0, inner.top() + 57.0), sg, p.text2);
        } else {
            ui.painter().galley(egui::pos2(x0, inner.top() + 58.0), mg, p.text3);
        }
        if thumb {
            if let Some(c) = &c {
                let tr = Rect::from_min_max(egui::pos2(inner.right() - 12.0 - THUMB_W, inner.top() + 7.0), egui::pos2(inner.right() - 12.0, inner.bottom() - 7.0));
                let needles = thumbs::needles_from(&c.snippet, &c.marks);
                self.thumbs.paint(ui, &c.path, tr, &needles, &p);
            }
        }
        self.row_interact(ui, resp, i, &row);
    }

    fn list_header(&mut self, ui: &mut Ui, r: Rect) {
        let p = self.pal;
        ui.painter().rect_filled(r, 0, p.bg_sub);
        ui.painter().line_segment([egui::pos2(r.left(), r.bottom() - 0.5), egui::pos2(r.right(), r.bottom() - 0.5)], Stroke::new(1.0, p.line));
        let cols = list_cols(r.width(), self.name_col);
        // 칸 머리를 누르면 그 차례로, 한 번 더 누르면 관련도(일치) 차례로
        let names = [("이름", SortBy::Name), ("위치", SortBy::Path), ("수정한 날짜", SortBy::Date), ("크기", SortBy::Size)];
        let mut x = r.left();
        for (k, (label, sort)) in names.iter().enumerate() {
            let cr = Rect::from_min_size(egui::pos2(x, r.top()), Vec2::new(cols[k], r.height()));
            let resp = ui.interact(cr, ui.scope_id().with(("col", k)), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(cr, 0, p.hover);
            }
            let on = self.sort == *sort;
            let right = k == 3;
            let al = if right { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER };
            let tx = if right { cr.right() - 14.0 } else { cr.left() + if k == 0 { 44.0 } else { 10.0 } };
            let lr = ui.painter().text(egui::pos2(tx, cr.center().y), al, *label, if on { theme::bold(12.5) } else { theme::body(12.5) }, if on { p.accent } else { p.text2 });
            if on {
                // 줄 세운 칸 표시 (작은 세모)
                let c = egui::pos2(if right { lr.left() - 9.0 } else { lr.right() + 9.0 }, cr.center().y + 1.0);
                let tri = vec![c + Vec2::new(-4.0, -2.5), c + Vec2::new(4.0, -2.5), c + Vec2::new(0.0, 2.5)];
                ui.painter().add(egui::Shape::convex_polygon(tri, p.accent, Stroke::NONE));
            }
            if k > 0 {
                ui.painter().line_segment([egui::pos2(x, r.top() + 8.0), egui::pos2(x, r.bottom() - 8.0)], Stroke::new(1.0, p.line));
            }
            let s = if on { SortBy::Relevance } else { *sort };
            if resp.clicked() {
                self.sort = s;
                self.eng.update_settings(|st| st.sort = s);
            }
            resp.on_hover_text(if on { "한 번 더 누르면 관련도 차례" } else { "이 차례로 줄 세우기" });
            x += cols[k];
        }
        // 이름|위치 경계를 끌어 너비 바꾸기 (두 번 누르면 처음대로)
        let bx = r.left() + cols[0];
        let hr = Rect::from_center_size(egui::pos2(bx, r.center().y), Vec2::new(10.0, r.height()));
        let resp = ui.interact(hr, ui.scope_id().with("name-split"), Sense::click_and_drag());
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeColumn);
            ui.painter().line_segment([egui::pos2(bx, r.top() + 4.0), egui::pos2(bx, r.bottom() - 4.0)], Stroke::new(2.0, p.accent));
        }
        let flex = cols[0] + cols[1];
        if resp.dragged() && flex > 0.0 {
            self.name_col = ((cols[0] + resp.drag_delta().x) / flex).clamp(0.2, 0.8);
        }
        if resp.double_clicked() {
            self.name_col = 0.45;
        }
        if resp.drag_stopped() || resp.double_clicked() {
            let v = self.name_col;
            self.eng.update_settings(|st| st.name_col = v);
        }
    }

    /// 지금 결과의 내용 검색어
    fn content_terms(&mut self) -> Vec<String> {
        let _ = self.name_marks("");
        self.qcache.as_ref().map(|(_, _, q)| q.content_terms.clone()).unwrap_or_default()
    }

    /// 오른쪽 미리 보기 창 — 고른 파일의 찾은 곳 여러 군데·그림·바로 하기
    /// 미리 보기 위쪽 '답' 칸 — 찾는 정보의 값(복사 단추)과 근거 글, 종류가 없는 질문은 '질문에 맞는 곳' 구절. 그린 뒤 다음 y
    fn answer_card(&mut self, ui: &mut Ui, path: &str, x0: f32, y: f32, w: f32) -> f32 {
        let p = self.pal;
        let Some(run) = self.ask.as_ref().filter(|_| self.ask_mode) else { return y };
        let plan = run.plan();
        let wants = plan.wants.clone();
        let who = plan.subjects().into_iter().next().unwrap_or_default();
        let scored = run.scored(path);
        let found = run.answers.get(path).cloned();
        let ai_ans = run.ai_answer(path);
        let what = wants.iter().map(|w| w.label()).collect::<Vec<_>>().join("·");
        let pad = 12.0;
        let iw = w - pad * 2.0;
        // 보일 값들: 이름 곁에서 뽑은 값 + 2단계 AI가 찾은 답
        let mut rows: Vec<(String, String)> = Vec::new();
        if let Some(a) = ai_ans.as_ref().filter(|a| !a.is_empty()) {
            rows.push(("AI가 찾은 답".into(), a.clone()));
        }
        let near_vals = found.as_ref().filter(|f| f.near && !f.items.is_empty());
        if let Some(f) = near_vals {
            for (wt, v) in &f.items {
                if !rows.iter().any(|(_, x)| x == v) {
                    rows.push((wt.label().to_string(), v.clone()));
                }
            }
        }
        let mut y = y;
        // 값을 못 찾은 경우의 한 줄
        if rows.is_empty() && !wants.is_empty() && scored {
            let line = match found.as_ref().filter(|f| !f.items.is_empty()) {
                // 이름 곁이 아니면 다른 사람·회사 것일 수 있음 — 크게 보이지 않고 한 줄로
                Some(f) => {
                    let vals = f.items.iter().map(|(_, v)| v.as_str()).collect::<Vec<_>>().join(", ");
                    format!("{who} 곁에는 {what}이(가) 없음 — 문서 다른 곳에 {vals} (다른 것일 수 있음)")
                }
                None => format!("이 문서에서 {who} {what}을(를) 찾지 못함"),
            };
            let mut j = LayoutJob::simple(line, theme::body(12.5), p.text3, w);
            j.wrap.max_rows = 2;
            let g = ui.painter().layout_job(j);
            let gh = g.size().y;
            ui.painter().galley(egui::pos2(x0, y), g, p.text3);
            y += gh + 10.0;
            if found.as_ref().is_some_and(|f| !f.items.is_empty()) {
                return y + 2.0;
            }
        }
        // 근거 글 / 질문에 맞는 곳 (낱말·값에 형광펜)
        let ctx = found.as_ref().filter(|f| !f.context.is_empty() && (!rows.is_empty() || f.groups >= 2));
        if rows.is_empty() && ctx.is_none() {
            return y;
        }
        let cg = ctx.map(|f| {
            let mut cj = marked_job(&f.context, &f.marks, theme::body(12.5), theme::bold(12.5), p.text2, p.text, Some(p.accent_soft), iw);
            cj.wrap.max_rows = if rows.is_empty() { 4 } else { 3 };
            ui.painter().layout_job(cj)
        });
        let ch = cg.as_ref().map(|g| g.size().y + 6.0).unwrap_or(0.0);
        let h = pad + 18.0 + rows.len() as f32 * 30.0 + ch + pad;
        let card = Rect::from_min_size(egui::pos2(x0, y), Vec2::new(w, h));
        let (bg, line, head) = if rows.is_empty() {
            (p.bg, p.line, "질문에 맞는 곳".to_string())
        } else {
            (p.accent_soft, p.accent, format!("{who} · 찾은 정보"))
        };
        ui.painter().rect_filled(card, 10, bg);
        ui.painter().rect_stroke(card, 10, Stroke::new(1.0, line), StrokeKind::Inside);
        let mut cy = y + pad;
        ui.painter().text(egui::pos2(x0 + pad, cy), Align2::LEFT_TOP, head, theme::bold(12.5), p.accent);
        cy += 18.0;
        for (i, (label, value)) in rows.iter().enumerate() {
            let ly = cy + 15.0;
            let lab = ui.painter().layout_no_wrap(label.clone(), theme::body(12.5), p.text2);
            let lw = lab.size().x;
            ui.painter().galley(egui::pos2(x0 + pad, ly - lab.size().y / 2.0), lab, p.text2);
            let vx = x0 + pad + lw.max(74.0) + 8.0;
            let vg = ui.painter().layout_no_wrap(value.clone(), theme::bold(18.0), p.text);
            // 긴 값(주소·기간)은 글씨를 줄임
            let vg = if vx + vg.size().x > x0 + w - pad - 54.0 {
                let mut j = LayoutJob::simple(value.clone(), theme::bold(14.0), p.text, x0 + w - pad - 54.0 - vx);
                j.wrap.max_rows = 1;
                ui.painter().layout_job(j)
            } else {
                vg
            };
            ui.painter().galley(egui::pos2(vx, ly - vg.size().y / 2.0), vg, p.text);
            // 복사
            let br = Rect::from_min_size(egui::pos2(x0 + w - pad - 46.0, ly - 12.0), Vec2::new(46.0, 24.0));
            let resp = ui.interact(br, ui.scope_id().with(("answer-copy", i)), Sense::click());
            ui.painter().rect_filled(br, 6, if resp.hovered() { p.hover_strong } else { p.bg_sub });
            ui.painter().rect_stroke(br, 6, Stroke::new(1.0, p.line), StrokeKind::Inside);
            ui.painter().text(br.center(), Align2::CENTER_CENTER, "복사", theme::body(12.0), p.text);
            if resp.on_hover_text("값을 복사").clicked() {
                ui.ctx().copy_text(value.clone());
                self.say(&format!("{label} 복사함 — {value}"));
            }
            cy += 30.0;
        }
        if let Some(g) = cg {
            cy += 6.0;
            ui.painter().galley(egui::pos2(x0 + pad, cy), g, p.text2);
        }
        y + h + 12.0
    }

    fn preview_pane(&mut self, ui: &mut Ui, r: Rect, recent: bool) {
        let p = self.pal;
        ui.painter().rect_filled(r, 0, p.bg_sub);
        ui.painter().line_segment([egui::pos2(r.left() + 0.5, r.top()), egui::pos2(r.left() + 0.5, r.bottom())], Stroke::new(1.0, p.line));
        let Some(h) = self.hit_at(self.sel) else {
            ui.painter().text(r.center(), Align2::CENTER_CENTER, "파일을 고르면 여기에 미리 보기", theme::body(13.0), p.text3);
            return;
        };
        let Some(row) = self.row(&h) else { return };
        let c = self.content_of(&h).cloned();
        // 찾은 곳 여러 군데·고친 사람 (뒤에서 읽음) — 이름으로만 찾았으면 본문 첫머리
        let terms = if recent { Vec::new() } else { self.content_terms() };
        // 클라우드 드라이브 파일은 읽으면 내려받을 수 있어 고친 사람은 읽지 않음
        let meta_ok = row.flags & (fl::DIR | fl::CLOUD) == 0 && !row.offline && row.cloud.is_none();
        let data = self.peek.get(&row.path, &terms, meta_ok);
        let pad = 20.0;
        let x0 = r.left() + pad;
        let w = r.width() - pad * 2.0;
        let mut y = r.top() + 18.0;
        // 그림 + 이름 (세 줄까지)
        let is_dir = row.flags & fl::DIR != 0;
        self.icons.paint(ui, icons::for_file(&row.name, is_dir), Rect::from_min_size(egui::pos2(x0, y), Vec2::splat(34.0)));
        let marks = if recent { Vec::new() } else { self.name_marks(&row.name) };
        let mut job = marked_job(&row.name, &marks, theme::bold(15.5), theme::bold(15.5), p.text, p.accent, None, w - 46.0);
        job.wrap.max_rows = 3;
        let g = ui.painter().layout_job(job);
        let nh = g.size().y;
        ui.painter().galley(egui::pos2(x0 + 46.0, y + ((34.0 - nh) / 2.0).max(0.0)), g, p.text);
        y += nh.max(34.0) + 10.0;
        // 표시: 관련도·어떻게 맞았는지·클라우드·연결 안 됨
        let mut bx = x0;
        let mut any = false;
        let rel = if recent { None } else { self.rel_of(&row.path) };
        if let Some((v, _, _)) = &rel {
            let (bg, fg) = self.rel_colors(*v);
            bx = badge(ui, egui::pos2(bx, y + 10.0), &rel_text(*v), bg, fg);
            any = true;
        }
        if let Some(t) = if recent { None } else { self.match_label(&h) } {
            let bg = if p.dark { Color32::from_rgb(0x1E, 0x3A, 0x2C) } else { Color32::from_rgb(0xE5, 0xF8, 0xEE) };
            bx = badge(ui, egui::pos2(bx, y + 10.0), t, bg, p.ok);
            any = true;
        } else if !recent && h.m & M_NAME != 0 && !self.shown_query().terms.is_empty() {
            bx = badge(ui, egui::pos2(bx, y + 10.0), "제목", p.bg_bar, p.text2);
            any = true;
        }
        if let Some(cl) = &row.cloud {
            bx = badge(ui, egui::pos2(bx, y + 10.0), &format!("☁ {cl}"), p.bg_bar, p.text2);
            any = true;
        }
        if row.offline {
            badge(ui, egui::pos2(bx, y + 10.0), "연결 안 됨", p.danger_soft, p.danger);
            any = true;
        }
        if any {
            y += 30.0;
        }
        if let Some((_, _, why)) = rel.as_ref().filter(|(_, _, w)| !w.is_empty()) {
            let mut job = LayoutJob::simple(format!("AI가 본 까닭 · {why}"), theme::body(13.0), self.rel_colors(100.0).1, w);
            job.wrap.max_rows = 3;
            let g = ui.painter().layout_job(job);
            let gh = g.size().y;
            ui.painter().galley(egui::pos2(x0, y), g, p.accent);
            y += gh + 12.0;
        }
        // 정보 찾기 답 (휴대폰 번호 등) — 본문에서 이름 곁의 값을 뽑아 보임
        if !recent {
            y = self.answer_card(ui, &row.path, x0, y, w);
        }
        // 바로 하기 단추
        let mut bx = x0;
        let acts: [(&str, u8, bool); 3] = [("열기", 0, true), ("폴더 열기", 1, false), ("경로 복사", 3, false)];
        for (label, how, main) in acts {
            let g = ui.painter().layout_no_wrap(label.to_string(), theme::bold(13.0), if main { p.on_accent } else { p.text });
            let br = Rect::from_min_size(egui::pos2(bx, y), Vec2::new(g.size().x + 26.0, 32.0));
            let resp = ui.interact(br, ui.scope_id().with(("pane-act", how)), Sense::click());
            let fill = match (main, resp.hovered()) {
                (true, true) => p.accent_hover,
                (true, false) => p.accent,
                (false, true) => p.hover_strong,
                (false, false) => p.bg,
            };
            ui.painter().rect_filled(br, 8, fill);
            if !main {
                ui.painter().rect_stroke(br, 8, Stroke::new(1.0, p.line), StrokeKind::Inside);
            }
            ui.painter().galley(br.center() - g.size() / 2.0, g, if main { p.on_accent } else { p.text });
            let tip = match how {
                0 => "Enter",
                1 => "Ctrl+Enter",
                _ => "Ctrl+Shift+C",
            };
            if resp.on_hover_text(tip).clicked() {
                self.open_sel(how);
            }
            bx = br.right() + 8.0;
        }
        y += 44.0;
        // 위치·날짜·크기
        let mut dj = LayoutJob::simple(row.dir.clone(), theme::body(12.5), p.text2, w);
        dj.wrap.max_rows = 3;
        dj.wrap.break_anywhere = true;
        let dg = ui.painter().layout_job(dj);
        let dh = dg.size().y;
        ui.painter().galley(egui::pos2(x0, y), dg, p.text2);
        y += dh + 4.0;
        let mut meta = fmt::stamp(row.mtime);
        if !is_dir {
            meta.push_str(&format!("  ·  {}", fmt::size(row.size)));
        }
        // 마지막으로 저장한 사람 (한글·오피스 문서)
        let who = self.eng.editors.get(&row.path, row.mtime).flatten().or_else(|| data.as_ref().and_then(|d| d.editor.clone()));
        if let Some(w) = who {
            let mine = self.eng.is_my_name(&w);
            meta.push_str(&format!("  ·  마지막 저장 {w}{}", if mine { " (나)" } else { "" }));
        }
        ui.painter().text(egui::pos2(x0, y), Align2::LEFT_TOP, meta, theme::body(12.5), p.text3);
        y += 26.0;
        ui.painter().line_segment([egui::pos2(x0, y), egui::pos2(x0 + w, y)], Stroke::new(1.0, p.line));
        y += 14.0;
        if is_dir {
            return;
        }
        // 그림이면 작은 그림 (판독 글자에 형광펜)
        if thumbs::can_preview(&row.name) {
            let th = (w * 0.75).min((r.bottom() - y) * 0.55).max(80.0);
            let tr = Rect::from_min_size(egui::pos2(x0, y), Vec2::new(w, th));
            let mut needles = c.as_ref().map(|c| thumbs::needles_from(&c.snippet, &c.marks)).unwrap_or_default();
            if needles.is_empty() {
                if let Some(d) = &data {
                    for (snip, marks) in &d.passages {
                        needles.extend(thumbs::needles_from(snip, marks));
                    }
                    needles.sort();
                    needles.dedup();
                }
            }
            self.thumbs.paint(ui, &row.path, tr, &needles, &p);
            y += th + 14.0;
        }
        if r.bottom() - y < 40.0 {
            return;
        }
        let mut items: Vec<(String, Vec<(usize, usize)>)> = Vec::new();
        let mut title = String::new();
        match &data {
            Some(d) if !d.passages.is_empty() => {
                let what = if d.src == crate::content::src::OCR { "그림 속 글자에서" } else { "문서에서" };
                title = format!("{what} 찾은 곳 {}곳", fmt::num(d.count as u64));
                items = d.passages.clone();
            }
            Some(d) if d.indexed && !d.head.is_empty() => {
                title = if d.src == crate::content::src::OCR { "그림 속 글자".into() } else { "내용 첫머리".into() };
                items = vec![(d.head.clone(), Vec::new())];
            }
            Some(_) => {}
            None => {
                // 읽는 동안은 검색에서 얻은 한 곳을 먼저
                if let Some(c) = &c {
                    if !c.snippet.is_empty() {
                        title = format!("찾은 곳 {}곳", fmt::num(c.count as u64));
                        items = vec![(c.snippet.clone(), c.marks.clone())];
                    }
                }
            }
        }
        if items.is_empty() {
            return;
        }
        ui.painter().text(egui::pos2(x0, y), Align2::LEFT_TOP, title, theme::bold(13.0), p.text);
        y += 26.0;
        let area = Rect::from_min_max(egui::pos2(r.left() + pad - 4.0, y), egui::pos2(r.right() - 6.0, r.bottom() - 8.0));
        let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(area));
        egui::ScrollArea::vertical().id_salt(("pane-text", row.path.clone())).auto_shrink([false, false]).show(&mut cui, |ui| {
            let tw = w - 24.0;
            for (text, marks) in &items {
                let mut job = marked_job(text, marks, theme::body(13.0), theme::bold(13.0), p.text2, p.text, Some(p.mark_bg), tw);
                job.wrap.max_rows = usize::MAX;
                job.wrap.break_anywhere = false;
                let g = ui.painter().layout_job(job);
                let (br, _) = ui.allocate_exact_size(Vec2::new(w, g.size().y + 20.0), Sense::hover());
                ui.painter().rect_filled(br, 10, p.bg);
                ui.painter().galley(br.min + Vec2::new(12.0, 10.0), g, p.text2);
                ui.add_space(8.0);
            }
        });
    }

    /// 어떻게 맞았는지 (제목·내용·그림 글자) — 이름만 맞은 것은 빈칸
    fn match_label(&self, h: &Hit) -> Option<&'static str> {
        let ocr = self.content_of(h).map(|c| c.src == crate::content::src::OCR).unwrap_or(false);
        if h.m & M_CONTENT == 0 {
            return None;
        }
        Some(if h.m & M_NAME != 0 {
            if ocr { "제목·그림 글자" } else { "제목·내용" }
        } else if ocr {
            "그림 글자"
        } else {
            "내용"
        })
    }

    fn list_row(&mut self, ui: &mut Ui, i: usize, h: &Hit) {
        let p = self.pal;
        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, ROW_H), Sense::click_and_drag());
        let Some(row) = self.row(h) else { return };
        let sel = i == self.sel;
        if sel {
            ui.painter().rect_filled(rect.shrink2(Vec2::new(4.0, 1.0)), 6, p.select);
        } else if resp.hovered() {
            ui.painter().rect_filled(rect.shrink2(Vec2::new(4.0, 1.0)), 6, p.hover);
        }
        let cols = list_cols(rect.width(), self.name_col);
        let cy = rect.center().y;
        let is_dir = row.flags & fl::DIR != 0;
        let mut x = rect.left();
        self.icons.paint(ui, icons::for_file(&row.name, is_dir), Rect::from_center_size(egui::pos2(x + 28.0, cy), Vec2::splat(18.0)));
        // 이름 + (내용으로 맞았으면) 작은 표시, 이름 칸 오른쪽 끝에 관련도
        let rel = if self.res.as_ref().is_some_and(|r| r.recent) { None } else { self.rel_of(&row.path) };
        let rel_g = rel.as_ref().map(|(v, _, _)| ui.painter().layout_no_wrap(rel_text(*v), theme::bold(11.0), self.rel_colors(*v).1));
        // 관련도를 보일 때는 '제목·내용' 표시를 빼 이름 자리를 넓힘 (미리 보기 창·카드에는 그대로)
        let tag = if rel.is_some() { None } else { self.match_label(h) };
        let tag_g = tag.map(|t| ui.painter().layout_no_wrap(t.to_string(), theme::bold(10.5), p.ok));
        let tag_w = tag_g.as_ref().map(|g| g.size().x + 16.0).unwrap_or(0.0)
            + rel_g.as_ref().map(|g| g.size().x + 26.0).unwrap_or(0.0)
            + if row.offline { 70.0 } else { 0.0 };
        let marks = self.name_marks(&row.name);
        let nj = marked_job(&row.name, &marks, theme::body(13.5), theme::bold(13.5), p.text, p.accent, None, (cols[0] - 52.0 - tag_w).max(60.0));
        let g = ui.painter().layout_job(nj);
        let nw = g.size().x;
        ui.painter().galley(egui::pos2(x + 44.0, cy - g.size().y / 2.0), g, p.text);
        let mut bx = x + 44.0 + nw + 8.0;
        if let (Some(rg), Some((v, ai, _))) = (rel_g, rel.as_ref()) {
            let (bg, fg) = self.rel_colors(*v);
            let br = Rect::from_min_size(egui::pos2(x + cols[0] - 10.0 - rg.size().x - 14.0, cy - 10.0), Vec2::new(rg.size().x + 14.0, 20.0));
            ui.painter().rect_filled(br, 10, bg);
            if *ai {
                // AI가 매긴 것은 테두리로
                ui.painter().rect_stroke(br, 10, Stroke::new(1.0, fg.gamma_multiply(0.6)), StrokeKind::Inside);
            }
            ui.painter().galley(egui::pos2(br.left() + 7.0, cy - rg.size().y / 2.0), rg, fg);
        }
        if let Some(tg) = tag_g {
            let br = Rect::from_min_size(egui::pos2(bx, cy - 9.0), Vec2::new(tg.size().x + 12.0, 18.0));
            let bg = if p.dark { Color32::from_rgb(0x1E, 0x3A, 0x2C) } else { Color32::from_rgb(0xE5, 0xF8, 0xEE) };
            ui.painter().rect_filled(br, 9, bg);
            ui.painter().galley(egui::pos2(br.left() + 6.0, cy - tg.size().y / 2.0), tg, p.ok);
            bx = br.right() + 6.0;
        }
        if row.offline {
            badge(ui, egui::pos2(bx, cy), "연결 안 됨", p.danger_soft, p.danger);
        }
        x += cols[0];
        let dj = single_line(&row.dir, theme::body(12.5), p.text3, cols[1] - 16.0, true);
        let g = ui.painter().layout_job(dj);
        ui.painter().galley(egui::pos2(x + 10.0, cy - g.size().y / 2.0), g, p.text3);
        x += cols[1];
        ui.painter().text(egui::pos2(x + 10.0, cy), Align2::LEFT_CENTER, fmt::stamp(row.mtime), theme::body(12.5), p.text2);
        x += cols[2];
        if !is_dir {
            ui.painter().text(egui::pos2(x + cols[3] - 14.0, cy), Align2::RIGHT_CENTER, fmt::size(row.size), theme::body(12.5), p.text2);
        }
        // 미리 보기 창이 없을 때만 마우스를 올리면 앞뒤 문장·그림 (AI가 관련도를 매겼으면 그 까닭)
        let resp = match self.content_of(h).cloned() {
            _ if !self.pane_on && rel.as_ref().is_some_and(|(_, _, why)| !why.is_empty()) => {
                resp.on_hover_text(format!("AI가 본 까닭: {}", rel.as_ref().map(|(_, _, w)| w.as_str()).unwrap_or("")))
            }
            Some(c) if !self.pane_on => {
                if c.src == crate::content::src::OCR && thumbs::can_preview(&row.name) {
                    let needles = thumbs::needles_from(&c.snippet, &c.marks);
                    let ctx = ui.ctx().clone();
                    self.thumbs.hover(&ctx, resp, &c.path, &needles, &p, Some(c.snippet.clone()))
                } else if !c.snippet.is_empty() {
                    resp.on_hover_text(c.snippet.clone())
                } else {
                    resp
                }
            }
            _ => resp,
        };
        self.row_interact(ui, resp, i, &row);
    }

    fn row_interact(&mut self, ui: &mut Ui, resp: egui::Response, i: usize, row: &Row) {
        if resp.clicked() {
            self.sel = i;
            self.list_focus = true;
        }
        // 끌어서 다른 프로그램(탐색기·메일·클로드 등)에 놓기 — 파일 복사로
        if resp.drag_started_by(egui::PointerButton::Primary) && !row.offline {
            self.sel = i;
            self.list_focus = true;
            let at = ui.ctx().pointer_latest_pos().unwrap_or(resp.rect.center());
            if crate::platform::drag_files(std::slice::from_ref(&row.path)) {
                self.eng.usage.note_open(&row.path, now_secs() as u32);
            }
            self.drag_release = Some(at);
            ui.ctx().request_repaint();
        }
        if resp.double_clicked() {
            self.sel = i;
            self.open_sel(0);
        }
        if resp.secondary_clicked() {
            self.sel = i;
        }
        let path = row.path.clone();
        let name = row.name.clone();
        resp.context_menu(|ui| {
            ui.set_min_width(220.0);
            let p = self.pal;
            if menu_item(ui, &p, "열기  (Enter)", false) {
                self.eng.usage.note_open(&path, now_secs() as u32);
                crate::platform::open_path(&path);
            }
            if menu_item(ui, &p, "들어 있는 폴더 열기  (Ctrl+Enter)", false) {
                self.eng.usage.note_open(&path, now_secs() as u32);
                crate::platform::reveal(&path);
            }
            if let Some(fe) = crate::platform::feather_explorer() {
                if menu_item(ui, &p, "깃털 탐색기로 열기", false) {
                    let target = if row.flags & fl::DIR != 0 { path.clone() } else { row.dir.clone() };
                    let _ = std::process::Command::new(fe).arg(target).spawn();
                }
            }
            ui.separator();
            if menu_item(ui, &p, "파일 복사 (붙여넣기용)", false) && crate::platform::copy_files(&[path.clone()]) {
                self.toast = Some(("파일을 복사했어요".into(), 0.0));
            }
            if menu_item(ui, &p, "경로 복사  (Ctrl+Shift+C)", false) {
                crate::platform::copy_text(&path);
                self.toast = Some(("경로를 복사했어요".into(), 0.0));
            }
            if menu_item(ui, &p, "이름 복사", false) {
                crate::platform::copy_text(&name);
                self.toast = Some(("이름을 복사했어요".into(), 0.0));
            }
            ui.separator();
            if menu_item(ui, &p, "속성  (Alt+Enter)", false) {
                crate::platform::properties(&path);
            }
        });
    }

    fn keys(&mut self, ctx: &egui::Context) {
        // 조건·고르기 창이 떠 있으면 Esc 는 그 창만 닫고, 글자·Enter 는 그 창의 칸으로
        if self.popup_open || self.ai_welcome || self.rr_confirm {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::ALT, Key::A)) {
            self.toggle_ask(ctx.input(|i| i.time));
        }
        let n = self.view_len();
        let page_rows = ((self.view_h / if self.view == ViewMode::Cards { CARD_H } else { ROW_H }) as usize).max(1);
        let mut moved = false;
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) && n > 0 {
                self.sel = (self.sel + 1).min(n - 1);
                moved = true;
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) && n > 0 {
                self.sel = self.sel.saturating_sub(1);
                moved = true;
            }
            if i.consume_key(Modifiers::NONE, Key::PageDown) && n > 0 {
                self.sel = (self.sel + page_rows).min(n - 1);
                moved = true;
            }
            if i.consume_key(Modifiers::NONE, Key::PageUp) && n > 0 {
                self.sel = self.sel.saturating_sub(page_rows);
                moved = true;
            }
            if i.consume_key(Modifiers::CTRL, Key::Home) {
                self.sel = 0;
                moved = true;
            }
            if i.consume_key(Modifiers::CTRL, Key::End) && n > 0 {
                self.sel = n - 1;
                moved = true;
            }
        });
        if moved {
            self.scroll_to_sel = true;
        }
        let (copy_path, copy_file, tab1, tab2, tab3, focus, f5, esc, enter_ctrl, enter_alt, enter) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::C),
                self.list_focus && i.consume_key(Modifiers::CTRL, Key::C),
                i.consume_key(Modifiers::CTRL, Key::Num1),
                i.consume_key(Modifiers::CTRL, Key::Num2),
                i.consume_key(Modifiers::CTRL, Key::Num3),
                i.consume_key(Modifiers::CTRL, Key::L) || i.consume_key(Modifiers::CTRL, Key::F) || i.consume_key(Modifiers::NONE, Key::F3),
                i.consume_key(Modifiers::NONE, Key::F5),
                i.consume_key(Modifiers::NONE, Key::Escape),
                self.list_focus && i.consume_key(Modifiers::CTRL, Key::Enter),
                self.list_focus && i.consume_key(Modifiers::ALT, Key::Enter),
                self.list_focus && i.consume_key(Modifiers::NONE, Key::Enter),
            )
        });
        if ctx.input_mut(|i| i.consume_key(Modifiers::ALT, Key::P)) {
            self.toggle_preview();
        }
        if copy_path {
            self.open_sel(3);
        }
        if copy_file {
            self.open_sel(4);
        }
        if enter {
            self.open_sel(0);
        }
        if enter_ctrl {
            self.open_sel(1);
        }
        if enter_alt {
            self.open_sel(2);
        }
        for (hit, t) in [(tab1, Tab::All), (tab2, Tab::Name), (tab3, Tab::Content)] {
            if hit {
                self.tab = t;
                self.sel = 0;
                self.want_scroll = Some(0.0);
            }
        }
        if focus {
            self.focus_search = true;
            self.list_focus = false;
        }
        if f5 {
            self.eng.rescan_all();
            self.say("모든 위치를 다시 확인함");
        }
        if esc {
            if self.page != Page::Search {
                self.page = Page::Search;
            } else if self.search_busy() {
                // 찾는 중이면 먼저 멈춤 (한 번 더 누르면 검색어 지움)
                self.stop_search();
            } else if !self.query.is_empty() {
                self.query.clear();
            } else {
                self.hide_window(ctx);
            }
            self.focus_search = true;
        }
        // 목록에 초점이 있을 때 글자를 치면 검색창으로
        if self.list_focus {
            let typed: String = ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| if let egui::Event::Text(t) = e { Some(t.clone()) } else { None })
                    .collect()
            });
            if !typed.is_empty() {
                self.query.push_str(&typed);
                self.list_focus = false;
                self.focus_search = true;
            }
        }
    }

    fn hide_window(&mut self, ctx: &egui::Context) {
        // 숨겨 둔 동안 쓸 일 없는 화면용 메모리 비움 (다시 열면 필요한 것만 다시 읽음)
        self.thumbs.clear();
        self.peek.clear();
        self.rows.clear();
        self.eng.set_visible(false);
        #[cfg(windows)]
        {
            let _ = ctx;
            crate::win::hide_main();
        }
        #[cfg(not(windows))]
        let _ = ctx;
    }

    fn close_window(&mut self, ctx: &egui::Context) {
        #[cfg(windows)]
        {
            // 닫아도 알림 영역에 남아 단축키로 바로 다시 열림
            self.hide_window(ctx);
        }
        #[cfg(not(windows))]
        {
            self.quit = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// 테두리를 끌어 창 크기 바꾸기 (제목 줄 없는 창)
    fn resize_edges(&mut self, ui: &mut Ui) {
        let r = ui.ctx().content_rect();
        let max = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
        if max {
            return;
        }
        use egui::viewport::ResizeDirection as D;
        let e = 5.0;
        let zones = [
            (Rect::from_min_max(r.min, egui::pos2(r.left() + e * 2.0, r.top() + e * 2.0)), D::NorthWest, egui::CursorIcon::ResizeNwSe),
            (Rect::from_min_max(egui::pos2(r.right() - e * 2.0, r.top()), egui::pos2(r.right(), r.top() + e * 2.0)), D::NorthEast, egui::CursorIcon::ResizeNeSw),
            (Rect::from_min_max(egui::pos2(r.left(), r.bottom() - e * 2.0), egui::pos2(r.left() + e * 2.0, r.bottom())), D::SouthWest, egui::CursorIcon::ResizeNeSw),
            (Rect::from_min_max(egui::pos2(r.right() - e * 2.0, r.bottom() - e * 2.0), r.max), D::SouthEast, egui::CursorIcon::ResizeNwSe),
            (Rect::from_min_max(r.min, egui::pos2(r.left() + e, r.bottom())), D::West, egui::CursorIcon::ResizeHorizontal),
            (Rect::from_min_max(egui::pos2(r.right() - e, r.top()), r.max), D::East, egui::CursorIcon::ResizeHorizontal),
            (Rect::from_min_max(r.min, egui::pos2(r.right(), r.top() + e)), D::North, egui::CursorIcon::ResizeVertical),
            (Rect::from_min_max(egui::pos2(r.left(), r.bottom() - e), r.max), D::South, egui::CursorIcon::ResizeVertical),
        ];
        for (k, (zone, dir, cur)) in zones.into_iter().enumerate() {
            let resp = ui.interact(zone, egui::Id::unique(("resize", k)), Sense::drag());
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(cur);
            }
            if resp.drag_started() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
            }
        }
    }

    // ───────────── 설정 ─────────────

    /// 설정 맨 위 (내려도 늘 보임): ← 검색으로 돌아가기 · 설정
    fn settings_head(&mut self, ui: &mut Ui) {
        let p = self.pal;
        let full = ui.max_rect();
        let cy = full.center().y;
        let w = full.width().min(SETTINGS_W);
        let x0 = full.left() + ((full.width() - w) / 2.0).max(0.0) + 8.0;
        ui.painter().line_segment([egui::pos2(full.left(), full.bottom() - 0.5), egui::pos2(full.right(), full.bottom() - 0.5)], Stroke::new(1.0, p.line));
        // 돌아가기 단추
        let g = ui.painter().layout_no_wrap("검색으로 돌아가기".into(), theme::bold(13.0), p.accent);
        let br = Rect::from_min_size(egui::pos2(x0 - 6.0, cy - 17.0), Vec2::new(g.size().x + 44.0, 34.0));
        let resp = ui.interact(br, ui.scope_id().with("settings-back"), Sense::click());
        ui.painter().rect_filled(br, 10, if resp.hovered() { p.accent_soft } else { p.bg_sub });
        ui.painter().rect_stroke(br, 10, Stroke::new(1.0, if resp.hovered() { p.accent } else { p.line }), StrokeKind::Inside);
        // ← 그림 (꺾쇠 + 줄)
        let a = egui::pos2(br.left() + 18.0, cy);
        let st = Stroke::new(2.0, p.accent);
        ui.painter().line_segment([a, a + Vec2::new(10.0, 0.0)], st);
        ui.painter().line_segment([a, a + Vec2::new(5.0, -5.0)], st);
        ui.painter().line_segment([a, a + Vec2::new(5.0, 5.0)], st);
        ui.painter().galley(egui::pos2(br.left() + 34.0, cy - g.size().y / 2.0), g, p.accent);
        if resp.on_hover_text("Esc").clicked() {
            self.page = Page::Search;
            self.focus_search = true;
        }
        // 제목
        let tg = ui.painter().layout_no_wrap("설정".into(), theme::title(19.0), p.text);
        ui.painter().galley(egui::pos2(br.right() + 16.0, cy - tg.size().y / 2.0), tg, p.text);
        ui.painter().text(egui::pos2(x0 + w - 24.0, cy), Align2::RIGHT_CENTER, "Esc 로도 돌아감", theme::body(12.0), p.text3);
    }

    fn settings_page(&mut self, ui: &mut Ui) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let w = ui.available_width().min(SETTINGS_W);
            let pad = ((ui.available_width() - w) / 2.0).max(0.0);
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.add_space(pad + 8.0);
                ui.vertical(|ui| {
                    ui.set_width(w - 16.0);
                    self.section_places(ui);
                    ui.add_space(14.0);
                    self.section_content(ui);
                    ui.add_space(14.0);
                    self.section_ai(ui);
                    ui.add_space(14.0);
                    self.section_fast(ui);
                    ui.add_space(14.0);
                    self.section_view(ui);
                    ui.add_space(14.0);
                    self.section_about(ui);
                    ui.add_space(30.0);
                });
            });
        });
    }

    fn card_frame(&self) -> Frame {
        Frame::NONE.fill(self.pal.bg_sub).corner_radius(CornerRadius::same(14)).inner_margin(Margin::same(18)).stroke(Stroke::new(1.0, self.pal.line))
    }

    fn section_title(&self, ui: &mut Ui, icon: &'static str, title: &str, sub: &str, icons: &mut Icons) {
        let p = self.pal;
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
            icons.paint(ui, icon, r);
            ui.label(egui::RichText::new(title).font(theme::title(16.0)).color(p.text));
        });
        if !sub.is_empty() {
            ui.label(egui::RichText::new(sub).font(theme::body(12.5)).color(p.text3));
        }
        ui.add_space(8.0);
    }

    fn section_places(&mut self, ui: &mut Ui) {
        let p = self.pal;
        let mut icons = std::mem::replace(&mut self.icons, Icons::new());
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.section_title(ui, "1F5C2", "검색할 위치", "켜 둔 위치의 파일 이름을 모두 찾음 · '내용'을 켜면 그 위치 문서 속 글자도 찾음", &mut icons);
            let slots = self.eng.slots.read().clone();
            for s in slots.iter() {
                self.place_row(ui, s, &mut icons);
            }
            // 클라우드 드라이브(네이버웍스 W: 등) 결과 — 1:1 동기화한 폴더가 두 번 나오지 않게
            if slots.iter().any(|s| s.cfg.read().kind == DriveKind::Cloud) {
                ui.add_space(10.0);
                let cur = self.eng.settings.read().cloud_results;
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new("클라우드 드라이브 결과").font(theme::body(13.5)).color(p.text2));
                    for (v, l) in [(CloudShow::HideSynced, "PC에 동기화된 것은 숨기기"), (CloudShow::Hide, "모두 숨기기"), (CloudShow::All, "모두 보이기")] {
                        if chip_button(ui, &p, l, cur == v).clicked() && cur != v {
                            self.eng.update_settings(|s| s.cloud_results = v);
                            self.cloud_view = None;
                        }
                    }
                });
                let note = match cur {
                    CloudShow::HideSynced => "PC 폴더에 같은 파일(이름·크기가 같음)이 있으면 클라우드 드라이브 쪽은 결과에서 뺌 — 1:1 동기화한 폴더는 PC 쪽만 보임, 동기화 안 한 파일은 그대로 보임",
                    CloudShow::Hide => "클라우드 드라이브 파일은 결과에 보이지 않음 — 찾을 곳 목록에서 끄는 것과 달리 목록은 계속 최신으로 유지",
                    CloudShow::All => "클라우드 드라이브와 동기화한 PC 폴더에 같은 파일이 있으면 두 번 보임",
                };
                ui.label(egui::RichText::new(note).font(theme::body(12.0)).color(p.text3));
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let te = egui::TextEdit::singleline(&mut self.folder_input).hint_text("폴더 경로 (예: \\\\서버\\공유폴더, D:\\자료)").desired_width(ui.available_width() - 110.0);
                ui.add(te);
                if accent_button(ui, &p, "폴더 넣기").clicked() && !self.folder_input.trim().is_empty() {
                    match self.eng.add_folder(&self.folder_input) {
                        Ok(()) => {
                            self.folder_input.clear();
                            self.toast = Some(("폴더를 넣었어요 — 훑는 중".into(), 0.0));
                        }
                        Err(e) => self.toast = Some((e, 0.0)),
                    }
                }
            });
            ui.add_space(12.0);
            ui.label(egui::RichText::new("빼고 찾을 폴더").font(theme::bold(13.5)).color(p.text));
            let ex = self.eng.settings.read().excludes.clone();
            let mut remove: Option<usize> = None;
            for (k, e) in ex.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(e).font(theme::body(13.0)).color(p.text2));
                    if ui.small_button("빼기 취소").clicked() {
                        remove = Some(k);
                    }
                });
            }
            if let Some(k) = remove {
                let mut v = ex.clone();
                v.remove(k);
                self.eng.set_excludes(v);
            }
            ui.horizontal(|ui| {
                let te = egui::TextEdit::singleline(&mut self.exclude_input).hint_text("예: D:\\백업").desired_width(ui.available_width() - 110.0);
                ui.add(te);
                if ui.button("빼기 추가").clicked() && !self.exclude_input.trim().is_empty() {
                    let mut v = ex.clone();
                    v.push(self.exclude_input.trim().to_string());
                    self.exclude_input.clear();
                    self.eng.set_excludes(v);
                }
            });
        });
        self.icons = icons;
    }

    fn place_row(&mut self, ui: &mut Ui, s: &Arc<Slot>, icons: &mut Icons) {
        let p = self.pal;
        let cfg = s.cfg.read().clone();
        let icon = match cfg.kind {
            DriveKind::Cloud => "2601",
            DriveKind::Network => "1F310",
            DriveKind::Usb => "1F4BE",
            DriveKind::Optical => "1F4BF",
            DriveKind::Folder => "1F4C1",
            DriveKind::Local => "1F5A5",
        };
        let h = if cfg.kind == DriveKind::Cloud { 76.0 } else { 54.0 };
        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::hover());
        ui.painter().line_segment([egui::pos2(r.left(), r.bottom()), egui::pos2(r.right(), r.bottom())], Stroke::new(1.0, p.line));
        icons.paint(ui, icon, Rect::from_min_size(r.min + Vec2::new(2.0, 12.0), Vec2::splat(28.0)));
        let x = r.left() + 42.0;
        ui.painter().text(egui::pos2(x, r.top() + 18.0), Align2::LEFT_CENTER, s.title(), theme::bold(14.0), p.text);
        let n = s.seg.read().live().saturating_sub(1) as u64;
        let state = match s.state() {
            SlotState::Disabled => "꺼 둠".to_string(),
            SlotState::Loading => "불러오는 중".into(),
            SlotState::FirstScan => format!("훑는 중 · {}개", fmt::num(s.prog.read().total())),
            SlotState::Verifying => format!("{}개 · 확인 중", fmt::num(n)),
            SlotState::Offline => format!("연결 안 됨 · 이전 목록 {}개", fmt::num(n)),
            SlotState::Ready => {
                let w = if s.watch_ok.load(Ordering::Relaxed) { "바뀌면 바로 반영" } else { "주기적으로 다시 확인" };
                format!("{}개 · {w}", fmt::num(n))
            }
        };
        ui.painter().text(egui::pos2(x, r.top() + 38.0), Align2::LEFT_CENTER, format!("{} · {state}", cfg.kind.label()), theme::body(12.0), p.text3);
        if cfg.kind == DriveKind::Cloud {
            let note = if cfg.content {
                "문서 속 글자를 읽으려면 파일을 내려받음 — 한 번 읽은 문서는 바뀔 때만 다시 받음"
            } else {
                "파일 이름은 찾음 · 내용을 켜면 문서를 내려받아 읽음"
            };
            ui.painter().text(egui::pos2(x, r.top() + 58.0), Align2::LEFT_CENTER, note, theme::body(11.5), p.warn);
        }
        // 오른쪽 스위치 둘: 내용, 켜기
        let on_r = Rect::from_center_size(egui::pos2(r.right() - 30.0, r.top() + 27.0), Vec2::new(40.0, 24.0));
        let c_r = Rect::from_center_size(egui::pos2(r.right() - 120.0, r.top() + 27.0), Vec2::new(40.0, 24.0));
        ui.painter().text(egui::pos2(c_r.left() - 8.0, c_r.center().y), Align2::RIGHT_CENTER, "내용", theme::body(12.0), p.text3);
        ui.painter().text(egui::pos2(on_r.left() - 8.0, on_r.center().y), Align2::RIGHT_CENTER, "검색", theme::body(12.0), p.text3);
        let r1 = ui.interact(on_r, ui.scope_id().with(("on", s.id)), Sense::click());
        toggle_paint(ui, on_r, cfg.enabled, &p);
        if r1.clicked() {
            self.eng.set_root_enabled(&s.path, !cfg.enabled);
        }
        let r2 = ui.interact(c_r, ui.scope_id().with(("ct", s.id)), Sense::click());
        toggle_paint(ui, c_r, cfg.content && cfg.enabled, &p);
        if r2.clicked() && cfg.enabled {
            self.eng.set_root_content(&s.path, !cfg.content);
        }
    }

    fn section_content(&mut self, ui: &mut Ui) {
        let p = self.pal;
        let mut icons = std::mem::replace(&mut self.icons, Icons::new());
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.section_title(ui, "1F4C4", "문서 내용 검색", "한글(HWP·HWPX)·워드·엑셀·파워포인트·PDF·글 파일 속 글자를 미리 읽어 둠 (띄어쓰기가 달라도 찾음)", &mut icons);
            let mut on = self.eng.settings.read().content_index;
            if toggle_row(ui, &p, "문서 내용 색인 켜기", &mut on) {
                self.eng.update_settings(|s| s.content_index = on);
                if on {
                    self.eng.rescan_all();
                }
            }
            // 읽을 문서 고르기: 크기 제한 · 작은 문서 · 프로그램 파일 (바꾸면 바로 맞춰 봄 — 새로 읽거나 내용 DB에서 뺌)
            let (mut no_max, mut mb, mut min_kb, mut code) = {
                let st = self.eng.settings.read();
                (st.content_no_max, st.content_max_mb, st.content_min_kb, st.content_code)
            };
            let mut changed = false;
            if toggle_row(ui, &p, "큰 문서도 크기 제한 없이 모두 읽기", &mut no_max) {
                self.eng.update_settings(|s| s.content_no_max = no_max);
                changed = true;
            }
            if no_max {
                ui.label(egui::RichText::new("100MB가 넘는 아주 큰 문서는 다른 문서를 다 읽은 뒤에 읽음 · 문서마다 앞쪽 200만 자까지 찾을 수 있음").font(theme::body(12.0)).color(p.text3));
            } else {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("이보다 큰 문서는 건너뜀").font(theme::body(13.0)).color(p.text2));
                    if ui.add(egui::DragValue::new(&mut mb).range(5..=10_000).suffix(" MB")).changed() {
                        self.eng.update_settings(|s| s.content_max_mb = mb);
                        changed = true;
                    }
                });
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("이보다 작은 문서는 건너뜀").font(theme::body(13.0)).color(p.text2));
                let dv = egui::DragValue::new(&mut min_kb).range(0..=10_240).speed(1.0).custom_formatter(|v, _| if v <= 0.0 { "끔".to_string() } else { format!("{v:.0} KB") });
                if ui.add(dv).changed() {
                    self.eng.update_settings(|s| s.content_min_kb = min_kb);
                    changed = true;
                }
            });
            ui.label(egui::RichText::new("한 장짜리 공문·메모·연락처처럼 작은 문서에 찾을 내용이 많고 읽는 데 시간이 거의 들지 않아 보통은 끔").font(theme::body(12.0)).color(p.text3));
            ui.add_space(4.0);
            if toggle_row(ui, &p, "프로그램 파일(코드·설정·로그)도 읽기", &mut code) {
                self.eng.update_settings(|s| s.content_code = code);
                changed = true;
            }
            ui.label(egui::RichText::new("끄면 .log·.json·.xml·.ini·.py 같은 파일은 이름으로만 찾음 — 문서 검색 결과에 프로그램 파일이 섞이지 않음").font(theme::body(12.0)).color(p.text3));
            if changed && !ui.ctx().egui_is_using_pointer() {
                self.eng.rescan_content();
            } else if changed {
                self.rescan_pending = true;
            }
            if self.rescan_pending && !ui.ctx().egui_is_using_pointer() {
                self.rescan_pending = false;
                self.eng.rescan_content();
            }
            ui.add_space(6.0);
            // 진행: 막대 + 마친/전체·진행률 + 속도·남은 시간 + 상태별 개수 (판독 일감은 아래 '그림·스캔' 줄에 따로)
            let pr = self.eng.content_progress();
            let cs = &self.eng.cstats;
            let (docs, empty, failed, skipped) = (
                cs.docs.load(Ordering::Relaxed),
                cs.empty.load(Ordering::Relaxed),
                cs.failed_db.load(Ordering::Relaxed),
                cs.skipped.load(Ordering::Relaxed),
            );
            let paused = self.eng.content_paused.load(Ordering::Relaxed);
            let pct = pr.percent();
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(format!("{pct:.1}%")).font(theme::bold(20.0)).color(if pr.left > 0 { p.accent } else { p.text }));
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(format!("전체 {}개 중 {}개 마침 · 남은 문서 {}개", fmt::num(pr.total()), fmt::num(pr.done), fmt::num(pr.left)))
                        .font(theme::body(13.0))
                        .color(p.text2),
                );
            });
            let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width().min(520.0), 8.0), Sense::hover());
            paint_progress(ui.painter(), bar, (pct / 100.0) as f32, if paused { p.warn } else { p.accent }, p.line);
            ui.add_space(2.0);
            let speed = match (pr.left, pr.per_min, pr.eta_secs) {
                (0, _, _) => "모두 읽었음 — 새로 생기거나 바뀐 문서는 저절로 읽음".to_string(),
                _ if paused => "멈춤 — '다시 읽기 시작'을 누르면 이어서 읽음".to_string(),
                (_, Some(r), Some(e)) => format!("속도 분당 {}개 · 남은 시간 {}", fmt::num(r.round() as u64), fmt::eta(e)),
                _ => "속도 재는 중 (10초쯤 지나면 남은 시간이 나옴)".to_string(),
            };
            ui.label(egui::RichText::new(speed).font(theme::body(12.5)).color(p.text3));
            let mut parts = vec![format!("찾을 수 있는 문서 {}개", fmt::num(docs))];
            if empty > 0 {
                parts.push(format!("글자 없음 {}개", fmt::num(empty)));
            }
            if failed > 0 {
                parts.push(format!("못 읽음 {}개(암호·손상)", fmt::num(failed)));
            }
            if skipped > 0 {
                parts.push(format!("너무 커서 건너뜀 {}개", fmt::num(skipped)));
            }
            ui.label(egui::RichText::new(parts.join(" · ")).font(theme::body(12.5)).color(p.text3));
            let cur = self.eng.cstats.current.lock().clone();
            if !cur.is_empty() {
                ui.label(egui::RichText::new(format!("지금 읽는 문서: {cur}")).font(theme::body(12.0)).color(p.text3));
            }
            let paused = self.eng.content_paused.load(Ordering::Relaxed);
            if ui.button(if paused { "다시 읽기 시작" } else { "잠시 멈춤" }).clicked() {
                self.eng.content_paused.store(!paused, Ordering::Relaxed);
            }
            ui.add_space(10.0);
            // 그림·스캔 PDF 글자 판독
            let mut ocr_on = self.eng.settings.read().ocr;
            if toggle_row(ui, &p, "그림·스캔 PDF 속 글자도 읽기 (글자 판독)", &mut ocr_on) {
                self.eng.update_settings(|s| s.ocr = ocr_on);
                if ocr_on {
                    self.eng.rescan_content();
                }
            }
            ui.label(
                egui::RichText::new("캡처·사진으로 찍은 문서·스캔한 PDF의 글자를 윈도 내장 판독 기능으로 읽어 둠 · 보통 문서를 다 읽은 뒤 쉬는 틈에 천천히 · 깃털 캡처가 읽어 둔 그림은 다시 읽지 않고, 이 설정을 꺼도 그대로 찾음")
                    .font(theme::body(12.0))
                    .color(p.text3),
            );
            let lang = self.eng.cstats.ocr_lang.lock().clone();
            let opend = self.eng.cstats.ocr_pending.load(Ordering::Relaxed);
            let odone = self.eng.cstats.ocr_done.load(Ordering::Relaxed);
            match lang.as_deref() {
                Some("") => {
                    ui.label(
                        egui::RichText::new("이 PC에는 글자 판독 언어가 없음 → 윈도 설정 › 시간 및 언어 › 언어 및 지역 › 한국어 › 언어 옵션에서 '광학 문자 인식'을 설치하면 자동으로 읽기 시작함")
                            .font(theme::body(12.5))
                            .color(p.danger),
                    );
                }
                Some(l) if ocr_on => {
                    ui.label(
                        egui::RichText::new(format!("판독 언어 {l} · 남은 그림·스캔 문서 {}개{}", fmt::num(opend), if odone > 0 { format!(" · 이번에 읽은 것 {}개", fmt::num(odone)) } else { String::new() }))
                            .font(theme::body(12.5))
                            .color(p.text2),
                    );
                }
                _ => {}
            }
        });
        self.icons = icons;
    }

    fn section_fast(&mut self, ui: &mut Ui) {
        let p = self.pal;
        let mut icons = std::mem::replace(&mut self.icons, Icons::new());
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.section_title(
                ui,
                "26A1",
                "고속 색인 (관리자 권한)",
                "NTFS 디스크 목록을 직접 읽어 수십만 개 파일도 몇 초 만에 색인 · 꺼 둔 동안 바뀐 것도 켤 때 변경 기록으로 바로 따라잡음",
                &mut icons,
            );
            let busy = self.eng.fast_busy.load(Ordering::Relaxed);
            let mut on = self.eng.settings.read().fast_index;
            if busy {
                ui.add_enabled_ui(false, |ui| {
                    let mut v = on;
                    toggle_row(ui, &p, "고속 색인 쓰기", &mut v);
                });
            } else if toggle_row(ui, &p, "고속 색인 쓰기", &mut on) {
                self.eng.set_fast(on);
            }
            ui.label(
                egui::RichText::new("처음 켤 때 한 번만 관리자 승인 창이 뜸 · 작은 도우미 서비스가 필요할 때만 켜지고 쉬면 꺼짐 · 읽기만 하며, 다른 사용자 폴더는 색인하지 않음 · 깃털파인더를 지우면 도우미도 함께 정리됨")
                    .font(theme::body(12.0))
                    .color(p.text3),
            );
            let msg = self.eng.fast_msg.lock().clone();
            let st = self.eng.fast_state.load(Ordering::Relaxed);
            let line = if !msg.is_empty() {
                Some((msg, p.text2))
            } else if on && st == 1 {
                Some(("도우미가 설치되어 있지 않음 — 스위치를 껐다 켜면 다시 설치함".to_string(), p.danger))
            } else if on && st == 3 {
                Some(("도우미가 예전 판임 — 스위치를 껐다 켜면 새 판으로 바꿈".to_string(), p.danger))
            } else if on && st == 2 {
                let n = self.eng.slots.read().iter().filter(|s| s.cfg.read().enabled && matches!(s.cfg.read().kind, crate::scan::DriveKind::Local | crate::scan::DriveKind::Usb)).count();
                Some((format!("사용 중 · 내부·USB 드라이브 {n}곳"), p.ok))
            } else {
                None
            };
            if let Some((t, c)) = line {
                ui.label(egui::RichText::new(t).font(theme::body(12.5)).color(c));
            }
        });
        self.icons = icons;
    }

    /// '최근에 고친 문서'에 다른 사람이 고친 것 보이기 · 내 이름
    fn recent_names_settings(&mut self, ui: &mut Ui) {
        let p = self.pal;
        let mut rm = self.eng.settings.read().recent_mine;
        if toggle_row(ui, &p, "'최근에 고친 문서'에 내가 고친 문서 보이기 — 끄면 창을 열어도 목록이 안 보임 (검색 결과에는 늘 나옴)", &mut rm) {
            self.eng.update_settings(|s| s.recent_mine = rm);
            self.sent = None;
        }
        let mut ro = self.eng.settings.read().recent_others;
        if toggle_row(ui, &p, "'최근에 고친 문서'에 다른 사람이 고친 문서도 보이기 (검색 결과에는 늘 나옴)", &mut ro) {
            self.eng.update_settings(|s| s.recent_others = ro);
            self.sent = None;
        }
        ui.add_space(2.0);
        ui.label(
            egui::RichText::new("내 이름 — 한글·워드·엑셀·파워포인트 문서에 '마지막으로 저장한 사람'으로 적히는 이름. 다른 이름이면 다른 사람이 고친 문서로 봄")
                .font(theme::body(12.5))
                .color(p.text3),
        );
        let mut changed = false;
        let list = self.eng.my_names_list();
        ui.horizontal_wrapped(|ui| {
            if list.is_empty() {
                ui.label(egui::RichText::new("아직 모름 — 아래에서 더해 주세요").font(theme::body(12.5)).color(p.text3));
            }
            for (n, from) in &list {
                let tip = match from {
                    0 => "직접 더한 이름",
                    1 => "오피스·윈도 사용자 이름",
                    _ => "내 문서에 가장 많이 적힌 이름 (저절로)",
                };
                if chip_button(ui, &p, &format!("{n}  ×"), true).on_hover_text(format!("{tip} · 누르면 뺌")).clicked() {
                    let (n, from) = (n.clone(), *from);
                    self.eng.update_settings(|s| {
                        if from == 0 {
                            s.my_names.retain(|x| crate::editors::norm(x) != crate::editors::norm(&n));
                        } else {
                            s.not_me.push(n.clone());
                        }
                    });
                    changed = true;
                }
            }
            let te = egui::TextEdit::singleline(&mut self.name_input).hint_text("이름 더하기").desired_width(140.0);
            let r = ui.add(te);
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if (chip_button(ui, &p, "더하기", false).clicked() || enter) && !self.name_input.trim().is_empty() {
                let n = self.name_input.trim().to_string();
                self.eng.update_settings(|s| {
                    s.not_me.retain(|x| crate::editors::norm(x) != crate::editors::norm(&n));
                    if !s.my_names.iter().any(|x| crate::editors::norm(x) == crate::editors::norm(&n)) {
                        s.my_names.push(n.clone());
                    }
                });
                self.name_input.clear();
                changed = true;
            }
        });
        // 최근 문서에 적힌 다른 이름 — 누르면 내 이름으로
        let sugg: Vec<(String, usize)> = self.eng.editors.names_seen().into_iter().filter(|(n, _)| !self.eng.is_my_name(n)).take(8).collect();
        if !sugg.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new("최근 문서에 적힌 이름 (누르면 내 이름으로):").font(theme::body(12.5)).color(p.text3));
                for (n, c) in &sugg {
                    if chip_button(ui, &p, &format!("+ {n} ({c})"), false).clicked() {
                        let n = n.clone();
                        self.eng.update_settings(|s| {
                            s.not_me.retain(|x| crate::editors::norm(x) != crate::editors::norm(&n));
                            s.my_names.push(n.clone());
                        });
                        changed = true;
                    }
                }
            });
        }
        if changed {
            self.eng.refresh_my_names();
            self.sent = None;
        }
        ui.add_space(4.0);
    }

    fn section_view(&mut self, ui: &mut Ui) {
        let p = self.pal;
        let mut icons = std::mem::replace(&mut self.icons, Icons::new());
        let ctx = ui.ctx().clone();
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.section_title(ui, "2728", "화면과 편의", "", &mut icons);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("테마").font(theme::body(13.5)).color(p.text2));
                for (t, l) in [(Theme::System, "윈도 설정 따라가기"), (Theme::Light, "밝게"), (Theme::Dark, "어둡게")] {
                    if chip_button(ui, &p, l, self.theme == t).clicked() {
                        self.set_theme(&ctx, t);
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("결과 보기").font(theme::body(13.5)).color(p.text2));
                for (v, l) in [(ViewMode::List, "한 줄 목록 (이름 옆에 위치)"), (ViewMode::Cards, "앞뒤 문장과 함께 크게")] {
                    if chip_button(ui, &p, l, self.view == v).clicked() {
                        self.view = v;
                        self.eng.update_settings(|s| s.view = v);
                    }
                }
            });
            let mut pv = self.preview;
            if toggle_row(ui, &p, "오른쪽에 미리 보기 창 — 찾은 곳 여러 군데를 형광펜으로 (Alt+P)", &mut pv) {
                self.toggle_preview();
            }
            self.recent_names_settings(ui);
            ui.add_space(4.0);
            let mut sys = self.show_system;
            if toggle_row(ui, &p, "윈도·프로그램·AppData 같은 시스템 파일도 결과에 보이기", &mut sys) {
                self.show_system = sys;
                self.eng.update_settings(|s| s.show_system = sys);
            }
            let mut hk = self.eng.settings.read().hotkey;
            if toggle_row(ui, &p, "어디서든 Ctrl+Alt+F 로 불러오기", &mut hk) {
                self.eng.update_settings(|s| s.hotkey = hk);
                #[cfg(windows)]
                crate::win::set_hotkey(hk);
            }
            let mut auto = self.eng.settings.read().autostart;
            if toggle_row(ui, &p, "윈도 시작할 때 알림 영역에 띄워 두기 (바로 열림)", &mut auto) {
                self.eng.update_settings(|s| s.autostart = auto);
                crate::platform::set_autostart(auto);
            }
        });
        self.icons = icons;
    }

    fn section_about(&mut self, ui: &mut Ui) {
        let p = self.pal;
        let mut icons = std::mem::replace(&mut self.icons, Icons::new());
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.section_title(ui, "app", "깃털파인더", "", &mut icons);
            ui.label(egui::RichText::new(format!("버전 {} · 깃털x — 가볍고 빠르게, 광고 없이", env!("CARGO_PKG_VERSION"))).font(theme::body(13.0)).color(p.text2));
            ui.label(egui::RichText::new("글꼴: 프리텐다드·페이퍼로지(SIL OFL 1.1) · 아이콘: 토스페이스(토스팀)").font(theme::body(12.0)).color(p.text3));
            if let Some(m) = crate::platform::mem_usage() {
                let fold = self.eng.fold_bytes() as u64;
                let s = format!(
                    "지금 쓰는 메모리 {} (그중 빠른 검색 준비물 {}) · 창을 숨긴 지 5분이 지나면 준비물을 비우고 반납함",
                    fmt::size(m),
                    fmt::size(fold)
                );
                ui.label(egui::RichText::new(s).font(theme::body(12.0)).color(p.text3));
                ui.ctx().request_repaint_after(std::time::Duration::from_secs(2));
            }
            ui.horizontal(|ui| {
                if ui.button("모든 위치 다시 확인 (F5)").clicked() {
                    self.eng.rescan_all();
                }
                if ui.button("색인 폴더 열기").clicked() {
                    crate::platform::open_path(&self.eng.dir.to_string_lossy());
                }
            });
        });
        self.icons = icons;
    }

    fn welcome(&mut self, ui: &mut Ui) {
        let p = self.pal;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let w = ui.available_width().min(720.0);
            let pad = ((ui.available_width() - w) / 2.0).max(0.0);
            ui.add_space(26.0);
            ui.horizontal(|ui| {
                ui.add_space(pad);
                ui.vertical(|ui| {
                    ui.set_width(w);
                    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 70.0), Sense::hover());
                    self.icons.paint(ui, "app", Rect::from_center_size(egui::pos2(r.center().x, r.center().y), Vec2::splat(68.0)));
                    ui.vertical_centered(|ui| {
                        ui.label(egui::RichText::new("깃털파인더를 시작할게요").font(theme::title(24.0)).color(p.text));
                        ui.add_space(4.0);
                        ui.label(egui::RichText::new("PC 안 파일 이름과 문서 속 글자를 미리 정리해 두고, 치는 대로 바로 찾아 드림").font(theme::body(14.0)).color(p.text2));
                    });
                    ui.add_space(18.0);
                    self.section_places(ui);
                    ui.add_space(12.0);
                    let mut on = self.eng.settings.read().content_index;
                    self.card_frame().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if toggle_row(ui, &p, "문서 내용까지 찾기 (한글·오피스·PDF·글 파일)", &mut on) {
                            self.eng.update_settings(|s| s.content_index = on);
                        }
                        ui.label(egui::RichText::new("처음에는 문서를 한 번씩 읽어 두느라 시간이 걸림 — 낮은 우선순위로 읽어 다른 작업을 방해하지 않음").font(theme::body(12.0)).color(p.text3));
                    });
                    ui.add_space(20.0);
                    ui.vertical_centered(|ui| {
                        let b = egui::Button::new(egui::RichText::new("시작하기").font(theme::bold(16.0)).color(p.on_accent)).fill(p.accent).corner_radius(CornerRadius::same(12)).min_size(Vec2::new(220.0, 48.0));
                        if ui.add(b).clicked() {
                            self.eng.update_settings(|s| s.first_run_done = true);
                            let auto = self.eng.settings.read().autostart;
                            crate::platform::set_autostart(auto);
                            self.page = Page::Search;
                            self.focus_search = true;
                        }
                    });
                    ui.add_space(30.0);
                });
            });
        });
    }
}

impl eframe::App for App {
    /// 파일을 끌어 놓는 동안 윈도가 마우스를 가져가 단추 뗌이 화면에 오지 않음 → 뗀 것으로 알려 줌
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        if let Some(pos) = self.drag_release.take() {
            raw.events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        }
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(windows)]
        {
            if crate::win::take_quit() {
                // 창이 숨어 있으면 닫기 명령이 처리되지 않을 수 있어 여기서 바로 정리하고 끝냄
                self.quit = true;
                self.eng.shutdown();
                crate::win::remove_tray();
                std::process::exit(0);
            }
            if crate::win::take_hide_req() {
                self.hide_window(ctx);
            }
            if crate::win::take_shown() {
                self.eng.set_visible(true);
                self.focus_search = true;
                self.list_focus = false;
                ctx.request_repaint();
            }
            // 깃털 탐색기에서 'PC 전체에서 찾기' → 이 검색어로
            if let Some(q) = crate::pipe::take_query() {
                self.page = Page::Search;
                self.query = q;
                self.focus_search = true;
                self.list_focus = false;
                ctx.request_repaint();
            }
        }
        let _ = ctx;
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let now_t = ctx.input(|i| i.time);
        if ctx.input(|i| i.viewport().close_requested()) && !self.quit {
            #[cfg(windows)]
            {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.hide_window(&ctx);
            }
        }
        if self.theme == Theme::System {
            let dark = crate::platform::system_dark();
            if dark != self.pal.dark && ctx.cumulative_pass_nr() % 60 == 0 {
                self.pal = theme::pal(dark);
                theme::apply(&ctx, &self.pal);
            }
        }
        self.frame_t = now_t;
        let old = self.res.clone();
        self.res = self.eng.result();
        if let Some(r) = &self.res {
            if r.seq == self.seq && r.content_done && self.done_at.0 != r.seq {
                self.done_at = (r.seq, now_t);
            }
        }
        self.apply_cloud_hide();
        self.apply_relevance();
        self.keep_selection(old);
        if self.page == Page::Search {
            self.maybe_search(now_t);
        }
        self.popup_open = egui::Popup::is_any_open(&ctx);
        self.poll_ask(&ctx);
        self.maybe_score(&ctx);
        // 찾기가 길어지면 멈춤 단추 (찾는 동안 화면을 가끔 새로 그림)
        if self.search_busy() {
            if self.busy_since.is_none() {
                self.busy_since = Some(now_t);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        } else {
            self.busy_since = None;
        }
        let p = self.pal;
        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0, p.bg);
        egui::Panel::top("title").exact_size(TITLE_H).frame(Frame::NONE.fill(p.bg)).show(ui, |ui| self.title_bar(ui));
        egui::Panel::bottom("status").exact_size(STATUS_H).frame(Frame::NONE.fill(p.bg_sub)).show(ui, |ui| self.status_bar(ui));
        match self.page {
            Page::Search => {
                egui::Panel::top("tools").exact_size(TOOLS_H).frame(Frame::NONE.fill(p.bg)).show(ui, |ui| self.tools_bar(ui));
                if self.ask_mode {
                    egui::Panel::top("ask").exact_size(ask::ASK_H).frame(Frame::NONE.fill(p.bg)).show(ui, |ui| self.ask_strip(ui));
                }
                if self.conds.active(now_secs()) {
                    egui::Panel::top("conds").exact_size(CONDS_H).frame(Frame::NONE.fill(p.bg)).show(ui, |ui| self.cond_chips(ui));
                }
                egui::CentralPanel::no_frame().show(ui, |ui| self.results(ui));
            }
            Page::Settings => {
                egui::Panel::top("settings-head").exact_size(SETTINGS_HEAD_H).frame(Frame::NONE.fill(p.bg)).show(ui, |ui| self.settings_head(ui));
                egui::CentralPanel::no_frame().show(ui, |ui| self.settings_page(ui));
            }
            Page::Welcome => {
                egui::CentralPanel::no_frame().show(ui, |ui| self.welcome(ui));
            }
        }
        self.ai_welcome_modal(&ctx);
        self.rerank_confirm_modal(&ctx);
        self.keys(&ctx);
        self.resize_edges(ui);
        // 잠깐 알림
        if let Some((msg, t0)) = self.toast.clone() {
            let t0 = if t0 == 0.0 { now_t } else { t0 };
            self.toast = Some((msg.clone(), t0));
            if now_t - t0 > 2.2 {
                self.toast = None;
            } else {
                let g = ctx.fonts_mut(|f| f.layout_no_wrap(msg, theme::body(13.5), Color32::WHITE));
                let r = Rect::from_center_size(egui::pos2(full.center().x, full.bottom() - STATUS_H - 34.0), g.size() + Vec2::new(32.0, 18.0));
                let layer = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("toast")));
                layer.rect_filled(r, 12, Color32::from_rgba_unmultiplied(25, 31, 40, 235));
                layer.galley(r.center() - g.size() / 2.0, g, Color32::WHITE);
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
        }
        // 색인을 만드는 동안 진행 표시를 위해 가끔 다시 그림
        let busy = self.eng.slots.read().iter().any(|s| matches!(s.state(), SlotState::FirstScan | SlotState::Loading | SlotState::Verifying))
            || self.eng.content_pending() > 0;
        if busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(700));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.eng.shutdown();
    }
}

// ───────────── 작은 그림 도구 ─────────────

fn short_title(s: &Slot) -> String {
    let c = s.cfg.read();
    let p = s.path.trim_end_matches(['\\', '/']);
    if !c.provider.is_empty() {
        format!("{} ({p})", c.provider)
    } else if c.kind == DriveKind::Folder {
        c.label.clone()
    } else {
        p.to_string()
    }
}

fn toggle_paint(ui: &Ui, r: Rect, on: bool, p: &Pal) {
    let t = ui.ctx().animate_bool(ui.scope_id().with(("tg", (r.min.x * 10.0) as i64, (r.min.y * 10.0) as i64)), on);
    let bg = lerp_color(p.disabled, p.accent, t);
    ui.painter().rect_filled(r, CornerRadius::same((r.height() / 2.0) as u8), bg);
    let rad = r.height() / 2.0 - 2.5;
    let x = egui::lerp(r.left() + rad + 2.5..=r.right() - rad - 2.5, t);
    ui.painter().circle_filled(egui::pos2(x, r.center().y), rad, Color32::WHITE);
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

/// 글자 + 오른쪽 스위치 한 줄 → 바뀌었으면 true
fn toggle_row(ui: &mut Ui, p: &Pal, label: &str, v: &mut bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 36.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(r, 8, p.hover);
    }
    ui.painter().text(egui::pos2(r.left() + 6.0, r.center().y), Align2::LEFT_CENTER, label, theme::body(13.5), p.text);
    let sw = Rect::from_center_size(egui::pos2(r.right() - 28.0, r.center().y), Vec2::new(40.0, 24.0));
    toggle_paint(ui, sw, *v, p);
    if resp.clicked() {
        *v = !*v;
        return true;
    }
    false
}

/// 고르기 창의 한 줄 자리 — 창 너비는 가장 긴 줄에 맞춤 (지난 화면에서 잰 값을 기억)
fn menu_row(ui: &mut Ui, need: f32, h: f32, sense: Sense) -> (Rect, egui::Response) {
    let key = ui.scope_id().with("menu-w");
    let w = ui.data_mut(|d| {
        let e = d.get_temp_mut_or(key, 0.0f32);
        if need > *e {
            *e = need;
        }
        *e
    });
    ui.allocate_exact_size(Vec2::new(w.max(170.0), h), sense)
}

fn menu_item(ui: &mut Ui, p: &Pal, label: &str, checked: bool) -> bool {
    let font = if checked { theme::bold(13.5) } else { theme::body(13.5) };
    let g = ui.painter().layout_no_wrap(label.to_string(), font, if checked { p.accent } else { p.text });
    let (r, resp) = menu_row(ui, g.size().x + 56.0, 30.0, Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(r, 6, p.hover_strong);
    }
    ui.painter().galley(egui::pos2(r.left() + 10.0, r.center().y - g.size().y / 2.0), g, p.text);
    if checked {
        let c = egui::pos2(r.right() - 14.0, r.center().y);
        ui.painter().line_segment([c + Vec2::new(-5.0, 0.0), c + Vec2::new(-1.5, 3.5)], Stroke::new(1.8, p.accent));
        ui.painter().line_segment([c + Vec2::new(-1.5, 3.5), c + Vec2::new(5.0, -4.0)], Stroke::new(1.8, p.accent));
    }
    if resp.clicked() {
        ui.close();
        return true;
    }
    false
}

/// 고르기 창 안의 작은 제목 (위에 가는 줄)
fn menu_heading(ui: &mut Ui, p: &Pal, label: &str) {
    let g = ui.painter().layout_no_wrap(label.to_string(), theme::bold(12.0), p.text3);
    let (r, _) = menu_row(ui, g.size().x + 24.0, 30.0, Sense::hover());
    ui.painter().line_segment([egui::pos2(r.left() + 6.0, r.top() + 5.0), egui::pos2(r.right() - 6.0, r.top() + 5.0)], Stroke::new(1.0, p.line));
    ui.painter().galley(egui::pos2(r.left() + 10.0, r.center().y + 4.0 - g.size().y / 2.0), g, p.text3);
}

fn chip_button(ui: &mut Ui, p: &Pal, label: &str, on: bool) -> egui::Response {
    let b = egui::Button::new(egui::RichText::new(label).font(if on { theme::bold(13.0) } else { theme::body(13.0) }).color(if on { p.accent } else { p.text2 }))
        .fill(if on { p.accent_soft } else { p.bg_bar })
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(15));
    ui.add(b)
}

/// 진행 막대 — 둥근 바탕 위에 채운 만큼
fn paint_progress(painter: &egui::Painter, r: Rect, frac: f32, fill: Color32, track: Color32) {
    let rad = (r.height() / 2.0) as u8;
    painter.rect_filled(r, rad, track);
    let f = frac.clamp(0.0, 1.0);
    if f > 0.0 {
        let w = (r.width() * f).max(r.height());
        painter.rect_filled(Rect::from_min_size(r.min, Vec2::new(w, r.height())), rad, fill);
    }
}

fn accent_button(ui: &mut Ui, p: &Pal, label: &str) -> egui::Response {
    let b = egui::Button::new(egui::RichText::new(label).font(theme::bold(13.5)).color(p.on_accent)).fill(p.accent).stroke(Stroke::NONE).corner_radius(CornerRadius::same(8));
    ui.add(b)
}

fn badge(ui: &Ui, left_center: Pos2, label: &str, bg: Color32, fg: Color32) -> f32 {
    let g = ui.painter().layout_no_wrap(label.to_string(), theme::bold(11.0), fg);
    let r = Rect::from_min_size(egui::pos2(left_center.x, left_center.y - 10.0), Vec2::new(g.size().x + 14.0, 20.0));
    ui.painter().rect_filled(r, 10, bg);
    ui.painter().galley(egui::pos2(r.left() + 7.0, r.center().y - g.size().y / 2.0), g, fg);
    r.right() + 6.0
}

/// 경로를 빵 부스러기로 (C: › Users › 문서)
fn crumb(dir: &str) -> String {
    let parts: Vec<&str> = dir.split(['\\', '/']).filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return dir.to_string();
    }
    let mut s = String::new();
    if dir.starts_with('/') {
        s.push('/');
    }
    if dir.starts_with("\\\\") {
        s.push_str("\\\\");
    }
    s.push_str(&parts.join(" › "));
    s
}

fn meta_line(r: &Row, now: u64) -> String {
    let mut v = Vec::new();
    let w = fmt::when(r.mtime, now);
    if !w.is_empty() {
        v.push(w);
    }
    if r.flags & fl::DIR == 0 {
        v.push(fmt::size(r.size));
    }
    if let Some(c) = &r.cloud {
        v.push(format!("☁ {c}"));
    }
    v.join(" · ")
}

/// 한 줄로 자름 (`left_cut` 이면 앞을 잘라 끝이 보이게)
fn single_line(text: &str, font: egui::FontId, color: Color32, max_w: f32, left_cut: bool) -> LayoutJob {
    let mut job = LayoutJob::simple_singleline(text.to_string(), font.clone(), color);
    job.wrap.max_width = max_w.max(40.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    if left_cut {
        // 길면 앞을 '…'로 줄임
        let approx = (max_w / (font.size * 0.55)) as usize;
        let n = text.chars().count();
        if n > approx && approx > 8 {
            let tail: String = text.chars().skip(n - approx + 1).collect();
            job = LayoutJob::simple_singleline(format!("…{tail}"), font, color);
            job.wrap.max_width = max_w.max(40.0);
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
        }
    }
    job
}

/// 표시할 자리(바이트 범위)를 강조한 글자 배치
#[allow(clippy::too_many_arguments)]
fn marked_job(
    text: &str,
    marks: &[(usize, usize)],
    font: egui::FontId,
    mark_font: egui::FontId,
    color: Color32,
    mark_color: Color32,
    mark_bg: Option<Color32>,
    max_w: f32,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    let mut pos = 0usize;
    let normal = TextFormat { font_id: font, color, ..Default::default() };
    let mut marked = TextFormat { font_id: mark_font, color: mark_color, ..Default::default() };
    if let Some(bg) = mark_bg {
        marked.background = bg;
    }
    let fix = |i: usize| -> usize {
        let mut i = i.min(text.len());
        while i > 0 && !text.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    for &(s, e) in marks {
        let (s, e) = (fix(s), fix(e));
        if s < pos || e <= s {
            continue;
        }
        if s > pos {
            job.append(&text[pos..s], 0.0, normal.clone());
        }
        job.append(&text[s..e], 0.0, marked.clone());
        pos = e;
    }
    if pos < text.len() {
        job.append(&text[pos..], 0.0, normal);
    }
    job.wrap.max_width = max_w.max(40.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job
}

/// 목록 칸 너비: 이름 | 위치 | 수정한 날짜 | 크기 (이름·위치가 남는 너비를 나눔)
fn list_cols(w: f32, name_frac: f32) -> [f32; 4] {
    let flex = (w - DATE_W - SIZE_W).max(260.0);
    let name = (flex * name_frac.clamp(0.2, 0.8)).max(140.0).min(flex - 80.0);
    [name, flex - name, DATE_W, SIZE_W]
}

/// 관련도 표시 글 (소수 첫째 자리)
fn rel_text(v: f32) -> String {
    format!("관련도 {v:.1}%")
}
