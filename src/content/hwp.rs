//! 한글 HWP 5.x 본문 글자 뽑기
//!
//! 복합 문서(CFB) 안의 BodyText/SectionN 스트림(대개 압축)을 풀어
//! 문단 글자 레코드(HWPTAG_PARA_TEXT)만 읽음. 표·글상자 안 글자도 같은 스트림에 들어 있음.
//! 배포용 문서는 본문이 암호화되어 있어 미리 보기 글자(PrvText)만 씀.

use std::io::Read;
use std::path::Path;

const HWPTAG_PARA_TEXT: u32 = 0x10 + 51;

pub fn extract(path: &Path) -> Result<String, String> {
    let mut cf = cfb::open(path).map_err(|e| format!("한글 파일을 열 수 없음: {e}"))?;
    let mut header = Vec::new();
    cf.open_stream("/FileHeader")
        .map_err(|_| "한글 5.0 파일이 아님".to_string())?
        .read_to_end(&mut header)
        .map_err(|e| e.to_string())?;
    if header.len() < 40 || !header.starts_with(b"HWP Document File") {
        return Err("한글 5.0 파일이 아님".into());
    }
    let props = u32::from_le_bytes(header[36..40].try_into().unwrap());
    let compressed = props & 1 != 0;
    let password = props & 2 != 0;
    let distribution = props & 4 != 0;
    if password {
        return Err("암호가 걸린 문서".into());
    }
    if distribution {
        return prv_text(&mut cf).ok_or_else(|| "배포용 문서(미리 보기 글자 없음)".to_string());
    }
    let mut out = String::new();
    let mut k = 0;
    loop {
        let name = format!("/BodyText/Section{k}");
        let mut raw = Vec::new();
        match cf.open_stream(&name) {
            Ok(mut s) => {
                if s.read_to_end(&mut raw).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
        let data = if compressed {
            let mut d = Vec::new();
            let mut dec = flate2::read::DeflateDecoder::new(&raw[..]).take(256 * 1024 * 1024);
            if dec.read_to_end(&mut d).is_err() && d.is_empty() {
                k += 1;
                continue;
            }
            d
        } else {
            raw
        };
        read_records(&data, &mut out);
        out.push('\n');
        k += 1;
        if out.len() > super::extract::MAX_CHARS * 3 {
            break;
        }
    }
    if k == 0 {
        return prv_text(&mut cf).ok_or_else(|| "본문 구역이 없음".to_string());
    }
    if out.trim().is_empty() {
        if let Some(p) = prv_text(&mut cf) {
            return Ok(p);
        }
    }
    Ok(out)
}

fn prv_text<F: Read + std::io::Seek>(cf: &mut cfb::CompoundFile<F>) -> Option<String> {
    let mut b = Vec::new();
    cf.open_stream("/PrvText").ok()?.read_to_end(&mut b).ok()?;
    let s = super::extract::utf16(&b, false);
    // 미리 보기 글자는 <>로 칸을 나눔
    Some(s.replace(['<', '>'], " "))
}

/// 레코드들을 훑어 문단 글자만 모음
fn read_records(data: &[u8], out: &mut String) {
    let mut p = 0usize;
    while p + 4 <= data.len() {
        let h = u32::from_le_bytes(data[p..p + 4].try_into().unwrap());
        p += 4;
        let tag = h & 0x3FF;
        let mut size = (h >> 20) as usize;
        if size == 0xFFF {
            if p + 4 > data.len() {
                break;
            }
            size = u32::from_le_bytes(data[p..p + 4].try_into().unwrap()) as usize;
            p += 4;
        }
        if p + size > data.len() {
            break;
        }
        if tag == HWPTAG_PARA_TEXT {
            para_text(&data[p..p + size], out);
            out.push('\n');
        }
        p += size;
    }
}

/// 문단 글자: UTF-16LE, 32보다 작은 값은 조종 문자(1칸 또는 8칸 차지)
fn para_text(b: &[u8], out: &mut String) {
    let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let mut i = 0usize;
    let mut run: Vec<u16> = Vec::with_capacity(u.len());
    while i < u.len() {
        let c = u[i];
        if c < 32 {
            match c {
                // 글자 조종 문자 (1칸)
                0 | 24..=29 => i += 1,
                10 | 13 => {
                    run.push(b'\n' as u16);
                    i += 1;
                }
                30 | 31 => {
                    run.push(b' ' as u16);
                    i += 1;
                }
                // 탭(인라인, 8칸)
                9 => {
                    run.push(b' ' as u16);
                    i += 8;
                }
                // 나머지 인라인·확장 조종 문자 (8칸)
                _ => {
                    // 표·그림 같은 개체 자리 — 낱말이 붙지 않게 띄움
                    if c == 11 {
                        run.push(b' ' as u16);
                    }
                    i += 8;
                }
            }
            continue;
        }
        run.push(c);
        i += 1;
    }
    out.push_str(&String::from_utf16_lossy(&run));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn para_controls() {
        // "가" + 탭(8칸) + "나" + 표 개체(8칸) + "다" + 문단 끝
        let mut u: Vec<u16> = vec!['가' as u16, 9, 0, 0, 0, 0, 0, 0, 9, '나' as u16, 11, 0, 0, 0, 0, 0, 0, 11, '다' as u16, 13];
        let b: Vec<u8> = u.drain(..).flat_map(|x| x.to_le_bytes()).collect();
        let mut s = String::new();
        para_text(&b, &mut s);
        assert_eq!(s, "가 나 다\n");
    }

    #[test]
    fn records() {
        let text: Vec<u8> = "seed lab".encode_utf16().flat_map(|x| x.to_le_bytes()).collect();
        let mut data = Vec::new();
        // 다른 레코드 하나 (태그 66, 크기 4)
        data.extend_from_slice(&((66u32) | (4u32 << 20)).to_le_bytes());
        data.extend_from_slice(&[1, 2, 3, 4]);
        data.extend_from_slice(&((HWPTAG_PARA_TEXT) | ((text.len() as u32) << 20)).to_le_bytes());
        data.extend_from_slice(&text);
        let mut out = String::new();
        read_records(&data, &mut out);
        assert_eq!(out.trim(), "seed lab");
    }
}
