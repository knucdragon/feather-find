//! 문서에서 글자 뽑기 — 한글(HWP·HWPX), 오피스(DOCX·XLSX·PPTX), ODF, PDF, 글 파일
//!
//! 무거운 문서가 프로그램을 멈추지 않도록 별도 작업 프로세스(`--extract`)에서 돌림.

use std::io::{BufRead, BufReader, Read};
use std::path::Path;

/// 한 문서에서 뽑을 최대 글자 수
pub const MAX_CHARS: usize = 2_000_000;
/// 글 파일은 이만큼만 읽음
const MAX_TEXT_FILE: u64 = 32 * 1024 * 1024;

/// 내용 검색 대상 확장자
pub const TEXT_EXTS: &[&str] = &[
    "txt", "md", "markdown", "csv", "tsv", "log", "json", "xml", "ini", "cfg", "conf", "yaml", "yml", "toml", "py",
    "js", "ts", "tsx", "jsx", "java", "kt", "c", "h", "cpp", "hpp", "cc", "cs", "go", "rs", "rb", "php", "swift",
    "sql", "sh", "bat", "cmd", "ps1", "tex", "srt", "smi", "vtt", "css", "scss", "vb", "r", "m", "properties",
    "eml",
];
pub const DOC_EXTS: &[&str] = &[
    "hwp", "hwpx", "hwt", "hwtx", "docx", "dotx", "docm", "xlsx", "xlsm", "xltx", "pptx", "ppsx", "potx", "pptm",
    "odt", "ods", "odp", "pdf", "html", "htm", "rtf",
];

/// 프로그램 파일 (코드·설정·로그) — 설정에서 켤 때만 내용 색인 (끄면 이름으로만 찾음)
pub const CODE_EXTS: &[&str] = &[
    "log", "json", "xml", "ini", "cfg", "conf", "yaml", "yml", "toml", "py", "js", "ts", "tsx", "jsx", "java", "kt", "c", "h", "cpp",
    "hpp", "cc", "cs", "go", "rs", "rb", "php", "swift", "sql", "sh", "bat", "cmd", "ps1", "css", "scss", "vb", "r", "m", "properties",
];

pub fn is_code_ext(ext: &str) -> bool {
    CODE_EXTS.contains(&ext.to_ascii_lowercase().as_str())
}

pub fn is_content_ext(ext: &str) -> bool {
    let e = ext.to_ascii_lowercase();
    DOC_EXTS.contains(&e.as_str()) || TEXT_EXTS.contains(&e.as_str())
}

pub fn extract(path: &Path) -> Result<String, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let raw = match ext.as_str() {
        "hwp" | "hwt" => super::hwp::extract(path),
        "hwpx" | "hwtx" => zip_sections(path, "Contents/section", &[b"t"], &[b"p"]),
        "docx" | "dotx" | "docm" => docx(path),
        "xlsx" | "xlsm" | "xltx" => xlsx(path),
        "pptx" | "ppsx" | "potx" | "pptm" => pptx(path),
        "odt" | "ods" | "odp" => zip_xml(path, &["content.xml"], &[], &[b"p", b"h"]),
        "pdf" => super::pdf::extract(path),
        "html" | "htm" => text_file(path).map(|t| strip_html(&t)),
        "rtf" => text_file(path).map(|t| strip_rtf(&t)),
        _ => text_file(path),
    }?;
    Ok(collapse_ws(&raw, MAX_CHARS))
}

/// 공백을 하나로 줄이고 보이지 않는 글자를 뺌
pub fn collapse_ws(s: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max_chars * 3));
    let mut sp = true;
    let mut n = 0usize;
    for c in s.chars() {
        if n >= max_chars {
            break;
        }
        let ws = c.is_whitespace() || c == '\u{00A0}' || c == '\u{3000}';
        if ws {
            if !sp {
                out.push(' ');
                sp = true;
                n += 1;
            }
            continue;
        }
        // 제어 문자·너비 없는 글자·대체 문자는 버림
        if c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{FEFF}' | '\u{FFFD}' | '\u{FFFC}') {
            continue;
        }
        out.push(c);
        sp = false;
        n += 1;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

