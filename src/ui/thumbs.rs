//! 그림 결과 미리보기 — 작은 그림 위에 검색어가 나온 자리를 형광펜으로 칠함
//!
//! - 낱말 자리는 깃털 캡처가 남긴 판독 결과(그림 안 기록 → 깃털x 공용 색인), 없으면 깃털파인더가 판독하며 남긴 것
//! - 그림 읽기는 따로 띄운 스레드 한 개에서 (화면이 멈추지 않게), 최근에 부탁한 것부터
//! - 아주 긴 그림(스크롤 캡처)은 검색어가 나온 곳 둘레만 보여 줌

use crate::content::ocr::{self, CaptureData, WordBox};
use egui::{Color32, ColorImage, Rect, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2};
use parking_lot::{Condvar, Mutex};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 미리보기 그림 너비 (점) — 작은 칸과 마우스를 올렸을 때 큰 칸에 함께 씀
const MAX_W: u32 = 520;
/// 아주 긴 그림도 이 높이까지는 너비를 지킴 (넘으면 너비를 줄임)
const MAX_TOTAL_H: u32 = 16384;
/// 화면 그림(텍스처) 한 장의 높이 한도 — 긴 그림은 여러 장으로 나눔
const TILE_H: u32 = 4096;
/// 읽지 않을 만큼 큰 그림 (점 수)
const MAX_PIXELS: u64 = 50_000_000;
/// 보관하는 미리보기 메모리 상한 (바이트)
const BUDGET: usize = 96 << 20;

/// 미리보기를 만들 수 있는 형식
pub fn can_preview(name: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "jfif" | "bmp" | "gif" | "webp")
}

struct Loaded {
    path: String,
    /// (그림, 원본에서 위 끝, 아래 끝)
    tiles: Vec<(ColorImage, f32, f32)>,
    /// 원본 크기 (회전 반영)
    orig: [f32; 2],
    cap: Option<CaptureData>,
}

#[derive(Clone)]
pub struct Thumb {
    pub tiles: Vec<(TextureHandle, f32, f32)>,
    pub orig: [f32; 2],
    pub cap: Option<CaptureData>,
    bytes: usize,
}

enum State {
    Loading,
    Ready(Thumb),
}

struct Queue {
    jobs: Mutex<Vec<String>>,
    cv: Condvar,
}

pub struct Thumbs {
    cache: HashMap<String, State>,
    order: VecDeque<String>,
    bytes: usize,
    q: Arc<Queue>,
    done: Arc<Mutex<Vec<Loaded>>>,
}

