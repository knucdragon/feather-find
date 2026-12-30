//! 자연어 검색 화면 — 검색창 옆 '자연어 검색' 스위치, 빛나는 검색창 테두리(영남대 UI 색),
//! 질문 줄(AI가 바꾼 조건·낱말 묶음), 관련도(%), ChatGPT 로그인, 첫 안내, 설정
//!
//! 말로 쓰고 Enter → 바로 해석(날짜·종류)으로 먼저 찾고, ChatGPT 답이 오면 그 계획으로 다시 찾음.
//! 다 찾으면 위쪽 결과마다 PC 안에서 관련도(%)를 매겨 관련도 순으로 줄 세움.
//! 1단계는 ChatGPT 에 질문 글만 보냄 (문서 내용은 보내지 않음).
//! 2단계(설정에서 켤 때만)는 위쪽 후보의 이름·폴더·본문 일부를 보내 AI가 관련도를 매기고 PC 안 관련도와 섞음.

use super::{single_line, theme, toggle_row, App};
use crate::ai::{self, rerank, score, AiError, Plan, View};
use crate::engine::SearchRes;
use crate::index::now_secs;
use crate::search::{Hit, SortBy};
use egui::{Align2, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// 영남대학교 UI 전용 색 — YU Blue (PANTONE 281C)
pub const YU_BLUE: Color32 = Color32::from_rgb(21, 57, 116);
/// 영남대학교 UI 전용 색 — YU Sky Blue (PANTONE 3125C)
pub const YU_SKY: Color32 = Color32::from_rgb(0, 170, 202);
/// 켤 때 빛이 테두리를 한 바퀴 도는 시간 (초)
const GLOW_INTRO: f64 = 1.4;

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

/// 2단계 (AI가 관련도 매기기) 상태
pub enum Judge {
    /// 아직 (2단계가 꺼졌거나 관련도 계산을 기다림)
    Idle,
    /// 매길 후보가 없어 건너뜀
    Skipped,
    /// ChatGPT가 후보를 읽는 중 (후보 수)
    Reading(usize),
    /// 매김 — 한 줄 요약
    Done(String),
    Failed(AiError),
}

type JudgeRx = crossbeam_channel::Receiver<Result<rerank::Scores, AiError>>;
type ScoreRx = crossbeam_channel::Receiver<Vec<(String, f32, Option<ai::answer::Found>)>>;

pub struct AskRun {
    pub question: String,
    pub local: Plan,
    pub ai: Option<Plan>,
    pub status: AskStatus,
    rx: Option<crossbeam_channel::Receiver<Result<Plan, AiError>>>,
    /// 이 묶음만 보기 (None 이면 모두)
    pub only: Option<usize>,
    /// PC 안 관련도 — 경로 → %
    rel_local: HashMap<String, f32>,
    /// 정보 찾기 답 — 경로 → 찾은 번호·주소와 근거 글
    pub answers: HashMap<String, ai::answer::Found>,
    /// 2단계 AI가 찾은 답 — 경로 → 값
    ai_answers: HashMap<String, String>,
    /// AI 관련도 — 경로 → (%, 까닭)
    rel_ai: HashMap<String, (f32, String)>,
    /// 후보 정보 (2단계에 보낼 것)
    info: HashMap<String, rerank::Cand>,
    sc_rx: Option<ScoreRx>,
    /// 관련도 계산을 마친 결과 (주소) — 같은 결과로 다시 계산하지 않음
    scored_ptr: usize,
    pub judge: Judge,
    jg_rx: Option<JudgeRx>,
    /// 2단계에 보낸 후보 경로 (번호 = 차례)
    judge_paths: Vec<String>,
}

impl AskRun {
    /// 2단계 AI가 이 문서에서 찾은 답
    pub fn ai_answer(&self, path: &str) -> Option<String> {
        self.ai_answers.get(path).cloned()
    }

    /// PC 안 관련도를 매긴 문서인지
    pub fn scored(&self, path: &str) -> bool {
        self.rel_local.contains_key(path)
    }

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
            rel_local: HashMap::new(),
            answers: HashMap::new(),
            ai_answers: HashMap::new(),
            rel_ai: HashMap::new(),
            info: HashMap::new(),
            sc_rx: None,
            scored_ptr: 0,
            judge: Judge::Idle,
            jg_rx: None,
            judge_paths: Vec::new(),
        });
        self.rel_view = None;
        self.glow_t0 = ctx.input(|i| i.time);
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
                    Ok(Ok(mut plan)) => {
                        // ChatGPT가 '찾는 정보'를 빠뜨려도 질문에서 알아낸 것은 씀 (낱말 묶음에 섞인 정보 낱말은 뺌)
                        if plan.wants.is_empty() && !run.local.wants.is_empty() {
                            plan.wants = run.local.wants.clone();
                            for q in plan.queries.iter_mut() {
                                *q = q.split_whitespace().filter(|w| ai::answer::intent_of(w).is_none()).collect::<Vec<_>>().join(" ");
                            }
                            plan.queries.retain(|q| !q.is_empty());
                            plan.queries.dedup();
                            plan.concepts.retain(|c| !c.words.iter().all(|w| ai::answer::intent_of(w).is_some_and(|x| x.1 == ai::answer::Role::Drop)));
                            if plan.queries.is_empty() {
                                plan.queries = run.local.queries.clone();
                            }
                        }
                        run.ai = Some(plan);
                        run.only = None;
                        run.status = AskStatus::Done;
                        run.rx = None;
                        // 새 계획(개념)으로 관련도를 다시
                        run.rel_local.clear();
                        run.answers.clear();
                        run.rel_ai.clear();
                        run.ai_answers.clear();
                        run.info.clear();
                        run.sc_rx = None;
                        run.scored_ptr = 0;
                        run.judge = Judge::Idle;
                        run.jg_rx = None;
                        self.rel_view = None;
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
        // 관련도 (PC 안)
        if let Some(run) = self.ask.as_mut() {
            if let Some(rx) = &run.sc_rx {
                match rx.try_recv() {
                    Ok(v) => {
                        let first = run.rel_local.is_empty();
                        for (path, sc, found) in v {
                            run.rel_local.insert(path.clone(), sc);
                            if let Some(f) = found {
                                run.answers.insert(path, f);
                            }
                        }
                        run.sc_rx = None;
                        run.scored_ptr = 0;
                        self.rel_view = None;
                        if first && !self.list_focus {
                            self.sel = 0;
                            self.want_scroll = Some(0.0);
                        }
                        ctx.request_repaint();
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
                    Err(_) => run.sc_rx = None,
                }
            }
        }
        // 2단계 답 (AI 관련도)
        if let Some(run) = self.ask.as_mut() {
            if let Some(rx) = &run.jg_rx {
                match rx.try_recv() {
                    Ok(Ok(sc)) => {
                        for (k, v, why) in sc.scores {
                            if let Some(path) = run.judge_paths.get(k) {
                                run.rel_ai.insert(path.clone(), (v, why));
                            }
                        }
                        for (k, a) in sc.answers {
                            if let Some(path) = run.judge_paths.get(k) {
                                run.ai_answers.insert(path.clone(), a);
                            }
                        }
                        run.judge = Judge::Done(sc.note);
                        run.jg_rx = None;
                        self.rel_view = None;
                        if !self.list_focus {
                            self.sel = 0;
                            self.want_scroll = Some(0.0);
                        }
                        ctx.request_repaint();
                    }
                    Ok(Err(e)) => {
                        run.judge = Judge::Failed(e);
                        run.jg_rx = None;
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(250)),
                    Err(_) => {
                        run.judge = Judge::Failed(AiError::Unavailable);
                        run.jg_rx = None;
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

    /// 자연어 검색 — 지금 질문으로 다 찾았으면 위쪽 결과마다 관련도를 매기고, 2단계를 켰으면 AI에게도 매기게 함
    pub(super) fn maybe_score(&mut self, ctx: &egui::Context) {
        if !self.ask_mode {
            return;
        }
        let Some(res) = self.res.clone() else { return };
        let ptr = Arc::as_ptr(&res) as usize;
        let (concepts, want, wants, terms) = match self.ask.as_ref() {
            Some(run) if !matches!(run.status, AskStatus::Thinking) && run.sc_rx.is_none() && run.scored_ptr != ptr => {
                let pl = run.plan();
                (pl.concepts.clone(), run.variants(), pl.wants.clone(), pl.answer_terms())
            }
            _ => return,
        };
        // 지금 계획으로 찾은 결과가 (문서 내용까지) 다 모였을 때
        let current = res.seq == self.seq && self.sent.as_ref().is_some_and(|(k, _)| k.variants == want);
        if !current || res.recent || !res.content_done {
            return;
        }
        // 1) 관련도 (PC 안) — 아직 안 매긴 것만
        let mut rows: Vec<(String, rerank::Cand)> = Vec::new();
        if !concepts.is_empty() {
            for h in res.hits.iter().take(score::TOP_K) {
                let Some(row) = self.row(h) else { continue };
                let dir = row.flags & crate::index::fl::DIR != 0;
                rows.push((
                    row.path.clone(),
                    rerank::Cand { name: row.name.clone(), folder: rerank::short_folder(&row.dir), mtime: row.mtime, size: row.size, dir, text: String::new() },
                ));
            }
        }
        let judge_on = self.eng.settings.read().ai_rerank && self.ai.signed_in();
        let db = self.eng.dir.join("content.db");
        let Some(run) = self.ask.as_mut() else { return };
        let items: Vec<score::Item> = rows
            .iter()
            .filter(|(path, _)| !run.rel_local.contains_key(path))
            .map(|(path, c)| score::Item { path: path.clone(), name: c.name.clone(), dir: c.dir })
            .collect();
        for (path, c) in rows.iter() {
            run.info.entry(path.clone()).or_insert_with(|| c.clone());
        }
        if !items.is_empty() {
            let (tx, rx) = crossbeam_channel::bounded(1);
            let c = ctx.clone();
            std::thread::spawn(move || {
                let v = score::score_all(&db, &concepts, &wants, &terms, &items);
                let _ = tx.send(v);
                c.request_repaint();
            });
            run.sc_rx = Some(rx);
            return;
        }
        run.scored_ptr = ptr;
        // 2) AI 관련도 (2단계) — ChatGPT 계획으로 찾았을 때, 한 질문에 한 번
        if !judge_on || !matches!(run.status, AskStatus::Done) || !matches!(run.judge, Judge::Idle) || run.only.is_some() {
            return;
        }
        let mut top: Vec<(usize, &String, f32)> = rows.iter().enumerate().map(|(i, (p, _))| (i, p, run.rel_local.get(p).copied().unwrap_or(0.0))).collect();
        top.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)));
        let paths: Vec<String> = top.iter().take(rerank::MAX_CANDS).map(|(_, p, _)| (*p).clone()).collect();
        if paths.is_empty() {
            run.judge = Judge::Skipped;
            return;
        }
        let mut cands: Vec<rerank::Cand> = paths.iter().filter_map(|p| run.info.get(p).cloned()).collect();
        if cands.len() != paths.len() {
            run.judge = Judge::Skipped;
            return;
        }
        let terms: Vec<String> = run.plan().concepts.iter().flat_map(|c| c.words.clone()).collect();
        // PC 안에서 찾은 '질문에 맞는 곳'(답 근거 글)을 본문 일부 앞에 — AI가 답을 읽을 수 있게
        let passages: Vec<String> = paths.iter().map(|p| run.answers.get(p).map(|f| f.context.clone()).unwrap_or_default()).collect();
        let (tx, rx) = crossbeam_channel::bounded(1);
        let g = self.ai.clone();
        let question = run.question.clone();
        let c = ctx.clone();
        let n = cands.len();
        let send_paths = paths.clone();
        std::thread::spawn(move || {
            // 본문 일부는 색인해 둔 글에서만 (파일을 새로 열거나 내려받지 않음)
            rerank::fill_text(&db, &mut cands, &send_paths, &terms);
            for (c, ps) in cands.iter_mut().zip(&passages) {
                rerank::with_passage(c, ps);
            }
            let r = ai::ask_judge(&g, &question, &cands, now_secs());
            let _ = tx.send(r);
            c.request_repaint();
        });
        run.judge = Judge::Reading(n);
        run.jg_rx = Some(rx);
        run.judge_paths = paths;
    }

    /// 관련도 순으로 다시 줄 세움 (관련도 순 정렬일 때만 — 다른 정렬은 % 표시만)
    pub(super) fn apply_relevance(&mut self) {
        let Some(src) = self.res.clone() else { return };
        let active = self.ask_mode && self.ask.as_ref().is_some_and(|r| !r.rel_local.is_empty());
        if !active {
            self.rel_view = None;
            return;
        }
        if src.recent || src.sort != SortBy::Relevance {
            return;
        }
        let ptr = Arc::as_ptr(&src) as usize;
        if let Some((p, v)) = &self.rel_view {
            if *p == ptr || Arc::ptr_eq(v, &src) {
                self.res = Some(v.clone());
                return;
            }
        }
        let n = src.hits.len().min(score::TOP_K);
        let mut scored: Vec<(usize, f32)> = Vec::new();
        let mut rest: Vec<usize> = Vec::new();
        for i in 0..n {
            let s = self.row(&src.hits[i]).and_then(|r| self.rel_of(&r.path)).map(|(v, _, _)| v);
            match s {
                Some(v) => scored.push((i, v)),
                None => rest.push(i),
            }
        }
        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let view = if scored.iter().enumerate().all(|(k, (i, _))| k == *i) {
            src.clone()
        } else {
            let mut hits: Vec<Hit> = Vec::with_capacity(src.hits.len());
            hits.extend(scored.iter().map(|(i, _)| src.hits[*i]));
            hits.extend(rest.iter().map(|i| src.hits[*i]));
            hits.extend(src.hits[n..].iter().copied());
            Arc::new(SearchRes { hits, ..(*src).clone() })
        };
        self.view_idx = None;
        self.rel_view = Some((ptr, view.clone()));
        self.res = Some(view);
    }

    /// 이 파일의 관련도 — (%, AI가 매겼는지, AI가 말한 까닭)
    pub(super) fn rel_of(&self, path: &str) -> Option<(f32, bool, String)> {
        if !self.ask_mode {
            return None;
        }
        let run = self.ask.as_ref()?;
        let local = *run.rel_local.get(path)?;
        let ai = run.rel_ai.get(path);
        Some((score::blend(local, ai.map(|a| a.0)), ai.is_some(), ai.map(|a| a.1.clone()).unwrap_or_default()))
    }

    /// 관련도 표시 색 (바탕, 글자) — 높을수록 영남대 색이 짙게
    pub(super) fn rel_colors(&self, v: f32) -> (Color32, Color32) {
        let p = self.pal;
        if v >= 70.0 {
            let fg = if p.dark { Color32::from_rgb(110, 205, 230) } else { YU_BLUE };
            (Color32::from_rgba_unmultiplied(YU_SKY.r(), YU_SKY.g(), YU_SKY.b(), if p.dark { 50 } else { 34 }), fg)
        } else if v >= 40.0 {
            (p.bg_bar, p.text2)
        } else {
            (p.bg_bar, p.text3)
        }
    }

    /// 질문 줄에 보일 바로 답 — "이창용 휴대폰 번호 010-… · 비상연락망.xlsx" (위쪽 30개 안)
    fn top_answer(&mut self) -> Option<String> {
        let run = self.ask.as_ref().filter(|_| self.ask_mode)?;
        if run.plan().wants.is_empty() || run.answers.is_empty() || run.sc_rx.is_some() {
            return None;
        }
        let who = run.plan().subjects().into_iter().next().unwrap_or_default();
        let n = self.view_len().min(30);
        for i in 0..n {
            let Some(h) = self.hit_at(i) else { break };
            let Some(row) = self.row(&h) else { continue };
            let Some(f) = self.ask.as_ref().and_then(|r| r.answers.get(&row.path)) else { continue };
            if !f.near {
                continue;
            }
            let vals = f.items.iter().map(|(w, v)| format!("{} {v}", w.label())).collect::<Vec<_>>().join(" · ");
            return Some(format!("{who} {vals} — {}", row.name));
        }
        None
    }

    /// ChatGPT가 질문·후보를 읽는 중인지 (멈춤 단추를 띄움)
    pub(super) fn ai_busy(&self) -> bool {
        self.ask_mode && self.ask.as_ref().is_some_and(|r| matches!(r.status, AskStatus::Thinking) || matches!(r.judge, Judge::Reading(_)))
    }

    /// 멈춤 — ChatGPT 질문 읽기·2단계를 그만둠 (질문은 바로 해석한 낱말로 계속 보임). 2단계는 '다시 매기기'로 이어서
    pub(super) fn stop_ai(&mut self) {
        let judge_on = self.eng.settings.read().ai_rerank && self.ai.signed_in();
        let Some(run) = self.ask.as_mut() else { return };
        if matches!(run.status, AskStatus::Thinking) {
            run.rx = None;
            run.status = AskStatus::Failed(AiError::Stopped);
        }
        match run.judge {
            Judge::Reading(_) => {
                run.jg_rx = None;
                run.judge = Judge::Failed(AiError::Stopped);
            }
            // 문서 내용을 다 찾으면 2단계가 저절로 시작되지 않게
            Judge::Idle if judge_on && matches!(run.status, AskStatus::Done) => run.judge = Judge::Failed(AiError::Stopped),
            _ => {}
        }
    }

    /// AI·관련도 계산이 돌고 있는지 (검색창 빛이 숨 쉬듯)
    fn nl_busy(&self) -> bool {
        self.ask.as_ref().is_some_and(|r| matches!(r.status, AskStatus::Thinking) || r.sc_rx.is_some() || matches!(r.judge, Judge::Reading(_)))
    }

    /// 자연어 검색 중 검색창 바깥 빛 (상자를 칠하기 전에)
    pub(super) fn paint_glow_under(&self, ui: &Ui, r: Rect, radius: f32) {
        let p = self.pal;
        let k = self.glow_level(ui);
        let sky = YU_SKY;
        let blue = if p.dark { Color32::from_rgb(70, 120, 210) } else { YU_BLUE };
        let a = |c: Color32, v: f32| Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (v * k).round().clamp(0.0, 255.0) as u8);
        let outer = egui::epaint::Shadow { offset: [0, 0], blur: 26, spread: 2, color: a(sky, if p.dark { 110.0 } else { 115.0 }) };
        ui.painter().add(outer.as_shape(r, radius));
        let inner = egui::epaint::Shadow { offset: [0, 0], blur: 10, spread: 0, color: a(blue, if p.dark { 90.0 } else { 70.0 }) };
        ui.painter().add(inner.as_shape(r, radius));
    }

    /// 자연어 검색 중 검색창 테두리 — 왼쪽 YU Blue → 오른쪽 YU Sky Blue, 켤 때·물을 때 빛이 한 바퀴
    pub(super) fn paint_glow_border(&self, ui: &Ui, r: Rect, radius: f32) {
        let p = self.pal;
        let now = ui.input(|i| i.time);
        let k = self.glow_level(ui);
        let blue = if p.dark { Color32::from_rgb(70, 120, 210) } else { YU_BLUE };
        let bg = p.bg;
        // 바탕과 섞어 세기를 조절 (반투명 선을 겹쳐 그리면 이음매가 점처럼 보임)
        let strength = 0.55 + 0.45 * k;
        let (l, w) = (r.left(), r.width().max(1.0));
        let edge = move |x: f32| mix(bg, mix(blue, YU_SKY, ((x - l) / w).clamp(0.0, 1.0)), strength);
        let pts = pill_points(r, radius);
        ui.painter().add(egui::Shape::closed_line(pts.clone(), egui::epaint::PathStroke::new_uv(1.8, move |_, pos| edge(pos.x))));
        // 빛이 한 바퀴 (켤 때·물을 때)
        let since = now - self.glow_t0;
        if (0.0..GLOW_INTRO).contains(&since) {
            let n = pts.len();
            let lens: Vec<f32> = (0..n).map(|i| pts[i].distance(pts[(i + 1) % n])).collect();
            let total: f32 = lens.iter().sum();
            let e = ease((since / GLOW_INTRO) as f32);
            let head = e * total;
            let tail = total * 0.22;
            let light = if p.dark { Color32::WHITE } else { Color32::from_rgb(150, 232, 246) };
            let fade = 1.0 - e * 0.5;
            let mut acc = 0.0f32;
            for i in 0..n {
                let mid = acc + lens[i] / 2.0;
                acc += lens[i];
                let d = head - mid;
                if d < 0.0 || d > tail {
                    continue;
                }
                let f = (1.0 - d / tail) * fade;
                let a = pts[i];
                let b = pts[(i + 1) % n];
                let c = mix(edge((a.x + b.x) / 2.0), light, f);
                ui.painter().line_segment([a, b], Stroke::new(1.8 + 1.8 * f, c));
            }
            if let Some(hp) = point_at(&pts, &lens, head) {
                ui.painter().circle_filled(hp, 6.5, Color32::from_rgba_unmultiplied(light.r(), light.g(), light.b(), (80.0 * fade) as u8));
                ui.painter().circle_filled(hp, 2.8, mix(light, Color32::WHITE, 0.6));
            }
            ui.ctx().request_repaint();
        } else if self.nl_busy() {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }
    }

    /// 빛 세기 0~1 — 켤 때 차오르고, AI가 일하는 동안 숨 쉬듯
    fn glow_level(&self, ui: &Ui) -> f32 {
        let now = ui.input(|i| i.time);
        let intro = (((now - self.glow_t0) / GLOW_INTRO).clamp(0.0, 1.0)) as f32;
        let mut k = 0.3 + 0.7 * ease(intro);
        if self.nl_busy() {
            k *= 0.7 + 0.3 * (0.5 + 0.5 * (now * std::f64::consts::TAU / 1.6).sin() as f32);
        }
        k
    }

    pub(super) fn toggle_ask(&mut self, now: f64) {
        self.ask_mode = !self.ask_mode;
        if !self.ask_mode && self.ask.take().is_some() {
            // 질문 글을 파일 이름으로 찾지 않게
            self.query.clear();
        }
        self.rel_view = None;
        if self.ask_mode {
            self.glow_t0 = now;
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

    /// 제목 줄의 '자연어 검색' 스위치
    pub(super) fn ask_chip(&mut self, ui: &mut Ui, chip: Rect) {
        let p = self.pal;
        let cy = chip.center().y;
        let resp = ui.interact(chip, ui.scope_id().with("ask-chip"), Sense::click());
        let on = self.ask_mode;
        let tint = if p.dark { YU_SKY } else { YU_BLUE };
        let fill = if on {
            Color32::from_rgba_unmultiplied(YU_SKY.r(), YU_SKY.g(), YU_SKY.b(), if p.dark { 48 } else { 30 })
        } else if resp.hovered() {
            p.hover_strong
        } else {
            p.bg_bar
        };
        ui.painter().rect_filled(chip, 17, fill);
        self.icons.paint(ui, "2728", Rect::from_center_size(egui::pos2(chip.left() + 19.0, cy), Vec2::splat(17.0)));
        ui.painter().text(egui::pos2(chip.left() + 32.0, cy), Align2::LEFT_CENTER, "자연어 검색", theme::bold(13.0), if on { tint } else { p.text2 });
        // 영남대 색 스위치
        let sw = Rect::from_center_size(egui::pos2(chip.right() - 22.0, cy), Vec2::new(26.0, 16.0));
        let t = ui.ctx().animate_bool(ui.scope_id().with("ask-sw"), on);
        ui.painter().rect_filled(sw, 8, mix(p.disabled, tint, t));
        let rad = sw.height() / 2.0 - 2.5;
        let kx = egui::lerp(sw.left() + rad + 2.5..=sw.right() - rad - 2.5, t);
        ui.painter().circle_filled(egui::pos2(kx, cy), rad, Color32::WHITE);
        if resp.clicked() {
            let now = ui.input(|i| i.time);
            self.toggle_ask(now);
        }
        resp.on_hover_text(if on {
            "자연어 검색 끄기 (Alt+A) — 보통 검색으로"
        } else {
            "자연어 검색 (Alt+A) — 말로 쓰면 관련된 문서를 관련도 순으로 찾음"
        });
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
                        .on_hover_text("2단계 켬 — 다 찾은 뒤 위쪽 후보 20개의 이름·폴더·본문 일부도 ChatGPT에 보내 관련도를 매겨요 (설정 › 자연어 검색에서 끔)");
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
        // 정보 찾기: 관련도 순 위쪽에서 이름 곁에 답이 있는 첫 문서 → 질문 줄에 바로 답
        let top_answer = self.top_answer();
        let (head, head_col, plan): (String, Color32, Option<Plan>) = match self.ask.as_ref() {
            None => {
                let hint = match (&view, &self.ai_note) {
                    (_, Some(e)) => (e.message(), p.danger),
                    (View::SignedOut, _) => ("말로 쓰고 Enter — 날짜·종류는 바로 알아듣고, ChatGPT로 로그인하면 비슷한 말까지 찾아요".to_string(), p.text2),
                    (View::NeedsReauth { .. }, _) => (AiError::NeedsReauth.message(), p.danger),
                    _ => ("말로 쓰고 Enter — 관련된 문서를 관련도 순으로 찾아요".to_string(), p.text2),
                };
                (hint.0, hint.1, None)
            }
            Some(run) => {
                let plan = run.plan().clone();
                let dots = ".".repeat(1 + (ctx.input(|i| i.time) * 3.0) as usize % 3);
                let scoring = run.sc_rx.is_some();
                let rated = !run.rel_local.is_empty();
                // 지금 질문으로 문서 내용을 찾는 중 (묶음 진행)
                let finding = self.res.as_ref().filter(|r| r.seq == self.seq && self.seq != self.live_seq && !r.content_done).map(|r| r.prog);
                match &run.status {
                    AskStatus::Thinking => (format!("ChatGPT가 질문을 읽는 중{dots}"), p.text2, Some(plan)),
                    _ if finding.is_some() => {
                        let (k, n) = finding.unwrap_or_default();
                        let s = if n > 1 { format!("문서 내용 찾는 중 {k}/{n}{dots}") } else { format!("문서 내용 찾는 중{dots}") };
                        (s, p.text2, Some(plan))
                    }
                    _ if scoring => (format!("관련도 매기는 중{dots}"), p.text2, Some(plan)),
                    AskStatus::Failed(AiError::Stopped) => ("ChatGPT 질문 읽기를 멈춤 — 바로 해석한 낱말로 찾음".to_string(), p.text2, Some(plan)),
                    AskStatus::Failed(e) => (e.message(), p.danger, Some(plan)),
                    _ if top_answer.is_some() => (top_answer.clone().unwrap_or_default(), p.text, Some(plan)),
                    AskStatus::Local => (if rated { "바로 해석해 관련도 순으로" } else { "바로 해석해 찾음" }.to_string(), p.text2, Some(plan)),
                    AskStatus::Done => {
                        let note = if plan.note.is_empty() { "AI가 바꾼 조건으로 찾음".to_string() } else { plan.note.clone() };
                        match &run.judge {
                            Judge::Reading(n) => (format!("ChatGPT가 위쪽 {n}개를 읽고 관련도를 매기는 중{dots}"), p.text2, Some(plan)),
                            Judge::Done(jn) => {
                                let jn = if jn.is_empty() { &note } else { jn };
                                (format!("AI가 관련도를 매겼어요 · {jn}"), p.text, Some(plan))
                            }
                            Judge::Failed(AiError::Stopped) => ("2단계 멈춤 — '다시 매기기'로 이어서 할 수 있어요".to_string(), p.text2, Some(plan)),
                            Judge::Failed(e) => (format!("2단계 못 함 — {}", e.message()), p.danger, Some(plan)),
                            Judge::Idle | Judge::Skipped => (note, p.text, Some(plan)),
                        }
                    }
                }
            }
        };
        // 멈춘 검색이면 찾은 데까지라는 것을 덧붙임
        let stopped = self.ask.is_some() && self.res.as_ref().is_some_and(|r| r.seq == self.seq && r.stopped);
        let head = if stopped && head_col != p.danger && !head.contains("멈춤") { format!("{head} · 문서 내용은 멈춘 데까지") } else { head };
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
            if let (AskStatus::Done, Judge::Failed(e)) = (&run.status, &run.judge) {
                let usage = *e == AiError::UsageLimit;
                let label = if usage { "사용량 관리" } else { "다시 매기기" };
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
        // 다른 표기·비슷한 글자로도 찾는다는 표시 (마우스를 올리면 목록)
        if let Some(plan) = &plan {
            let extra = plan.spell_extra();
            let fz = plan.fuzzy_words();
            if (!extra.is_empty() || !fz.is_empty()) && x < room - 60.0 {
                let label = if extra.is_empty() { "비슷한 글자도".to_string() } else { format!("다른 표기 +{}", extra.len()) };
                let lg = ui.painter().layout_no_wrap(label, theme::body(12.5), p.text2);
                let br = Rect::from_min_size(egui::pos2(x, cy - 13.0), Vec2::new(lg.size().x + 20.0, 26.0));
                ui.painter().rect_filled(br, 13, p.bg);
                ui.painter().rect_stroke(br, 13, Stroke::new(1.0, p.line), StrokeKind::Inside);
                ui.painter().galley(egui::pos2(br.left() + 10.0, cy - lg.size().y / 2.0), lg, p.text2);
                let mut tip = String::new();
                if !extra.is_empty() {
                    tip.push_str(&format!("이 표기로도 함께 찾음: {}", extra.join(", ")));
                }
                if !fz.is_empty() {
                    if !tip.is_empty() {
                        tip.push('\n');
                    }
                    tip.push_str(&format!("파일 이름이 조금 달라도(오타·받침·외래어 표기) 비슷한 글자로 찾음: {}", fz.join(", ")));
                }
                ui.interact(br, ui.scope_id().with("ask-spell"), Sense::hover()).on_hover_text(tip);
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
                run.judge = Judge::Idle;
                run.scored_ptr = 0;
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
                "깃털파인더의 자연어 검색은 ChatGPT 플랜 사용량에서 빠져요 (API 키·추가 요금 없음).",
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
                "다 찾은 뒤 관련도 위쪽 후보 최대 20개의 파일 이름·폴더 끝 두 단계·고친 날·크기와 본문 일부(파일마다 400자 안팎)를 ChatGPT(OpenAI 서버)로 보내요.",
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

    /// 설정 — 자연어 검색 (ChatGPT)
    pub(super) fn section_ai(&mut self, ui: &mut Ui) {
        let p = self.pal;
        let ctx = ui.ctx().clone();
        let mut icons = std::mem::replace(&mut self.icons, super::Icons::new());
        self.card_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.section_title(
                ui,
                "2728",
                "자연어 검색 (ChatGPT)",
                "말로 쓰면 관련된 문서를 찾아 관련도(%) 순으로 보임 · 1단계는 질문 글만 ChatGPT에 보내 검색 조건으로 바꾸고, 찾기와 관련도 계산은 PC 안에서 · API 키 없이 ChatGPT 플랜 사용량에서 빠짐",
                &mut icons,
            );
            let mut on = self.ask_mode;
            if toggle_row(ui, &p, "자연어 검색 (검색창 옆 스위치 · Alt+A)", &mut on) {
                self.toggle_ask(ctx.input(|i| i.time));
            }
            // 2단계 — 켤 때는 한 번 더 물음
            let mut rr = self.eng.settings.read().ai_rerank;
            if toggle_row(ui, &p, "2단계: 위쪽 후보를 ChatGPT가 직접 읽고 관련도 매기기", &mut rr) {
                if rr {
                    self.rr_confirm = true;
                } else {
                    self.eng.update_settings(|s| s.ai_rerank = false);
                    // AI 관련도도 거둠 (다시 켜면 그때 다시 매김)
                    if let Some(run) = self.ask.as_mut() {
                        run.jg_rx = None;
                        run.judge = Judge::Idle;
                        run.rel_ai.clear();
                        run.ai_answers.clear();
                        run.scored_ptr = 0;
                    }
                    self.rel_view = None;
                }
            }
            ui.label(
                egui::RichText::new(
                    "켜면 다 찾은 뒤 관련도 위쪽 후보 최대 20개의 이름·폴더 끝 두 단계·고친 날·본문 일부를 ChatGPT에 보내, AI가 매긴 관련도(65%)와 PC 안 관련도(35%)를 섞어 줄 세움 · 정확도는 오르지만 문서 일부가 OpenAI 서버로 나가고 질문마다 사용량이 한 번 더 빠짐",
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
                                run.rel_ai.clear();
                                run.ai_answers.clear();
                                run.judge = Judge::Idle;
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
                        egui::RichText::new("브라우저에서 ChatGPT에 로그인하고 'ChatGPT 플랜 사용'을 허용하면 됨 · 팀원은 각자 자기 계정으로 로그인 · 로그인하지 않아도 날짜·종류는 바로 알아듣고 관련도도 매김")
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

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// 둥근 상자 테두리를 따라 도는 점들 — 왼쪽 가운데에서 시작해 시계 방향
fn pill_points(r: Rect, radius: f32) -> Vec<Pos2> {
    let rad = radius.min(r.height() / 2.0).min(r.width() / 2.0).max(1.0);
    let (l, t, rt, b) = (r.left() + rad, r.top() + rad, r.right() - rad, r.bottom() - rad);
    let arc = |c: Pos2, a0: f32, a1: f32, out: &mut Vec<Pos2>| {
        let steps = 14;
        for k in 0..steps {
            let a = a0 + (a1 - a0) * k as f32 / steps as f32;
            out.push(egui::pos2(c.x + rad * a.cos(), c.y + rad * a.sin()));
        }
    };
    use std::f32::consts::PI;
    let mut v = Vec::with_capacity(96);
    // 왼쪽 위 모서리 (왼쪽 가운데부터)
    v.push(egui::pos2(r.left(), (t + b) / 2.0));
    v.push(egui::pos2(r.left(), t));
    arc(egui::pos2(l, t), PI, 1.5 * PI, &mut v);
    // 윗변을 잘게 (빛이 고르게 지나가게)
    let seg = 24;
    for k in 0..seg {
        v.push(egui::pos2(l + (rt - l) * k as f32 / seg as f32, r.top()));
    }
    arc(egui::pos2(rt, t), 1.5 * PI, 2.0 * PI, &mut v);
    v.push(egui::pos2(r.right(), b));
    arc(egui::pos2(rt, b), 0.0, 0.5 * PI, &mut v);
    for k in 0..seg {
        v.push(egui::pos2(rt - (rt - l) * k as f32 / seg as f32, r.bottom()));
    }
    arc(egui::pos2(l, b), 0.5 * PI, PI, &mut v);
    v.dedup_by(|a, b| a.distance(*b) < 0.01);
    v
}

/// 테두리 위 거리 d 의 자리
fn point_at(pts: &[Pos2], lens: &[f32], d: f32) -> Option<Pos2> {
    let mut acc = 0.0;
    for i in 0..pts.len() {
        if acc + lens[i] >= d {
            let t = if lens[i] > 0.0 { (d - acc) / lens[i] } else { 0.0 };
            return Some(pts[i] + (pts[(i + 1) % pts.len()] - pts[i]) * t);
        }
        acc += lens[i];
    }
    pts.first().copied()
}
