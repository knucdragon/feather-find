//! '조건' 창 — 종류·확장자·크기·수정한 날짜를 골라 결과를 좁힘
//!
//! 고른 조건은 검색창 아래 칩 줄에 보이고, 칩을 누르면 그 조건만 풀림.
//! 직접 쓰는 칸은 검색창 조건(`size:` `date:` `ext:`)과 같은 규칙으로 읽음 (cond.rs).

use super::theme::{self, Pal};
use crate::cond::{self, GB, KB, MB};
use crate::query::Kind;
use crate::search::Filter;
use egui::{Align2, CornerRadius, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Period {
    Any,
    Today,
    Yesterday,
    Week,
    Month,
    ThisMonth,
    LastMonth,
    ThisYear,
    LastYear,
    Year,
    /// 시작일·종료일 직접
    Custom,
}

impl Period {
    const LIST: [Period; 10] = [
        Period::Any,
        Period::Today,
        Period::Yesterday,
        Period::Week,
        Period::Month,
        Period::ThisMonth,
        Period::LastMonth,
        Period::ThisYear,
        Period::LastYear,
        Period::Year,
    ];
    fn label(self) -> &'static str {
        match self {
            Period::Any => "언제든",
            Period::Today => "오늘",
            Period::Yesterday => "어제",
            Period::Week => "최근 7일",
            Period::Month => "최근 30일",
            Period::ThisMonth => "이번 달",
            Period::LastMonth => "지난달",
            Period::ThisYear => "올해",
            Period::LastYear => "작년",
            Period::Year => "최근 1년",
            Period::Custom => "직접 지정",
        }
    }
    /// 미리 정한 기간 → [시작 날, 끝 날) — 날 단위라 하루 동안 바뀌지 않음 (검색을 쓸데없이 다시 하지 않게)
    fn days(self, now: u64) -> Option<(i64, i64)> {
        let kw = match self {
            Period::Any | Period::Custom => return None,
            Period::Today => "오늘",
            Period::Yesterday => "어제",
            Period::Week => "최근7일",
            Period::Month => "최근30일",
            Period::ThisMonth => "이번달",
            Period::LastMonth => "지난달",
            Period::ThisYear => "올해",
            Period::LastYear => "작년",
            Period::Year => "최근1년",
        };
        cond::parse_day_span(kw, now)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SizePre {
    Any,
    Under1M,
    M1to10,
    M10to100,
    M100toG,
    OverG,
    /// 최소·최대 직접
    Custom,
}

impl SizePre {
    const LIST: [SizePre; 6] = [SizePre::Any, SizePre::Under1M, SizePre::M1to10, SizePre::M10to100, SizePre::M100toG, SizePre::OverG];
    fn label(self) -> &'static str {
        match self {
            SizePre::Any => "아무 크기",
            SizePre::Under1M => "1MB 미만",
            SizePre::M1to10 => "1~10MB",
            SizePre::M10to100 => "10~100MB",
            SizePre::M100toG => "100MB~1GB",
            SizePre::OverG => "1GB 이상",
            SizePre::Custom => "직접 지정",
        }
    }
    fn range(self) -> Option<(u64, u64)> {
        Some(match self {
            SizePre::Any | SizePre::Custom => return None,
            SizePre::Under1M => (0, MB - 1),
            SizePre::M1to10 => (MB, 10 * MB - 1),
            SizePre::M10to100 => (10 * MB, 100 * MB - 1),
            SizePre::M100toG => (100 * MB, GB - 1),
            SizePre::OverG => (GB, u64::MAX),
        })
    }
}

/// 자주 쓰는 확장자 (누르면 넣고 빼기)
const COMMON_EXTS: [&str; 12] = ["hwp", "hwpx", "pdf", "docx", "xlsx", "pptx", "txt", "jpg", "png", "mp4", "zip", "exe"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Which {
    Kind,
    Ext,
    Size,
    Date,
}

/// 칸 하나 읽은 결과
#[derive(Clone, Copy)]
enum Field<T> {
    Empty,
    Bad,
    Ok(T),
}

pub struct Conds {
    pub kind: Kind,
    period: Period,
    date_from: String,
    date_to: String,
    ext_text: String,
    size: SizePre,
    size_min: String,
    size_max: String,
    /// 직접 쓴 크기에 단위가 없을 때 (KB·MB·GB)
    unit: u64,
    /// 달력에 보이는 달 (년, 월) — None 이면 달력 접힘
    cal: Option<(i64, u32)>,
    /// 창 크기가 바뀜 (달력 펴고 접기) — 다음 화면에서 크기를 다시 잼
    pub resized: bool,
}

impl Default for Conds {
    fn default() -> Self {
        Conds {
            kind: Kind::All,
            period: Period::Any,
            date_from: String::new(),
            date_to: String::new(),
            ext_text: String::new(),
            size: SizePre::Any,
            size_min: String::new(),
            size_max: String::new(),
            unit: MB,
            cal: None,
            resized: false,
        }
    }
}

impl Conds {
    // ───────────── 읽기 ─────────────

    fn start_field(&self, now: u64) -> Field<(i64, i64)> {
        day_field(&self.date_from, now, None)
    }

    /// 끝 날 — 연도 없이 쓰면 (3.31) 시작일의 해
    fn end_field(&self, now: u64) -> Field<(i64, i64)> {
        let start = match self.start_field(now) {
            Field::Ok((a, _)) => Some(a),
            _ => None,
        };
        day_field(&self.date_to, now, start)
    }

    /// (이 시각부터, 이 시각 전까지) 유닉스 초 — 0이면 그쪽 끝 없음
    fn date_range(&self, now: u64) -> (u32, u32) {
        if self.period != Period::Custom {
            return self.period.days(now).map(|(a, b)| (cond::day_secs(a), cond::day_secs(b))).unwrap_or((0, 0));
        }
        let since = match self.start_field(now) {
            Field::Ok((a, _)) => cond::day_secs(a),
            _ => 0,
        };
        let until = match self.end_field(now) {
            Field::Ok((_, b)) => cond::day_secs(b),
            _ => 0,
        };
        if since > 0 && until > 0 && since >= until {
            return (0, 0);
        }
        (since, until)
    }

    fn size_field(&self, s: &str) -> Field<u64> {
        if s.trim().is_empty() {
            return Field::Empty;
        }
        match cond::parse_size(s, self.unit) {
            Some(v) => Field::Ok(v),
            None => Field::Bad,
        }
    }

    fn size_range(&self) -> Option<(u64, u64)> {
        if self.size != SizePre::Custom {
            return self.size.range();
        }
        let lo = match self.size_field(&self.size_min) {
            Field::Ok(v) => Some(v),
            _ => None,
        };
        let hi = match self.size_field(&self.size_max) {
            Field::Ok(v) => Some(v),
            _ => None,
        };
        match (lo, hi) {
            (None, None) => None,
            (Some(a), Some(b)) if a > b => None,
            (a, b) => Some((a.unwrap_or(0), b.unwrap_or(u64::MAX))),
        }
    }

    fn exts(&self) -> (Vec<String>, Vec<String>) {
        cond::parse_ext_list(&self.ext_text)
    }

    /// 고른 조건을 검색 거르기에 넣음
    pub fn apply(&self, f: &mut Filter, now: u64) {
        f.kind = self.kind;
        (f.since, f.until) = self.date_range(now);
        f.size = self.size_range();
        (f.exts, f.not_exts) = self.exts();
    }

    /// 켜진 조건 — 칩 줄에 보일 것 (무엇, 글)
    pub fn chips(&self, now: u64) -> Vec<(Which, String)> {
        let mut out = Vec::new();
        if self.kind != Kind::All {
            out.push((Which::Kind, self.kind.label().to_string()));
        }
        let (inc, exc) = self.exts();
        if !inc.is_empty() || !exc.is_empty() {
            out.push((Which::Ext, cond::ext_label(&inc, &exc)));
        }
        if let Some((lo, hi)) = self.size_range() {
            out.push((Which::Size, cond::size_label(lo, hi)));
        }
        let (s, u) = self.date_range(now);
        if s > 0 || u > 0 {
            let label = if self.period == Period::Custom { cond::date_label(s, u) } else { self.period.label().to_string() };
            out.push((Which::Date, label));
        }
        out
    }

    pub fn active(&self, now: u64) -> bool {
        !self.chips(now).is_empty()
    }

    pub fn clear(&mut self, w: Option<Which>) {
        if matches!(w, None | Some(Which::Kind)) {
            self.kind = Kind::All;
        }
        if matches!(w, None | Some(Which::Ext)) {
            self.ext_text.clear();
        }
        if matches!(w, None | Some(Which::Size)) {
            self.size = SizePre::Any;
            self.size_min.clear();
            self.size_max.clear();
        }
        if matches!(w, None | Some(Which::Date)) {
            self.period = Period::Any;
            self.date_from.clear();
            self.date_to.clear();
        }
    }

    /// 확장자 칩 누름 — 있으면 빼고 없으면 넣음 (빼기 목록에 있었으면 거기서도 뺌)
    fn toggle_ext(&mut self, e: &str) {
        let (mut inc, mut exc) = self.exts();
        if let Some(p) = inc.iter().position(|x| x == e) {
            inc.remove(p);
        } else {
            exc.retain(|x| x != e);
            inc.push(e.to_string());
        }
        let mut parts: Vec<String> = inc;
        parts.extend(exc.into_iter().map(|x| format!("-{x}")));
        self.ext_text = parts.join(", ");
    }

    // ───────────── 창 ─────────────

    pub fn panel(&mut self, ui: &mut Ui, p: &Pal, now: u64) {
        ui.set_width(600.0);
        // 창이 낮으면 안에서 굴림 (아래가 잘리지 않게)
        let max_h = (ui.ctx().content_rect().height() - 60.0).max(200.0);
        egui::ScrollArea::vertical().max_height(max_h).min_scrolled_height(max_h).auto_shrink([false, true]).show(ui, |ui| self.panel_body(ui, p, now));
    }

    fn panel_body(&mut self, ui: &mut Ui, p: &Pal, now: u64) {
        // 굴림 막대 자리를 남김
        ui.set_width(588.0);
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);
        // 종류
        row(ui, p, "종류", |ui| {
            ui.horizontal_wrapped(|ui| {
                for k in Kind::LIST {
                    if chip(ui, p, k.label(), self.kind == k).clicked() {
                        self.kind = k;
                    }
                }
            });
        });
        sep(ui, p);
        // 확장자
        row(ui, p, "확장자", |ui| {
            ui.horizontal(|ui| {
                let te = egui::TextEdit::singleline(&mut self.ext_text).hint_text("pdf, hwp, xlsx").desired_width(250.0);
                ui.add(te);
                ui.label(egui::RichText::new("앞에 - 를 붙이면 빼기 (-tmp)").font(theme::body(12.0)).color(p.text3));
            });
            let (inc, _) = self.exts();
            let mut flip: Option<&str> = None;
            ui.horizontal_wrapped(|ui| {
                for e in COMMON_EXTS {
                    let on = inc.iter().any(|x| x == e);
                    if chip(ui, p, e, on).clicked() {
                        flip = Some(e);
                    }
                }
            });
            if let Some(e) = flip {
                self.toggle_ext(e);
            }
        });
        sep(ui, p);
        // 크기
        row(ui, p, "크기", |ui| {
            ui.horizontal_wrapped(|ui| {
                for s in SizePre::LIST {
                    if chip(ui, p, s.label(), self.size == s).clicked() {
                        self.size = s;
                        self.size_min.clear();
                        self.size_max.clear();
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("직접").font(theme::body(13.0)).color(p.text2));
                let mut edited = false;
                let bad_range = matches!((self.size_field(&self.size_min), self.size_field(&self.size_max)), (Field::Ok(a), Field::Ok(b)) if a > b);
                let bad = matches!(self.size_field(&self.size_min), Field::Bad) || bad_range;
                edited |= input(ui, p, &mut self.size_min, "최소", 84.0, bad);
                ui.label(egui::RichText::new("~").font(theme::body(13.0)).color(p.text3));
                let bad = matches!(self.size_field(&self.size_max), Field::Bad) || bad_range;
                edited |= input(ui, p, &mut self.size_max, "최대", 84.0, bad);
                ui.add_space(4.0);
                for (u, l) in [(KB, "KB"), (MB, "MB"), (GB, "GB")] {
                    if chip(ui, p, l, self.unit == u).on_hover_text("단위를 안 쓰고 숫자만 쓰면 이 단위").clicked() {
                        self.unit = u;
                    }
                }
                if edited {
                    self.size = if self.size_min.trim().is_empty() && self.size_max.trim().is_empty() { SizePre::Any } else { SizePre::Custom };
                }
            });
        });
        sep(ui, p);
        // 수정한 날짜
        row(ui, p, "수정한 날짜", |ui| {
            ui.horizontal_wrapped(|ui| {
                for pp in Period::LIST {
                    if chip(ui, p, pp.label(), self.period == pp).clicked() {
                        self.period = pp;
                        // 고른 기간을 칸에도 보여 줌 (이어서 고칠 수 있게)
                        match pp.days(now) {
                            Some((a, b)) => {
                                self.date_from = cond::day_text(cond::day_secs(a));
                                self.date_to = cond::day_text(cond::day_secs(b - 1));
                                if let Some(c) = self.cal.as_mut() {
                                    let (y, m, _) = cond::ymd(b - 1);
                                    *c = (y, m);
                                }
                            }
                            None => {
                                self.date_from.clear();
                                self.date_to.clear();
                            }
                        }
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("직접").font(theme::body(13.0)).color(p.text2));
                let (ff, tf) = (self.start_field(now), self.end_field(now));
                let order_bad = matches!((&ff, &tf), (Field::Ok((a, _)), Field::Ok((_, b))) if a >= b);
                let mut edited = input(ui, p, &mut self.date_from, "시작일 2026.1.1", 130.0, matches!(ff, Field::Bad) || order_bad);
                ui.label(egui::RichText::new("~").font(theme::body(13.0)).color(p.text3));
                edited |= input(ui, p, &mut self.date_to, "종료일 3.31", 130.0, matches!(tf, Field::Bad) || order_bad);
                if edited {
                    self.period = if self.date_from.trim().is_empty() && self.date_to.trim().is_empty() { Period::Any } else { Period::Custom };
                }
                ui.add_space(4.0);
                let open = self.cal.is_some();
                if chip(ui, p, if open { "달력 접기" } else { "달력" }, open).clicked() {
                    self.resized = true;
                    self.cal = if open {
                        None
                    } else {
                        let day = match ff {
                            Field::Ok((a, _)) => a,
                            _ => cond::today(now),
                        };
                        let (y, m, _) = cond::ymd(day);
                        Some((y, m))
                    };
                }
            });
            if self.cal.is_some() {
                self.calendar(ui, p, now);
            }
        });
        sep(ui, p);
        // 아래 줄 — 모두 지우기 · 검색창 조건 안내
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            let any = self.active(now);
            let r = ui.add_enabled(any, egui::Button::new(egui::RichText::new("모두 지우기").font(theme::body(13.0)).color(if any { p.danger } else { p.disabled })).frame(false));
            if r.clicked() {
                self.clear(None);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new("검색창에도 됨: ext:pdf  size:>10mb  date:2026.1.1~3.31").font(theme::body(12.0)).color(p.text3));
            });
        });
        ui.add_space(2.0);
    }

    /// 달력 — 처음 누른 날이 시작, 다음에 누른 날이 끝 (같은 날을 두 번 누르면 그날 하루)
    fn calendar(&mut self, ui: &mut Ui, p: &Pal, now: u64) {
        let Some((y, m)) = self.cal else { return };
        let cell = Vec2::new(36.0, 26.0);
        let w = cell.x * 7.0;
        let (head, _) = ui.allocate_exact_size(Vec2::new(w, 26.0), Sense::hover());
        let painter = ui.painter().clone();
        painter.text(head.center(), Align2::CENTER_CENTER, format!("{y}년 {m}월"), theme::bold(14.0), p.text);
        let mut nav = |dx: f32, label: &str, tip: &str, months: i64| {
            let r = Rect::from_center_size(egui::pos2(if dx < 0.0 { head.left() - dx } else { head.right() - dx }, head.center().y), Vec2::new(28.0, 26.0));
            let resp = ui.interact(r, ui.scope_id().with(("cal-nav", label)), Sense::click());
            if resp.hovered() {
                painter.rect_filled(r, 6, p.hover_strong);
            }
            painter.text(r.center(), Align2::CENTER_CENTER, label, theme::bold(14.0), p.text2);
            if resp.on_hover_text(tip).clicked() {
                let t = y * 12 + (m as i64 - 1) + months;
                self.cal = Some((t.div_euclid(12), (t.rem_euclid(12) + 1) as u32));
            }
        };
        nav(-14.0, "«", "한 해 앞", -12);
        nav(-44.0, "‹", "한 달 앞", -1);
        nav(44.0, "›", "한 달 뒤", 1);
        nav(14.0, "»", "한 해 뒤", 12);
        let Some((y, m)) = self.cal else { return };
        // 요일 (일요일부터)
        let (wr, _) = ui.allocate_exact_size(Vec2::new(w, 18.0), Sense::hover());
        for (k, d) in ["일", "월", "화", "수", "목", "금", "토"].iter().enumerate() {
            let c = egui::pos2(wr.left() + cell.x * (k as f32 + 0.5), wr.center().y);
            let col = if k == 0 { p.danger } else { p.text3 };
            painter.text(c, Align2::CENTER_CENTER, *d, theme::body(12.0), col);
        }
        let first = cond::days_from_civil(y, m, 1);
        let lead = (cond::weekday(first) + 1) % 7;
        let n = cond::days_in_month(y, m) as i64;
        let rows = (lead + n + 6) / 7;
        let (grid, _) = ui.allocate_exact_size(Vec2::new(w, cell.y * rows as f32), Sense::hover());
        let td = cond::today(now);
        let (sel_a, sel_b) = match (self.start_field(now), self.end_field(now)) {
            (Field::Ok((a, _)), Field::Ok((_, b))) if a < b => (Some(a), Some(b - 1)),
            (Field::Ok((a, _)), _) => (Some(a), None),
            (_, Field::Ok((_, b))) => (None, Some(b - 1)),
            _ => (None, None),
        };
        let mut picked: Option<i64> = None;
        for i in 0..n {
            let day = first + i;
            let slot = lead + i;
            let (cx, cy) = ((slot % 7) as f32, (slot / 7) as f32);
            let r = Rect::from_min_size(grid.min + Vec2::new(cx * cell.x, cy * cell.y), cell);
            let resp = ui.interact(r, ui.scope_id().with(("cal-day", day)), Sense::click());
            let band = r.shrink2(Vec2::new(0.0, 1.0));
            match (sel_a, sel_b) {
                (Some(a), Some(b)) if a < b => {
                    // 시작·끝 사이를 띠로 잇기 (끝 날은 반 칸씩)
                    if day > a && day < b {
                        painter.rect_filled(band, 0, p.accent_soft);
                    } else if day == a {
                        painter.rect_filled(Rect::from_min_max(egui::pos2(band.center().x, band.top()), band.max), 0, p.accent_soft);
                    } else if day == b {
                        painter.rect_filled(Rect::from_min_max(band.min, egui::pos2(band.center().x, band.bottom())), 0, p.accent_soft);
                    }
                }
                _ => {}
            }
            let edge = sel_a == Some(day) || sel_b == Some(day);
            let dot = Rect::from_center_size(r.center(), Vec2::splat(24.0));
            if edge {
                painter.rect_filled(dot, 12, p.accent);
            } else if resp.hovered() {
                painter.rect_filled(dot, 12, p.hover_strong);
            }
            if day == td && !edge {
                painter.rect_stroke(dot, 12, Stroke::new(1.2, p.accent), StrokeKind::Inside);
            }
            let col = if edge {
                p.on_accent
            } else if slot % 7 == 0 {
                p.danger
            } else {
                p.text
            };
            painter.text(r.center(), Align2::CENTER_CENTER, (i + 1).to_string(), if edge { theme::bold(13.0) } else { theme::body(13.0) }, col);
            if resp.clicked() {
                picked = Some(day);
            }
        }
        let waiting = sel_a.is_some() && self.date_to.trim().is_empty();
        let hint = if waiting { "끝 날짜를 누르세요 — 같은 날을 한 번 더 누르면 그날 하루" } else { "시작 날짜를 누르고, 이어서 끝 날짜를 누르세요" };
        ui.label(egui::RichText::new(hint).font(theme::body(12.0)).color(p.text3));
        if let Some(day) = picked {
            let text = |d: i64| cond::day_text(cond::day_secs(d));
            match sel_a {
                Some(a) if waiting && day >= a => self.date_to = text(day),
                Some(_) if waiting => self.date_from = text(day),
                _ => {
                    self.date_from = text(day);
                    self.date_to.clear();
                }
            }
            self.period = Period::Custom;
        }
    }
}