impl Thumbs {
    /// content_db: 깃털파인더 내용 색인 (스스로 판독한 그림의 낱말 자리를 읽음)
    pub fn new(repaint: Arc<dyn Fn() + Send + Sync>, content_db: Option<PathBuf>) -> Thumbs {
        let q = Arc::new(Queue { jobs: Mutex::new(Vec::new()), cv: Condvar::new() });
        let done = Arc::new(Mutex::new(Vec::new()));
        {
            let q = q.clone();
            let done = done.clone();
            std::thread::Builder::new()
                .name("thumbs".into())
                .spawn(move || {
                    let mut conn: Option<rusqlite::Connection> = None;
                    loop {
                        let path = {
                            let mut j = q.jobs.lock();
                            while j.is_empty() {
                                q.cv.wait(&mut j);
                            }
                            j.pop().unwrap() // 가장 최근 부탁부터
                        };
                        if conn.is_none() {
                            conn = content_db.as_ref().filter(|p| p.exists()).and_then(|p| {
                                rusqlite::Connection::open_with_flags(p, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()
                            });
                            if let Some(c) = &conn {
                                let _ = c.busy_timeout(std::time::Duration::from_millis(500));
                            }
                        }
                        let l = load(&path, conn.as_ref());
                        done.lock().push(l);
                        repaint();
                    }
                })
                .ok();
        }
        Thumbs { cache: HashMap::new(), order: VecDeque::new(), bytes: 0, q, done }
    }

    /// 모두 비움 (창을 숨길 때 — 메모리 반납)
    pub fn clear(&mut self) {
        self.cache.clear();
        self.order.clear();
        self.bytes = 0;
        self.q.jobs.lock().clear();
        self.done.lock().clear();
    }

    fn evict(&mut self) {
        while (self.bytes > BUDGET || self.order.len() > 400) && self.order.len() > 1 {
            let Some(old) = self.order.pop_front() else { break };
            if let Some(State::Ready(t)) = self.cache.remove(&old) {
                self.bytes = self.bytes.saturating_sub(t.bytes);
            }
        }
    }

    fn request(&mut self, path: &str) {
        self.cache.insert(path.to_string(), State::Loading);
        self.order.push_back(path.to_string());
        self.evict();
        let mut j = self.q.jobs.lock();
        j.retain(|p| p != path);
        j.push(path.to_string());
        // 화면에서 지나간 것은 버림
        if j.len() > 64 {
            let n = j.len() - 64;
            for p in j.drain(..n) {
                if matches!(self.cache.get(&p), Some(State::Loading)) {
                    self.cache.remove(&p);
                }
            }
        }
        drop(j);
        self.q.cv.notify_one();
    }

    fn pump(&mut self, ctx: &egui::Context) {
        let ready: Vec<Loaded> = std::mem::take(&mut *self.done.lock());
        for l in ready {
            if !self.cache.contains_key(&l.path) {
                continue; // 그새 캐시에서 빠짐
            }
            let mut bytes = 0;
            let tiles = l
                .tiles
                .into_iter()
                .enumerate()
                .map(|(i, (im, t0, t1))| {
                    bytes += im.width() * im.height() * 4;
                    (ctx.load_texture(format!("thumb-{i}-{}", l.path), im, TextureOptions::LINEAR), t0, t1)
                })
                .collect();
            self.bytes += bytes;
            self.cache.insert(l.path, State::Ready(Thumb { tiles, orig: l.orig, cap: l.cap, bytes }));
        }
        self.evict();
    }

    /// 미리보기 (아직 읽는 중이면 None)
    pub fn get(&mut self, ctx: &egui::Context, path: &str) -> Option<Thumb> {
        self.pump(ctx);
        match self.cache.get(path) {
            Some(State::Ready(t)) => Some(t.clone()),
            Some(State::Loading) => None,
            None => {
                self.request(path);
                None
            }
        }
    }

    /// 결과 칸 오른쪽 작은 그림 + 형광펜. 마우스를 올리면 크게 보이고 깃털 캡처 정보도 보임
    pub fn paint(&mut self, ui: &mut Ui, path: &str, r: Rect, needles: &[String], pal: &super::theme::Pal) {
        let bg = if pal.dark { Color32::from_rgb(0x23, 0x24, 0x2B) } else { Color32::from_rgb(0xF2, 0xF4, 0xF6) };
        ui.painter().rect_filled(r, 4, bg);
        let ctx = ui.ctx().clone();
        let Some(t) = self.get(&ctx, path) else {
            ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "…", super::theme::body(12.0), pal.text3);
            return;
        };
        if t.tiles.is_empty() {
            ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "미리보기 없음", super::theme::body(11.0), pal.text3);
            return;
        }
        let words: Vec<WordBox> = t.cap.as_ref().map(|c| c.words.clone()).unwrap_or_default();
        let (hits, _) = matched_n(&words, needles);
        draw_view(&ui.painter_at(r.shrink(1.0)), &t.tiles, t.orig, &words, &hits, r.shrink(1.0), true);
        ui.painter().rect_stroke(r, 4, Stroke::new(1.0, pal.line), StrokeKind::Outside);
        let resp = ui.interact(r, ui.scope_id().with(("thumb", path)), Sense::hover());
        let _ = self.hover(&ctx, resp, path, needles, pal, None);
    }

    /// 마우스를 올리면 큰 미리보기 + 깃털 캡처 정보 (목록 보기 줄에도 씀). 미리보기가 아직 없으면 note만
    pub fn hover(&mut self, ctx: &egui::Context, resp: egui::Response, path: &str, needles: &[String], pal: &super::theme::Pal, note: Option<String>) -> egui::Response {
        if !resp.hovered() {
            return resp;
        }
        let t = self.get(ctx, path).filter(|t| !t.tiles.is_empty());
        let Some(t) = t else {
            return match note {
                Some(n) => resp.on_hover_text(n),
                None => resp,
            };
        };
        let words: Vec<WordBox> = t.cap.as_ref().map(|c| c.words.clone()).unwrap_or_default();
        let (hits, times) = matched_n(&words, needles);
        let pal = *pal;
        resp.on_hover_ui(move |ui| {
            let bg = if pal.dark { Color32::from_rgb(0x23, 0x24, 0x2B) } else { Color32::from_rgb(0xF2, 0xF4, 0xF6) };
            let w = 460.0f32;
            let aspect = (t.orig[1] / t.orig[0].max(1.0)).clamp(0.3, 0.85);
            let (big, _) = ui.allocate_exact_size(Vec2::new(w, w * aspect), Sense::hover());
            ui.painter().rect_filled(big, 6, bg);
            draw_view(&ui.painter_at(big), &t.tiles, t.orig, &words, &hits, big, false);
            if let Some(c) = t.cap.as_ref().filter(|c| c.from_capture) {
                let mut head = String::from("깃털 캡처");
                if !c.app.is_empty() {
                    head.push_str(" · ");
                    head.push_str(&c.app);
                }
                if c.time_ms > 0 {
                    head.push_str(" · ");
                    head.push_str(&super::fmt::stamp((c.time_ms / 1000) as u32));
                }
                ui.add_space(4.0);
                ui.label(egui::RichText::new(head).font(super::theme::bold(12.5)).color(pal.text));
                if !c.title.is_empty() {
                    ui.label(egui::RichText::new(&c.title).font(super::theme::body(12.0)).color(pal.text2));
                }
                if !c.url.is_empty() {
                    ui.label(egui::RichText::new(&c.url).font(super::theme::body(12.0)).color(pal.accent));
                }
            }
            if times > 0 {
                ui.label(egui::RichText::new(format!("그림 속 {}곳에 검색어가 있음 (형광펜)", times)).font(super::theme::body(12.0)).color(pal.text3));
            }
            if let Some(n) = &note {
                ui.add_space(2.0);
                ui.label(egui::RichText::new(n).font(super::theme::body(12.0)).color(pal.text2));
            }
        })
    }
}

