//! 그림·스캔 PDF 글자 판독
//!
//! - 깃털 캡처가 판독해 둔 결과를 먼저 씀: 그림 안 기록(PNG iTXt `FeatherX:OCR`, JPG XMP `featherx:OCR`),
//!   깃털x 공용 그림 글자 색인(`%LOCALAPPDATA%\FeatherX\search\image-text.db`)
//! - 없으면 윈도에 들어 있는 글자 판독(Windows.Media.Ocr)으로 읽음 — 따로 설치할 것 없음
//! - 스캔 PDF는 글자가 없는 쪽만 윈도 PDF 기능(Windows.Data.Pdf)으로 그려 판독함
//!
//! 모두 작업 프로세스(`--extract`) 안에서 돌아감.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// 판독할 그림 확장자
pub const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "jfif", "bmp", "gif", "tif", "tiff", "webp", "heic", "heif"];

/// 너무 작은 그림(아이콘·단추)은 판독하지 않음
pub const MIN_IMAGE_BYTES: u64 = 20 * 1024;
/// 너무 큰 그림(사진 원본 등)은 판독하지 않음
pub const MAX_IMAGE_BYTES: u64 = 40 * 1024 * 1024;
/// 스캔 PDF에서 판독할 최대 쪽 수
pub const MAX_PDF_PAGES: usize = 80;

pub fn is_image_ext(ext: &str) -> bool {
    let e = ext.to_ascii_lowercase();
    IMAGE_EXTS.contains(&e.as_str())
}

// ───────────── 깃털 캡처가 남긴 판독 결과 ─────────────

const KEY_PNG: &[u8] = b"FeatherX:OCR";
const XMP_NS: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";

/// 그림 안에 기록된 판독 결과 → 글
pub fn embedded(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let json = match ext.as_str() {
        "png" => png_itxt(path, KEY_PNG)?,
        "jpg" | "jpeg" | "jfif" => jpg_xmp(path, "OCR")?,
        _ => return None,
    };
    words_to_text(&json)
}

/// PNG iTXt 덩어리에서 열쇠말에 맞는 글 (그림 자료는 읽지 않고 건너뜀)
fn png_itxt(path: &Path, key: &[u8]) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut sig = [0u8; 8];
    f.read_exact(&mut sig).ok()?;
    if sig != *b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    for _ in 0..100_000 {
        let mut h = [0u8; 8];
        f.read_exact(&mut h).ok()?;
        let len = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64;
        let ty = &h[4..8];
        if ty == b"IEND" {
            return None;
        }
        if ty == b"iTXt" && len <= 64 * 1024 * 1024 {
            let mut d = vec![0u8; len as usize];
            f.read_exact(&mut d).ok()?;
            f.seek(SeekFrom::Current(4)).ok()?;
            if let Some(t) = parse_itxt(&d, key) {
                return Some(t);
            }
            continue;
        }
        f.seek(SeekFrom::Current(len as i64 + 4)).ok()?;
    }
    None
}

fn parse_itxt(d: &[u8], key: &[u8]) -> Option<String> {
    let kend = d.iter().position(|&b| b == 0)?;
    if &d[..kend] != key {
        return None;
    }
    let mut i = kend + 1;
    let compressed = *d.get(i)? != 0;
    i += 2;
    // 언어 꼬리표, 번역된 열쇠말
    for _ in 0..2 {
        let z = d.get(i..)?.iter().position(|&b| b == 0)?;
        i += z + 1;
    }
    let body = d.get(i..)?;
    if compressed {
        let mut out = String::new();
        flate2::read::ZlibDecoder::new(body).take(32 * 1024 * 1024).read_to_string(&mut out).ok()?;
        Some(out)
    } else {
        String::from_utf8(body.to_vec()).ok()
    }
}

