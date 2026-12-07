//! 토스페이스 아이콘 — 원본 SVG를 고치지 않고 넣어 두고, 필요한 크기로 그때그때 그림

use egui::{ColorImage, TextureHandle, TextureOptions};
use std::collections::HashMap;

static SVGS: &[(&str, &[u8])] = &[
    ("1F4C1", include_bytes!("../../assets/tossface/u1F4C1.svg")),
    ("1F4C2", include_bytes!("../../assets/tossface/u1F4C2.svg")),
    ("1F4C4", include_bytes!("../../assets/tossface/u1F4C4.svg")),
    ("1F4C3", include_bytes!("../../assets/tossface/u1F4C3.svg")),
    ("1F4D8", include_bytes!("../../assets/tossface/u1F4D8.svg")),
    ("1F4D7", include_bytes!("../../assets/tossface/u1F4D7.svg")),
    ("1F4D9", include_bytes!("../../assets/tossface/u1F4D9.svg")),
    ("1F4D5", include_bytes!("../../assets/tossface/u1F4D5.svg")),
    ("1F4DD", include_bytes!("../../assets/tossface/u1F4DD.svg")),
    ("1F5BC", include_bytes!("../../assets/tossface/u1F5BC.svg")),
    ("1F3AC", include_bytes!("../../assets/tossface/u1F3AC.svg")),
    ("1F3B5", include_bytes!("../../assets/tossface/u1F3B5.svg")),
    ("1F4E6", include_bytes!("../../assets/tossface/u1F4E6.svg")),
    ("1F4BB", include_bytes!("../../assets/tossface/u1F4BB.svg")),
    ("1F517", include_bytes!("../../assets/tossface/u1F517.svg")),
    ("1F4CA", include_bytes!("../../assets/tossface/u1F4CA.svg")),
    ("1F9FE", include_bytes!("../../assets/tossface/u1F9FE.svg")),
    ("2699", include_bytes!("../../assets/tossface/u2699.svg")),
    ("1F50D", include_bytes!("../../assets/tossface/u1F50D.svg")),
    ("2601", include_bytes!("../../assets/tossface/u2601.svg")),
    ("1F5A5", include_bytes!("../../assets/tossface/u1F5A5.svg")),
    ("1F4BE", include_bytes!("../../assets/tossface/u1F4BE.svg")),
    ("1F310", include_bytes!("../../assets/tossface/u1F310.svg")),
    ("1F4BF", include_bytes!("../../assets/tossface/u1F4BF.svg")),
    ("1F5C2", include_bytes!("../../assets/tossface/u1F5C2.svg")),
    ("1F552", include_bytes!("../../assets/tossface/u1F552.svg")),
    ("2728", include_bytes!("../../assets/tossface/u2728.svg")),
    ("23F3", include_bytes!("../../assets/tossface/u23F3.svg")),
    ("26A0", include_bytes!("../../assets/tossface/u26A0.svg")),
    ("2705", include_bytes!("../../assets/tossface/u2705.svg")),
    ("1FAB6", include_bytes!("../../assets/tossface/u1FAB6.svg")),
    ("1F4A1", include_bytes!("../../assets/tossface/u1F4A1.svg")),
    ("1F4C5", include_bytes!("../../assets/tossface/u1F4C5.svg")),
    ("1F512", include_bytes!("../../assets/tossface/u1F512.svg")),
    ("1F6AB", include_bytes!("../../assets/tossface/u1F6AB.svg")),
    ("274C", include_bytes!("../../assets/tossface/u274C.svg")),
    ("26A1", include_bytes!("../../assets/tossface/u26A1.svg")),
    ("1F9F9", include_bytes!("../../assets/tossface/u1F9F9.svg")),
    ("1F4CC", include_bytes!("../../assets/tossface/u1F4CC.svg")),
    ("1F50E", include_bytes!("../../assets/tossface/u1F50E.svg")),
    ("1F4CB", include_bytes!("../../assets/tossface/u1F4CB.svg")),
    ("1F441", include_bytes!("../../assets/tossface/u1F441.svg")),
    ("1F3A8", include_bytes!("../../assets/tossface/u1F3A8.svg")),
    ("1F4D6", include_bytes!("../../assets/tossface/u1F4D6.svg")),
    ("1F4D1", include_bytes!("../../assets/tossface/u1F4D1.svg")),
    ("app", include_bytes!("../../assets/icon/feather-find.svg")),
];

