//! 고속 색인 — NTFS 디스크 목록(MFT)을 직접 읽고, 변경 기록(USN 저널)으로 따라잡음
//!
//! 드라이브를 통째로 읽으려면 관리자 권한이 필요함. 그래서 관리자 승인을 한 번 받아
//! 작은 도우미 서비스(`helper`)를 Program Files 에 설치하고, 프로그램은 그 도우미에게
//! 목록·변경 기록만 받아 옴(`client`). 도우미는 읽기만 하고, 드라이브 문자 말고는 아무 것도 받지 않음.
#![cfg_attr(not(windows), allow(dead_code))]

pub mod mft;
pub mod usn;

#[cfg(windows)]
pub mod client;
#[cfg(windows)]
pub mod helper;

use crate::index::{fl, RawEntry, Segment};
use mft::Listing;

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const ATTR_CLOUD: u32 = 0x1000 | 0x40000 | 0x400000;

/// 파일 특성 → 색인 표시 (scan.rs 와 같은 규칙)
pub fn attrs_to_flags(a: u32, reparse_tag: u32) -> u16 {
    let mut f = 0u16;
    if a & mft::FILE_ATTRIBUTE_DIRECTORY != 0 {
        f |= fl::DIR;
    }
    if a & FILE_ATTRIBUTE_HIDDEN != 0 {
        f |= fl::HIDDEN;
    }
    if a & FILE_ATTRIBUTE_SYSTEM != 0 {
        f |= fl::SYSTEM;
    }
    if a & ATTR_CLOUD != 0 {
        f |= fl::CLOUD;
    }
    if a & FILE_ATTRIBUTE_REPARSE_POINT != 0 && reparse_tag & 0x2000_0000 != 0 {
        f |= fl::LINK;
    }
    f
}

/// 디스크 목록 → 색인 조각
///
/// - 뿌리(기록 5)부터 폴더를 따라 내려가며 넣음 (부모 없는 기록은 버림)
/// - 제외 폴더는 폴더 자신만 넣고 안으로 들어가지 않음 (폴더 훑기와 같음)
/// - `user`: `Users` 아래에서는 이 사용자와 공용(Public) 폴더만 (다른 사용자 파일 이름은 색인하지 않음)
pub fn build_segment(l: &Listing, root: &str, excludes: &[String], user: Option<&str>) -> Segment {
    let n = l.items.len();
    // 부모 기록 번호 순서로 줄 세움 → 부모마다 자식 범위를 이진 탐색
    let mut order: Vec<u32> = (0..n as u32).collect();
    order.sort_unstable_by_key(|&i| l.items[i as usize].parent);
    let children = |parent: u32| -> &[u32] {
        let a = order.partition_point(|&i| l.items[i as usize].parent < parent);
        let b = order.partition_point(|&i| l.items[i as usize].parent <= parent);
        &order[a..b]
    };
    let mut seg = Segment::new(root);
    // 이미 들어간 폴더 (깨진 목록의 고리 막기)
    let mut visited: std::collections::HashSet<u32> = std::collections::HashSet::new();
    visited.insert(mft::ROOT as u32);
    let mut stack: Vec<(u32, u32, u16, bool)> = vec![(mft::ROOT as u32, 0, 0, false)];
    while let Some((rec, sidx, depth, is_users)) = stack.pop() {
        if depth > 600 {
            continue;
        }
        for &i in children(rec) {
            let it = &l.items[i as usize];
            if it.recno == rec || it.recno == mft::ROOT as u32 {
                continue;
            }
            let name = l.name(it);
            if is_users {
                if let Some(u) = user {
                    let ok = name.eq_ignore_ascii_case(u) || name.eq_ignore_ascii_case("Public");
                    if !ok {
                        continue;
                    }
                }
            }
            let flags = attrs_to_flags(it.attrs, it.reparse_tag);
            let e = RawEntry {
                name: name.to_string(),
                flags,
                size: it.size,
                mtime: crate::scan::filetime_to_unix(it.mtime),
            };
            let idx = seg.add(sidx, &e);
            if flags & fl::DIR != 0 && flags & fl::LINK == 0 {
                if !excludes.is_empty() && crate::scan::is_excluded(&seg.path_of(idx), excludes) {
                    continue;
                }
                if visited.insert(it.recno) {
                    let users = depth == 0 && name.eq_ignore_ascii_case("Users");
                    stack.push((it.recno, idx, depth + 1, users));
                }
            }
        }
    }
    seg
}