/// JPG XMP 안 `<featherx:NAME>…</featherx:NAME>`
fn jpg_xmp(path: &Path, name: &str) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut h = [0u8; 2];
    f.read_exact(&mut h).ok()?;
    if h != [0xFF, 0xD8] {
        return None;
    }
    for _ in 0..1000 {
        let mut m = [0u8; 4];
        f.read_exact(&mut m).ok()?;
        if m[0] != 0xFF || m[1] == 0xDA || m[1] == 0xD9 {
            return None;
        }
        let len = u16::from_be_bytes([m[2], m[3]]) as usize;
        if len < 2 {
            return None;
        }
        if m[1] == 0xE1 && len - 2 > XMP_NS.len() {
            let mut d = vec![0u8; len - 2];
            f.read_exact(&mut d).ok()?;
            if d.starts_with(XMP_NS) {
                let x = String::from_utf8_lossy(&d[XMP_NS.len()..]).into_owned();
                let open = format!("<featherx:{name}>");
                let close = format!("</featherx:{name}>");
                let s = x.find(&open)? + open.len();
                let e = s + x[s..].find(&close)?;
                return Some(xml_unescape(&x[s..e]));
            }
            continue;
        }
        f.seek(SeekFrom::Current(len as i64 - 2)).ok()?;
    }
    None
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// 낱말 좌표 JSON `{"v":1,"lang":"ko","w":[[l,t,r,b,line,"낱말"],…]}` → 줄마다 한 줄
pub fn words_to_text(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let words = v.get("w")?.as_array()?;
    let mut out = String::new();
    let mut cur_line: Option<i64> = None;
    for w in words {
        let a = w.as_array()?;
        let line = a.get(4).and_then(|x| x.as_i64()).unwrap_or(0);
        let t = a.get(5).and_then(|x| x.as_str()).unwrap_or("");
        if t.is_empty() {
            continue;
        }
        match cur_line {
            Some(l) if l == line => out.push(' '),
            Some(_) => out.push('\n'),
            None => {}
        }
        cur_line = Some(line);
        out.push_str(t);
    }
    Some(out)
}

/// 깃털x 공용 그림 글자 색인에서 찾음 (크기·고친 시각이 같을 때만)
pub fn from_shared_index(path: &str, size: u64, mtime_secs: u32) -> Option<String> {
    let db = shared_index_path()?;
    if !db.exists() {
        return None;
    }
    let conn = rusqlite::Connection::open_with_flags(
        &db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    conn.busy_timeout(std::time::Duration::from_secs(3)).ok()?;
    let (text, sz, mt): (String, i64, i64) = conn
        .query_row(
            "SELECT text, size, mtime FROM images WHERE path = ?1 COLLATE NOCASE AND ocr_state = 1",
            [path],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok()?;
    let secs = mt.div_euclid(1000);
    if sz as u64 != size || (secs - mtime_secs as i64).abs() > 2 {
        return None;
    }
    Some(text)
}

/// 공용 색인에서 판독이 끝난 그림 목록 (경로, 크기, 고친 시각 밀리초)과 지금 상태 — 지난번(`last`)과 같으면 None
pub fn shared_index_done(last: (i64, i64, i64)) -> Option<((i64, i64, i64), Vec<(String, u64, i64)>)> {
    let db = shared_index_path()?;
    if !db.exists() {
        return None;
    }
    let conn = rusqlite::Connection::open_with_flags(
        &db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    conn.busy_timeout(std::time::Duration::from_secs(3)).ok()?;
    // 바뀐 것이 없으면 바로 끝 (개수·가장 큰 번호·고친 시각 합)
    let now: (i64, i64, i64) = conn
        .query_row("SELECT count(*), coalesce(max(id), 0), coalesce(sum(mtime % 1000000007), 0) FROM images WHERE ocr_state = 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .ok()?;
    if now == last {
        return None;
    }
    let mut st = conn.prepare("SELECT path, size, mtime FROM images WHERE ocr_state = 1 AND length(text) > 0").ok()?;
    let rows: Vec<(String, u64, i64)> = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as u64, r.get::<_, i64>(2)?)))
        .ok()?
        .flatten()
        .collect();
    Some((now, rows))
}

// ───────────── 그림 미리보기용: 낱말 자리와 찍을 때 정보 ─────────────

/// 판독한 낱말 하나 (그림 점 좌표)
#[derive(Clone, Debug, PartialEq)]
pub struct WordBox {
    pub l: f32,
    pub t: f32,
    pub r: f32,
    pub b: f32,
    pub line: i64,
    pub text: String,
}

/// 깃털 캡처가 남긴 정보 — 낱말 자리(형광펜용), 앱·창 제목·주소·찍은 때
#[derive(Clone, Debug, Default)]
pub struct CaptureData {
    pub words: Vec<WordBox>,
    pub app: String,
    pub title: String,
    pub url: String,
    /// 찍은 때 (유닉스 밀리초, 모르면 0)
    pub time_ms: i64,
    /// 깃털 캡처가 찍은 그림인지 (출처 기록이 있음)
    pub from_capture: bool,
}

/// 낱말 좌표 JSON → 낱말 목록
pub fn parse_words(json: &str) -> Vec<WordBox> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return Vec::new() };
    let Some(ws) = v.get("w").and_then(|w| w.as_array()) else { return Vec::new() };
    ws.iter()
        .filter_map(|w| {
            let a = w.as_array()?;
            let n = |i: usize| a.get(i).and_then(|x| x.as_f64()).unwrap_or(0.0) as f32;
            let text = a.get(5)?.as_str()?.to_string();
            if text.is_empty() {
                return None;
            }
            Some(WordBox { l: n(0), t: n(1), r: n(2), b: n(3), line: a.get(4).and_then(|x| x.as_i64()).unwrap_or(0), text })
        })
        .collect()
}

