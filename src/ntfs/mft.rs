//! NTFS 디스크 목록(MFT) 직접 읽기
//!
//! 드라이브를 통째로 열어 부트 섹터 → $MFT 위치 → 파일 기록(보통 1KB)을 차례로 읽음.
//! 기록마다 이름($FILE_NAME)·부모·크기($DATA)·고친 시각·특성($STANDARD_INFORMATION)을 뽑음.
//! 폴더를 하나하나 여는 대신 디스크를 길게 이어 읽으므로 수십만 개도 몇 초면 끝남.
//!
//! 읽는 자료는 모두 범위를 확인하며 다룸 (깨진 기록이 있어도 멈추지 않고 건너뜀).

use std::io;

/// 디스크를 위치로 읽는 것 (윈도에서는 드라이브 핸들, 시험에서는 이미지 파일)
pub trait Volume {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> io::Result<()>;
}

impl<T: io::Read + io::Seek> Volume for T {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> io::Result<()> {
        self.seek(io::SeekFrom::Start(off))?;
        self.read_exact(buf)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Boot {
    pub cluster: u64,
    pub mft_lcn: u64,
    pub rec_size: usize,
}

pub fn parse_boot(b: &[u8]) -> io::Result<Boot> {
    let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_string());
    if b.len() < 0x50 || &b[3..11] != b"NTFS    " {
        return Err(bad("NTFS가 아님"));
    }
    let bps = u16::from_le_bytes([b[0x0B], b[0x0C]]) as u64;
    let spc_raw = b[0x0D];
    // 64KB 넘는 클러스터는 2의 거듭제곱(음수)로 적힘
    let spc = if spc_raw > 0x80 { 1u64 << (256 - spc_raw as u32).min(31) } else { spc_raw as u64 };
    let cluster = bps * spc;
    let mft_lcn = u64::from_le_bytes(b[0x30..0x38].try_into().unwrap());
    let cpr = b[0x40] as i8;
    let rec_size = if cpr > 0 { cpr as u64 * cluster } else { 1u64 << (-(cpr as i32)).clamp(9, 16) };
    if !(256..=65536).contains(&bps) || cluster == 0 || cluster > 2 * 1024 * 1024 || !(512..=65536).contains(&rec_size) {
        return Err(bad("부트 섹터 값이 이상함"));
    }
    Ok(Boot { cluster, mft_lcn, rec_size: rec_size as usize })
}

/// 파일 기록 하나에서 뽑은 것
#[derive(Clone, Debug, Default)]
pub struct Rec {
    pub recno: u64,
    #[allow(dead_code)]
    pub seq: u16,
    pub dir: bool,
    /// 확장 기록이면 본 기록 번호 (본 기록이면 0)
    pub base: u64,
    /// (부모 기록 번호, 이름 공간, 이름)
    pub names: Vec<(u64, u8, String)>,
    /// 이름 없는 $DATA 의 실제 크기
    pub size: Option<u64>,
    /// 파일 특성 (FILE_ATTRIBUTE_*), 고친 시각 (FILETIME)
    pub attrs: u32,
    pub mtime: u64,
    pub has_std: bool,
    pub reparse_tag: u32,
    /// 이름 없는 비상주 $DATA 의 자리 목록 (가장 낮은 VCN, [(LCN, 클러스터 수)]) — $MFT 자신을 읽을 때 씀
    pub runs: Option<(u64, Vec<(i64, u64)>)>,
    /// $ATTRIBUTE_LIST 안의 (형식, 가장 낮은 VCN, 기록 번호)
    pub attr_list: Vec<(u32, u64, u64)>,
}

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

/// 갱신 순서 배열(USA) 되돌리기 — 섹터 끝 두 바이트가 맞아야 온전한 기록
pub fn fixup(rec: &mut [u8]) -> bool {
    let (Some(off), Some(cnt)) = (u16_at(rec, 4), u16_at(rec, 6)) else { return false };
    let (off, cnt) = (off as usize, cnt as usize);
    if cnt < 2 || off + cnt * 2 > rec.len() {
        return false;
    }
    let stride = rec.len() / (cnt - 1);
    if stride < 256 || stride * (cnt - 1) != rec.len() {
        return false;
    }
    let usn = [rec[off], rec[off + 1]];
    for i in 1..cnt {
        let p = i * stride - 2;
        if rec[p] != usn[0] || rec[p + 1] != usn[1] {
            return false;
        }
        rec[p] = rec[off + i * 2];
        rec[p + 1] = rec[off + i * 2 + 1];
    }
    true
}

/// 자리 목록(run list) 풀기 → [(LCN, 클러스터 수)] (LCN -1 은 빈 자리)
pub fn decode_runs(b: &[u8]) -> Vec<(i64, u64)> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut lcn: i64 = 0;
    while i < b.len() {
        let h = b[i];
        if h == 0 {
            break;
        }
        let (ln, on) = ((h & 0x0F) as usize, (h >> 4) as usize);
        if ln == 0 || ln > 8 || on > 8 || i + 1 + ln + on > b.len() {
            break;
        }
        let mut len = 0u64;
        for k in 0..ln {
            len |= (b[i + 1 + k] as u64) << (8 * k);
        }
        if on == 0 {
            out.push((-1, len));
        } else {
            let mut d: i64 = 0;
            for k in 0..on {
                d |= (b[i + 1 + ln + k] as i64) << (8 * k);
            }
            // 부호 확장
            let shift = 64 - 8 * on as u32;
            d = (d << shift) >> shift;
            lcn = lcn.wrapping_add(d);
            out.push((lcn, len));
        }
        i += 1 + ln + on;
    }
    out
}