/// 뿌리에서 닿는 항목만 남기는 표시 — `Users` 아래는 이 사용자·공용(Public) 폴더만 (도우미가 보내기 전에 거름)
pub fn visible(l: &Listing, user: Option<&str>) -> Vec<bool> {
    let n = l.items.len();
    let mut keep = vec![false; n];
    let mut order: Vec<u32> = (0..n as u32).collect();
    order.sort_unstable_by_key(|&i| l.items[i as usize].parent);
    let mut visited: std::collections::HashSet<u32> = std::collections::HashSet::new();
    visited.insert(mft::ROOT as u32);
    let mut stack: Vec<(u32, u16, bool)> = vec![(mft::ROOT as u32, 0, false)];
    while let Some((rec, depth, is_users)) = stack.pop() {
        if depth > 600 {
            continue;
        }
        let a = order.partition_point(|&i| l.items[i as usize].parent < rec);
        let b = order.partition_point(|&i| l.items[i as usize].parent <= rec);
        for &i in &order[a..b] {
            let it = &l.items[i as usize];
            if it.recno == rec || it.recno == mft::ROOT as u32 {
                // 뿌리 자신(이름 ".")은 둠
                if it.recno == mft::ROOT as u32 && rec == mft::ROOT as u32 {
                    keep[i as usize] = true;
                }
                continue;
            }
            let name = l.name(it);
            if is_users {
                let ok = name.eq_ignore_ascii_case("Public") || user.map(|u| name.eq_ignore_ascii_case(u)).unwrap_or(false);
                if !ok {
                    continue;
                }
            }
            keep[i as usize] = true;
            if it.is_dir() && visited.insert(it.recno) {
                stack.push((it.recno, depth + 1, depth == 0 && name.eq_ignore_ascii_case("Users")));
            }
        }
    }
    keep
}