/// 낱말 목록 → 깃털 캡처와 같은 꼴의 JSON (없으면 None)
#[cfg_attr(not(windows), allow(dead_code))]
pub fn words_json(lang: &str, words: &[WordBox]) -> Option<String> {
    if words.is_empty() {
        return None;
    }
    let w: Vec<serde_json::Value> = words
        .iter()
        .map(|w| serde_json::json!([w.l.round() as i64, w.t.round() as i64, w.r.round() as i64, w.b.round() as i64, w.line, w.text]))
        .collect();
    Some(serde_json::json!({"v": 1, "lang": lang, "w": w}).to_string())
}

fn apply_source(d: &mut CaptureData, json: &str) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return };
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    d.app = s("app");
    d.title = s("title");
    d.url = s("url");
    d.time_ms = v.get("time").and_then(|x| x.as_i64()).unwrap_or(0);
    d.from_capture = true;
}

/// 그림 안 기록 → 공용 색인 순으로 찾음. 둘 다 없으면 None (깃털파인더가 스스로 판독한 그림 등)
pub fn capture_data(path: &Path) -> Option<CaptureData> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let mut d = CaptureData::default();
    let (ocr, src) = match ext.as_str() {
        "png" => (png_itxt(path, KEY_PNG), png_itxt(path, b"FeatherX:Source")),
        "jpg" | "jpeg" | "jfif" => (jpg_xmp(path, "OCR"), jpg_xmp(path, "Source")),
        _ => (None, None),
    };
    if let Some(j) = &src {
        apply_source(&mut d, j);
    }
    if let Some(j) = &ocr {
        d.words = parse_words(j);
    }
    if d.words.is_empty() || !d.from_capture {
        if let Some(s) = shared_index_row(path) {
            if d.words.is_empty() {
                d.words = s.words;
            }
            if !d.from_capture {
                d.app = s.app;
                d.title = s.title;
                d.url = s.url;
                d.time_ms = s.time_ms;
                d.from_capture = s.from_capture;
            }
        }
    }
    if d.words.is_empty() && !d.from_capture {
        return None;
    }
    Some(d)
}