/// 그림을 칸에 맞춰 그림. 일치한 낱말은 노란 형광펜
/// - zoom: 작은 칸 — 검색어가 나온 곳을 크게 당겨 보여 줌
/// - 아니면 통째로 (긴 그림은 첫 일치 둘레만)
fn draw_view(painter: &egui::Painter, tiles: &[(TextureHandle, f32, f32)], orig: [f32; 2], words: &[WordBox], hits: &[Hit], area: Rect, zoom: bool) {
    let [ow, oh] = orig;
    if ow <= 0.0 || oh <= 0.0 {
        return;
    }
    let (src, dst) = match (zoom, focus_of(words, hits)) {
        (true, Some(f)) => zoom_window(ow, oh, area, f),
        (_, f) => view_window(ow, oh, area, f.map(|f| f.center().y)),
    };
    let k = dst.width() / src.width();
    for (tex, t0, t1) in tiles {
        let a = src.top().max(*t0);
        let b = src.bottom().min(*t1);
        if b <= a {
            continue;
        }
        let th = (t1 - t0).max(1.0);
        let uv = Rect::from_min_max(egui::pos2(src.left() / ow, (a - t0) / th), egui::pos2(src.right() / ow, (b - t0) / th));
        let d = Rect::from_min_max(egui::pos2(dst.left(), dst.top() + (a - src.top()) * k), egui::pos2(dst.right(), dst.top() + (b - src.top()) * k));
        painter.image(tex.id(), d, uv, Color32::WHITE);
    }
    let mark = Color32::from_rgba_unmultiplied(0xFF, 0xC8, 0x00, 110);
    let edge = Stroke::new(1.0, Color32::from_rgb(0xFF, 0x9F, 0x00));
    for h in hits {
        let w = &words[h.word];
        let (l, r) = hit_x(w, h);
        let rc = Rect::from_min_max(
            egui::pos2(dst.left() + (l - src.left()) * k - 1.5, dst.top() + (w.t - src.top()) * k - 1.5),
            egui::pos2(dst.left() + (r - src.left()) * k + 1.5, dst.top() + (w.b - src.top()) * k + 1.5),
        )
        .intersect(dst);
        if rc.width() > 0.0 && rc.height() > 0.0 {
            painter.rect_filled(rc, 2, mark);
            painter.rect_stroke(rc, 2, edge, StrokeKind::Outside);
        }
    }
}

