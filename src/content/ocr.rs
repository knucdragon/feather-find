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

/// 너무 작은 그림(아이콘·단추)은 판독하지 않음 — 깃털 캡처가 읽어 둔 것만 가져옴
pub const MIN_IMAGE_BYTES: u64 = 20 * 1024;
/// 이보다 작으면 아예 보지 않음 (한 줄짜리 작은 캡처도 1KB는 넘음)
pub const TINY_IMAGE_BYTES: u64 = 512;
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

/// 깃털 캡처가 읽어 둔 글자: 그림 안 기록 → 공용 색인 (파일이 그대로일 때만)
pub fn from_capture(path: &Path) -> Option<String> {
    if let Some(t) = embedded(path) {
        return Some(t);
    }
    let md = std::fs::metadata(path).ok()?;
    let mt = md.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as u32;
    from_shared_index(&path.to_string_lossy(), md.len(), mt)
}

/// 깃털x 공용 그림 글자 색인에서 찾음 (크기·고친 시각이 같을 때만)
pub fn from_shared_index(path: &str, size: u64, mtime_secs: u32) -> Option<String> {
    let r = shared_lookup(path, size, mtime_secs as i64)?;
    (r.state == 1 && r.same).then_some(r.text)
}

/// 공용 색인의 한 줄
struct SharedRow {
    text: String,
    words: String,
    app: String,
    title: String,
    url: String,
    captured_at: i64,
    source: String,
    state: i64,
    /// 크기·고친 시각이 지금 파일과 같음 (다르면 글자·낱말 자리를 쓰지 않음)
    same: bool,
}

const SHARED_COLS: &str = "text, words, app, title, url, captured_at, source, size, mtime, ocr_state, path";

fn shared_row(r: &rusqlite::Row) -> rusqlite::Result<(SharedRow, i64, i64, String)> {
    let s = |i: usize| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(i)?.unwrap_or_default()) };
    Ok((
        SharedRow {
            text: s(0)?,
            words: s(1)?,
            app: s(2)?,
            title: s(3)?,
            url: s(4)?,
            captured_at: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
            source: s(6)?,
            state: r.get::<_, Option<i64>>(9)?.unwrap_or(0),
            same: false,
        },
        r.get::<_, Option<i64>>(7)?.unwrap_or(-1),
        r.get::<_, Option<i64>>(8)?.unwrap_or(0),
        s(10)?,
    ))
}