/// 공용 색인의 한 줄 (크기·고친 시각이 파일과 같을 때만 — 다르면 낱말 자리가 맞지 않음)
fn shared_index_row(path: &Path) -> Option<CaptureData> {
    let db = shared_index_path()?;
    if !db.exists() {
        return None;
    }
    let md = std::fs::metadata(path).ok()?;
    let mt = md.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
    let conn = rusqlite::Connection::open_with_flags(
        &db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    conn.busy_timeout(std::time::Duration::from_secs(2)).ok()?;
    let (words, app, title, url, at, src, sz, mtime, state): (String, String, String, String, i64, String, i64, i64, i64) = conn
        .query_row(
            "SELECT words, app, title, url, captured_at, source, size, mtime, ocr_state FROM images WHERE path = ?1 COLLATE NOCASE",
            [path.to_string_lossy()],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(6)?.unwrap_or(-1),
                    r.get::<_, Option<i64>>(7)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(8)?.unwrap_or(0),
                ))
            },
        )
        .ok()?;
    let same = sz as u64 == md.len() && (mtime.div_euclid(1000) - mt).abs() <= 2;
    Some(CaptureData {
        words: if state == 1 && same { parse_words(&words) } else { Vec::new() },
        app,
        title,
        url,
        time_ms: at,
        // 깃털 캡처가 찍은 것 (폴더에서 찾아 판독만 한 그림은 'folder')
        from_capture: src.starts_with("feather-capture"),
    })
}

fn shared_index_path() -> Option<std::path::PathBuf> {
    if let Ok(p) = std::env::var("FF_IMAGE_INDEX") {
        return Some(p.into());
    }
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(Path::new(&base).join("FeatherX").join("search").join("image-text.db"))
}

// ───────────── 윈도 글자 판독 ─────────────

#[cfg(windows)]
mod win {
    use std::time::Instant;
    use windows::core::HSTRING;
    use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{
        BitmapAlphaMode, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat, BitmapTransform,
        ColorManagementMode, ExifOrientationMode, SoftwareBitmap,
    };
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::InMemoryRandomAccessStream;
    use windows::Storage::{FileAccessMode, StorageFile};

    fn err(e: windows::core::Error) -> String {
        format!("판독 실패: {}", e.message())
    }

    pub fn init() {
        use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        unsafe {
            CoInitializeEx(std::ptr::null(), COINIT_MULTITHREADED as u32);
        }
    }

    /// 한국어 판독기 (없으면 사용자 언어)
    pub fn engine() -> Option<OcrEngine> {
        for tag in ["ko", "ko-KR"] {
            if let Ok(lang) = Language::CreateLanguage(&HSTRING::from(tag)) {
                if OcrEngine::IsLanguageSupported(&lang).unwrap_or(false) {
                    if let Ok(e) = OcrEngine::TryCreateFromLanguage(&lang) {
                        return Some(e);
                    }
                }
            }
        }
        OcrEngine::TryCreateFromUserProfileLanguages().ok()
    }

    pub fn language() -> Option<String> {
        let e = engine()?;
        e.RecognizerLanguage().ok()?.LanguageTag().ok().map(|s| s.to_string_lossy())
    }

    fn max_dim() -> u32 {
        OcrEngine::MaxImageDimension().ok().filter(|&d| d >= 1000).unwrap_or(2600)
    }

    fn recognize_bitmap(eng: &OcrEngine, sb: &SoftwareBitmap) -> Result<String, String> {
        recognize_words(eng, sb, 1.0, false).map(|(t, _)| t)
    }

