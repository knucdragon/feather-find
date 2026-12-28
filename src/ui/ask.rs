//! AI로 찾기 화면 — AI 질문 단추, 질문 줄(AI가 바꾼 조건·낱말 묶음), ChatGPT 로그인, 첫 안내, 설정
//!
//! 질문을 쓰고 Enter → 바로 해석(날짜·종류)으로 먼저 찾고, ChatGPT 답이 오면 그 계획으로 다시 찾음.
//! 1단계는 ChatGPT 에 질문 글만 보냄 (문서 내용은 보내지 않음).
//! 2단계(설정에서 켤 때만)는 다 찾은 뒤 위쪽 후보의 이름·폴더·본문 일부를 보내 가장 맞는 파일을 골라 맨 위로.

use super::{single_line, theme, toggle_row, App};
use crate::ai::{self, rerank, AiError, Plan, View};
use crate::engine::SearchRes;
use crate::index::now_secs;
use crate::search::{Hit, SortBy};
use egui::{Align2, Color32, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use std::sync::Arc;
use std::time::Duration;

/// 질문 줄 높이
pub const ASK_H: f32 = 44.0;

pub enum AskStatus {
    /// ChatGPT 없이 바로 해석만 (로그인 안 됨)
    Local,
    /// ChatGPT 가 질문을 읽는 중
    Thinking,
    /// ChatGPT 계획으로 찾는 중
    Done,
    Failed(AiError),
}

/// AI가 고른 파일을 결과에서 다시 찾는 열쇠
#[derive(Clone, Debug)]
pub struct PickKey {
    pub slot: u16,
    pub idx: u32,
    /// 그때 색인 세대 (바뀌었으면 경로로 찾음)
    pub gen: u32,
    pub path: String,
}

/// 2단계 (후보 고르기) 상태
pub enum Rerank {
    /// 아직 (2단계가 꺼졌거나 찾기가 끝나길 기다림)
    Idle,
    /// 찾은 파일이 없어 건너뜀
    Skipped,
    /// ChatGPT가 후보를 읽는 중 (후보 수)
    Reading(usize),
    /// 고름 — (열쇠, 고른 까닭) 맞는 차례대로, 한 줄 요약
    Done(Vec<(PickKey, String)>, String),
    Failed(AiError),
}

type RerankRx = crossbeam_channel::Receiver<Result<rerank::Picks, AiError>>;

pub struct AskRun {
    pub question: String,
    pub local: Plan,
    pub ai: Option<Plan>,
    pub status: AskStatus,
    rx: Option<crossbeam_channel::Receiver<Result<Plan, AiError>>>,
    /// 이 묶음만 보기 (None 이면 모두)
    pub only: Option<usize>,
    pub rerank: Rerank,
    rr_rx: Option<RerankRx>,
    /// 보낸 후보 (번호 = 차례)
    cand_keys: Vec<PickKey>,
}

impl AskRun {
    pub fn plan(&self) -> &Plan {
        self.ai.as_ref().unwrap_or(&self.local)
    }

    pub fn variants(&self) -> Vec<String> {
        let v = self.plan().variants();
        match self.only {
            Some(i) if i < v.len() => vec![v[i].clone()],
            _ => v,
        }
    }
}

impl App {
    /// AI로 찾기 중이면 엔진에 보낼 검색어들
    pub(super) fn ask_variants(&self) -> Vec<String> {
        if !self.ask_mode {
            return Vec::new();
        }
        self.ask.as_ref().map(|r| r.variants()).unwrap_or_default()
    }

    /// 질문을 보냄 (Enter)
    pub(super) fn start_ask(&mut self, ctx: &egui::Context) {
        let q = self.query.trim().to_string();
        if q.is_empty() {
            return;
        }
        let local = ai::plan::local(&q, now_secs());
        self.ask = Some(AskRun {
            question: q,
            local,
            ai: None,
            status: AskStatus::Local,
            rx: None,
            only: None,
            rerank: Rerank::Idle,
            rr_rx: None,
            cand_keys: Vec::new(),
        });
        self.picks_view = None;
        if self.ai.signed_in() {
            self.spawn_ai(ctx);
        }
        self.sel = 0;
        self.want_scroll = Some(0.0);
    }

    /// 지금 질문을 ChatGPT 에 보냄 (뒤 스레드)
    fn spawn_ai(&mut self, ctx: &egui::Context) {
        let Some(run) = self.ask.as_mut() else { return };
        let (tx, rx) = crossbeam_channel::bounded(1);
        let g = self.ai.clone();
        let q = run.question.clone();
        let c = ctx.clone();
        std::thread::spawn(move || {
            let r = ai::ask_plan(&g, &q, now_secs());
            let _ = tx.send(r);
            c.request_repaint();
        });
        run.rx = Some(rx);
        run.status = AskStatus::Thinking;
    }

    /// 화면마다: ChatGPT 답·로그인 결과를 받아 둠
    pub(super) fn poll_ask(&mut self, ctx: &egui::Context) {
        if let Some(run) = self.ask.as_mut() {
            if let Some(rx) = &run.rx {
                match rx.try_recv() {
                    Ok(Ok(plan)) => {
                        run.ai = Some(plan);
                        run.only = None;
                        run.status = AskStatus::Done;
                        run.rx = None;
                        // 새 계획으로 다시 찾은 뒤 2단계를 다시
                        run.rerank = Rerank::Idle;
                        run.rr_rx = None;
                        self.picks_view = None;
                        self.sel = 0;
                        self.want_scroll = Some(0.0);
                    }
                    Ok(Err(e)) => {
                        run.status = AskStatus::Failed(e);
                        run.rx = None;
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(250)),
                    Err(_) => {
                        run.status = AskStatus::Failed(AiError::Unavailable);
                        run.rx = None;
                    }
                }
            }
        }
        // 2단계 답
        if let Some(run) = self.ask.as_mut() {
            if let Some(rx) = &run.rr_rx {
                match rx.try_recv() {
                    Ok(Ok(p)) => {
                        let picks: Vec<(PickKey, String)> =
                            p.picks.into_iter().filter_map(|(k, why)| run.cand_keys.get(k).cloned().map(|key| (key, why))).collect();
                        let got = !picks.is_empty();
                        run.rerank = Rerank::Done(picks, p.note);
                        run.rr_rx = None;
                        self.picks_view = None;
                        if got {
                            self.sel = 0;
                            self.list_focus = false;
                            self.want_scroll = Some(0.0);
                        }
                        ctx.request_repaint();
                    }
                    Ok(Err(e)) => {
                        run.rerank = Rerank::Failed(e);
                        run.rr_rx = None;
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(250)),
                    Err(_) => {
                        run.rerank = Rerank::Failed(AiError::Unavailable);
                        run.rr_rx = None;
                    }
                }
            }
        }
        if let Some(e) = self.ai.take_error() {
            self.ai_note = Some(e);
        }
        if self.ai.take_just_signed_in() {
            self.ai_note = None;
            if !self.eng.settings.read().ai_welcomed {
                self.ai_welcome = true;
            }
            // 기다리던 질문이 있으면 바로 ChatGPT 로
            let pending = matches!(self.ask.as_ref().map(|r| &r.status), Some(AskStatus::Local | AskStatus::Failed(_)));
            if self.ask_mode && pending {
                self.spawn_ai(ctx);
            }
        }
        if matches!(self.ai.view(), View::Waiting) {
            ctx.request_repaint_after(Duration::from_millis(400));
        }
    }

    /// 2단계 — 지금 질문으로 다 찾았으면 위쪽 후보를 ChatGPT에 보내 고르게 함 (설정에서 켰을 때만)
    pub(super) fn maybe_rerank(&mut self, ctx: &egui::Context) {
        if !self.ask_mode || !self.eng.settings.read().ai_rerank || !self.ai.signed_in() {
            return;
        }
        let (question, want, terms) = match self.ask.as_ref() {
            Some(run) if matches!(run.status, AskStatus::Done) && matches!(run.rerank, Rerank::Idle) && run.only.is_none() => {
                let mut terms: Vec<String> = Vec::new();
                for q in &run.plan().queries {
                    for w in q.split_whitespace() {
                        if !terms.iter().any(|t| t == w) {
                            terms.push(w.to_string());
                        }
                    }
                }
                (run.question.clone(), run.variants(), terms)
            }
            _ => return,
        };
        let Some(res) = self.res.clone() else { return };
        // 지금 계획으로 찾은 결과가 (문서 내용까지) 다 모였을 때
        let current = res.seq == self.seq && self.sent.as_ref().is_some_and(|(k, _)| k.variants == want);
        if !current || res.recent || !res.content_done {
            return;
        }
        let mut cands: Vec<rerank::Cand> = Vec::new();
        let mut keys: Vec<PickKey> = Vec::new();
        for h in res.hits.iter().take(rerank::MAX_CANDS * 2) {
            if cands.len() >= rerank::MAX_CANDS {
                break;
            }
            let Some(row) = self.row(h) else { continue };
            let dir = row.flags & crate::index::fl::DIR != 0;
            cands.push(rerank::Cand {
                name: row.name.clone(),
                folder: rerank::short_folder(&row.dir),
                mtime: row.mtime,
                size: row.size,
                dir,
                text: String::new(),
            });
            keys.push(PickKey { slot: h.slot, idx: h.idx, gen: res.gens.get(h.slot as usize).copied().unwrap_or(0), path: row.path.clone() });
        }
        let Some(run) = self.ask.as_mut() else { return };
        if cands.is_empty() {
            run.rerank = Rerank::Skipped;
            return;
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        let g = self.ai.clone();
        let db = self.eng.dir.join("content.db");
        let paths: Vec<String> = keys.iter().map(|k| k.path.clone()).collect();
        let c = ctx.clone();
        let n = cands.len();
        std::thread::spawn(move || {
            let mut cands = cands;
            // 본문 일부는 색인해 둔 글에서만 (파일을 새로 열거나 내려받지 않음)
            rerank::fill_text(&db, &mut cands, &paths, &terms);
            let r = ai::ask_rerank(&g, &question, &cands, now_secs());
            let _ = tx.send(r);
            c.request_repaint();
        });
        run.rerank = Rerank::Reading(n);
        run.rr_rx = Some(rx);
        run.cand_keys = keys;
    }

    /// AI가 고른 파일을 결과 맨 위로 (관련도 순일 때만 — 다른 정렬은 표시만)
    pub(super) fn apply_picks(&mut self) {
        let Some(src) = self.res.clone() else { return };
        let picks: Vec<PickKey> = match self.ask.as_ref().map(|r| &r.rerank) {
            Some(Rerank::Done(p, _)) if self.ask_mode && !p.is_empty() => p.iter().map(|(k, _)| k.clone()).collect(),
            _ => {
                self.picks_view = None;
                return;
            }
        };
        if src.recent || src.sort != SortBy::Relevance {
            return;
        }
        let ptr = Arc::as_ptr(&src) as usize;
        if let Some((p, v)) = &self.picks_view {
            if *p == ptr {
                self.res = Some(v.clone());
                return;
            }
        }
        let mut pos: Vec<usize> = Vec::new();
        for k in &picks {
            let same_gen = src.gens.get(k.slot as usize) == Some(&k.gen);
            let mut found = if same_gen { src.hits.iter().position(|h| h.slot == k.slot && h.idx == k.idx) } else { None };
            if found.is_none() && !same_gen {
                // 색인이 다시 만들어졌으면 경로로 (위쪽만)
                found = (0..src.hits.len().min(500)).find(|&i| self.row(&src.hits[i]).map(|r| r.path == k.path).unwrap_or(false));
            }
            if let Some(i) = found {
                if !pos.contains(&i) {
                    pos.push(i);
                }
            }
        }
        let view = if pos.iter().enumerate().all(|(n, &i)| n == i) {
            src.clone()
        } else {
            let mut hits: Vec<Hit> = Vec::with_capacity(src.hits.len());
            hits.extend(pos.iter().map(|&i| src.hits[i]));
            hits.extend(src.hits.iter().enumerate().filter(|(i, _)| !pos.contains(i)).map(|(_, h)| *h));
            Arc::new(SearchRes { hits, ..(*src).clone() })
        };
        self.view_idx = None;
        self.picks_view = Some((ptr, view.clone()));
        self.res = Some(view);
    }

    /// 이 결과가 AI가 고른 것이면 (차례 1부터, 고른 까닭)
    pub(super) fn pick_of(&self, h: &Hit) -> Option<(usize, String)> {
        if !self.ask_mode {
            return None;
        }
        let Some(Rerank::Done(picks, _)) = self.ask.as_ref().map(|r| &r.rerank) else { return None };
        let gens = self.res.as_ref().map(|r| r.gens.as_slice()).unwrap_or(&[]);
        picks
            .iter()
            .position(|(k, _)| k.slot == h.slot && k.idx == h.idx && gens.get(k.slot as usize) == Some(&k.gen))
            .map(|i| (i + 1, picks[i].1.clone()))
    }

    pub(super) fn toggle_ask(&mut self) {
        self.ask_mode = !self.ask_mode;
        if !self.ask_mode && self.ask.take().is_some() {
            // 질문 글을 파일 이름으로 찾지 않게
            self.query.clear();
        }
        let on = self.ask_mode;
        self.eng.update_settings(|s| s.ai_mode = on);
        self.focus_search = true;
    }

    fn start_sign_in(&mut self, ctx: &egui::Context) {
        self.ai_note = None;
        let c = ctx.clone();
        self.ai.start_sign_in(move || c.request_repaint());
    }

    /// 제목 줄의 'AI 질문' 단추
    pub(super) fn ask_chip(&mut self, ui: &mut Ui, chip: Rect) {
        let p = self.pal;
        let cy = chip.center().y;
        let resp = ui.interact(chip, ui.scope_id().with("ask-chip"), Sense::click());
        let on = self.ask_mode;
        ui.painter().rect_filled(chip, 17, if on { p.accent_soft } else if resp.hovered() { p.hover_strong } else { p.bg_bar });
        self.icons.paint(ui, "2728", Rect::from_center_size(egui::pos2(chip.left() + 20.0, cy), Vec2::splat(17.0)));
        ui.painter().text(egui::pos2(chip.left() + 33.0, cy), Align2::LEFT_CENTER, "AI 질문", theme::bold(13.0), if on { p.accent } else { p.text2 });
        if resp.clicked() {
            self.toggle_ask();
        }
        resp.on_hover_text(if on { "AI 질문 끄기 (Alt+A) — 보통 검색으로" } else { "질문으로 찾기 (Alt+A) — 예: 지난달에 만든 투자심의 발표자료" });
    }

    /// 검색창 아래 AI 줄 — 무엇으로 찾는지, 로그인·사용량
    pub(super) fn ask_strip(&mut self, ui: &mut Ui) {
        let p = self.pal;
        let full = ui.max_rect();
        let cy = full.center().y;
        let now = now_secs();
        let ctx = ui.ctx().clone();
        ui.painter().rect_filled(full, 0, p.bg_sub);
        ui.painter().line_segment([egui::pos2(full.left(), full.bottom() - 0.5), egui::pos2(full.right(), full.bottom() - 0.5)], Stroke::new(1.0, p.line));
        let view = self.ai.view();
        // ── 오른쪽: 계정·사용량
        let mut rx = full.right() - 16.0;
        let mut want_sign_in = false;
        let mut want_cancel = false;
        let mut open_usage = false;
        match &view {
            View::SignedIn { .. } => {
                let (r, resp) = text_button(ui, rx, cy, "사용량 관리", p.accent, None, "ask-usage");
                if resp.on_hover_text("ChatGPT 설정 › 사용량 — 이 앱의 주간 한도도 여기서 정함").clicked() {
                    open_usage = true;
                }
                rx = r.left() - 4.0;
                let g = ui.painter().layout_no_wrap("ChatGPT 플랜 사용 ·".into(), theme::body(12.5), p.text3);
                rx -= g.size().x;
                ui.painter().galley(egui::pos2(rx, cy - g.size().y / 2.0), g, p.text3);
                rx -= 8.0;
                if self.eng.settings.read().ai_rerank {
                    // 2단계가 켜져 있음을 늘 보임 (문서 일부가 밖으로 나가므로)
                    let g = ui.painter().layout_no_wrap("2단계".into(), theme::bold(11.0), p.accent);
                    let br = Rect::from_min_size(egui::pos2(rx - g.size().x - 14.0, cy - 10.0), Vec2::new(g.size().x + 14.0, 20.0));
                    ui.painter().rect_filled(br, 10, p.accent_soft);
                    ui.painter().galley(egui::pos2(br.left() + 7.0, cy - g.size().y / 2.0), g, p.accent);
                    ui.interact(br, ui.scope_id().with("ask-rr-on"), Sense::hover())
                        .on_hover_text("2단계 켬 — 다 찾은 뒤 위쪽 후보의 이름·폴더·본문 일부도 ChatGPT에 보내 가장 맞는 파일을 골라요 (설정 › AI로 찾기에서 끔)");
                    rx = br.left() - 8.0;
                }
                rx -= 4.0;
            }
            View::Waiting => {
                let (r, resp) = text_button(ui, rx, cy, "취소", p.text2, None, "ask-cancel");
                if resp.clicked() {
                    want_cancel = true;
                }
                rx = r.left() - 6.0;
                let g = ui.painter().layout_no_wrap("브라우저에서 ChatGPT 로그인을 마쳐 주세요".into(), theme::body(12.5), p.text2);
                rx -= g.size().x;
                ui.painter().galley(egui::pos2(rx, cy - g.size().y / 2.0), g, p.text2);
                rx -= 12.0;
            }
            View::SignedOut | View::NeedsReauth { .. } => {
                let (r, resp) = text_button(ui, rx, cy, "ChatGPT로 계속하기", Color32::WHITE, Some(Color32::from_rgb(16, 16, 16)), "ask-signin");
                if resp.on_hover_text("ChatGPT 계정으로 로그인 — API 키 없이 ChatGPT 플랜 사용량으로 질문을 알아들음").clicked() {
                    want_sign_in = true;
                }
                rx = r.left() - 12.0;
            }
        }
        // ── 왼쪽: 상태·계획
        let mut x = full.left() + 18.0;
        self.icons.paint(ui, "2728", Rect::from_center_size(egui::pos2(x + 9.0, cy), Vec2::splat(18.0)));
        x += 26.0;
        let room = rx - 8.0;
        let mut toggle_only: Option<usize> = None;
        let mut retry = false;
        let (head, head_col, plan): (String, Color32, Option<Plan>) = match self.ask.as_ref() {
            None => {
                let hint = match (&view, &self.ai_note) {
                    (_, Some(e)) => (e.message(), p.danger),
                    (View::SignedOut, _) => ("질문을 쓰고 Enter — 날짜·종류는 바로 알아듣고, ChatGPT로 로그인하면 비슷한 말까지 찾아요".to_string(), p.text2),
                    (View::NeedsReauth { .. }, _) => (AiError::NeedsReauth.message(), p.danger),
                    _ => ("질문을 쓰고 Enter — 예: 작년 가을에 만든 투자심의 발표자료".to_string(), p.text2),
                };
                (hint.0, hint.1, None)
            }
            Some(run) => {
                let plan = run.plan().clone();
                let dots = ".".repeat(1 + (ctx.input(|i| i.time) * 3.0) as usize % 3);
                match &run.status {
                    AskStatus::Thinking => (format!("ChatGPT가 질문을 읽는 중{dots}"), p.text2, Some(plan)),
                    AskStatus::Failed(e) => (e.message(), p.danger, Some(plan)),
                    AskStatus::Local => ("바로 해석해 찾음".to_string(), p.text2, Some(plan)),
                    AskStatus::Done => {
                        let note = if plan.note.is_empty() { "AI가 바꾼 조건으로 찾음".to_string() } else { plan.note.clone() };
                        match &run.rerank {
                            Rerank::Reading(n) => (format!("ChatGPT가 후보 {n}개를 읽고 고르는 중{dots}"), p.text2, Some(plan)),
                            Rerank::Done(picks, rn) if !picks.is_empty() => {
                                let rn = if rn.is_empty() { &note } else { rn };
                                (format!("AI가 {}개를 골랐어요 · {rn}", picks.len()), p.text, Some(plan))
                            }
                            Rerank::Done(..) => ("후보 가운데 딱 맞는 파일을 고르지 못했어요 — 찾은 차례대로 보여요".to_string(), p.text2, Some(plan)),
                            Rerank::Failed(e) => (format!("2단계 고르기 못 함 — {}", e.message()), p.danger, Some(plan)),
                            Rerank::Idle | Rerank::Skipped => (note, p.text, Some(plan)),
                        }
                    }
                }
            }
        };
        let font = if head_col == p.text { theme::bold(13.0) } else { theme::body(13.0) };
        let max_head = if plan.is_some() { (room - x).min(300.0) } else { room - x };
        let job = single_line(&head, font, head_col, max_head.max(40.0), false);
        let g = ui.painter().layout_job(job);
        let hr = Rect::from_min_size(egui::pos2(x, cy - g.size().y / 2.0), g.size());
        ui.painter().galley(hr.min, g.clone(), head_col);
        // 잘린 말은 마우스를 올리면 전체
        ui.interact(hr, ui.scope_id().with("ask-head"), Sense::hover()).on_hover_text(&head);
        x += g.size().x + 12.0;
        // 실패했을 때 할 일
        let mut retry_rr = false;
        if let Some(run) = self.ask.as_ref() {
            if let (AskStatus::Done, Rerank::Failed(e)) = (&run.status, &run.rerank) {
                let usage = *e == AiError::UsageLimit;
                let label = if usage { "사용량 관리" } else { "다시 고르기" };
                let (r, resp) = text_button_at(ui, x, cy, label, p.accent, None, "ask-rr-retry");
                if resp.clicked() {
                    if usage {
                        open_usage = true;
                    } else {
                        retry_rr = true;
                    }
                }
                x = r.right() + 8.0;
            }
            if let AskStatus::Failed(e) = &run.status {
                match e {
                    AiError::UsageLimit => {
                        let (r, resp) = text_button_at(ui, x, cy, "사용량 관리", p.accent, None, "ask-fail-usage");
                        if resp.clicked() {
                            open_usage = true;
                        }
                        x = r.right() + 8.0;
                    }
                    AiError::NeedsReauth | AiError::PlanNotGranted | AiError::NotSignedIn => {}
                    _ => {
                        let (r, resp) = text_button_at(ui, x, cy, "다시 묻기", p.accent, None, "ask-retry");
                        if resp.clicked() {
                            retry = true;
                        }
                        x = r.right() + 8.0;
                    }
                }
            }
        }
        if let Some(plan) = &plan {
            // 조건 (날짜·확장자·종류·크기)
            for (name, val) in plan.cond_labels(now) {
                if x > room - 60.0 {
                    break;
                }
                let job = single_line(&format!("{name} {val}"), theme::body(12.5), p.text2, (room - x - 24.0).max(40.0), false);
                let lg = ui.painter().layout_job(job);
                let br = Rect::from_min_size(egui::pos2(x, cy - 13.0), Vec2::new(lg.size().x + 20.0, 26.0));
                ui.painter().rect_filled(br, 13, p.bg);
                ui.painter().rect_stroke(br, 13, Stroke::new(1.0, p.line), StrokeKind::Inside);
                ui.painter().galley(egui::pos2(br.left() + 10.0, cy - lg.size().y / 2.0), lg, p.text2);
                x = br.right() + 6.0;
            }
            // 낱말 묶음 — 누르면 그 묶음만, 다시 누르면 모두
            let only = self.ask.as_ref().and_then(|r| r.only);
            for (k, q) in plan.queries.iter().enumerate() {
                if x > room - 50.0 {
                    break;
                }
                let on = only == Some(k);
                let fg = if on { p.on_accent } else { p.accent };
                let job = single_line(q, if on { theme::bold(12.5) } else { theme::body(12.5) }, fg, (room - x - 24.0).max(40.0), false);
                let lg = ui.painter().layout_job(job);
                let br = Rect::from_min_size(egui::pos2(x, cy - 13.0), Vec2::new(lg.size().x + 22.0, 26.0));
                let resp = ui.interact(br, ui.scope_id().with(("ask-q", k)), Sense::click());
                ui.painter().rect_filled(br, 13, if on { p.accent } else { p.accent_soft });
                if resp.hovered() && !on {
                    ui.painter().rect_stroke(br, 13, Stroke::new(1.0, p.accent), StrokeKind::Inside);
                }
                ui.painter().galley(egui::pos2(br.left() + 11.0, cy - lg.size().y / 2.0), lg, fg);
                if resp.on_hover_text(if on { "다시 누르면 모든 묶음으로" } else { "이 낱말 묶음으로 찾은 것만 보기" }).clicked() {
                    toggle_only = Some(k);
                }
                x = br.right() + 6.0;
            }
        }
        if let Some(k) = toggle_only {
            if let Some(run) = self.ask.as_mut() {
                run.only = if run.only == Some(k) { None } else { Some(k) };
                self.sel = 0;
                self.want_scroll = Some(0.0);
            }
        }
        if retry {
            self.spawn_ai(&ctx);
        }
        if retry_rr {
            if let Some(run) = self.ask.as_mut() {
                run.rerank = Rerank::Idle;
            }
        }
        if want_sign_in {
            self.start_sign_in(&ctx);
        }
        if want_cancel {
            self.ai.cancel_sign_in();
        }
        if open_usage {
            crate::platform::open_path(ai::chatgpt::USAGE_URL);
        }
    }

    /// 처음 로그인했을 때 한 번 — 플랜 사용 안내
    pub(super) fn ai_welcome_modal(&mut self, ctx: &egui::Context) {
        if !self.ai_welcome {
            return;
        }
        let p = self.pal;
        let mut close = false;
        let mut usage = false;
        let r = egui::Modal::new(egui::Id::unique("ai-welcome")).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.add_space(4.0);
            ui.label(egui::RichText::new("ChatGPT 플랜을 쓰고 있어요").font(theme::title(18.0)).color(p.text));
            ui.add_space(8.0);
            for line in [
                "깃털파인더의 AI 질문은 ChatGPT 플랜 사용량에서 빠져요 (API 키·추가 요금 없음).",
                "ChatGPT 설정 › 사용량에서 이 앱이 쓴 양을 보고 주간 한도를 정할 수 있어요.",
                "기본으로 보내는 것은 질문 글뿐이에요 — 설정의 2단계를 켜면 위쪽 후보 문서의 이름·본문 일부도 보내요.",
            ] {
                ui.label(egui::RichText::new(line).font(theme::body(13.5)).color(p.text2));
                ui.add_space(3.0);
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(egui::RichText::new("확인").font(theme::bold(14.0)).color(p.on_accent)).fill(p.accent).min_size(Vec2::new(90.0, 34.0))).clicked() {
                    close = true;
                }
                if ui.add(egui::Button::new(egui::RichText::new("사용량 관리").font(theme::body(13.5)).color(p.accent)).frame(false)).clicked() {
                    usage = true;
                }
            });
        });
        if usage {
            crate::platform::open_path(ai::chatgpt::USAGE_URL);
        }
        if close || r.should_close() {
            self.ai_welcome = false;
            self.eng.update_settings(|s| s.ai_welcomed = true);
            self.focus_search = true;
        }
    }

    /// 2단계를 켤 때 한 번 더 묻는 창 (문서 일부가 밖으로 나감)
    pub(super) fn rerank_confirm_modal(&mut self, ctx: &egui::Context) {
        if !self.rr_confirm {
            return;
        }
        let p = self.pal;
        let mut answer: Option<bool> = None;
        let r = egui::Modal::new(egui::Id::unique("ai-rerank-confirm")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.add_space(4.0);
            ui.label(egui::RichText::new("2단계를 켤까요?").font(theme::title(18.0)).color(p.text));
            ui.add_space(8.0);
            for line in [
                "다 찾은 뒤 위쪽 후보 최대 15개의 파일 이름·폴더 끝 두 단계·고친 날·크기와 본문 일부(파일마다 400자 안팎)를 ChatGPT(OpenAI 서버)로 보내요.",
                "회사 기밀이나 개인정보가 든 문서가 후보에 들면 그 일부도 함께 나가요.",
                "질문 하나에 ChatGPT를 두 번 불러 사용량이 더 빠져요.",
                "본문은 이미 색인해 둔 글에서만 꺼내요 — 파일을 새로 열거나 클라우드에서 내려받지 않아요.",
            ] {
                ui.label(egui::RichText::new(line).font(theme::body(13.5)).color(p.text2));
                ui.add_space(3.0);
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(egui::RichText::new("켜기").font(theme::bold(14.0)).color(p.on_accent)).fill(p.accent).min_size(Vec2::new(90.0, 34.0))).clicked() {
                    answer = Some(true);
                }
                if ui.add(egui::Button::new(egui::RichText::new("취소").font(theme::body(13.5)).color(p.text)).min_size(Vec2::new(80.0, 34.0))).clicked() {
                    answer = Some(false);
                }
            });
        });
        if answer.is_none() && r.should_close() {
            answer = Some(false);
        }
        if let Some(on) = answer {
            self.rr_confirm = false;
            if on {
                self.eng.update_settings(|s| s.ai_rerank = true);
            }
        }
    }

    /// 설정 — AI로 찾기 (ChatGPT)
    pub(super) fn section_ai(&mut self, ui: &mut Ui) {
        let p = self.pal;
        let ctx = ui.ctx().clone();
        let mut icons = std::mem::replace(&mut self.icons, super::Icons::new());
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.section_title(
                ui,
                "2728",
                "AI로 찾기 (ChatGPT)",
                "1단계는 질문 글만 ChatGPT에 보내 검색 조건으로 바꿈 · 찾기는 PC 안 색인으로 · API 키 없이 ChatGPT 플랜 사용량에서 빠짐",
                &mut icons,
            );
            let mut on = self.ask_mode;
            if toggle_row(ui, &p, "AI 질문으로 찾기 (검색창 옆 'AI 질문' · Alt+A)", &mut on) {
                self.toggle_ask();
            }
            // 2단계 — 켤 때는 한 번 더 물음
            let mut rr = self.eng.settings.read().ai_rerank;
            if toggle_row(ui, &p, "2단계: 후보 문서 내용까지 읽혀 가장 맞는 파일 고르기", &mut rr) {
                if rr {
                    self.rr_confirm = true;
                } else {
                    self.eng.update_settings(|s| s.ai_rerank = false);
                    // 고른 표시도 거둠 (다시 켜면 그때 다시 고름)
                    if let Some(run) = self.ask.as_mut() {
                        run.rr_rx = None;
                        run.rerank = Rerank::Idle;
                    }
                    self.picks_view = None;
                }
            }
            ui.label(
                egui::RichText::new(
                    "켜면 다 찾은 뒤 위쪽 후보 최대 15개의 이름·폴더 끝 두 단계·고친 날·본문 일부를 ChatGPT에 보내, 질문에 가장 맞는 파일을 골라 맨 위에 'AI 추천'으로 보임 · 정확도는 오르지만 문서 일부가 OpenAI 서버로 나가고 질문마다 사용량이 한 번 더 빠짐",
                )
                .font(theme::body(12.0))
                .color(p.text3),
            );
            ui.add_space(6.0);
            match self.ai.view() {
                View::SignedIn { email } => {
                    ui.label(egui::RichText::new(format!("연결된 ChatGPT 계정: {email}")).font(theme::body(13.0)).color(p.text2));
                    let models = self.ai.models();
                    let cur = self.ai.model();
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("모델").font(theme::body(13.0)).color(p.text2));
                        if models.is_empty() {
                            if ui.button("모델 목록 받기").clicked() {
                                let g = self.ai.clone();
                                let c = ctx.clone();
                                std::thread::spawn(move || {
                                    let _ = g.refresh_models();
                                    c.request_repaint();
                                });
                            }
                        } else {
                            let shown = models.iter().find(|(s, _)| *s == cur).map(|(_, n)| n.clone()).unwrap_or(cur.clone());
                            egui::ComboBox::from_id_salt("ai-model").selected_text(shown).show_ui(ui, |ui| {
                                for (slug, name) in &models {
                                    if ui.selectable_label(*slug == cur, name).clicked() {
                                        self.ai.set_model(slug);
                                    }
                                }
                            });
                            ui.label(egui::RichText::new("가벼운 모델일수록 빠르고 사용량을 덜 씀").font(theme::body(12.0)).color(p.text3));
                        }
                    });
                    ui.horizontal(|ui| {
                        if ui.button("사용량 관리").clicked() {
                            crate::platform::open_path(ai::chatgpt::USAGE_URL);
                        }
                        if ui.button("로그아웃").clicked() {
                            self.ai.sign_out();
                            if let Some(run) = self.ask.as_mut() {
                                run.status = AskStatus::Local;
                                run.ai = None;
                            }
                        }
                    });
                }
                View::Waiting => {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("브라우저에서 ChatGPT 로그인을 마쳐 주세요").font(theme::body(13.0)).color(p.text2));
                        if ui.button("취소").clicked() {
                            self.ai.cancel_sign_in();
                        }
                    });
                }
                v => {
                    if let View::NeedsReauth { email } = &v {
                        ui.label(egui::RichText::new(format!("{email} 연결이 끊겼어요 — 다시 로그인해 주세요")).font(theme::body(13.0)).color(p.danger));
                    }
                    if let Some(e) = &self.ai_note {
                        ui.label(egui::RichText::new(e.message()).font(theme::body(13.0)).color(p.danger));
                    }
                    let b = egui::Button::new(egui::RichText::new("ChatGPT로 계속하기").font(theme::bold(13.5)).color(Color32::WHITE))
                        .fill(Color32::from_rgb(16, 16, 16))
                        .min_size(Vec2::new(170.0, 34.0));
                    if ui.add(b).clicked() {
                        self.ai_note = None;
                        let c = ctx.clone();
                        self.ai.start_sign_in(move || c.request_repaint());
                    }
                    ui.label(
                        egui::RichText::new("브라우저에서 ChatGPT에 로그인하고 'ChatGPT 플랜 사용'을 허용하면 됨 · 팀원은 각자 자기 계정으로 로그인 · 로그인하지 않아도 날짜·종류는 바로 알아들음")
                            .font(theme::body(12.0))
                            .color(p.text3),
                    );
                }
            }
        });
        self.icons = icons;
    }
}