/// 공용 색인에서 그림 찾기: 같은 경로 → 없으면 같은 이름·크기·고친 시각
/// (깃털 캡처가 짧은 이름(8.3)으로 기록했거나, 캡처를 다른 폴더로 옮긴 경우)
fn shared_lookup(path: &str, size: u64, mtime_secs: i64) -> Option<SharedRow> {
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
    let same = |sz: i64, mt: i64| sz >= 0 && sz as u64 == size && (mt.div_euclid(1000) - mtime_secs).abs() <= 2;
    let exact = conn
        .query_row(&format!("SELECT {SHARED_COLS} FROM images WHERE path = ?1 COLLATE NOCASE"), [path], shared_row)
        .ok();
    if let Some((mut r, sz, mt, _)) = exact {
        r.same = same(sz, mt);
        return Some(r);
    }
    let name = path.rsplit(['\\', '/']).next().filter(|n| !n.is_empty())?;
    let pat = format!("%{}", name.replace('!', "!!").replace('%', "!%").replace('_', "!_"));
    let mut st = conn
        .prepare(&format!("SELECT {SHARED_COLS} FROM images WHERE path LIKE ?1 ESCAPE '!' AND size = ?2 LIMIT 50"))
        .ok()?;
    let rows = st.query_map(rusqlite::params![pat, size as i64], shared_row).ok()?;
    let lname = name.to_lowercase();
    for (mut r, sz, mt, p) in rows.flatten() {
        let pn = p.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
        if pn == lname && same(sz, mt) {
            r.same = true;
            return Some(r);
        }
    }
    None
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

/// 공용 색인의 정보 (낱말 자리는 크기·고친 시각이 파일과 같을 때만 — 다르면 자리가 맞지 않음)
fn shared_index_row(path: &Path) -> Option<CaptureData> {
    let md = std::fs::metadata(path).ok()?;
    let mt = md.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
    let r = shared_lookup(&path.to_string_lossy(), md.len(), mt)?;
    Some(CaptureData {
        words: if r.state == 1 && r.same { parse_words(&r.words) } else { Vec::new() },
        app: r.app,
        title: r.title,
        url: r.url,
        time_ms: r.captured_at,
        // 깃털 캡처가 찍은 것 (폴더에서 찾아 판독만 한 그림은 'folder')
        from_capture: r.source.starts_with("feather-capture"),
    })
}

/// FF_IMAGE_INDEX 를 바꾸는 시험끼리 겹치지 않게 (엔진 시험도 함께 씀)
#[cfg(test)]
pub static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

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

    use super::TEST_ENV_LOCK as ENV_LOCK;

    /// 깃털 캡처 0.1.6이 윈도에서 실제로 만든 PNG·JPG·공용 색인 (tests/fixtures/capture)
    #[test]
    fn real_capture_files() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/capture");
        let dir = std::env::temp_dir().join(format!("ffreal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("2026-12-08_024943_interop (2).png");
        let jpg = dir.join("2026-12-08_024943_interop (2).jpg");
        let bmp = dir.join("2026-12-08_024943_interop (2).bmp");
        let db = dir.join("image-text.db");
        for f in [&png, &jpg, &db] {
            std::fs::copy(src.join(f.file_name().unwrap()), f).unwrap();
        }
        // BMP는 같은 크기 파일만 (그림 안 기록이 없어 공용 색인으로만 찾음)
        std::fs::File::create(&bmp).unwrap().set_len(1_728_054).unwrap();
        // 고친 시각을 색인에 적힌 값으로 (내려받으며 바뀜)
        let set_mtime = |p: &Path, ms: i64| {
            let t = std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms as u64);
            std::fs::OpenOptions::new().write(true).open(p).unwrap().set_modified(t).unwrap();
        };
        {
            let c = rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            for f in [&png, &jpg, &bmp] {
                let name = f.file_name().unwrap().to_string_lossy().to_string();
                let mt: i64 = c
                    .query_row("SELECT mtime FROM images WHERE path LIKE ?1", [format!("%{name}")], |r| r.get(0))
                    .unwrap();
                set_mtime(f, mt);
            }
        }
        // 그림 안 기록
        for f in [&png, &jpg] {
            let t = embedded(f).unwrap();
            assert!(t.contains("FEATHER CAPTURE 2026"), "{t}");
            assert!(t.contains("123456-01-234567"), "{t}");
            let d = capture_data(f).unwrap();
            assert!(d.words.len() >= 10, "{}", d.words.len());
            assert!(d.from_capture);
            assert_eq!(d.app, "interop");
            let fmt = if f == &png { "PNG" } else { "JPG" };
            assert_eq!(d.title, format!("연동 표본 {fmt} \"따옴표\" & <꺾쇠>"));
            assert_eq!(d.url, "https://featherx.example/capture");
            assert!(d.time_ms > 1_700_000_000_000);
            // 낱말 자리가 그림(960×600) 안
            assert!(d.words.iter().all(|w| w.l >= 0.0 && w.r <= 960.0 && w.t >= 0.0 && w.b <= 600.0 && w.l < w.r && w.t < w.b));
        }
        std::env::set_var("FF_IMAGE_INDEX", &db);
        // 공용 색인: 색인에는 짧은 이름(C:\Users\RUNNER~1\…)으로 적혀 있음 → 이름·크기·시각으로 찾음
        let md = std::fs::metadata(&bmp).unwrap();
        let mt = md.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as u32;
        let t = from_shared_index(&bmp.to_string_lossy(), md.len(), mt).unwrap();
        assert!(t.contains("FEATHER CAPTURE 2026"), "{t}");
        assert!(from_shared_index(&bmp.to_string_lossy(), md.len(), mt + 60).is_none(), "고친 시각이 다르면 쓰지 않음");
        assert!(from_shared_index(&bmp.to_string_lossy(), md.len() - 1, mt).is_none(), "크기가 다르면 쓰지 않음");
        let d = capture_data(&bmp).unwrap();
        assert!(d.words.len() >= 10 && d.from_capture && d.app == "interop");
        assert_eq!(d.title, "연동 표본 BMP \"따옴표\" & <꺾쇠>");
        // 작업 프로세스가 쓰는 길: 그림 안 기록 → 공용 색인
        assert!(from_capture(&bmp).unwrap().contains("FEATHER"));
        assert!(from_capture(&png).unwrap().contains("FEATHER"));
        // 판독 전(ocr_state=0)인 줄은 쓰지 않음: 같은 폴더의 selftest 캡처
        let pending = dir.join("2026-12-08_024942_selftest (2).png");
        std::fs::File::create(&pending).unwrap().set_len(41_141).unwrap();
        set_mtime(&pending, 1_796_698_182_837);
        assert!(capture_data(&pending).map(|d| d.words.is_empty()).unwrap_or(true));
        assert!(from_capture(&pending).is_none());
        std::env::remove_var("FF_IMAGE_INDEX");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 깃털 캡처의 공용 색인과 똑같이 만든 DB (WAL·FTS5 trigram·트리거, index.cpp 그대로) — 닫아서 -wal·-shm 이 없는 상태로 읽기
    #[test]
    fn shared_index_like_capture() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("ffshared-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("image-text.db");
        let img = dir.join("캡처 2026-12-08.png");
        std::fs::write(&img, png_with_itxt("FeatherX:Source", r#"{"v":1,"source":"feather-capture/steps","app":"hwp","title":"","url":"","time":1}"#)).unwrap();
        let md = std::fs::metadata(&img).unwrap();
        let mt_ms = md.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        {
            let c = rusqlite::Connection::open(&db).unwrap();
            c.execute_batch(
                "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
                 CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT);
                 CREATE TABLE IF NOT EXISTS images(
                  id INTEGER PRIMARY KEY,
                  path TEXT NOT NULL UNIQUE COLLATE NOCASE,
                  size INTEGER DEFAULT 0, mtime INTEGER DEFAULT 0,
                  width INTEGER DEFAULT 0, height INTEGER DEFAULT 0,
                  captured_at INTEGER DEFAULT 0,
                  app TEXT DEFAULT '', title TEXT DEFAULT '', url TEXT DEFAULT '', source TEXT DEFAULT '',
                  ocr_state INTEGER DEFAULT 0, ocr_lang TEXT DEFAULT '',
                  text TEXT DEFAULT '', words TEXT DEFAULT '',
                  original TEXT DEFAULT '', sha256 TEXT DEFAULT '');
                 CREATE VIRTUAL TABLE IF NOT EXISTS images_fts USING fts5(
                  text, title, app, url, path, content='images', content_rowid='id', tokenize='trigram');
                 CREATE TRIGGER IF NOT EXISTS images_ai AFTER INSERT ON images BEGIN
                  INSERT INTO images_fts(rowid,text,title,app,url,path) VALUES(new.id,new.text,new.title,new.app,new.url,new.path);
                 END;
                 CREATE TRIGGER IF NOT EXISTS images_au AFTER UPDATE OF text,title,app,url,path ON images BEGIN
                  INSERT INTO images_fts(images_fts,rowid,text,title,app,url,path) VALUES('delete',old.id,old.text,old.title,old.app,old.url,old.path);
                  INSERT INTO images_fts(rowid,text,title,app,url,path) VALUES(new.id,new.text,new.title,new.app,new.url,new.path);
                 END;",
            )
            .unwrap();
            // 깃털 캡처 순서: 저장 직후 Upsert(판독 기다림) → 판독 끝나면 SetOcr
            c.execute(
                "INSERT INTO images(path,size,mtime,width,height,captured_at,app,title,url,source,sha256) VALUES(?1,?2,?3,10,10,1765170000000,'hwp','보고서','','feather-capture/steps','')",
                rusqlite::params![img.to_string_lossy().to_uppercase(), md.len() as i64, mt_ms],
            )
            .unwrap();
            let words = r#"{"v":1,"lang":"ko","w":[[1,2,30,12,0,"기술"],[32,2,60,12,0,"이전"]]}"#;
            // 판독 전: ocr_state=0 → 아직 못 씀
            drop(c);
            std::env::set_var("FF_IMAGE_INDEX", &db);
            assert!(from_shared_index(&img.to_string_lossy(), md.len(), (mt_ms / 1000) as u32).is_none());
            let c = rusqlite::Connection::open(&db).unwrap();
            c.execute(
                "UPDATE images SET ocr_state=1, ocr_lang='ko', text='기술 이전', words=?1 WHERE path=?2",
                rusqlite::params![words, img.to_string_lossy()],
            )
            .unwrap();
        }
        // 닫은 뒤: -wal·-shm 이 지워진 WAL 모드 DB를 읽기 전용으로
        assert!(!dir.join("image-text.db-wal").exists());
        let p = img.to_string_lossy().to_string();
        assert_eq!(from_shared_index(&p, md.len(), (mt_ms / 1000) as u32).as_deref(), Some("기술 이전"));
        // 크기가 다르면(그새 바뀐 파일) 쓰지 않음
        assert!(from_shared_index(&p, md.len() + 1, (mt_ms / 1000) as u32).is_none());
        let d = capture_data(&img).unwrap();
        assert_eq!(d.words.len(), 2, "그림 안에 판독 기록이 없으면 공용 색인의 낱말 자리");
        assert!(d.from_capture);
        assert_eq!(d.app, "hwp", "출처는 그림 안 기록 우선");
        // 깃털 캡처가 열어 둔 채로(-wal 있음) 읽기
        let keep = rusqlite::Connection::open(&db).unwrap();
        keep.execute("UPDATE images SET title='고침' WHERE id=1", []).unwrap();
        assert_eq!(from_shared_index(&p, md.len(), (mt_ms / 1000) as u32).as_deref(), Some("기술 이전"));
        drop(keep);
        std::env::remove_var("FF_IMAGE_INDEX");
        std::fs::remove_dir_all(&dir).ok();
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