    /// 판독 + (원하면) 낱말 자리. k: 판독한 그림 / 원본 배율 — 자리는 원본 좌표로 되돌림
    fn recognize_words(eng: &OcrEngine, sb: &SoftwareBitmap, k: f64, want: bool) -> Result<(String, Vec<super::WordBox>), String> {
        let res = eng.RecognizeAsync(sb).map_err(err)?.join().map_err(err)?;
        let lines = res.Lines().map_err(err)?;
        let n = lines.Size().map_err(err)?;
        let mut out = String::new();
        let mut words = Vec::new();
        let k = if k > 0.0 { k } else { 1.0 };
        for i in 0..n {
            let line = lines.GetAt(i).map_err(err)?;
            let t = line.Text().map_err(err)?.to_string_lossy();
            if !t.trim().is_empty() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(t.trim());
            }
            if want {
                if let Ok(ws) = line.Words() {
                    let m = ws.Size().unwrap_or(0);
                    for j in 0..m {
                        let Ok(w) = ws.GetAt(j) else { continue };
                        let (Ok(r), Ok(tx)) = (w.BoundingRect(), w.Text()) else { continue };
                        let text = tx.to_string_lossy();
                        if text.trim().is_empty() {
                            continue;
                        }
                        let f = |v: f32| (v as f64 / k) as f32;
                        words.push(super::WordBox { l: f(r.X), t: f(r.Y), r: f(r.X + r.Width), b: f(r.Y + r.Height), line: i as i64, text });
                    }
                }
            }
        }
        Ok((out, words))
    }

    /// 판독에 알맞은 배율: 너무 크면 줄이고, 작은 화면 그림은 두 배로 키움
    fn scale_for(w: u32, h: u32, maxd: u32) -> f64 {
        let big = w.max(h) as f64;
        if big > maxd as f64 {
            maxd as f64 / big
        } else if big < 1400.0 && big * 2.0 <= maxd as f64 {
            2.0
        } else {
            1.0
        }
    }

    fn decode(decoder: &BitmapDecoder, maxd: u32) -> Result<Option<SoftwareBitmap>, String> {
        let w = decoder.PixelWidth().map_err(err)?;
        let h = decoder.PixelHeight().map_err(err)?;
        if w.min(h) < 80 {
            return Ok(None);
        }
        let s = scale_for(w, h, maxd);
        let tf = BitmapTransform::new().map_err(err)?;
        if (s - 1.0).abs() > 1e-6 {
            tf.SetScaledWidth(((w as f64 * s).round() as u32).max(1)).map_err(err)?;
            tf.SetScaledHeight(((h as f64 * s).round() as u32).max(1)).map_err(err)?;
            tf.SetInterpolationMode(BitmapInterpolationMode::Fant).map_err(err)?;
        }
        let sb = decoder
            .GetSoftwareBitmapTransformedAsync(
                BitmapPixelFormat::Bgra8,
                BitmapAlphaMode::Premultiplied,
                &tf,
                ExifOrientationMode::RespectExifOrientation,
                ColorManagementMode::DoNotColorManage,
            )
            .map_err(err)?
            .join()
            .map_err(err)?;
        Ok(Some(sb))
    }

    pub fn image(path: &str) -> Result<(String, Vec<super::WordBox>), String> {
        let eng = engine().ok_or_else(|| NO_ENGINE.to_string())?;
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path)).map_err(err)?.join().map_err(err)?;
        let stream = file.OpenAsync(FileAccessMode::Read).map_err(err)?.join().map_err(err)?;
        let decoder = BitmapDecoder::CreateAsync(&stream).map_err(err)?.join().map_err(err)?;
        match decode(&decoder, max_dim())? {
            Some(sb) => {
                // 판독은 줄이거나 키운 그림으로 — 낱말 자리는 원본(회전 반영) 좌표로 되돌림
                let ow = decoder.OrientedPixelWidth().or_else(|_| decoder.PixelWidth()).unwrap_or(0);
                let k = if ow > 0 { sb.PixelWidth().unwrap_or(ow as i32) as f64 / ow as f64 } else { 1.0 };
                recognize_words(&eng, &sb, k, true)
            }
            None => Ok((String::new(), Vec::new())),
        }
    }

    /// PDF의 주어진 쪽(0부터)만 그려서 판독. 시간이 다 되면 거기까지
    pub fn pdf_pages(path: &str, pages: &[u32], deadline: Instant) -> Result<Vec<(u32, String)>, String> {
        let eng = engine().ok_or_else(|| NO_ENGINE.to_string())?;
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path)).map_err(err)?.join().map_err(err)?;
        let doc = PdfDocument::LoadFromFileAsync(&file).map_err(err)?.join().map_err(err)?;
        let count = doc.PageCount().map_err(err)?;
        let maxd = max_dim();
        let mut out = Vec::new();
        for &p in pages {
            if p >= count || Instant::now() > deadline {
                break;
            }
            let page = doc.GetPage(p).map_err(err)?;
            let size = page.Size().map_err(err)?;
            // 쪽 너비를 약 200dpi로 (A4 → 1650점 안팎), 판독기 한도 안에서
            let (pw, ph) = (size.Width.max(1.0) as f64, size.Height.max(1.0) as f64);
            let mut w = (pw * 200.0 / 96.0).clamp(800.0, 2400.0);
            if w * ph / pw > maxd as f64 {
                w = maxd as f64 * pw / ph;
            }
            if w > maxd as f64 {
                w = maxd as f64;
            }
            let opts = PdfPageRenderOptions::new().map_err(err)?;
            opts.SetDestinationWidth(w.round() as u32).map_err(err)?;
            let ms = InMemoryRandomAccessStream::new().map_err(err)?;
            page.RenderWithOptionsToStreamAsync(&ms, &opts).map_err(err)?.join().map_err(err)?;
            ms.Seek(0).map_err(err)?;
            let decoder = BitmapDecoder::CreateAsync(&ms).map_err(err)?.join().map_err(err)?;
            let sb = decoder
                .GetSoftwareBitmapConvertedAsync(BitmapPixelFormat::Bgra8, BitmapAlphaMode::Premultiplied)
                .map_err(err)?
                .join()
                .map_err(err)?;
            let t = recognize_bitmap(&eng, &sb)?;
            out.push((p, t));
        }
        Ok(out)
    }

    pub const NO_ENGINE: &str = "윈도에 글자 판독 언어가 없음";
}

