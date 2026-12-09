//! 문서에 적힌 '마지막으로 저장한 사람' — 한글(HWP·HWPX)·오피스(워드·엑셀·파워포인트)·ODF
//!
//! 본문은 읽지 않고 작은 머리 정보만 읽음 (빠름). PDF·그림·텍스트에는 이런 기록이 없음.
//! - 오피스: docProps/core.xml 의 `cp:lastModifiedBy`
//! - HWPX: Contents/content.hpf 의 `<opf:meta name="lastsaveby">`
//! - HWP 5: `\x05HwpSummaryInformation` 속성 묶음의 '마지막 저장한 사람'(PIDSI_LASTAUTHOR = 8)
//! - ODF: meta.xml 의 `dc:creator` (ODF 에서는 마지막으로 고친 사람)

use std::io::{BufReader, Read};
use std::path::Path;

/// 이 확장자는 고친 사람 기록을 담을 수 있음
pub fn has_field(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "hwp" | "hwt" | "hwpx" | "hwtx" | "docx" | "dotx" | "docm" | "xlsx" | "xlsm" | "xltx" | "pptx" | "ppsx" | "potx" | "pptm" | "odt" | "ods" | "odp"
    )
}

/// 마지막으로 저장한 사람 (없거나 못 읽으면 None)
pub fn last_saved_by(path: &Path) -> Option<String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let name = match ext.as_str() {
        "docx" | "dotx" | "docm" | "xlsx" | "xlsm" | "xltx" | "pptx" | "ppsx" | "potx" | "pptm" => {
            zip_member(path, "docProps/core.xml", |n, _| n == "lastModifiedBy")
        }
        "hwpx" | "hwtx" => zip_member(path, "Contents/content.hpf", |n, e| {
            n == "meta" && e.try_get_attribute("name").ok().flatten().map(|a| a.value.eq_ignore_ascii_case("lastsaveby")).unwrap_or(false)
        }),
        "odt" | "ods" | "odp" => zip_member(path, "meta.xml", |n, e| n == "creator" && e.name().as_ref().starts_with("dc:")),
        "hwp" | "hwt" => hwp(path),
        _ => None,
    }?;
    let n: String = name.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string();
    (!n.is_empty() && n.chars().count() <= 100).then_some(n)
}

/// zip 안 XML 에서 조건에 맞는 첫 요소의 글자
fn zip_member(path: &Path, member: &str, want: impl Fn(&str, &quick_xml::events::BytesStart) -> bool) -> Option<String> {
    let mut z = super::extract::open_zip(path).ok()?;
    let f = z.by_name(member).ok()?;
    // 머리 정보는 작음 — 이상하게 큰 것은 읽지 않음
    if f.size() > 1024 * 1024 {
        return None;
    }
    xml_first(BufReader::new(f), want)
}

fn xml_first<R: std::io::BufRead>(r: R, want: impl Fn(&str, &quick_xml::events::BytesStart) -> bool) -> Option<String> {
    use quick_xml::events::Event;
    let mut rd = quick_xml::Reader::from_reader(r);
    let mut buf = Vec::with_capacity(2048);
    let mut inside = false;
    let mut out = String::new();
    loop {
        let ev = rd.read_event_into(&mut buf).ok()?;
        match ev {
            Event::Start(e) if !inside => {
                let n = e.local_name();
                if want(n.as_ref(), &e) {
                    inside = true;
                }
            }
            Event::Empty(e) if !inside => {
                if want(e.local_name().as_ref(), &e) {
                    return None; // 비어 있음
                }
            }
            Event::Text(t) if inside => out.push_str(&t),
            Event::CData(t) if inside => out.push_str(&t),
            Event::GeneralRef(g) if inside => {
                if let Ok(Some(c)) = g.resolve_char_ref() {
                    out.push(c);
                } else if let Some(c) = super::extract::entity(&g) {
                    out.push(c);
                }
            }
            Event::End(_) if inside => return Some(out),
            Event::Eof => return None,
            _ => {}
        }
        buf.clear();
    }
}

/// HWP 5: 요약 정보 속성 묶음에서 PIDSI_LASTAUTHOR(8)
fn hwp(path: &Path) -> Option<String> {
    let mut cf = cfb::open(path).ok()?;
    let mut b = Vec::new();
    cf.open_stream("/\u{5}HwpSummaryInformation").ok()?.take(256 * 1024).read_to_end(&mut b).ok()?;
    prop_string(&b, 8)
}

