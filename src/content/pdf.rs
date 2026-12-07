//! PDF 글자 뽑기 (lopdf)
//!
//! 쪽마다 글꼴 부호화(ToUnicode 우선)로 글자를 풀고, 양식 개체(Form XObject) 안 글자도 읽음.
//! 낱말 사이 띄어쓰기가 PDF마다 들쭉날쭉해도 내용 검색은 띄어쓰기를 무시하고 맞추므로 괜찮음.
//! 그림만 있는 PDF(스캔본)는 글자가 없음 → 그런 쪽은 판독(ocr.rs)으로 읽음.

use lopdf::content::Content;
use lopdf::{Dictionary, Document, Encoding, Object};
use std::collections::BTreeMap;
use std::path::Path;

const MAX_PAGES: usize = 800;
const STREAM_LIMIT: usize = 64 * 1024 * 1024;

fn load(path: &Path) -> Result<Document, String> {
    match Document::load(path) {
        Ok(d) => Ok(d),
        Err(e) => {
            // 사용 제한만 걸린 PDF는 빈 암호로 열림
            Document::load_with_password(path, "").map_err(|_| format!("PDF를 열 수 없음: {e}"))
        }
    }
}

pub fn extract(path: &Path) -> Result<String, String> {
    Ok(extract_pages(path)?.join("\n"))
}

/// 쪽마다 글 (그림만 있는 쪽은 빈 글 — 판독 대상 찾기에 씀)
pub fn extract_pages(path: &Path) -> Result<Vec<String>, String> {
    let doc = load(path)?;
    let pages = doc.get_pages();
    let mut out = Vec::with_capacity(pages.len().min(MAX_PAGES));
    let mut total = 0usize;
    for (_, pid) in pages.into_iter().take(MAX_PAGES) {
        let mut page = String::new();
        if total <= super::extract::MAX_CHARS * 3 {
            let fonts = doc.get_page_fonts(pid).unwrap_or_default();
            let encs = encodings(&doc, &fonts);
            let xobjs = page_xobjects(&doc, pid);
            if let Ok(data) = doc.get_page_content_with_limit(pid, STREAM_LIMIT) {
                if let Ok(content) = Content::decode(&data) {
                    walk(&doc, &content.operations, &[&encs], &xobjs, &mut page, 0);
                }
            }
        }
        total += page.len();
        out.push(page);
    }
    Ok(out)
}

fn encodings<'a>(doc: &'a Document, fonts: &BTreeMap<Vec<u8>, &'a Dictionary>) -> BTreeMap<Vec<u8>, Encoding<'a>> {
    fonts
        .iter()
        .filter_map(|(name, font)| font.get_font_encoding_with_limit(doc, STREAM_LIMIT).ok().map(|e| (name.clone(), e)))
        .collect()
}

/// 쪽 자원의 XObject 이름 → 개체 번호
fn page_xobjects(doc: &Document, pid: lopdf::ObjectId) -> BTreeMap<Vec<u8>, lopdf::ObjectId> {
    let mut m = BTreeMap::new();
    if let Ok((res, ids)) = doc.get_page_resources(pid) {
        let mut dicts: Vec<&Dictionary> = Vec::new();
        if let Some(r) = res {
            dicts.push(r);
        }
        for id in ids {
            if let Ok(Object::Dictionary(d)) = doc.get_object(id) {
                dicts.push(d);
            }
        }
        for d in dicts {
            collect_xobjects(doc, d, &mut m);
        }
    }
    m
}

fn collect_xobjects(doc: &Document, res: &Dictionary, m: &mut BTreeMap<Vec<u8>, lopdf::ObjectId>) {
    if let Ok(xo) = res.get_deref(b"XObject", doc) {
        if let Ok(d) = xo.as_dict() {
            for (k, v) in d.iter() {
                if let Object::Reference(id) = v {
                    m.entry(k.clone()).or_insert(*id);
                }
            }
        }
    }
}