/// 파일 기록 하나 해석 (fixup 은 이미 한 상태). 쓰지 않는 기록이면 None
pub fn parse_record(b: &[u8], recno: u64) -> Option<Rec> {
    if b.get(0..4)? != b"FILE" {
        return None;
    }
    let flags = u16_at(b, 0x16)?;
    if flags & 1 == 0 {
        return None;
    }
    let mut r = Rec {
        recno,
        seq: u16_at(b, 0x10)?,
        dir: flags & 2 != 0,
        base: u64_at(b, 0x20)? & 0x0000_FFFF_FFFF_FFFF,
        ..Default::default()
    };
    let used = (u32_at(b, 0x18)? as usize).min(b.len());
    let mut off = u16_at(b, 0x14)? as usize;
    for _ in 0..256 {
        if off + 16 > used {
            break;
        }
        let ty = u32_at(b, off)?;
        if ty == 0xFFFF_FFFF {
            break;
        }
        let len = u32_at(b, off + 4)? as usize;
        if len < 16 || off + len > used {
            break;
        }
        let a = &b[off..off + len];
        let nonres = a[8] != 0;
        let name_len = a[9];
        let value = if !nonres {
            let vl = u32_at(a, 0x10)? as usize;
            let vo = u16_at(a, 0x14)? as usize;
            a.get(vo..vo.checked_add(vl)?)
        } else {
            None
        };
        match ty {
            0x10 => {
                if let Some(v) = value {
                    if let (Some(mt), Some(at)) = (u64_at(v, 8), u32_at(v, 32)) {
                        r.mtime = mt;
                        r.attrs = at;
                        r.has_std = true;
                    }
                }
            }
            0x20 => {
                // $ATTRIBUTE_LIST (상주일 때만 읽음 — $MFT 조각 찾기용)
                if let Some(v) = value {
                    let mut p = 0usize;
                    while p + 26 <= v.len() {
                        let et = u32_at(v, p)?;
                        let el = u16_at(v, p + 4)? as usize;
                        if el < 26 {
                            break;
                        }
                        let vcn = u64_at(v, p + 8)?;
                        let rn = u64_at(v, p + 16)? & 0x0000_FFFF_FFFF_FFFF;
                        r.attr_list.push((et, vcn, rn));
                        p += el;
                    }
                }
            }
            0x30 => {
                if let Some(v) = value {
                    let parent = u64_at(v, 0)? & 0x0000_FFFF_FFFF_FFFF;
                    let nl = *v.get(64)? as usize;
                    let ns = *v.get(65)?;
                    if let Some(raw) = v.get(66..66 + nl * 2) {
                        let w: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                        r.names.push((parent, ns, String::from_utf16_lossy(&w)));
                    }
                }
            }
            0x80 if name_len == 0 => {
                if nonres {
                    let low = u64_at(a, 0x10)?;
                    if low == 0 {
                        r.size = Some(u64_at(a, 0x30)?);
                    }
                    let ro = u16_at(a, 0x20)? as usize;
                    if ro < a.len() {
                        r.runs = Some((low, decode_runs(&a[ro..])));
                    }
                } else if let Some(v) = value {
                    r.size = Some(v.len() as u64);
                }
            }
            0xC0 => {
                if let Some(v) = value {
                    r.reparse_tag = u32_at(v, 0).unwrap_or(0);
                }
            }
            _ => {}
        }
        off += len;
    }
    Some(r)
}