/// OLE 속성 묶음(첫 구역)에서 글자 속성 하나
fn prop_string(b: &[u8], want: u32) -> Option<String> {
    let u32_at = |o: usize| -> Option<u32> { b.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap())) };
    if b.get(0..2)? != [0xFE, 0xFF] {
        return None;
    }
    if u32_at(24)? == 0 {
        return None;
    }
    let sec = u32_at(44)? as usize;
    let count = u32_at(sec + 4)? as usize;
    for k in 0..count.min(256) {
        let id = u32_at(sec + 8 + k * 8)?;
        if id != want {
            continue;
        }
        let at = sec + u32_at(sec + 12 + k * 8)? as usize;
        let ty = u32_at(at)? & 0xFFFF;
        let n = u32_at(at + 4)? as usize;
        let body = at + 8;
        return match ty {
            // 넓은 글자 (UTF-16, 글자 수에 끝 0 포함)
            0x1F => {
                let bytes = b.get(body..body + n.min(4096) * 2)?;
                let u: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                Some(String::from_utf16_lossy(&u))
            }
            // 좁은 글자 (바이트 수, 코드 페이지)
            0x1E => {
                let bytes = b.get(body..body + n.min(4096))?;
                let end = bytes.iter().position(|&c| c == 0).unwrap_or(bytes.len());
                Some(super::extract::decode_bytes(&bytes[..end]))
            }
            _ => None,
        };
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zip_with(path: &Path, member: &str, body: &str) {
        let f = std::fs::File::create(path).unwrap();
        let mut z = zip::ZipWriter::new(f);
        z.start_file(member, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(body.as_bytes()).unwrap();
        z.finish().unwrap();
    }

    #[test]
    fn reads_editors() {
        let dir = std::env::temp_dir().join(format!("ffed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let docx = dir.join("a.docx");
        zip_with(
            &docx,
            "docProps/core.xml",
            r#"<?xml version="1.0"?><cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:creator>김작성</dc:creator><cp:lastModifiedBy>홍길동 &amp; Co</cp:lastModifiedBy></cp:coreProperties>"#,
        );
        assert_eq!(last_saved_by(&docx).as_deref(), Some("홍길동 & Co"));
        let hwpx = dir.join("b.hwpx");
        zip_with(
            &hwpx,
            "Contents/content.hpf",
            r#"<?xml version="1.0" encoding="UTF-8"?><opf:package xmlns:opf="http://www.idpf.org/2007/opf/"><opf:metadata><opf:title/><opf:meta name="creator" content="text">처음 쓴 이</opf:meta><opf:meta name="subject" content="text"/><opf:meta name="lastsaveby" content="text">창용</opf:meta></opf:metadata></opf:package>"#,
        );
        assert_eq!(last_saved_by(&hwpx).as_deref(), Some("창용"));
        let empty = dir.join("c.xlsx");
        zip_with(&empty, "docProps/core.xml", r#"<cp:coreProperties xmlns:cp="x"><cp:lastModifiedBy/></cp:coreProperties>"#);
        assert_eq!(last_saved_by(&empty), None);
        let odt = dir.join("d.odt");
        zip_with(&odt, "meta.xml", r#"<office:document-meta xmlns:dc="d" xmlns:meta="m"><office:meta><meta:initial-creator>처음</meta:initial-creator><dc:creator>나중</dc:creator></office:meta></office:document-meta>"#);
        assert_eq!(last_saved_by(&odt).as_deref(), Some("나중"));
        assert_eq!(last_saved_by(&dir.join("없음.docx")), None);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// HWP 요약 정보 속성 묶음 (넓은 글자·좁은 글자)
    #[test]
    fn property_set() {
        let mk = |ty: u32, val: &[u8], n: u32| {
            let mut b = vec![0xFE, 0xFF, 0, 0];
            b.extend_from_slice(&[0; 4]); // OS
            b.extend_from_slice(&[0; 16]); // CLSID
            b.extend_from_slice(&1u32.to_le_bytes()); // 구역 수
            b.extend_from_slice(&[0; 16]); // FMTID
            b.extend_from_slice(&48u32.to_le_bytes()); // 구역 자리
            // 구역: 크기, 속성 2개 (2: 제목, 8: 마지막 저장)
            let props_at = 8 + 2 * 8;
            let title = {
                let mut p = 0x1Fu32.to_le_bytes().to_vec();
                p.extend_from_slice(&2u32.to_le_bytes());
                p.extend_from_slice(&[b'T', 0, 0, 0]);
                p
            };
            let mut last = ty.to_le_bytes().to_vec();
            last.extend_from_slice(&n.to_le_bytes());
            last.extend_from_slice(val);
            let mut sec = Vec::new();
            sec.extend_from_slice(&0u32.to_le_bytes());
            sec.extend_from_slice(&2u32.to_le_bytes());
            sec.extend_from_slice(&2u32.to_le_bytes());
            sec.extend_from_slice(&(props_at as u32).to_le_bytes());
            sec.extend_from_slice(&8u32.to_le_bytes());
            sec.extend_from_slice(&((props_at + title.len()) as u32).to_le_bytes());
            sec.extend_from_slice(&title);
            sec.extend_from_slice(&last);
            b.extend_from_slice(&sec);
            b
        };
        let w: Vec<u8> = "홍길동\0".encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        assert_eq!(prop_string(&mk(0x1F, &w, 4), 8).as_deref(), Some("홍길동"));
        assert_eq!(prop_string(&mk(0x1E, b"user\0", 5), 8).as_deref(), Some("user"));
        assert_eq!(prop_string(&mk(0x1F, &w, 4), 9), None);
        // 잘린 자료
        let b = mk(0x1F, &w, 4000);
        assert_eq!(prop_string(&b, 8), None);
        assert_eq!(prop_string(&b[..30], 8), None);
    }
}