/// 낱말 안에서 칠할 가로 범위 (원본 좌표)
fn hit_x(w: &WordBox, h: &Hit) -> (f32, f32) {
    let width = (w.r - w.l).max(1.0);
    (w.l + width * h.from, w.l + width * h.to)
}

/// 첫 일치 낱말이 있는 줄의 일치 낱말들을 감싼 네모 (원본 좌표)
fn focus_of(words: &[WordBox], hits: &[Hit]) -> Option<Rect> {
    let first = hits.first()?;
    let line = words[first.word].line;
    let mut r = Rect::NOTHING;
    for h in hits.iter().filter(|h| words[h.word].line == line) {
        let w = &words[h.word];
        let (l, x) = hit_x(w, h);
        r = r.union(Rect::from_min_max(egui::pos2(l, w.t), egui::pos2(x.max(l + 1.0), w.b.max(w.t + 1.0))));
    }
    Some(r)
}

/// 작은 칸: 검색어 둘레를 칸 꼴에 맞춰 잘라 칸을 꽉 채움 (너무 당기지는 않음)
pub fn zoom_window(ow: f32, oh: f32, area: Rect, focus: Rect) -> (Rect, Rect) {
    let aspect = area.height().max(1.0) / area.width().max(1.0);
    // 낱말 둘레 넉넉히, 원본 너비의 30% 아래로는 당기지 않음
    let mut rw = (focus.width() * 2.4).max(ow.min(1200.0) * 0.3).min(ow);
    let mut rh = rw * aspect;
    if rh > oh {
        // 납작한 그림(한 줄 캡처): 높이는 그림 전체, 너비는 검색어가 다 들어가게
        rh = oh;
        rw = (rh / aspect).max(focus.width() * 1.15).min(ow);
    }
    let left = (focus.center().x - rw / 2.0).clamp(0.0, (ow - rw).max(0.0));
    let top = (focus.center().y - rh / 2.0).clamp(0.0, (oh - rh).max(0.0));
    let src = Rect::from_min_size(egui::pos2(left, top), Vec2::new(rw, rh));
    let k = (area.width() / rw).min(area.height() / rh);
    let dst = Rect::from_center_size(area.center(), Vec2::new(rw * k, rh * k));
    (src, dst)
}

/// 원본에서 보여 줄 곳(src)과 칸 안 자리(dst)
pub fn view_window(ow: f32, oh: f32, area: Rect, focus_y: Option<f32>) -> (Rect, Rect) {
    let aw = area.width().max(1.0);
    let ah = area.height().max(1.0);
    let fit = (aw / ow).min(ah / oh);
    // 통째로 넣었을 때 너무 작아지면(길쭉한 그림) 너비에 맞춰 일부만
    if oh / ow > (ah / aw) * 1.8 {
        let k = aw / ow;
        let src_h = ah / k;
        let cy = focus_y.unwrap_or(src_h / 2.0);
        let top = (cy - src_h / 2.0).clamp(0.0, (oh - src_h).max(0.0));
        let src = Rect::from_min_size(egui::pos2(0.0, top), Vec2::new(ow, src_h.min(oh)));
        let dst = Rect::from_min_size(area.min, Vec2::new(aw, src.height() * k));
        return (src, dst);
    }
    let w = ow * fit;
    let h = oh * fit;
    let dst = Rect::from_min_size(egui::pos2(area.center().x - w / 2.0, area.center().y - h / 2.0), Vec2::new(w, h));
    (Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(ow, oh)), dst)
}