/// 글자 판독을 쓸 수 있으면 판독 언어 (예: "ko")
pub fn language() -> Option<String> {
    #[cfg(windows)]
    {
        win::init();
        win::language()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// 판독기가 없을 때 돌려주는 오류 글
pub fn no_engine_msg() -> &'static str {
    #[cfg(windows)]
    {
        win::NO_ENGINE
    }
    #[cfg(not(windows))]
    {
        "이 운영체제에서는 글자 판독을 지원하지 않음"
    }
}

/// 그림 한 장 판독 → (글자, 낱말 자리 JSON — 결과 미리보기의 형광펜용)
pub fn image(path: &Path) -> Result<(String, Option<String>), String> {
    #[cfg(windows)]
    {
        win::init();
        let p = path.to_string_lossy();
        let p = p.strip_prefix(r"\\?\").unwrap_or(&p);
        let lang = win::language().unwrap_or_default();
        win::image(p).map(|(t, w)| (t, words_json(&lang, &w)))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err(no_engine_msg().into())
    }
}

/// 스캔 PDF: 글자가 없는 쪽만 판독해 원래 글과 쪽 순서대로 합침
pub fn pdf(path: &Path, budget: std::time::Duration) -> Result<String, String> {
    let pages = super::pdf::extract_pages(path)?;
    let todo: Vec<u32> = pages
        .iter()
        .enumerate()
        .filter(|(_, t)| needs_ocr(t))
        .map(|(i, _)| i as u32)
        .take(MAX_PDF_PAGES)
        .collect();
    if todo.is_empty() {
        return Ok(pages.join("\n"));
    }
    #[cfg(not(windows))]
    {
        let _ = budget;
        Err(no_engine_msg().to_string())
    }
    #[cfg(windows)]
    {
        win::init();
        let p = path.to_string_lossy();
        let p = p.strip_prefix(r"\\?\").unwrap_or(&p).to_string();
        let read = win::pdf_pages(&p, &todo, std::time::Instant::now() + budget)?;
        Ok(merge_pages(pages, read))
    }
}

/// 판독한 쪽 글을 원래 쪽 자리에 넣고 이어 붙임
#[cfg_attr(not(windows), allow(dead_code))]
fn merge_pages(mut pages: Vec<String>, read: Vec<(u32, String)>) -> String {
    for (i, t) in read {
        if let Some(slot) = pages.get_mut(i as usize) {
            if !slot.trim().is_empty() {
                slot.push('\n');
            }
            slot.push_str(&t);
        }
    }
    pages.join("\n")
}

/// 이 쪽이 그림뿐인가 (글자가 거의 없음)
pub fn needs_ocr(page_text: &str) -> bool {
    page_text.chars().filter(|c| !c.is_whitespace()).count() < 8
}

/// 스캔 PDF인가: 글자 없는 쪽이 있고, 전체 글이 적거나 그런 쪽이 30% 넘음
pub fn pdf_is_scanned(pages: &[String]) -> bool {
    if pages.is_empty() {
        return false;
    }
    let empty = pages.iter().filter(|p| needs_ocr(p)).count();
    if empty == 0 {
        return false;
    }
    let chars: usize = pages.iter().map(|p| p.chars().filter(|c| !c.is_whitespace()).count()).sum();
    chars < 200 || empty * 10 >= pages.len() * 3
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_json() {
        let j = r#"{"v":1,"lang":"ko","w":[[1,2,3,4,0,"사업"],[5,2,9,4,0,"계획서"],[1,8,3,9,1,"SEED"],[4,8,6,9,1,"LAB"]]}"#;
        assert_eq!(words_to_text(j).unwrap(), "사업 계획서\nSEED LAB");
        assert!(words_to_text("이상한 글").is_none());
    }

    fn png_with_itxt(key: &str, text: &str) -> Vec<u8> {
        fn chunk(out: &mut Vec<u8>, ty: &[u8], d: &[u8]) {
            out.extend_from_slice(&(d.len() as u32).to_be_bytes());
            out.extend_from_slice(ty);
            out.extend_from_slice(d);
            out.extend_from_slice(&[0, 0, 0, 0]);
        }
        let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
        chunk(&mut v, b"IHDR", &[0; 13]);
        chunk(&mut v, b"IDAT", &[1, 2, 3, 4, 5]);
        let mut d = key.as_bytes().to_vec();
        d.extend_from_slice(&[0, 0, 0, 0, 0]);
        d.extend_from_slice(text.as_bytes());
        chunk(&mut v, b"iTXt", &d);
        chunk(&mut v, b"IEND", &[]);
        v
    }

    #[test]
    fn embedded_png_and_jpg() {
        let dir = std::env::temp_dir().join(format!("ffocr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let j = r#"{"v":1,"lang":"ko","w":[[0,0,1,1,0,"운영"],[0,0,1,1,0,"계획"]]}"#;
        let png = dir.join("a.png");
        std::fs::write(&png, png_with_itxt("FeatherX:OCR", j)).unwrap();
        assert_eq!(embedded(&png).unwrap(), "운영 계획");
        let other = dir.join("b.png");
        std::fs::write(&other, png_with_itxt("Comment", "x")).unwrap();
        assert!(embedded(&other).is_none());
        // JPG: SOI, APP1(XMP), SOS
        let esc = j.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
        let x = format!("<x:xmpmeta><rdf:RDF><rdf:Description><featherx:OCR>{esc}</featherx:OCR></rdf:Description></rdf:RDF></x:xmpmeta>");
        let mut payload = XMP_NS.to_vec();
        payload.extend_from_slice(x.as_bytes());
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0, 0xFF, 0xE1];
        jpg.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        jpg.extend_from_slice(&payload);
        jpg.extend_from_slice(&[0xFF, 0xDA, 0, 2, 9, 9, 9]);
        let jp = dir.join("c.jpg");
        std::fs::write(&jp, jpg).unwrap();
        assert_eq!(embedded(&jp).unwrap(), "운영 계획");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn capture_data_from_png() {
        let dir = std::env::temp_dir().join(format!("ffcap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 깃털 캡처가 쓰는 꼴: 판독 결과와 출처를 iTXt 두 덩어리로
        let j = r#"{"v":1,"lang":"ko","w":[[10,20,60,40,0,"사업"],[64,20,130,40,0,"계획서"],[10,50,50,70,1,"SEED"],[56,50,90,70,1,"LAB"]]}"#;
        let src = r#"{"v":1,"source":"feather-capture","app":"chrome","title":"사업 \"계획\"","url":"https://a.kr/x?b=1&c=2","time":1765000000000}"#;
        let mut v = png_with_itxt("FeatherX:OCR", j);
        let extra = png_with_itxt("FeatherX:Source", src);
        // 두 번째 그림의 iTXt 덩어리만 떼어 첫 그림의 IEND 앞에 넣음
        let start = extra.windows(4).position(|w| w == b"iTXt").unwrap() - 4;
        let end = extra.windows(4).position(|w| w == b"IEND").unwrap() - 4;
        let at = v.windows(4).position(|w| w == b"IEND").unwrap() - 4;
        v.splice(at..at, extra[start..end].iter().copied());
        let png = dir.join("cap.png");
        std::fs::write(&png, &v).unwrap();
        let d = capture_data(&png).unwrap();
        assert_eq!(d.words.len(), 4);
        assert_eq!(d.words[1], WordBox { l: 64.0, t: 20.0, r: 130.0, b: 40.0, line: 0, text: "계획서".into() });
        assert!(d.from_capture);
        assert_eq!(d.app, "chrome");
        assert_eq!(d.title, "사업 \"계획\"");
        assert_eq!(d.url, "https://a.kr/x?b=1&c=2");
        assert_eq!(d.time_ms, 1765000000000);
        // 기록이 없는 그림
        let plain = dir.join("plain.png");
        std::fs::write(&plain, png_with_itxt("Comment", "x")).unwrap();
        assert!(capture_data(&plain).is_none());
        assert!(parse_words("[]").is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn words_json_roundtrip() {
        let w = vec![
            WordBox { l: 10.4, t: 20.0, r: 60.6, b: 40.0, line: 0, text: "따옴표\"와 역빗금\\".into() },
            WordBox { l: 1.0, t: 2.0, r: 3.0, b: 4.0, line: 1, text: "SEED".into() },
        ];
        let j = super::words_json("ko", &w).unwrap();
        let back = parse_words(&j);
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].text, w[0].text);
        assert_eq!((back[0].l, back[0].r), (10.0, 61.0));
        assert_eq!(words_to_text(&j).unwrap(), "따옴표\"와 역빗금\\\nSEED");
        assert!(super::words_json("ko", &[]).is_none());
    }

    #[test]
    fn merge() {
        let pages = vec!["첫 쪽 글".to_string(), String::new(), "셋째 쪽".to_string()];
        let t = merge_pages(pages, vec![(1, "판독한 둘째 쪽".into()), (9, "없는 쪽".into())]);
        assert_eq!(t, "첫 쪽 글\n판독한 둘째 쪽\n셋째 쪽");
    }

    #[test]
    fn scanned_detection() {
        let a = vec!["".to_string(), " ".to_string()];
        assert!(pdf_is_scanned(&a));
        let b = vec!["본문이 충분히 많은 쪽입니다. ".repeat(20), "".to_string(), "또 많은 글".repeat(30)];
        assert!(pdf_is_scanned(&b), "3쪽 중 1쪽(33%)이 그림");
        let c: Vec<String> = (0..10).map(|i| if i == 0 { String::new() } else { "글자가 있는 쪽 ".repeat(30) }).collect();
        assert!(!pdf_is_scanned(&c), "표지 한 쪽만 그림");
        assert!(!pdf_is_scanned(&[]));
    }
}