/// 디스크 목록의 항목 하나 (하드 링크는 이름마다 하나). 이름은 `Listing::names` 안에
#[derive(Clone, Copy, Debug, Default)]
pub struct Item {
    pub recno: u32,
    pub parent: u32,
    /// FILE_ATTRIBUTE_* (폴더면 0x10 포함)
    pub attrs: u32,
    pub reparse_tag: u32,
    pub size: u64,
    /// FILETIME
    pub mtime: u64,
    pub name_off: u32,
    pub name_len: u32,
}

impl Item {
    pub fn is_dir(&self) -> bool {
        self.attrs & FILE_ATTRIBUTE_DIRECTORY != 0
    }
}

/// 볼륨 전체 목록 — 1백만 개면 항목 36MB + 이름
#[derive(Default)]
pub struct Listing {
    pub items: Vec<Item>,
    pub names: String,
}

impl Listing {
    pub fn name(&self, it: &Item) -> &str {
        self.names.get(it.name_off as usize..(it.name_off + it.name_len) as usize).unwrap_or("")
    }
    pub fn push(&mut self, mut it: Item, name: &str) {
        it.name_off = self.names.len() as u32;
        it.name_len = name.len() as u32;
        self.names.push_str(name);
        self.items.push(it);
    }
}

pub const ROOT: u64 = 5;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

/// 기록 하나의 이름들을 목록에 넣음 (8.3 짧은 이름·겹친 이름은 뺌)
fn push_names(out: &mut Listing, r: &Rec, names: &[(u64, u8, String)], attrs: u32, size: u64) {
    let has_long = |p: u64| names.iter().any(|n| n.0 == p && n.1 != 2);
    let mut kept: Vec<(u64, &str)> = Vec::with_capacity(names.len());
    for (parent, ns, name) in names {
        if *ns == 2 && has_long(*parent) {
            continue;
        }
        if kept.iter().any(|(p, n)| *p == *parent && n.eq_ignore_ascii_case(name)) {
            continue;
        }
        if *parent > u32::MAX as u64 || name.is_empty() || name.len() > 4096 {
            continue;
        }
        kept.push((*parent, name));
        out.push(
            Item { recno: r.recno as u32, parent: *parent as u32, attrs, reparse_tag: r.reparse_tag, size, mtime: r.mtime, name_off: 0, name_len: 0 },
            name,
        );
    }
}