/// `encs` 는 바깥(쪽)부터 안쪽(양식)까지 글꼴 표 — 안쪽부터 찾음
fn walk(
    doc: &Document,
    ops: &[lopdf::content::Operation],
    encs: &[&BTreeMap<Vec<u8>, Encoding>],
    xobjs: &BTreeMap<Vec<u8>, lopdf::ObjectId>,
    out: &mut String,
    depth: u32,
) {
    let mut cur: Option<&Encoding> = None;
    let mut last_y: Option<f32> = None;
    let newline = |out: &mut String| {
        if !out.ends_with('\n') {
            out.push('\n');
        }
    };
    for op in ops {
        if out.len() > super::extract::MAX_CHARS * 3 {
            return;
        }
        match op.operator.as_str() {
            "Tf" => {
                cur = op
                    .operands
                    .first()
                    .and_then(|o| o.as_name().ok())
                    .and_then(|n| encs.iter().rev().find_map(|m| m.get(n)));
            }
            "Tj" => text(cur, op.operands.first(), out),
            "'" => {
                newline(out);
                text(cur, op.operands.first(), out);
            }
            "\"" => {
                newline(out);
                text(cur, op.operands.get(2), out);
            }
            "TJ" => {
                if let Some(Object::Array(arr)) = op.operands.first() {
                    for item in arr {
                        match item {
                            Object::String(..) => text(cur, Some(item), out),
                            Object::Integer(_) | Object::Real(_) => {
                                // 크게 뒤로 밀면 낱말 사이로 봄
                                if item.as_float().map(|v| v < -180.0).unwrap_or(false) && !out.ends_with(' ') {
                                    out.push(' ');
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            "Td" | "TD" => {
                let ty = op.operands.get(1).and_then(|o| o.as_float().ok()).unwrap_or(0.0);
                if ty.abs() > 0.01 {
                    newline(out);
                }
            }
            "Tm" => {
                let y = op.operands.get(5).and_then(|o| o.as_float().ok());
                if let (Some(a), Some(b)) = (last_y, y) {
                    if (a - b).abs() > 0.5 {
                        newline(out);
                    }
                }
                last_y = y;
            }
            "T*" | "ET" => newline(out),
            "Do" if depth < 4 => {
                let Some(name) = op.operands.first().and_then(|o| o.as_name().ok()) else { continue };
                let Some(id) = xobjs.get(name) else { continue };
                let Ok(Object::Stream(st)) = doc.get_object(*id) else { continue };
                let is_form = st.dict.get(b"Subtype").and_then(|s| s.as_name()).map(|n| n == b"Form").unwrap_or(false);
                if !is_form {
                    continue;
                }
                let Ok(data) = st.decompressed_content_with_limit(STREAM_LIMIT) else { continue };
                let Ok(content) = Content::decode(&data) else { continue };
                // 양식 개체는 자기 자원(글꼴·XObject)을 가질 수 있음
                let mut fonts_here: BTreeMap<Vec<u8>, &Dictionary> = BTreeMap::new();
                let mut sub_x = xobjs.clone();
                if let Ok(res) = st.dict.get_deref(b"Resources", doc).and_then(|r| r.as_dict()) {
                    if let Ok(fd) = res.get_deref(b"Font", doc).and_then(|f| f.as_dict()) {
                        for (k, v) in fd.iter() {
                            if let Ok((_, Object::Dictionary(fdict))) = doc.dereference(v) {
                                fonts_here.insert(k.clone(), fdict);
                            }
                        }
                    }
                    collect_xobjects(doc, res, &mut sub_x);
                }
                newline(out);
                if fonts_here.is_empty() {
                    walk(doc, &content.operations, encs, &sub_x, out, depth + 1);
                } else {
                    let inner = encodings(doc, &fonts_here);
                    let mut chain: Vec<&BTreeMap<Vec<u8>, Encoding>> = encs.to_vec();
                    chain.push(&inner);
                    walk(doc, &content.operations, &chain, &sub_x, out, depth + 1);
                }
                newline(out);
            }
            _ => {}
        }
    }
}

fn text(enc: Option<&Encoding>, obj: Option<&Object>, out: &mut String) {
    let (Some(enc), Some(Object::String(bytes, _))) = (enc, obj) else { return };
    if let Ok(s) = Document::decode_text(enc, bytes) {
        out.push_str(&s);
    }
}