/// 날짜 칸 읽기 — `start`가 있으면 끝 날짜로 읽음 (연도를 빼고 쓴 `3.31`은 시작일의 해)
fn day_field(s: &str, now: u64, start: Option<i64>) -> Field<(i64, i64)> {
    if s.trim().is_empty() {
        return Field::Empty;
    }
    match cond::parse_end_span(s, now, start) {
        Some(v) => Field::Ok(v),
        None => Field::Bad,
    }
}

/// 왼쪽 제목 칸 + 오른쪽 내용
fn row(ui: &mut Ui, p: &Pal, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::new(86.0, 28.0), Sense::hover());
        ui.painter().text(egui::pos2(r.left() + 6.0, r.center().y), Align2::LEFT_CENTER, label, theme::bold(13.5), p.text);
        ui.vertical(|ui| {
            ui.set_max_width(490.0);
            add(ui);
        });
    });
}

fn sep(ui: &mut Ui, p: &Pal) {
    ui.add_space(2.0);
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().line_segment([r.left_center(), r.right_center()], Stroke::new(1.0, p.line));
    ui.add_space(2.0);
}

fn chip(ui: &mut Ui, p: &Pal, label: &str, on: bool) -> egui::Response {
    let b = egui::Button::new(egui::RichText::new(label).font(if on { theme::bold(13.0) } else { theme::body(13.0) }).color(if on { p.accent } else { p.text2 }))
        .fill(if on { p.accent_soft } else { p.bg_bar })
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(13))
        .min_size(Vec2::new(0.0, 26.0));
    ui.add(b)
}

/// 글 칸 — 잘못 쓰면 빨간 테두리. 바뀌었으면 참
fn input(ui: &mut Ui, p: &Pal, text: &mut String, hint: &str, w: f32, bad: bool) -> bool {
    let r = ui.add(egui::TextEdit::singleline(text).hint_text(hint).desired_width(w));
    if bad {
        ui.painter().rect_stroke(r.rect.expand(1.0), 4, Stroke::new(1.5, p.danger), StrokeKind::Outside);
        r.clone().on_hover_text("이렇게는 못 읽어요 — 예: 2026.3.5 · 26.3.5 · 3.5 · 20260305 · 10 · 10MB · 1.5GB");
    }
    r.changed()
}