/// 볼륨 전체를 읽어 항목 목록을 만듦. `progress(읽은 기록 수)`
pub fn read_all(vol: &mut dyn Volume, mut progress: impl FnMut(u64)) -> io::Result<Listing> {
    let mut boot = [0u8; 512];
    vol.read_at(0, &mut boot)?;
    let bt = parse_boot(&boot)?;
    let rs = bt.rec_size;
    // $MFT 자신 (기록 0)
    let mut r0 = vec![0u8; rs];
    vol.read_at(bt.mft_lcn * bt.cluster, &mut r0)?;
    if !fixup(&mut r0) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "$MFT 기록이 깨짐"));
    }
    let m = parse_record(&r0, 0).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "$MFT 기록을 읽지 못함"))?;
    let total_bytes = m.size.unwrap_or(0);
    let mut runs: Vec<(u64, Vec<(i64, u64)>)> = m.runs.clone().into_iter().collect();
    // $MFT 가 여러 기록에 나뉘어 있으면 ($ATTRIBUTE_LIST) 나머지 조각도 모음
    for &(et, vcn, rn) in &m.attr_list {
        if et != 0x80 || rn == 0 || vcn == 0 {
            continue;
        }
        if let Some(off) = byte_of(&runs, rn * rs as u64, bt.cluster) {
            let mut ext = vec![0u8; rs];
            if vol.read_at(off, &mut ext).is_ok() && fixup(&mut ext) {
                if let Some(er) = parse_record(&ext, rn) {
                    if let Some(x) = er.runs {
                        runs.push(x);
                    }
                }
            }
        }
    }
    runs.sort_by_key(|r| r.0);
    let flat: Vec<(i64, u64)> = runs.into_iter().flat_map(|r| r.1).collect();
    let n_recs = total_bytes / rs as u64;
    let mut out = Listing::default();
    out.items.reserve(n_recs.min(8_000_000) as usize);
    out.names.reserve((n_recs.min(8_000_000) * 24) as usize);
    // 확장 기록 (이름·크기가 본 기록 밖에 있는 드문 경우)
    let mut ext: Vec<Rec> = Vec::new();
    // 크기를 확장 기록에서 받아야 하는 본 기록
    let mut recno = 0u64;
    let chunk_recs = (4 * 1024 * 1024 / rs).max(1);
    let mut buf = vec![0u8; chunk_recs * rs];
    'outer: for (lcn, len) in flat {
        let run_bytes = len * bt.cluster;
        let run_recs = run_bytes / rs as u64;
        if lcn < 0 {
            recno += run_recs;
            continue;
        }
        let start = lcn as u64 * bt.cluster;
        let mut done = 0u64;
        while done < run_recs {
            if recno >= n_recs || recno > u32::MAX as u64 {
                break 'outer;
            }
            let n = (run_recs - done).min(chunk_recs as u64).min(n_recs - recno) as usize;
            let b = &mut buf[..n * rs];
            vol.read_at(start + done * rs as u64, b)?;
            for k in 0..n {
                let rec = &mut b[k * rs..(k + 1) * rs];
                let no = recno + k as u64;
                if !fixup(rec) {
                    continue;
                }
                let Some(mut r) = parse_record(rec, no) else { continue };
                if r.base != 0 {
                    ext.push(r);
                    continue;
                }
                // 시스템 메타 파일($MFT·$LogFile …)은 뺌, 뿌리(5)는 둠
                if no < 24 && no != ROOT {
                    continue;
                }
                let mut attrs = r.attrs;
                if r.dir {
                    attrs |= FILE_ATTRIBUTE_DIRECTORY;
                }
                let size = if r.dir { 0 } else { r.size.unwrap_or(0) };
                let names = std::mem::take(&mut r.names);
                push_names(&mut out, &r, &names, attrs, size);
            }
            done += n as u64;
            recno += n as u64;
            progress(recno);
        }
    }
    // 확장 기록의 이름·크기를 본 기록 쪽에 합침 (항목은 기록 번호 순서로 들어 있음 — 새 이름은 따로 모았다가 끝에)
    let mut extra = Listing::default();
    for e in ext {
        let b = e.base as u32;
        let first = out.items.partition_point(|it| it.recno < b);
        if first >= out.items.len() || out.items[first].recno != b {
            continue;
        }
        let proto = out.items[first];
        if let Some(sz) = e.size {
            if !proto.is_dir() {
                let mut i = first;
                while i < out.items.len() && out.items[i].recno == b {
                    if out.items[i].size == 0 {
                        out.items[i].size = sz;
                    }
                    i += 1;
                }
            }
        }
        if !e.names.is_empty() {
            let base_rec = Rec { recno: e.base, mtime: proto.mtime, reparse_tag: proto.reparse_tag, ..Default::default() };
            push_names(&mut extra, &base_rec, &e.names, proto.attrs, proto.size);
        }
    }
    for it in extra.items.iter() {
        let n = extra.name(it).to_string();
        out.push(*it, &n);
    }
    Ok(out)
}