/// 형광펜 한 칸: 낱말 번호와 그 낱말 안에서 칠할 부분(0~1, 글자 수 비율)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub word: usize,
    pub from: f32,
    pub to: f32,
}

/// 비교용 글자들(글자·숫자만, 소문자)과 각 글자가 원래 낱말의 몇 번째 글자인지
fn norm_pos(s: &str) -> (Vec<char>, Vec<usize>, usize) {
    let mut out = Vec::new();
    let mut pos = Vec::new();
    let mut n = 0;
    for (i, c) in s.chars().enumerate() {
        n = i + 1;
        if c.is_alphanumeric() {
            for l in c.to_lowercase() {
                out.push(l);
                pos.push(i);
            }
        }
    }
    (out, pos, n)
}

/// 검색어 낱말들을 맞춘 자리 (cfg(test) 편의)
#[cfg(test)]
pub fn matched(words: &[WordBox], needles: &[String]) -> Vec<usize> {
    matched_n(words, needles).0.iter().map(|h| h.word).collect()
}

/// (형광펜 칸들, 검색어가 나온 횟수) — 띄어쓰기·붙임표는 무시하고 낱말에 걸친 부분만 칠함
pub fn matched_n(words: &[WordBox], needles: &[String]) -> (Vec<Hit>, usize) {
    if words.is_empty() || needles.is_empty() {
        return (Vec::new(), 0);
    }
    let mut chars = Vec::new();
    let mut who = Vec::new();
    let mut at = Vec::new();
    let mut lens = Vec::with_capacity(words.len());
    for (i, w) in words.iter().enumerate() {
        let (cs, ps, n) = norm_pos(&w.text);
        for (c, p) in cs.into_iter().zip(ps) {
            chars.push(c);
            who.push(i);
            at.push(p);
        }
        lens.push(n.max(1));
    }
    // 낱말마다 칠할 원래 글자 범위 [처음, 끝)
    let mut span: Vec<Option<(usize, usize)>> = vec![None; words.len()];
    let mut total = 0;
    for n in needles {
        let (nc, _, _) = norm_pos(n);
        if nc.is_empty() || nc.len() > chars.len() {
            continue;
        }
        let mut found = 0;
        let mut k = 0;
        while k + nc.len() <= chars.len() && found < 200 {
            if chars[k..k + nc.len()] == nc[..] {
                for j in k..k + nc.len() {
                    let (w, p) = (who[j], at[j]);
                    span[w] = Some(match span[w] {
                        Some((a, b)) => (a.min(p), b.max(p + 1)),
                        None => (p, p + 1),
                    });
                }
                found += 1;
                total += 1;
                k += nc.len();
            } else {
                k += 1;
            }
        }
    }
    let hits = span
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.map(|(a, b)| Hit { word: i, from: a as f32 / lens[i] as f32, to: b as f32 / lens[i] as f32 }))
        .collect();
    (hits, total)
}

/// 결과 앞뒤 문장에서 강조된 낱말들 (형광펜으로 칠할 검색어)
pub fn needles_from(snippet: &str, marks: &[(usize, usize)]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for &(a, b) in marks {
        if let Some(s) = snippet.get(a..b) {
            let s = s.trim().to_string();
            if !s.is_empty() && !out.contains(&s) {
                out.push(s);
            }
        }
    }
    out
}

fn file_stamp(p: &Path) -> Option<(u64, u32)> {
    let md = std::fs::metadata(p).ok()?;
    let mt = md.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as u32;
    Some((md.len(), mt))
}

