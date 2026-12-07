//! NTFS 변경 기록(USN 저널) 읽기 — FSCTL_READ_USN_JOURNAL 결과 풀기

/// 변경 하나
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// 파일 참조 번호 (아래 48비트가 기록 번호)
    pub frn: u64,
    pub parent: u64,
    pub reason: u32,
    pub attrs: u32,
    pub name: String,
}

// 변경 까닭 (시험·기록 확인용)
#[allow(dead_code)]
pub const REASON_FILE_CREATE: u32 = 0x0000_0100;
#[allow(dead_code)]
pub const REASON_FILE_DELETE: u32 = 0x0000_0200;
#[allow(dead_code)]
pub const REASON_RENAME_OLD_NAME: u32 = 0x0000_1000;
#[allow(dead_code)]
pub const REASON_RENAME_NEW_NAME: u32 = 0x0000_2000;

#[inline]
fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]))
}
#[inline]
fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    b.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap()))
}
#[inline]
fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    b.get(o..o + 8).map(|s| u64::from_le_bytes(s.try_into().unwrap()))
}

/// 읽은 덩어리 → (다음 USN, 변경 목록). V2·V3 기록 모두
pub fn parse(buf: &[u8]) -> (i64, Vec<Change>) {
    let mut out = Vec::new();
    let next = u64_at(buf, 0).unwrap_or(0) as i64;
    let mut off = 8usize;
    while off + 8 <= buf.len() {
        let Some(len) = u32_at(buf, off).map(|l| l as usize) else { break };
        if len < 60 || off + len > buf.len() {
            break;
        }
        let r = &buf[off..off + len];
        let major = u16_at(r, 4).unwrap_or(0);
        let parsed = match major {
            2 => (|| {
                let nl = u16_at(r, 56)? as usize;
                let no = u16_at(r, 58)? as usize;
                Some((u64_at(r, 8)?, u64_at(r, 16)?, u32_at(r, 40)?, u32_at(r, 52)?, r.get(no..no + nl)?))
            })(),
            3 => (|| {
                let nl = u16_at(r, 72)? as usize;
                let no = u16_at(r, 74)? as usize;
                // 128비트 번호의 아래 64비트 (NTFS 는 위가 0)
                Some((u64_at(r, 8)?, u64_at(r, 24)?, u32_at(r, 56)?, u32_at(r, 68)?, r.get(no..no + nl)?))
            })(),
            _ => None,
        };
        if let Some((frn, parent, reason, attrs, raw)) = parsed {
            let w: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            out.push(Change { frn, parent, reason, attrs, name: String::from_utf16_lossy(&w) });
        }
        // 기록은 8바이트 경계로 맞춰 있음
        off += (len + 7) & !7;
    }
    (next, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec_v2(frn: u64, parent: u64, reason: u32, name: &str) -> Vec<u8> {
        let w: Vec<u16> = name.encode_utf16().collect();
        let len = 60 + w.len() * 2;
        let mut r = vec![0u8; (len + 7) & !7];
        r[0..4].copy_from_slice(&(len as u32).to_le_bytes());
        r[4..6].copy_from_slice(&2u16.to_le_bytes());
        r[8..16].copy_from_slice(&frn.to_le_bytes());
        r[16..24].copy_from_slice(&parent.to_le_bytes());
        r[40..44].copy_from_slice(&reason.to_le_bytes());
        r[52..56].copy_from_slice(&0x20u32.to_le_bytes());
        r[56..58].copy_from_slice(&((w.len() * 2) as u16).to_le_bytes());
        r[58..60].copy_from_slice(&60u16.to_le_bytes());
        for (k, c) in w.iter().enumerate() {
            r[60 + k * 2..62 + k * 2].copy_from_slice(&c.to_le_bytes());
        }
        r
    }

    #[test]
    fn parse_v2() {
        let mut buf = 777i64.to_le_bytes().to_vec();
        buf.extend(rec_v2(100, 5, REASON_FILE_CREATE, "새 문서.hwpx"));
        buf.extend(rec_v2(101, 40, REASON_RENAME_NEW_NAME | 0x8000_0000, "SEED LAB"));
        let (next, ch) = parse(&buf);
        assert_eq!(next, 777);
        assert_eq!(ch.len(), 2);
        assert_eq!(ch[0].name, "새 문서.hwpx");
        assert_eq!(ch[1].parent, 40);
        assert!(ch[1].reason & REASON_RENAME_NEW_NAME != 0);
        // 잘린 덩어리도 멈추지 않음
        for cut in 0..buf.len() {
            let _ = parse(&buf[..cut]);
        }
    }
}