/// $MFT 안 바이트 위치 → 디스크 위치
fn byte_of(runs: &[(u64, Vec<(i64, u64)>)], off: u64, cluster: u64) -> Option<u64> {
    let mut vcn_bytes = 0u64;
    let mut sorted: Vec<&(u64, Vec<(i64, u64)>)> = runs.iter().collect();
    sorted.sort_by_key(|r| r.0);
    for r in sorted {
        for &(lcn, len) in &r.1 {
            let bytes = len * cluster;
            if off < vcn_bytes + bytes {
                return if lcn < 0 { None } else { Some(lcn as u64 * cluster + (off - vcn_bytes)) };
            }
            vcn_bytes += bytes;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs() {
        // 길이 0x18 클러스터 @ LCN 0x5634, 다음은 -0x10 만큼 앞, 빈 자리
        let b = [0x21, 0x18, 0x34, 0x56, 0x11, 0x08, 0xF0, 0x01, 0x04, 0x00];
        let r = decode_runs(&b);
        assert_eq!(r, vec![(0x5634, 0x18), (0x5634 - 0x10, 0x08), (-1, 4)]);
    }

    /// 1KB 기록 만들기: STANDARD_INFORMATION + FILE_NAME 들 + DATA
    fn make_record(seq: u16, dir: bool, names: &[(u64, u8, &str)], data: Option<u64>) -> Vec<u8> {
        let mut b = vec![0u8; 1024];
        b[0..4].copy_from_slice(b"FILE");
        b[4..6].copy_from_slice(&0x30u16.to_le_bytes()); // USA 자리
        b[6..8].copy_from_slice(&3u16.to_le_bytes()); // USN + 2섹터
        b[0x10..0x12].copy_from_slice(&seq.to_le_bytes());
        b[0x14..0x16].copy_from_slice(&0x38u16.to_le_bytes());
        b[0x16..0x18].copy_from_slice(&(if dir { 3u16 } else { 1u16 }).to_le_bytes());
        let mut off = 0x38usize;
        let put_res = |b: &mut Vec<u8>, off: &mut usize, ty: u32, val: &[u8]| {
            let len = (0x18 + val.len() + 7) & !7;
            b[*off..*off + 4].copy_from_slice(&ty.to_le_bytes());
            b[*off + 4..*off + 8].copy_from_slice(&(len as u32).to_le_bytes());
            b[*off + 0x10..*off + 0x14].copy_from_slice(&(val.len() as u32).to_le_bytes());
            b[*off + 0x14..*off + 0x16].copy_from_slice(&0x18u16.to_le_bytes());
            b[*off + 0x18..*off + 0x18 + val.len()].copy_from_slice(val);
            *off += len;
        };
        let mut si = vec![0u8; 48];
        si[8..16].copy_from_slice(&133_000_000_000_000_000u64.to_le_bytes());
        si[32..36].copy_from_slice(&0x20u32.to_le_bytes());
        put_res(&mut b, &mut off, 0x10, &si);
        for (parent, ns, name) in names {
            let w: Vec<u16> = name.encode_utf16().collect();
            let mut v = vec![0u8; 66 + w.len() * 2];
            v[0..8].copy_from_slice(&(parent | (1u64 << 48)).to_le_bytes());
            v[64] = w.len() as u8;
            v[65] = *ns;
            for (k, c) in w.iter().enumerate() {
                v[66 + k * 2..68 + k * 2].copy_from_slice(&c.to_le_bytes());
            }
            put_res(&mut b, &mut off, 0x30, &v);
        }
        if let Some(sz) = data {
            // 비상주 DATA: 크기만
            let len = 0x48usize;
            b[off..off + 4].copy_from_slice(&0x80u32.to_le_bytes());
            b[off + 4..off + 8].copy_from_slice(&(len as u32).to_le_bytes());
            b[off + 8] = 1;
            b[off + 0x20..off + 0x22].copy_from_slice(&0x40u16.to_le_bytes());
            b[off + 0x30..off + 0x38].copy_from_slice(&sz.to_le_bytes());
            b[off + 0x40] = 0x11;
            b[off + 0x41] = 1;
            b[off + 0x42] = 9;
            off += len;
        }
        b[off..off + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        b[0x18..0x1C].copy_from_slice(&((off + 8) as u32).to_le_bytes());
        // USA: 섹터 끝 두 바이트를 USN 으로 바꾸고 원래 값은 배열에
        let usn = [0xAB, 0xCD];
        b[0x30..0x32].copy_from_slice(&usn);
        for i in 1..3usize {
            let p = i * 512 - 2;
            b[0x30 + i * 2] = b[p];
            b[0x30 + i * 2 + 1] = b[p + 1];
            b[p] = usn[0];
            b[p + 1] = usn[1];
        }
        b
    }

    #[test]
    fn record_roundtrip() {
        let mut b = make_record(7, false, &[(5, 1, "사업계획서 SEED LAB.hwpx"), (5, 2, "SEED~1.HWP"), (40, 1, "하드링크.hwpx")], Some(123_456));
        assert!(fixup(&mut b));
        let r = parse_record(&b, 100).unwrap();
        assert_eq!(r.seq, 7);
        assert!(!r.dir);
        assert_eq!(r.size, Some(123_456));
        assert_eq!(r.names.len(), 3);
        assert_eq!(r.names[0].2, "사업계획서 SEED LAB.hwpx");
        assert_eq!(r.attrs, 0x20);
        assert_eq!(r.runs.as_ref().unwrap().1, vec![(9, 1)]);
        // 깨진 섹터 끝
        let mut bad = make_record(1, true, &[(5, 3, "폴더")], None);
        bad[510] ^= 0xFF;
        assert!(!fixup(&mut bad));
        // 쓰지 않는 기록
        let mut free = make_record(1, false, &[(5, 1, "x")], None);
        free[0x16] = 0;
        assert!(fixup(&mut free));
        assert!(parse_record(&free, 1).is_none());
        // 아무렇게나 망가진 바이트도 멈추지 않음
        for k in 0..2000u32 {
            let mut z = make_record(1, false, &[(5, 1, "abc")], Some(5));
            let i = (k as usize * 7919) % 1024;
            z[i] = (k * 31) as u8;
            if fixup(&mut z) {
                let _ = parse_record(&z, 1);
            }
        }
    }

    #[test]
    fn boot() {
        let mut b = vec![0u8; 512];
        b[3..11].copy_from_slice(b"NTFS    ");
        b[0x0B..0x0D].copy_from_slice(&512u16.to_le_bytes());
        b[0x0D] = 8;
        b[0x30..0x38].copy_from_slice(&786_432u64.to_le_bytes());
        b[0x40] = 0xF6; // -10 → 1024
        let bt = parse_boot(&b).unwrap();
        assert_eq!(bt.cluster, 4096);
        assert_eq!(bt.rec_size, 1024);
        assert_eq!(bt.mft_lcn, 786_432);
        b[3] = b'X';
        assert!(parse_boot(&b).is_err());
    }
}