fn load(path: &str, conn: Option<&rusqlite::Connection>) -> Loaded {
    let p = Path::new(path);
    let mut cap = ocr::capture_data(p);
    // 깃털 캡처 기록에 낱말 자리가 없으면 깃털파인더가 판독하며 남긴 것 (파일이 그대로일 때만)
    if cap.as_ref().map(|c| c.words.is_empty()).unwrap_or(true) {
        if let (Some(c), Some((sz, mt))) = (conn, file_stamp(p)) {
            if let Some((j, s2, m2)) = crate::content::boxes_of(c, path) {
                if s2 == sz && (m2 as i64 - mt as i64).abs() <= 2 {
                    let words = ocr::parse_words(&j);
                    match cap.as_mut() {
                        Some(c) => c.words = words,
                        None => cap = Some(CaptureData { words, ..Default::default() }),
                    }
                }
            }
        }
    }
    let mut out = Loaded { path: path.to_string(), tiles: Vec::new(), orig: [0.0, 0.0], cap };
    if !can_preview(path) {
        return out;
    }
    let Ok(reader) = image::ImageReader::open(p).and_then(|r| r.with_guessed_format()) else { return out };
    let Ok(mut dec) = reader.into_decoder() else { return out };
    use image::ImageDecoder;
    let (w, h) = dec.dimensions();
    if w == 0 || h == 0 || (w as u64) * (h as u64) > MAX_PIXELS {
        return out;
    }
    let orient = dec.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let Ok(mut img) = image::DynamicImage::from_decoder(dec) else { return out };
    img.apply_orientation(orient);
    let (w, h) = (img.width(), img.height());
    out.orig = [w as f32, h as f32];
    let k = (MAX_W as f32 / w as f32).min(MAX_TOTAL_H as f32 / h as f32).min(1.0);
    let tw = ((w as f32 * k).round() as u32).max(1);
    let th = ((h as f32 * k).round() as u32).max(1);
    let small = if k < 1.0 { img.resize_exact(tw, th, image::imageops::FilterType::Triangle) } else { img };
    let rgba = small.to_rgba8();
    let (tw, th) = (rgba.width(), rgba.height());
    let row = tw as usize * 4;
    let raw = rgba.as_raw();
    let mut y = 0;
    while y < th {
        let y1 = (y + TILE_H).min(th);
        let part = &raw[y as usize * row..y1 as usize * row];
        let im = ColorImage::from_rgba_unmultiplied([tw as usize, (y1 - y) as usize], part);
        out.tiles.push((im, y as f32 * h as f32 / th as f32, y1 as f32 * h as f32 / th as f32));
        y = y1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wb(text: &str) -> WordBox {
        WordBox { l: 0.0, t: 0.0, r: 1.0, b: 1.0, line: 0, text: text.into() }
    }

    #[test]
    fn match_words() {
        let w = vec![wb("사업"), wb("계획서"), wb("SEED"), wb("LAB"), wb("seed_lab"), wb("기타")];
        // 띄어 쓴 그대로: 두 낱말에 걸친 것, 붙여 쓴 것 모두
        assert_eq!(matched(&w, &["SEED LAB".into()]), vec![2, 3, 4]);
        assert_eq!(matched(&w, &["계획".into()]), vec![1]);
        assert_eq!(matched(&w, &["업계".into()]), vec![0, 1]);
        assert!(matched(&w, &["없는말".into()]).is_empty());
        assert!(matched(&[], &["a".into()]).is_empty());
        assert_eq!(matched_n(&w, &["SEED LAB".into(), "계획".into()]).1, 3);
        // 낱말 안 맞은 글자만큼만: '계획서'의 '계획' → 앞 2/3, '업계'는 '사업' 뒤 절반 + '계획서' 앞 1/3
        let (h, _) = matched_n(&w, &["계획".into()]);
        assert_eq!(h, vec![Hit { word: 1, from: 0.0, to: 2.0 / 3.0 }]);
        let (h, _) = matched_n(&w, &["업계".into()]);
        assert_eq!(h, vec![Hit { word: 0, from: 0.5, to: 1.0 }, Hit { word: 1, from: 0.0, to: 1.0 / 3.0 }]);
        // 붙임표는 건너뛰어도 원래 글자 자리로 칠함: '987654-01-234567'의 '987654' → 앞 6/16
        let (h, _) = matched_n(&[wb("987654-01-234567")], &["987654".into()]);
        assert_eq!(h, vec![Hit { word: 0, from: 0.0, to: 6.0 / 16.0 }]);
        let (h, _) = matched_n(&[wb("987654-01-234567")], &["98765401".into()]);
        assert_eq!(h, vec![Hit { word: 0, from: 0.0, to: 9.0 / 16.0 }]);
    }

    #[test]
    fn needles() {
        let s = "앞 문장 SEED LAB 뒤";
        let a = s.find("SEED").unwrap();
        assert_eq!(needles_from(s, &[(a, a + 8), (a, a + 8), (0, 0)]), vec!["SEED LAB".to_string()]);
    }

    #[test]
    fn load_tiles() {
        let dir = std::env::temp_dir().join(format!("ffthumb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 스크롤 캡처처럼 긴 그림: 너비 520으로 줄이고 4096점씩 나눔
        let p = dir.join("long.png");
        image::RgbaImage::from_pixel(600, 9000, image::Rgba([200, 210, 220, 255])).save(&p).unwrap();
        let l = load(&p.to_string_lossy(), None);
        assert_eq!(l.orig, [600.0, 9000.0]);
        assert_eq!(l.tiles.len(), 2);
        assert_eq!(l.tiles[0].0.width(), 520);
        assert_eq!(l.tiles[0].0.height(), 4096);
        assert!((l.tiles[1].2 - 9000.0).abs() < 0.01);
        assert!((l.tiles[0].2 - l.tiles[1].1).abs() < 0.01);
        assert!(l.cap.is_none());
        // 작은 그림은 그대로
        let q = dir.join("small.jpg");
        image::RgbImage::from_pixel(300, 200, image::Rgb([1, 2, 3])).save(&q).unwrap();
        let l = load(&q.to_string_lossy(), None);
        assert_eq!((l.tiles.len(), l.tiles[0].0.width(), l.tiles[0].0.height()), (1, 300, 200));
        // 깨진 파일은 미리보기 없이
        let b = dir.join("bad.png");
        std::fs::write(&b, b"not a png").unwrap();
        assert!(load(&b.to_string_lossy(), None).tiles.is_empty());
        assert!(can_preview("가.PNG") && !can_preview("a.heic"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn window() {
        let area = Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(100.0, 60.0));
        // 보통 그림: 통째로 맞춤
        let (src, dst) = view_window(1000.0, 600.0, area, None);
        assert_eq!(src.width(), 1000.0);
        assert!((dst.width() - 100.0).abs() < 0.01 && (dst.height() - 60.0).abs() < 0.01);
        // 긴 그림: 너비에 맞추고 일치한 곳 둘레
        let (src, dst) = view_window(1000.0, 30000.0, area, Some(20000.0));
        assert!((dst.width() - 100.0).abs() < 0.01);
        assert!(src.top() < 20000.0 && src.bottom() > 20000.0);
        let (src, _) = view_window(1000.0, 30000.0, area, Some(29990.0));
        assert!((src.bottom() - 30000.0).abs() < 0.5, "끝에서 넘치지 않음");
        // 작은 칸: 낱말 둘레를 당겨 칸을 꽉 채움, 그림 밖으로 나가지 않음
        let f = Rect::from_min_max(egui::pos2(900.0, 500.0), egui::pos2(990.0, 530.0));
        let (src, dst) = zoom_window(1000.0, 600.0, area, f);
        assert!(src.contains_rect(f));
        assert!(src.right() <= 1000.0 + 0.01 && src.bottom() <= 600.0 + 0.01);
        assert!((dst.width() - 100.0).abs() < 0.01 && (dst.height() - 60.0).abs() < 0.01);
        assert!(src.width() < 400.0, "당겨서 보여 줌");
        // 한 줄짜리 납작한 캡처: 검색어가 잘리지 않음
        let f = Rect::from_min_max(egui::pos2(60.0, 8.0), egui::pos2(380.0, 34.0));
        let (src, dst) = zoom_window(420.0, 44.0, area, f);
        assert!(src.left() <= 60.0 && src.right() >= 380.0, "{src:?}");
        assert!(dst.width() <= 100.01 && dst.height() <= 60.01);
    }
}