/// 경로가 다른 사용자 폴더 안인가 (`X:\Users\<남>\…`)
pub fn other_users_path(path: &str, user: Option<&str>) -> bool {
    let b = path.as_bytes();
    if b.len() < 10 || b[1] != b':' || !path.get(2..9).map(|s| s.eq_ignore_ascii_case("\\Users\\")).unwrap_or(false) {
        return false;
    }
    let rest = &path[9..];
    let name = rest.split('\\').next().unwrap_or("");
    if name.is_empty() || name.eq_ignore_ascii_case("Public") {
        return false;
    }
    !user.map(|u| name.eq_ignore_ascii_case(u)).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mft::Item;

    fn item(recno: u32, parent: u32, dir: bool, size: u64) -> Item {
        Item { recno, parent, attrs: if dir { 0x10 } else { 0x20 }, size, mtime: 133_000_000_000_000_000, ..Default::default() }
    }

    #[test]
    fn tree() {
        let mut l = Listing::default();
        l.push(item(5, 5, true, 0), ".");
        l.push(item(30, 5, true, 0), "Users");
        l.push(item(31, 30, true, 0), "me");
        l.push(item(32, 30, true, 0), "someone");
        l.push(item(33, 31, true, 0), "Desktop");
        l.push(item(40, 33, false, 1234), "SEED LAB 계획.hwpx");
        l.push(item(41, 32, false, 1), "남의 파일.txt");
        l.push(item(50, 5, true, 0), "skip");
        l.push(item(51, 50, false, 1), "안 보임.txt");
        l.push(item(60, 999, false, 1), "고아.txt");
        // 고리: 70 ↔ 71
        l.push(item(70, 71, true, 0), "고리A");
        l.push(item(71, 70, true, 0), "고리B");
        let sep = crate::index::SEP as char;
        let root = format!("C:{sep}");
        let ex = vec![format!("C:{sep}skip")];
        let seg = build_segment(&l, &root, &ex, Some("me"));
        let names: Vec<String> = (1..seg.len() as u32).map(|i| seg.path_of(i)).collect();
        assert!(names.contains(&format!("C:{sep}Users{sep}me{sep}Desktop{sep}SEED LAB 계획.hwpx")), "{names:?}");
        assert!(!names.iter().any(|n| n.contains("someone")), "다른 사용자 폴더는 뺌");
        assert!(names.contains(&format!("C:{sep}skip")), "제외 폴더 자신은 있음");
        assert!(!names.iter().any(|n| n.contains("안 보임")), "제외 폴더 안은 없음");
        assert!(!names.iter().any(|n| n.contains("고아") || n.contains("고리")));
        let i = seg.lookup(&format!("C:{sep}Users{sep}me{sep}Desktop{sep}SEED LAB 계획.hwpx")).unwrap();
        assert_eq!(seg.size[i as usize], 1234);
        assert!(seg.mtime[i as usize] > 1_600_000_000);
        // 바탕 화면은 사용자 문서 표시
        assert!(seg.flags[i as usize] & fl::USERDOC != 0);
        // 도우미 쪽 거르기도 같음
        let keep = visible(&l, Some("me"));
        let kept: Vec<&str> = l.items.iter().zip(&keep).filter(|(_, k)| **k).map(|(it, _)| l.name(it)).collect();
        assert!(kept.contains(&"SEED LAB 계획.hwpx") && kept.contains(&"me") && kept.contains(&"."));
        assert!(!kept.contains(&"someone") && !kept.contains(&"남의 파일.txt") && !kept.contains(&"고아.txt"));
        assert!(other_users_path(r"C:\Users\someone\a.txt", Some("me")));
        assert!(!other_users_path(r"C:\Users\ME\a.txt", Some("me")));
        assert!(!other_users_path(r"C:\Users\Public\a.txt", Some("me")));
        assert!(!other_users_path(r"C:\Windows\a.txt", Some("me")));
        assert!(other_users_path(r"D:\Users\x\a.txt", None));
    }

    /// 실제 NTFS 이미지로 시험 (FF_NTFS_IMG=이미지 경로, 리눅스에서 mkntfs + ntfs-3g 로 만듦)
    #[test]
    #[ignore]
    fn real_image() {
        let Ok(p) = std::env::var("FF_NTFS_IMG") else { return };
        let mut f = std::fs::File::open(p).unwrap();
        let t = std::time::Instant::now();
        let l = mft::read_all(&mut f, |_| {}).unwrap();
        println!("항목 {}개 {:?}", l.items.len(), t.elapsed());
        let sep = crate::index::SEP as char;
        let seg = build_segment(&l, &format!("X:{sep}"), &[], None);
        let get = |p: &str| seg.lookup(&format!("X:{sep}{}", p.replace('/', &sep.to_string())));
        let a = get("문서/SEED LAB/사업계획서.txt").expect("사업계획서");
        assert_eq!(seg.size[a as usize], 6);
        let b = get("문서/큰파일.bin").expect("큰 파일");
        assert_eq!(seg.size[b as usize], 300_000);
        assert!(get("Users/me/Desktop/링크.txt").is_some(), "하드 링크");
        assert!(get("문서/f_2999.txt").is_some());
        let files = (1..seg.len() as u32).filter(|&i| !seg.is_dir(i)).count();
        assert!(files >= 3003, "파일 {files}개");
    }

    /// 큰 이미지 (MFT 가 여러 조각): FF_NTFS_BIG
    #[test]
    #[ignore]
    fn big_image() {
        let Ok(p) = std::env::var("FF_NTFS_BIG") else { return };
        let mut f = std::fs::File::open(p).unwrap();
        let t = std::time::Instant::now();
        let l = mft::read_all(&mut f, |_| {}).unwrap();
        let sep = crate::index::SEP as char;
        let seg = build_segment(&l, &format!("X:{sep}"), &[], None);
        println!("항목 {}개, 색인 {}개 {:?}", l.items.len(), seg.live(), t.elapsed());
        for d in [0, 31, 59] {
            for i in [0, 499, 999] {
                let q = format!("X:{sep}폴더{d}{sep}하위{sep}문서_{i}.txt");
                let x = seg.lookup(&q).unwrap_or_else(|| panic!("{q}"));
                assert_eq!(seg.size[x as usize], (i % 50) as u64);
            }
            let b = seg.lookup(&format!("X:{sep}폴더{d}{sep}채움.bin")).unwrap();
            assert_eq!(seg.size[b as usize], 3 * 1024 * 1024);
        }
        let files = (1..seg.len() as u32).filter(|&i| !seg.is_dir(i)).count();
        assert_eq!(files, 60 * 1001);
    }
}