pub struct Icons {
    tex: HashMap<(&'static str, u32), Option<TextureHandle>>,
}

impl Icons {
    pub fn new() -> Icons {
        Icons { tex: HashMap::new() }
    }

    /// 아이콘 (화면 픽셀 크기 `px`)
    pub fn get(&mut self, ctx: &egui::Context, code: &'static str, px: u32) -> Option<TextureHandle> {
        let px = px.clamp(8, 256);
        self.tex
            .entry((code, px))
            .or_insert_with(|| {
                let data = SVGS.iter().find(|(c, _)| *c == code)?.1;
                let img = rasterize(data, px)?;
                Some(ctx.load_texture(format!("tf-{code}-{px}"), img, TextureOptions::LINEAR))
            })
            .clone()
    }

    /// 아이콘을 사각형에 그림
    pub fn paint(&mut self, ui: &egui::Ui, code: &'static str, rect: egui::Rect) {
        let px = (rect.width() * ui.ctx().pixels_per_point()).round() as u32;
        if let Some(t) = self.get(ui.ctx(), code, px) {
            ui.painter().image(t.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
        }
    }
}

fn rasterize(svg: &[u8], px: u32) -> Option<ColorImage> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default()).ok()?;
    let size = tree.size();
    let mut pm = tiny_skia::Pixmap::new(px, px)?;
    let s = px as f32 / size.width().max(size.height());
    resvg::render(&tree, tiny_skia::Transform::from_scale(s, s), &mut pm.as_mut());
    Some(ColorImage::from_rgba_premultiplied([px as usize, px as usize], pm.data()))
}

/// 파일 종류에 맞는 아이콘
pub fn for_file(name: &str, is_dir: bool) -> &'static str {
    if is_dir {
        return "1F4C1";
    }
    let ext = name.rsplit_once('.').map(|x| x.1.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "hwp" | "hwpx" | "hwt" | "hwtx" | "hwpml" => "1F4D8",
        "doc" | "docx" | "dotx" | "rtf" | "odt" | "docm" => "1F4D1",
        "xls" | "xlsx" | "xlsm" | "xlsb" | "ods" | "cell" | "nxl" => "1F4D7",
        "csv" | "tsv" => "1F4CA",
        "ppt" | "pptx" | "pps" | "ppsx" | "potx" | "odp" | "show" | "key" => "1F4D9",
        "pdf" | "xps" | "oxps" => "1F4D5",
        "txt" | "md" | "markdown" | "log" | "ini" | "json" | "xml" | "yaml" | "yml" | "toml" => "1F4DD",
        "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "heic" | "heif" | "tif" | "tiff" | "svg" | "ico" | "raw"
        | "cr2" | "cr3" | "nef" | "arw" | "dng" | "avif" | "jfif" => "1F5BC",
        "psd" | "ai" => "1F3A8",
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "ts" | "mts" | "m2ts" | "mpg" | "mpeg"
        | "3gp" => "1F3AC",
        "mp3" | "wav" | "flac" | "aac" | "m4a" | "ogg" | "wma" | "opus" | "mid" | "midi" => "1F3B5",
        "zip" | "7z" | "rar" | "alz" | "egg" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "cab" | "iso" => "1F4E6",
        "exe" | "msi" | "bat" | "cmd" | "ps1" | "msix" | "appx" => "1F4BB",
        "lnk" | "url" | "appref-ms" => "1F517",
        "eml" | "msg" => "1F9FE",
        "epub" => "1F4D6",
        "dll" | "sys" | "tmp" | "dat" | "cache" | "mui" | "cat" => "2699",
        _ => "1F4C4",
    }
}