// ───────────── 글 파일 ─────────────

pub fn decode_bytes(b: &[u8]) -> String {
    if b.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&b[3..]).into_owned();
    }
    if b.starts_with(&[0xFF, 0xFE]) {
        return utf16(&b[2..], false);
    }
    if b.starts_with(&[0xFE, 0xFF]) {
        return utf16(&b[2..], true);
    }
    // BOM 없는 UTF-16 (홀수 자리에 0이 많음)
    if b.len() >= 8 {
        let sample = &b[..b.len().min(4096)];
        let zeros_odd = sample.iter().skip(1).step_by(2).filter(|&&x| x == 0).count();
        if zeros_odd * 3 > sample.len() / 2 {
            return utf16(b, false);
        }
    }
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(e) => {
            // 끝에서 잘린 UTF-8 은 그대로 UTF-8
            if e.error_len().is_none() && e.valid_up_to() + 4 >= b.len() {
                return String::from_utf8_lossy(b).into_owned();
            }
            // 한국어 윈도 기본(CP949)
            let (s, _, _) = encoding_rs::EUC_KR.decode(b);
            s.into_owned()
        }
    }
}

pub fn utf16(b: &[u8], be: bool) -> String {
    let u: Vec<u16> = b
        .chunks_exact(2)
        .map(|c| if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) })
        .collect();
    String::from_utf16_lossy(&u)
}

fn text_file(path: &Path) -> Result<String, String> {
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut b = Vec::new();
    f.take(MAX_TEXT_FILE).read_to_end(&mut b).map_err(|e| e.to_string())?;
    // 실행 파일 같은 바이너리는 거름
    let sample = &b[..b.len().min(8192)];
    let nul = sample.iter().filter(|&&x| x == 0).count();
    let odd0 = sample.iter().skip(1).step_by(2).filter(|&&x| x == 0).count();
    let even0 = sample.iter().step_by(2).filter(|&&x| x == 0).count();
    let half = sample.len() / 2 + 1;
    let looks_utf16 = sample.starts_with(&[0xFF, 0xFE])
        || sample.starts_with(&[0xFE, 0xFF])
        || (odd0 * 10 > half * 4 && even0 * 20 < half)
        || (even0 * 10 > half * 4 && odd0 * 20 < half);
    if nul * 10 > sample.len() && !looks_utf16 {
        return Err("글 파일이 아님".into());
    }
    Ok(decode_bytes(&b))
}

fn strip_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len() / 2);
    let lower = s.to_ascii_lowercase();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'<' {
            let rest = &lower[i..];
            let skip_to = if rest.starts_with("<script") {
                rest.find("</script>").map(|p| p + 9)
            } else if rest.starts_with("<style") {
                rest.find("</style>").map(|p| p + 8)
            } else if rest.starts_with("<!--") {
                rest.find("-->").map(|p| p + 3)
            } else {
                rest.find('>').map(|p| p + 1)
            };
            match skip_to {
                Some(n) => {
                    i += n;
                    out.push(' ');
                }
                None => break,
            }
            continue;
        }
        if b[i] == b'&' {
            if let Some(end) = s[i..].find(';').filter(|&p| p <= 10) {
                let ent = &s[i + 1..i + end];
                if let Some(c) = entity(ent) {
                    out.push(c);
                    i += end + 1;
                    continue;
                }
            }
        }
        let c = s[i..].chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

pub(crate) fn entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        "middot" => Some('·'),
        _ => {
            let n = name.strip_prefix('#')?;
            let v = if let Some(h) = n.strip_prefix(['x', 'X']) { u32::from_str_radix(h, 16).ok()? } else { n.parse().ok()? };
            char::from_u32(v)
        }
    }
}