/// 오른쪽 끝을 맞춘 글 단추 → (자리, 반응)
fn text_button(ui: &mut Ui, right: f32, cy: f32, label: &str, color: Color32, fill: Option<Color32>, id: &str) -> (Rect, egui::Response) {
    let font = if fill.is_some() { theme::bold(12.5) } else { theme::body(12.5) };
    let g = ui.painter().layout_no_wrap(label.to_string(), font.clone(), color);
    let r = Rect::from_min_size(egui::pos2(right - g.size().x - 24.0, cy - 14.0), Vec2::new(g.size().x + 24.0, 28.0));
    paint_text_button(ui, r, g, color, fill, id)
}

/// 왼쪽 끝을 맞춘 글 단추
fn text_button_at(ui: &mut Ui, left: f32, cy: f32, label: &str, color: Color32, fill: Option<Color32>, id: &str) -> (Rect, egui::Response) {
    let g = ui.painter().layout_no_wrap(label.to_string(), theme::body(12.5), color);
    let r = Rect::from_min_size(egui::pos2(left, cy - 14.0), Vec2::new(g.size().x + 24.0, 28.0));
    paint_text_button(ui, r, g, color, fill, id)
}

fn paint_text_button(ui: &mut Ui, r: Rect, g: std::sync::Arc<egui::Galley>, color: Color32, fill: Option<Color32>, id: &str) -> (Rect, egui::Response) {
    let resp = ui.interact(r, ui.scope_id().with(id), Sense::click());
    match fill {
        Some(f) => {
            ui.painter().rect_filled(r, 14, if resp.hovered() { f.gamma_multiply(0.85) } else { f });
        }
        None if resp.hovered() => {
            ui.painter().rect_filled(r, 14, color.gamma_multiply(0.12));
        }
        None => {}
    }
    ui.painter().galley(egui::pos2(r.left() + 12.0, r.center().y - g.size().y / 2.0), g, color);
    (r, resp)
}
