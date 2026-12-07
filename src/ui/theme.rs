//! 우리 스타일 — 제목 페이퍼로지, 본문 프리텐다드, 아이콘 토스페이스, 깃털x 공통 색

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub struct Pal {
    pub dark: bool,
    pub bg: Color32,
    pub bg_sub: Color32,
    pub bg_bar: Color32,
    pub line: Color32,
    pub text: Color32,
    pub text2: Color32,
    pub text3: Color32,
    pub disabled: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_soft: Color32,
    pub on_accent: Color32,
    pub select: Color32,
    pub hover: Color32,
    pub hover_strong: Color32,
    pub danger: Color32,
    pub danger_soft: Color32,
    pub mark_bg: Color32,
    pub ok: Color32,
    pub warn: Color32,
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub fn pal(dark: bool) -> Pal {
    if dark {
        Pal {
            dark,
            bg: hex(0x17171C),
            bg_sub: hex(0x1E1E24),
            bg_bar: hex(0x202027),
            line: hex(0x2E2F37),
            text: hex(0xECEEF1),
            text2: hex(0xB0B8C1),
            text3: hex(0x7E8794),
            disabled: hex(0x4B505A),
            accent: hex(0x4593FC),
            accent_hover: hex(0x5BA0FF),
            accent_soft: hex(0x1B2A44),
            on_accent: hex(0xFFFFFF),
            select: hex(0x1F3A63),
            hover: hex(0x222228),
            hover_strong: hex(0x30323A),
            danger: hex(0xFF5B6B),
            danger_soft: hex(0x3A1F25),
            mark_bg: hex(0x5A4A12),
            ok: hex(0x3CCB7F),
            warn: hex(0xFFB547),
        }
    } else {
        Pal {
            dark,
            bg: hex(0xFFFFFF),
            bg_sub: hex(0xF9FAFB),
            bg_bar: hex(0xF2F4F6),
            line: hex(0xE5E8EB),
            text: hex(0x191F28),
            text2: hex(0x4E5968),
            text3: hex(0x8B95A1),
            disabled: hex(0xC9CED4),
            accent: hex(0x3182F6),
            accent_hover: hex(0x1B64DA),
            accent_soft: hex(0xE8F3FF),
            on_accent: hex(0xFFFFFF),
            select: hex(0xDCEBFF),
            hover: hex(0xF2F4F6),
            hover_strong: hex(0xE5E8EB),
            danger: hex(0xF04452),
            danger_soft: hex(0xFFEEF0),
            mark_bg: hex(0xFFEC99),
            ok: hex(0x03B26C),
            warn: hex(0xFF9F1A),
        }
    }
}

pub fn sb() -> FontFamily {
    FontFamily::Name("sb".into())
}
pub fn title_family() -> FontFamily {
    FontFamily::Name("title".into())
}
pub fn body(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
pub fn bold(size: f32) -> FontId {
    FontId::new(size, sb())
}
pub fn title(size: f32) -> FontId {
    FontId::new(size, title_family())
}

/// 글꼴 넣기 — 드문 한글·한자는 윈도 맑은 고딕으로 대신 그림
pub fn install_fonts(ctx: &egui::Context) {
    let mut fd = FontDefinitions::default();
    fd.font_data.insert("pt".into(), Arc::new(FontData::from_static(include_bytes!("../../assets/fonts/Pretendard-Regular.otf"))));
    fd.font_data.insert("pt-sb".into(), Arc::new(FontData::from_static(include_bytes!("../../assets/fonts/Pretendard-SemiBold.otf"))));
    fd.font_data.insert("paperlogy".into(), Arc::new(FontData::from_static(include_bytes!("../../assets/fonts/Paperlogy-6SemiBold.ttf"))));
    let mut fallback: Vec<String> = Vec::new();
    for (key, path) in system_fallbacks() {
        if let Ok(b) = std::fs::read(&path) {
            fd.font_data.insert(key.clone(), Arc::new(FontData::from_owned(b)));
            fallback.push(key);
        }
    }
    let defaults = fd.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut prop = vec!["pt".to_string()];
    prop.extend(fallback.iter().cloned());
    prop.extend(defaults.iter().cloned());
    fd.families.insert(FontFamily::Proportional, prop);
    let mut sbf = vec!["pt-sb".to_string(), "pt".to_string()];
    sbf.extend(fallback.iter().cloned());
    sbf.extend(defaults.iter().cloned());
    fd.families.insert(sb(), sbf);
    let mut tf = vec!["paperlogy".to_string(), "pt-sb".to_string()];
    tf.extend(fallback.iter().cloned());
    tf.extend(defaults.iter().cloned());
    fd.families.insert(title_family(), tf);
    if let Some(m) = fd.families.get_mut(&FontFamily::Monospace) {
        m.push("pt".into());
        m.extend(fallback.iter().cloned());
    }
    ctx.set_fonts(fd);
}

fn system_fallbacks() -> Vec<(String, std::path::PathBuf)> {
    #[cfg(windows)]
    {
        let win = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        vec![("malgun".to_string(), std::path::PathBuf::from(format!("{win}\\Fonts\\malgun.ttf")))]
    }
    #[cfg(not(windows))]
    {
        vec![("nanum".to_string(), std::path::PathBuf::from("/usr/share/fonts/truetype/nanum/NanumGothic.ttf"))]
    }
}

/// egui 기본 위젯도 우리 색으로
pub fn apply(ctx: &egui::Context, p: &Pal) {
    let mut v = if p.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = p.bg;
    v.window_fill = p.bg;
    v.extreme_bg_color = p.bg_sub;
    v.faint_bg_color = p.bg_sub;
    v.window_stroke = Stroke::new(1.0, p.line);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(10);
    v.window_shadow = egui::Shadow { offset: [0, 6], blur: 20, spread: 0, color: Color32::from_black_alpha(if p.dark { 90 } else { 38 }) };
    v.popup_shadow = v.window_shadow;
    v.selection.bg_fill = if p.dark { hex(0x2D4F80) } else { hex(0xBFD8FF) };
    v.selection.stroke = Stroke::new(1.0, p.text);
    v.hyperlink_color = p.accent;
    v.override_text_color = Some(p.text);
    v.text_cursor.stroke = Stroke::new(2.0, p.accent);
    let w = &mut v.widgets;
    for (wv, fill, stroke) in [
        (&mut w.noninteractive, p.bg, p.line),
        (&mut w.inactive, p.bg_bar, p.line),
        (&mut w.hovered, p.hover_strong, p.line),
        (&mut w.active, p.select, p.accent),
        (&mut w.open, p.bg_bar, p.line),
    ] {
        wv.bg_fill = fill;
        wv.weak_bg_fill = fill;
        wv.bg_stroke = Stroke::new(1.0, stroke);
        wv.corner_radius = CornerRadius::same(8);
        wv.fg_stroke = Stroke::new(1.0, p.text);
    }
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.text2);
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.menu_margin = egui::Margin::same(6);
        s.spacing.interact_size.y = 30.0;
        s.text_styles.insert(egui::TextStyle::Body, body(14.0));
        s.text_styles.insert(egui::TextStyle::Button, body(14.0));
        s.text_styles.insert(egui::TextStyle::Small, body(12.0));
        s.text_styles.insert(egui::TextStyle::Heading, title(20.0));
        s.interaction.selectable_labels = false;
    });
}