/// RTF 에서 글자만 (간단히 — 제어어·그룹 제거, \'hh 는 CP949 로)
fn strip_rtf(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::new();
    let mut pending: Vec<u8> = Vec::new();
    let mut i = 0;
    let mut skip_depth: Vec<bool> = vec![false];
    let flush = |pending: &mut Vec<u8>, out: &mut String| {
        if !pending.is_empty() {
            let (t, _, _) = encoding_rs::EUC_KR.decode(pending);
            out.push_str(&t);
            pending.clear();
        }
    };
    while i < b.len() {
        let skipping = *skip_depth.last().unwrap_or(&false);
        match b[i] {
            b'{' => {
                skip_depth.push(skipping || b.get(i + 1..i + 3) == Some(b"\\*"));
                i += 1;
            }
            b'}' => {
                if skip_depth.len() > 1 {
                    skip_depth.pop();
                }
                i += 1;
            }
            b'\\' => {
                if b.get(i + 1) == Some(&b'\'') && i + 3 < b.len() {
                    if let Ok(v) = u8::from_str_radix(&s[i + 2..i + 4], 16) {
                        if !skipping {
                            pending.push(v);
                        }
                    }
                    i += 4;
                    continue;
                }
                flush(&mut pending, &mut out);
                let mut j = i + 1;
                while j < b.len() && b[j].is_ascii_alphabetic() {
                    j += 1;
                }
                let word = &s[i + 1..j];
                let mut k = j;
                while k < b.len() && (b[k].is_ascii_digit() || b[k] == b'-') {
                    k += 1;
                }
                let num = &s[j..k];
                if k < b.len() && b[k] == b' ' {
                    k += 1;
                }
                if !skipping {
                    match word {
                        "par" | "line" | "row" | "cell" | "tab" => out.push(' '),
                        "u" => {
                            if let Ok(v) = num.parse::<i32>() {
                                let v = if v < 0 { v + 65536 } else { v } as u32;
                                if let Some(c) = char::from_u32(v) {
                                    out.push(c);
                                }
                                // 다음 대체 글자 하나 건너뜀
                                if k < b.len() && b[k] != b'\\' && b[k] != b'{' && b[k] != b'}' {
                                    k += 1;
                                }
                            }
                        }
                        "fonttbl" | "colortbl" | "stylesheet" | "info" | "pict" | "header" | "footer" => {
                            if let Some(l) = skip_depth.last_mut() {
                                *l = true;
                            }
                        }
                        "" => {
                            // \\ \{ \} 같은 이스케이프
                            if let Some(&c) = b.get(i + 1) {
                                if !c.is_ascii_alphanumeric() {
                                    out.push(c as char);
                                    k = i + 2;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                i = k.max(i + 1);
            }
            b'\r' | b'\n' => i += 1,
            _ => {
                flush(&mut pending, &mut out);
                let c = s[i..].chars().next().unwrap();
                if !skipping {
                    out.push(c);
                }
                i += c.len_utf8();
            }
        }
    }
    flush(&mut pending, &mut out);
    out
}

// ───────────── ZIP + XML (오피스·한글 HWPX·ODF) ─────────────

pub(crate) fn open_zip(path: &Path) -> Result<zip::ZipArchive<BufReader<std::fs::File>>, String> {
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    zip::ZipArchive::new(BufReader::new(f)).map_err(|e| format!("ZIP 아님: {e}"))
}

/// XML 에서 글자 모음. `text_tags` 가 비면 모든 글자.
pub fn xml_text<R: BufRead>(r: R, text_tags: &[&[u8]], para_tags: &[&[u8]], out: &mut String, max_bytes: usize) {
    use quick_xml::events::Event;
    let mut rd = quick_xml::Reader::from_reader(r);
    let mut buf = Vec::with_capacity(4096);
    let mut depth = 0usize;
    let all = text_tags.is_empty();
    loop {
        if out.len() > max_bytes {
            break;
        }
        let ev = match rd.read_event_into(&mut buf) {
            Ok(e) => e,
            Err(_) => break,
        };
        match ev {
            Event::Start(e) => {
                let n = e.local_name();
                if text_tags.contains(&n.as_ref().as_bytes()) {
                    depth += 1;
                }
            }
            Event::End(e) => {
                let n = e.local_name();
                let n = n.as_ref().as_bytes();
                if text_tags.contains(&n) && depth > 0 {
                    depth -= 1;
                }
                if para_tags.contains(&n) {
                    out.push('\n');
                } else if matches!(n, b"tc" | b"c" | b"si" | b"table-cell") {
                    out.push(' ');
                }
            }
            Event::Empty(e) => {
                let n = e.local_name();
                match n.as_ref().as_bytes() {
                    b"tab" | b"s" => out.push(' '),
                    b"br" | b"lineBreak" | b"line-break" | b"cr" => out.push('\n'),
                    _ => {}
                }
            }
            Event::Text(t) if depth > 0 || all => {
                out.push_str(&t);
            }
            Event::CData(t) if depth > 0 || all => {
                out.push_str(&t);
            }
            Event::GeneralRef(r) if depth > 0 || all => {
                if let Ok(Some(c)) = r.resolve_char_ref() {
                    out.push(c);
                } else if let Some(c) = entity(&r) {
                    out.push(c);
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
}

fn zip_xml(path: &Path, members: &[&str], text_tags: &[&[u8]], para_tags: &[&[u8]]) -> Result<String, String> {
    let mut z = open_zip(path)?;
    let mut out = String::new();
    let mut found = false;
    for m in members {
        if let Ok(f) = z.by_name(m) {
            found = true;
            xml_text(BufReader::new(f), text_tags, para_tags, &mut out, MAX_CHARS * 3);
            out.push('\n');
        }
    }
    if !found {
        return Err("본문을 찾지 못함".into());
    }
    Ok(out)
}

/// 번호 붙은 여러 XML (한글 HWPX 구역, 파워포인트 슬라이드)
fn numbered_members(z: &zip::ZipArchive<BufReader<std::fs::File>>, prefix: &str) -> Vec<String> {
    let mut v: Vec<(u32, String)> = z
        .file_names()
        .filter_map(|n| n.ok())
        .filter_map(|n| {
            let rest = n.strip_prefix(prefix)?;
            let num = rest.strip_suffix(".xml")?;
            num.parse::<u32>().ok().map(|k| (k, n.to_string()))
        })
        .collect();
    v.sort();
    v.into_iter().map(|x| x.1).collect()
}

fn zip_sections(path: &Path, prefix: &str, text_tags: &[&[u8]], para_tags: &[&[u8]]) -> Result<String, String> {
    let mut z = open_zip(path)?;
    let names = numbered_members(&z, prefix);
    if names.is_empty() {
        return Err("본문을 찾지 못함".into());
    }
    let mut out = String::new();
    for n in names {
        if let Ok(f) = z.by_name(&n) {
            xml_text(BufReader::new(f), text_tags, para_tags, &mut out, MAX_CHARS * 3);
            out.push('\n');
        }
    }
    Ok(out)
}

fn docx(path: &Path) -> Result<String, String> {
    let mut z = open_zip(path)?;
    let mut out = String::new();
    let mut members = vec!["word/document.xml".to_string()];
    for n in z.file_names().filter_map(|n| n.ok()) {
        let n = n.to_string();
        if (n.starts_with("word/header") || n.starts_with("word/footer") || n == "word/footnotes.xml" || n == "word/endnotes.xml")
            && n.ends_with(".xml")
        {
            members.push(n);
        }
    }
    let mut found = false;
    for m in members {
        if let Ok(f) = z.by_name(&m) {
            found = true;
            xml_text(BufReader::new(f), &[b"t"], &[b"p"], &mut out, MAX_CHARS * 3);
            out.push('\n');
        }
    }
    if !found {
        return Err("워드 본문을 찾지 못함".into());
    }
    Ok(out)
}

fn xlsx(path: &Path) -> Result<String, String> {
    let mut z = open_zip(path)?;
    let mut shared: Vec<String> = Vec::new();
    if let Ok(f) = z.by_name("xl/sharedStrings.xml") {
        shared = shared_strings(BufReader::new(f), MAX_CHARS * 3);
    }
    // 시트를 줄(행) 차례대로 — 글자·숫자 칸 모두 (연락처 표에서 이름 뒤에 그 사람 번호가 오게)
    let mut out = String::new();
    for s in numbered_members(&z, "xl/worksheets/sheet") {
        if out.len() > MAX_CHARS * 3 {
            break;
        }
        if let Ok(f) = z.by_name(&s) {
            sheet_rows(BufReader::new(f), &shared, &mut out, MAX_CHARS * 3);
            out.push('\n');
        }
    }
    if out.trim().is_empty() {
        out = shared.join("\n");
    }
    Ok(out)
}

/// 공유 문자열 표 (칸 번호 → 글자). 일본어 읽기 표시(rPh)는 뺌
fn shared_strings<R: BufRead>(r: R, max_bytes: usize) -> Vec<String> {
    use quick_xml::events::Event;
    let mut rd = quick_xml::Reader::from_reader(r);
    let mut buf = Vec::with_capacity(4096);
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let (mut in_t, mut in_ph) = (false, false);
    let mut total = 0usize;
    while let Ok(ev) = rd.read_event_into(&mut buf) {
        match ev {
            Event::Start(e) => match e.local_name().as_ref().as_bytes() {
                b"si" => cur.clear(),
                b"t" => in_t = true,
                b"rPh" => in_ph = true,
                _ => {}
            },
            Event::End(e) => match e.local_name().as_ref().as_bytes() {
                b"si" => {
                    total += cur.len();
                    out.push(std::mem::take(&mut cur));
                    if total > max_bytes {
                        break;
                    }
                }
                b"t" => in_t = false,
                b"rPh" => in_ph = false,
                _ => {}
            },
            Event::Empty(e) if e.local_name().as_ref().as_bytes() == b"si" => out.push(String::new()),
            Event::Text(t) if in_t && !in_ph => cur.push_str(&t),
            Event::CData(t) if in_t && !in_ph => cur.push_str(&t),
            Event::GeneralRef(r) if in_t && !in_ph => {
                if let Ok(Some(c)) = r.resolve_char_ref() {
                    cur.push(c);
                } else if let Some(c) = entity(&r) {
                    cur.push(c);
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

/// 시트 한 장 → 줄마다 칸 글자를 띄어 이음 (공유 문자열·바로 쓴 글자·수식 글자·숫자)
fn sheet_rows<R: BufRead>(r: R, shared: &[String], out: &mut String, max_bytes: usize) {
    use quick_xml::events::Event;
    let mut rd = quick_xml::Reader::from_reader(r);
    let mut buf = Vec::with_capacity(8192);
    let mut row: Vec<String> = Vec::new();
    let mut ty: Vec<u8> = Vec::new();
    let mut val = String::new();
    let (mut in_v, mut in_is_t) = (false, false);
    loop {
        if out.len() > max_bytes {
            break;
        }
        let ev = match rd.read_event_into(&mut buf) {
            Ok(e) => e,
            Err(_) => break,
        };
        match ev {
            Event::Start(e) => match e.local_name().as_ref().as_bytes() {
                b"c" => {
                    ty = e.try_get_attribute("t").ok().flatten().map(|a| a.value.as_bytes().to_vec()).unwrap_or_default();
                    val.clear();
                }
                b"v" => in_v = true,
                b"t" => in_is_t = true,
                _ => {}
            },
            Event::End(e) => match e.local_name().as_ref().as_bytes() {
                b"v" => in_v = false,
                b"t" => in_is_t = false,
                b"c" => {
                    let v = val.trim();
                    let cell = match ty.as_slice() {
                        b"s" => v.parse::<usize>().ok().and_then(|i| shared.get(i)).cloned().unwrap_or_default(),
                        b"b" | b"e" => String::new(),
                        _ => v.to_string(),
                    };
                    if !cell.trim().is_empty() {
                        row.push(cell);
                    }
                    val.clear();
                }
                b"row" if !row.is_empty() => {
                    out.push_str(&row.join(" "));
                    out.push('\n');
                    row.clear();
                }
                _ => {}
            },
            Event::Text(t) if in_v || in_is_t => val.push_str(&t),
            Event::CData(t) if in_v || in_is_t => val.push_str(&t),
            Event::GeneralRef(r) if in_v || in_is_t => {
                if let Ok(Some(c)) = r.resolve_char_ref() {
                    val.push(c);
                } else if let Some(c) = entity(&r) {
                    val.push(c);
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    if !row.is_empty() {
        out.push_str(&row.join(" "));
        out.push('\n');
    }
}

fn pptx(path: &Path) -> Result<String, String> {
    let mut z = open_zip(path)?;
    let mut out = String::new();
    let slides = numbered_members(&z, "ppt/slides/slide");
    let notes = numbered_members(&z, "ppt/notesSlides/notesSlide");
    if slides.is_empty() {
        return Err("슬라이드를 찾지 못함".into());
    }
    for s in slides.into_iter().chain(notes) {
        if let Ok(f) = z.by_name(&s) {
            xml_text(BufReader::new(f), &[b"t"], &[b"p"], &mut out, MAX_CHARS * 3);
            out.push('\n');
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_variants() {
        assert_eq!(decode_bytes("안녕 seed".as_bytes()), "안녕 seed");
        let (cp, _, _) = encoding_rs::EUC_KR.encode("계약서 본문");
        assert_eq!(decode_bytes(&cp), "계약서 본문");
        let mut u16le = vec![0xFF, 0xFE];
        for u in "한글 abc".encode_utf16() {
            u16le.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_bytes(&u16le), "한글 abc");
    }

    #[test]
    fn collapse() {
        assert_eq!(collapse_ws("  a \n\n b\u{200B}c\t", 100), "a bc");
        assert_eq!(collapse_ws("가나다라", 2), "가나");
    }

    #[test]
    fn html_rtf() {
        let h = strip_html("<html><style>x{}</style><p>Seed&nbsp;Lab &amp; 연구</p><script>bad()</script></html>");
        assert_eq!(collapse_ws(&h, 100), "Seed Lab & 연구");
        let bs = '\\';
        let src = format!(r"{{\rtf1\ansi{{\fonttbl{{\f0 Arial;}}}}\f0 Hello \'c7\'d1\'b1\'db\par World{bs}u44032 ?}}");
        let r = strip_rtf(&src);
        let r = collapse_ws(&r, 100);
        assert!(r.contains("Hello 한글"), "{r}");
        assert!(r.contains("World\u{AC00}"), "{r}");
    }

    #[test]
    fn xml_basic() {
        let x = r#"<w:document xmlns:w="w"><w:body><w:p><w:r><w:t>Seed</w:t></w:r><w:r><w:t xml:space="preserve"> Lab &amp; </w:t></w:r></w:p><w:p><w:r><w:t>&#xD55C;글</w:t><w:tab/></w:r></w:p></w:body></w:document>"#.as_bytes();
        let mut out = String::new();
        xml_text(x, &[b"t"], &[b"p"], &mut out, 1000);
        assert_eq!(collapse_ws(&out, 100), "Seed Lab & 한글");
    }

    #[test]
    fn xlsx_rows() {
        // 공유 문자열(입력한 차례)과 시트 칸(행 차례)이 다름 — 행 차례로, 숫자 칸도
        let ss = r#"<sst><si><t>성명</t></si><si><t>휴대폰</t></si><si><r><t>이창</t></r><r><t>용</t></r><rPh><t>イ</t></rPh></si><si><t>010-1234-5678</t></si><si><t>김선미</t></si><si><t>R&amp;D</t></si></sst>"#;
        let shared = shared_strings(ss.as_bytes(), 1 << 20);
        assert_eq!(shared, vec!["성명", "휴대폰", "이창용", "010-1234-5678", "김선미", "R&D"]);
        let sheet = r#"<worksheet><sheetData>
            <row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c><c r="C1"><v>2026</v></c></row>
            <row r="2"><c r="A2" t="s"><v>4</v></c><c r="B2"><v>1011112222</v></c><c r="C2" t="b"><v>1</v></c></row>
            <row r="3"><c r="A3" t="s"><v>2</v></c><c r="B3" t="s"><v>3</v></c><c r="C3" t="inlineStr"><is><t>차장</t></is></c><c r="D3" t="str"><f>A1</f><v>계산</v></c><c r="E3" t="s"><v>5</v></c></row>
        </sheetData></worksheet>"#;
        let mut out = String::new();
        sheet_rows(sheet.as_bytes(), &shared, &mut out, 1 << 20);
        assert_eq!(out, "성명 휴대폰 2026\n김선미 1011112222\n이창용 010-1234-5678 차장 계산 R&D\n");
    }
}
