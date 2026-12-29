//! 파일 이름 색인
//!
//! 드라이브(또는 사용자가 넣은 폴더) 하나가 조각(Segment) 하나임.
//! 항목을 열 단위 배열로 메모리에 들고 있어 100만 개도 수십 MB 안에서 수 ms 만에 훑음.
//! 0번 항목은 뿌리(드라이브) 자신임.

use std::io::{self, Read, Write};
use std::path::Path;

pub const NONE: u32 = u32::MAX;

#[cfg(windows)]
pub const SEP: u8 = b'\\';
#[cfg(not(windows))]
pub const SEP: u8 = b'/';

/// 항목 표시(비트)
pub mod fl {
    pub const DIR: u16 = 1;
    pub const HIDDEN: u16 = 2;
    /// 파일 특성 '시스템'
    pub const SYSTEM: u16 = 4;
    /// 내용이 PC에 없는 클라우드 전용 파일(열면 내려받음)
    pub const CLOUD: u16 = 8;
    /// 지워진 자리
    pub const DEAD: u16 = 16;
    /// 윈도·프로그램 폴더·AppData 같은 시스템 영역 안
    pub const SYSAREA: u16 = 32;
    /// 연결(심볼릭 링크·정션) — 따라 들어가지 않음
    pub const LINK: u16 = 64;
    /// 바탕 화면·문서·다운로드 안
    pub const USERDOC: u16 = 128;
    /// 부모에게서 물려받는 표시
    pub const INHERIT: u16 = SYSAREA | USERDOC;

    /// 기본 화면에서 숨기는 항목 (시스템 영역, 숨김+시스템 특성)
    #[inline]
    pub fn sys_hidden(f: u16) -> bool {
        f & SYSAREA != 0 || (f & HIDDEN != 0 && f & SYSTEM != 0)
    }
}

/// 목록을 읽을 때 얻는 항목 하나
#[derive(Clone, Debug)]
pub struct RawEntry {
    pub name: String,
    pub flags: u16,
    pub size: u64,
    pub mtime: u32,
}

pub struct Segment {
    /// 뿌리 경로 (예: `C:\`, `N:\`, `\\server\share\`, `/home/me/`)
    pub root_path: String,
    /// 색인을 다시 짤 때마다 바뀜 — 결과 목록이 옛 번호를 들고 있으면 다시 검색
    pub gen: u32,
    pub parent: Vec<u32>,
    pub first_child: Vec<u32>,
    pub next_sib: Vec<u32>,
    pub name_off: Vec<u32>,
    pub name_len: Vec<u16>,
    pub flags: Vec<u16>,
    pub size: Vec<u64>,
    pub mtime: Vec<u32>,
    pub names: Vec<u8>,
    pub dead: usize,
    /// 마지막으로 끝까지 훑은 시각(유닉스 초)
    pub scanned_at: u64,
    /// 볼륨 일련번호 (다른 USB가 같은 문자로 꽂혔는지 가림)
    pub serial: u64,
    /// 이름 검색용 접은 이름 띠 (저장하지 않음, 불러온 뒤 뒤에서 만듦)
    pub fold: crate::fold::FoldCell,
}

fn root_name(root_path: &str) -> &str {
    let t = root_path.trim_end_matches(['\\', '/']);
    t
}

impl Segment {
    pub fn new(root_path: &str) -> Segment {
        let mut rp = root_path.to_string();
        if !rp.ends_with(['\\', '/']) {
            rp.push(SEP as char);
        }
        let mut s = Segment {
            root_path: rp.clone(),
            gen: 1,
            parent: Vec::new(),
            first_child: Vec::new(),
            next_sib: Vec::new(),
            name_off: Vec::new(),
            name_len: Vec::new(),
            flags: Vec::new(),
            size: Vec::new(),
            mtime: Vec::new(),
            names: Vec::new(),
            dead: 0,
            scanned_at: 0,
            serial: 0,
            fold: Default::default(),
        };
        let rn = root_name(&rp).as_bytes().to_vec();
        s.push_raw(NONE, &rn, fl::DIR, 0, 0);
        s
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.parent.len()
    }

    #[inline]
    pub fn live(&self) -> usize {
        self.len() - self.dead
    }

    #[inline]
    pub fn name(&self, i: u32) -> &[u8] {
        let o = self.name_off[i as usize] as usize;
        &self.names[o..o + self.name_len[i as usize] as usize]
    }

    #[inline]
    pub fn name_str(&self, i: u32) -> &str {
        // 넣을 때 String 에서 왔으므로 항상 올바른 UTF-8
        std::str::from_utf8(self.name(i)).unwrap_or("")
    }

    #[inline]
    pub fn is_dir(&self, i: u32) -> bool {
        self.flags[i as usize] & fl::DIR != 0
    }

    #[inline]
    pub fn is_dead(&self, i: u32) -> bool {
        self.flags[i as usize] & fl::DEAD != 0
    }

    fn push_raw(&mut self, parent: u32, name: &[u8], flags: u16, size: u64, mtime: u32) -> u32 {
        let i = self.parent.len() as u32;
        let len = name.len().min(u16::MAX as usize);
        self.parent.push(parent);
        self.first_child.push(NONE);
        self.next_sib.push(NONE);
        self.name_off.push(self.names.len() as u32);
        self.name_len.push(len as u16);
        self.names.extend_from_slice(&name[..len]);
        self.flags.push(flags);
        self.size.push(size);
        self.mtime.push(mtime);
        i
    }

    /// 부모 아래에 새 항목을 붙임
    pub fn add(&mut self, parent: u32, e: &RawEntry) -> u32 {
        let f = (e.flags & !fl::INHERIT & !fl::DEAD) | self.area_flags(parent, e.name.as_bytes(), e.flags & fl::DIR != 0);
        let i = self.push_raw(parent, e.name.as_bytes(), f, e.size, e.mtime);
        self.next_sib[i as usize] = self.first_child[parent as usize];
        self.first_child[parent as usize] = i;
        i
    }

    /// 시스템 영역·사용자 문서 영역 판정
    fn area_flags(&self, parent: u32, name: &[u8], is_dir: bool) -> u16 {
        let pf = self.flags[parent as usize];
        let mut f = pf & fl::INHERIT;
        if !is_dir {
            return f;
        }
        let lower: Vec<u8> = name.iter().map(|b| b.to_ascii_lowercase()).collect();
        let l = lower.as_slice();
        // 어디에 있든 시스템 영역으로 보는 폴더
        const ANYWHERE: &[&[u8]] = &[
            b"appdata", b"node_modules", b".git", b".svn", b".hg", b"__pycache__", b".cache",
            b".gradle", b".nuget", b".cargo", b".rustup", b"$recycle.bin", b"system volume information",
            b"site-packages", b".vs", b".idea",
        ];
        if ANYWHERE.contains(&l) {
            f |= fl::SYSAREA;
        }
        // 드라이브 바로 아래에서만 시스템 영역인 폴더
        if parent == 0 {
            const AT_ROOT: &[&[u8]] = &[
                b"windows", b"program files", b"program files (x86)", b"programdata", b"recovery",
                b"$windows.~bt", b"$windows.~ws", b"$winreagent", b"$sysreset", b"perflogs", b"msocache",
                b"config.msi", b"windows.old", b"$getcurrent", b"esd", b"onedrivetemp", b"intel", b"amd",
                b"nvidia", b"drivers",
                // 리눅스(개발·시험용)
                b"proc", b"sys", b"dev", b"usr", b"lib", b"lib64", b"bin", b"sbin", b"etc", b"var", b"run",
                b"snap", b"boot",
            ];
            if AT_ROOT.contains(&l) {
                f |= fl::SYSAREA;
            }
        }
        // C:\Users\<이름>\바탕 화면·문서·다운로드
        if f & fl::USERDOC == 0 && parent != 0 {
            let gp = self.parent[parent as usize];
            if gp != NONE && gp != 0 && self.parent[gp as usize] == 0 {
                let users = self.name(gp).eq_ignore_ascii_case(b"users") || self.name(gp).eq_ignore_ascii_case(b"home");
                if users {
                    const DOCS: &[&str] = &[
                        "desktop", "documents", "downloads", "바탕 화면", "문서", "다운로드", "onedrive",
                        "pictures", "사진", "videos", "동영상", "music", "음악",
                    ];
                    let s = String::from_utf8_lossy(l);
                    if DOCS.iter().any(|d| s == *d) || s.starts_with("onedrive") {
                        f |= fl::USERDOC;
                    }
                }
            }
        }
        f
    }

    /// 이름이 같은 자식 찾기 (윈도는 대소문자 구별 없음)
    pub fn find_child(&self, parent: u32, name: &[u8]) -> Option<u32> {
        let mut c = self.first_child[parent as usize];
        while c != NONE {
            if name_eq(self.name(c), name) {
                return Some(c);
            }
            c = self.next_sib[c as usize];
        }
        None
    }

    /// 뿌리 기준 상대 경로 또는 전체 경로로 항목 찾기
    pub fn lookup(&self, path: &str) -> Option<u32> {
        let rel = self.relative(path)?;
        let mut cur = 0u32;
        for part in rel.split(['\\', '/']).filter(|p| !p.is_empty()) {
            cur = self.find_child(cur, part.as_bytes())?;
        }
        Some(cur)
    }

    /// 전체 경로를 뿌리 기준 상대 경로로 (이 조각에 속하지 않으면 None)
    pub fn relative<'a>(&self, path: &'a str) -> Option<&'a str> {
        let rp = self.root_path.as_str();
        if path.len() + 1 == rp.len() && path_prefix_eq(rp, path) {
            return Some("");
        }
        // 뿌리 길이가 한글 글자 가운데에 걸리면 이 조각이 아님 (잘라 보면 멈춤)
        if let (Some(head), Some(tail)) = (path.get(..rp.len()), path.get(rp.len()..)) {
            if path_prefix_eq(head, rp) {
                return Some(tail);
            }
        }
        None
    }

    /// 형제 목록에서 떼어 냄
    fn unlink(&mut self, i: u32) {
        let p = self.parent[i as usize];
        if p == NONE {
            return;
        }
        let mut c = self.first_child[p as usize];
        if c == i {
            self.first_child[p as usize] = self.next_sib[i as usize];
        } else {
            while c != NONE {
                let n = self.next_sib[c as usize];
                if n == i {
                    self.next_sib[c as usize] = self.next_sib[i as usize];
                    break;
                }
                c = n;
            }
        }
        self.next_sib[i as usize] = NONE;
    }

    /// 항목과 그 아래를 모두 지움
    pub fn remove(&mut self, i: u32) {
        if i == 0 || self.is_dead(i) {
            return;
        }
        self.unlink(i);
        let mut stack = vec![i];
        while let Some(x) = stack.pop() {
            if self.flags[x as usize] & fl::DEAD == 0 {
                self.flags[x as usize] |= fl::DEAD;
                self.dead += 1;
            }
            let mut c = self.first_child[x as usize];
            while c != NONE {
                stack.push(c);
                c = self.next_sib[c as usize];
            }
            self.first_child[x as usize] = NONE;
        }
    }

    /// 이름 바꾸기·옮기기 (아래 항목은 그대로 따라감) — 다음 판 USN 변경 기록 반영용
    #[allow(dead_code)]
    pub fn move_to(&mut self, i: u32, new_parent: u32, new_name: &str) {
        if i == 0 || self.is_dead(i) || self.is_dead(new_parent) {
            return;
        }
        // 자기 아래로 옮기는 것은 막음
        let mut a = new_parent;
        while a != NONE {
            if a == i {
                return;
            }
            a = self.parent[a as usize];
        }
        self.unlink(i);
        if self.name(i) != new_name.as_bytes() {
            // 이름이 바뀌면 띠가 맞지 않음 → 다시 만들게
            self.fold.clear();
            let off = self.names.len() as u32;
            let len = new_name.len().min(u16::MAX as usize);
            self.names.extend_from_slice(&new_name.as_bytes()[..len]);
            self.name_off[i as usize] = off;
            self.name_len[i as usize] = len as u16;
        }
        self.parent[i as usize] = new_parent;
        self.next_sib[i as usize] = self.first_child[new_parent as usize];
        self.first_child[new_parent as usize] = i;
        // 영역 표시 다시 계산 (아래까지)
        let mut stack = vec![i];
        let mut area_changed = false;
        while let Some(x) = stack.pop() {
            let p = self.parent[x as usize];
            let is_dir = self.is_dir(x);
            let name = self.name(x).to_vec();
            let nf = self.area_flags(p, &name, is_dir);
            let f = &mut self.flags[x as usize];
            let old = *f;
            *f = (*f & !fl::INHERIT) | nf;
            area_changed |= fl::sys_hidden(old) != fl::sys_hidden(*f);
            let mut c = self.first_child[x as usize];
            while c != NONE {
                stack.push(c);
                c = self.next_sib[c as usize];
            }
        }
        // 보이는 항목 띠에 들거나 빠져야 함 → 다시 만들게
        if area_changed {
            self.fold.clear();
        }
    }

    pub fn set_meta(&mut self, i: u32, e: &RawEntry) {
        let old = self.flags[i as usize];
        let keep = old & (fl::INHERIT | fl::DEAD);
        self.flags[i as usize] = (e.flags & !fl::INHERIT & !fl::DEAD) | keep;
        if fl::sys_hidden(old) != fl::sys_hidden(self.flags[i as usize]) {
            self.fold.clear();
        }
        self.size[i as usize] = e.size;
        self.mtime[i as usize] = e.mtime;
    }

    #[allow(dead_code)]
    /// 깊이 (뿌리 = 0)
    pub fn depth(&self, mut i: u32) -> u32 {
        let mut d = 0;
        while i != 0 && i != NONE {
            i = self.parent[i as usize];
            d += 1;
        }
        d
    }

    /// 전체 경로
    pub fn path_of(&self, i: u32) -> String {
        let mut parts: Vec<u32> = Vec::with_capacity(16);
        let mut x = i;
        while x != NONE {
            parts.push(x);
            x = self.parent[x as usize];
        }
        let mut out = Vec::with_capacity(128);
        for (k, p) in parts.iter().rev().enumerate() {
            if k > 0 {
                out.push(SEP);
            }
            out.extend_from_slice(self.name(*p));
        }
        if parts.len() == 1 {
            // 뿌리 자신은 원래 경로 그대로
            return self.root_path.clone();
        }
        String::from_utf8(out).unwrap_or_default()
    }

    /// 경로를 바이트로 (검색 중 경로 조건 확인용, 할당 재사용)
    pub fn path_into(&self, i: u32, out: &mut Vec<u8>, stack: &mut Vec<u32>) {
        stack.clear();
        out.clear();
        let mut x = i;
        while x != NONE {
            stack.push(x);
            x = self.parent[x as usize];
        }
        for (k, p) in stack.iter().rev().enumerate() {
            if k > 0 {
                out.push(SEP);
            }
            out.extend_from_slice(self.name(*p));
        }
    }

    /// 부모 폴더 경로
    pub fn dir_of(&self, i: u32) -> String {
        let p = self.parent[i as usize];
        if p == NONE {
            return String::new();
        }
        self.path_of(p)
    }

    #[allow(dead_code)]
    /// `anc` 아래(또는 같음)인가
    pub fn is_under(&self, mut i: u32, anc: u32) -> bool {
        while i != NONE {
            if i == anc {
                return true;
            }
            i = self.parent[i as usize];
        }
        false
    }

    /// 지워진 자리를 없애고 새로 짬 (번호가 바뀌므로 gen 증가)
    pub fn compact(&self) -> Segment {
        let mut out = Segment {
            root_path: self.root_path.clone(),
            gen: self.gen.wrapping_add(1).max(1),
            parent: Vec::with_capacity(self.live()),
            first_child: Vec::with_capacity(self.live()),
            next_sib: Vec::with_capacity(self.live()),
            name_off: Vec::with_capacity(self.live()),
            name_len: Vec::with_capacity(self.live()),
            flags: Vec::with_capacity(self.live()),
            size: Vec::with_capacity(self.live()),
            mtime: Vec::with_capacity(self.live()),
            names: Vec::with_capacity(self.names.len()),
            dead: 0,
            scanned_at: self.scanned_at,
            serial: self.serial,
            fold: Default::default(),
        };
        // 너비 우선으로 다시 붙임 — 같은 폴더의 항목이 이웃하게 되어 훑기도 빨라짐
        let mut queue: std::collections::VecDeque<(u32, u32)> = std::collections::VecDeque::new();
        let r = out.push_raw(NONE, self.name(0), self.flags[0], self.size[0], self.mtime[0]);
        queue.push_back((0, r));
        while let Some((old, new)) = queue.pop_front() {
            // 원래 형제 순서를 지키려고 모아서 거꾸로 붙임
            let mut kids = Vec::new();
            let mut c = self.first_child[old as usize];
            while c != NONE {
                if !self.is_dead(c) {
                    kids.push(c);
                }
                c = self.next_sib[c as usize];
            }
            let mut newk = Vec::with_capacity(kids.len());
            for &k in &kids {
                let n = out.push_raw(new, self.name(k), self.flags[k as usize], self.size[k as usize], self.mtime[k as usize]);
                newk.push(n);
            }
            // 연결: 처음 자식 = 첫 번째, 이어서 차례대로
            let mut next = NONE;
            for &n in newk.iter().rev() {
                out.next_sib[n as usize] = next;
                next = n;
            }
            out.first_child[new as usize] = next;
            for (k, n) in kids.into_iter().zip(newk) {
                if self.first_child[k as usize] != NONE {
                    queue.push_back((k, n));
                }
            }
        }
        out
    }

    // ───────────── 저장·불러오기 ─────────────

    const MAGIC: &'static [u8; 4] = b"FFIX";
    const VERSION: u32 = 2;

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let tmp = path.with_extension("tmp");
        {
            let f = std::fs::File::create(&tmp)?;
            let mut w = io::BufWriter::with_capacity(1 << 20, f);
            let mut h = Fnv::new();
            let mut put = |w: &mut io::BufWriter<std::fs::File>, b: &[u8]| -> io::Result<()> {
                h.update(b);
                w.write_all(b)
            };
            w.write_all(Self::MAGIC)?;
            w.write_all(&Self::VERSION.to_le_bytes())?;
            let rp = self.root_path.as_bytes();
            put(&mut w, &(rp.len() as u32).to_le_bytes())?;
            put(&mut w, rp)?;
            put(&mut w, &self.serial.to_le_bytes())?;
            put(&mut w, &self.scanned_at.to_le_bytes())?;
            put(&mut w, &(self.len() as u32).to_le_bytes())?;
            put(&mut w, &(self.names.len() as u32).to_le_bytes())?;
            put(&mut w, &(self.dead as u32).to_le_bytes())?;
            put(&mut w, &u32s(&self.parent))?;
            put(&mut w, &u32s(&self.first_child))?;
            put(&mut w, &u32s(&self.next_sib))?;
            put(&mut w, &u32s(&self.name_off))?;
            put(&mut w, &u16s(&self.name_len))?;
            put(&mut w, &u16s(&self.flags))?;
            put(&mut w, &u64s(&self.size))?;
            put(&mut w, &u32s(&self.mtime))?;
            put(&mut w, &self.names)?;
            let sum = h.finish();
            w.write_all(&sum.to_le_bytes())?;
            w.flush()?;
            w.get_ref().sync_all().ok();
        }
        std::fs::rename(&tmp, path)
    }

    pub fn load(path: &Path) -> io::Result<Segment> {
        let mut data = Vec::new();
        std::fs::File::open(path)?.read_to_end(&mut data)?;
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "색인 파일이 손상됨");
        if data.len() < 16 || &data[..4] != Self::MAGIC {
            return Err(bad());
        }
        if u32::from_le_bytes(data[4..8].try_into().unwrap()) != Self::VERSION {
            return Err(bad());
        }
        let body = &data[8..data.len() - 8];
        let sum = u64::from_le_bytes(data[data.len() - 8..].try_into().unwrap());
        let mut h = Fnv::new();
        h.update(body);
        if h.finish() != sum {
            return Err(bad());
        }
        let mut r = Cursor { b: body, p: 0 };
        let rpl = r.u32().ok_or_else(bad)? as usize;
        let rp = String::from_utf8(r.bytes(rpl).ok_or_else(bad)?.to_vec()).map_err(|_| bad())?;
        let serial = r.u64().ok_or_else(bad)?;
        let scanned_at = r.u64().ok_or_else(bad)?;
        let n = r.u32().ok_or_else(bad)? as usize;
        let nl = r.u32().ok_or_else(bad)? as usize;
        let dead = r.u32().ok_or_else(bad)? as usize;
        let parent = r.vec_u32(n).ok_or_else(bad)?;
        let first_child = r.vec_u32(n).ok_or_else(bad)?;
        let next_sib = r.vec_u32(n).ok_or_else(bad)?;
        let name_off = r.vec_u32(n).ok_or_else(bad)?;
        let name_len = r.vec_u16(n).ok_or_else(bad)?;
        let flags = r.vec_u16(n).ok_or_else(bad)?;
        let size = r.vec_u64(n).ok_or_else(bad)?;
        let mtime = r.vec_u32(n).ok_or_else(bad)?;
        let names = r.bytes(nl).ok_or_else(bad)?.to_vec();
        if n == 0 || r.p != body.len() {
            return Err(bad());
        }
        // 범위 확인 — 손상된 파일로 프로그램이 죽지 않게
        for i in 0..n {
            let ok = (parent[i] == NONE || (parent[i] as usize) < n)
                && (first_child[i] == NONE || (first_child[i] as usize) < n)
                && (next_sib[i] == NONE || (next_sib[i] as usize) < n)
                && (name_off[i] as usize + name_len[i] as usize) <= nl;
            if !ok {
                return Err(bad());
            }
        }
        if std::str::from_utf8(&names).is_err() {
            return Err(bad());
        }
        Ok(Segment {
            root_path: rp,
            gen: 1,
            parent,
            first_child,
            next_sib,
            name_off,
            name_len,
            flags,
            size,
            mtime,
            names,
            dead,
            scanned_at,
            serial,
            fold: Default::default(),
        })
    }
}

/// 이름 비교 (윈도: 대소문자 무시)
#[inline]
pub fn name_eq(a: &[u8], b: &[u8]) -> bool {
    #[cfg(windows)]
    {
        a.eq_ignore_ascii_case(b)
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

fn path_prefix_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        // 길이가 다르면 마지막 구분자 차이만 허용
        let (s, l) = if a.len() < b.len() { (a, b) } else { (b, a) };
        return l.len() == s.len() + 1 && l.ends_with(['\\', '/']) && path_prefix_eq(s, &l[..s.len()]);
    }
    a.bytes().zip(b.bytes()).all(|(x, y)| {
        let x = if x == b'/' { b'\\' } else { x };
        let y = if y == b'/' { b'\\' } else { y };
        if cfg!(windows) {
            x.eq_ignore_ascii_case(&y)
        } else {
            x == y
        }
    })
}

fn u32s(v: &[u32]) -> Vec<u8> {
    let mut o = Vec::with_capacity(v.len() * 4);
    for x in v {
        o.extend_from_slice(&x.to_le_bytes());
    }
    o
}
fn u16s(v: &[u16]) -> Vec<u8> {
    let mut o = Vec::with_capacity(v.len() * 2);
    for x in v {
        o.extend_from_slice(&x.to_le_bytes());
    }
    o
}
fn u64s(v: &[u64]) -> Vec<u8> {
    let mut o = Vec::with_capacity(v.len() * 8);
    for x in v {
        o.extend_from_slice(&x.to_le_bytes());
    }
    o
}

struct Cursor<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> Cursor<'a> {
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let e = self.p.checked_add(n)?;
        if e > self.b.len() {
            return None;
        }
        let s = &self.b[self.p..e];
        self.p = e;
        Some(s)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.bytes(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.bytes(8)?.try_into().ok()?))
    }
    fn vec_u32(&mut self, n: usize) -> Option<Vec<u32>> {
        let b = self.bytes(n.checked_mul(4)?)?;
        Some(b.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect())
    }
    fn vec_u16(&mut self, n: usize) -> Option<Vec<u16>> {
        let b = self.bytes(n.checked_mul(2)?)?;
        Some(b.chunks_exact(2).map(|c| u16::from_le_bytes(c.try_into().unwrap())).collect())
    }
    fn vec_u64(&mut self, n: usize) -> Option<Vec<u64>> {
        let b = self.bytes(n.checked_mul(8)?)?;
        Some(b.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect())
    }
}

/// 손상 확인용 해시 (8바이트 단위 FNV — 나눠 넣어도 같은 값)
pub struct Fnv {
    h: u64,
    pend: [u8; 8],
    np: usize,
}
impl Fnv {
    pub fn new() -> Fnv {
        Fnv { h: 0xcbf29ce484222325, pend: [0; 8], np: 0 }
    }
    #[inline]
    fn mix(&mut self, w: u64) {
        self.h ^= w;
        self.h = self.h.wrapping_mul(0x100000001b3);
    }
    pub fn update(&mut self, mut b: &[u8]) {
        if self.np > 0 {
            let take = (8 - self.np).min(b.len());
            self.pend[self.np..self.np + take].copy_from_slice(&b[..take]);
            self.np += take;
            b = &b[take..];
            if self.np < 8 {
                return;
            }
            let w = u64::from_le_bytes(self.pend);
            self.mix(w);
            self.np = 0;
        }
        let mut it = b.chunks_exact(8);
        for c in &mut it {
            self.mix(u64::from_le_bytes(c.try_into().unwrap()));
        }
        let r = it.remainder();
        self.pend[..r.len()].copy_from_slice(r);
        self.np = r.len();
    }
    pub fn finish(&self) -> u64 {
        let mut h = self.h;
        for &x in &self.pend[..self.np] {
            h ^= x as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^ (self.np as u64)
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str, dir: bool) -> RawEntry {
        RawEntry { name: name.into(), flags: if dir { fl::DIR } else { 0 }, size: 10, mtime: 100 }
    }

    fn sample() -> Segment {
        let mut s = Segment::new(if cfg!(windows) { "C:\\" } else { "/" });
        let users = s.add(0, &e("Users", true));
        let me = s.add(users, &e("me", true));
        let docs = s.add(me, &e("Documents", true));
        s.add(docs, &e("seed lab 보고서.hwp", false));
        s.add(docs, &e("계약서.pdf", false));
        let win = s.add(0, &e("Windows", true));
        s.add(win, &e("notepad.exe", false));
        s
    }

    #[test]
    fn relative_never_cuts_hangul() {
        // 뿌리 길이가 다른 경로의 한글 글자 가운데에 걸려도 멈추지 않음
        let s = Segment::new("/tmp/ffui/cloudW");
        assert_eq!(s.relative("/tmp/ffui/docs/겸직/a.txt"), None);
        assert_eq!(s.relative("/tmp/ffui/cloudW/겸직"), Some("겸직"));
        let k = Segment::new("D:\\자료");
        assert_eq!(k.relative("D:\\자룡"), None);
    }

    #[test]
    fn add_lookup_path() {
        let s = sample();
        let sep = SEP as char;
        let p = format!("{}Users{sep}me{sep}Documents{sep}계약서.pdf", s.root_path);
        let i = s.lookup(&p).expect("찾아야 함");
        assert_eq!(s.name_str(i), "계약서.pdf");
        assert_eq!(s.path_of(i), p);
        let docs = s.parent[i as usize];
        assert!(s.flags[docs as usize] & fl::USERDOC != 0);
        assert!(s.flags[i as usize] & fl::USERDOC != 0);
        let n = s.lookup(&format!("{}Windows{sep}notepad.exe", s.root_path)).unwrap();
        assert!(s.flags[n as usize] & fl::SYSAREA != 0);
        assert_eq!(s.lookup(&s.root_path.clone()), Some(0));
    }

    #[test]
    fn remove_and_move() {
        let mut s = sample();
        let sep = SEP as char;
        let docs = s.lookup(&format!("{}Users{sep}me{sep}Documents", s.root_path)).unwrap();
        let win = s.lookup(&format!("{}Windows", s.root_path)).unwrap();
        s.move_to(docs, win, "문서함");
        let i = s.lookup(&format!("{}Windows{sep}문서함{sep}계약서.pdf", s.root_path)).unwrap();
        assert!(s.flags[i as usize] & fl::SYSAREA != 0);
        assert!(s.flags[i as usize] & fl::USERDOC == 0);
        s.remove(docs);
        assert!(s.is_dead(i));
        assert_eq!(s.dead, 3);
        assert!(s.lookup(&format!("{}Windows{sep}문서함", s.root_path)).is_none());
        let c = s.compact();
        assert_eq!(c.len(), s.live());
        assert!(c.lookup(&format!("{}Windows{sep}notepad.exe", s.root_path)).is_some());
        // 자기 아래로 옮기기 막기
        let mut s2 = sample();
        let users = s2.lookup(&format!("{}Users", s2.root_path)).unwrap();
        let me = s2.lookup(&format!("{}Users{sep}me", s2.root_path)).unwrap();
        s2.move_to(users, me, "x");
        assert_eq!(s2.name_str(users), "Users");
    }

    #[test]
    fn hash_split_invariant() {
        let data: Vec<u8> = (0..1000u32).map(|x| (x * 7) as u8).collect();
        let mut a = Fnv::new();
        a.update(&data);
        let mut b = Fnv::new();
        for c in data.chunks(3) {
            b.update(c);
        }
        assert_eq!(a.finish(), b.finish());
    }

    #[test]
    fn save_load_roundtrip() {
        let s = sample();
        let dir = std::env::temp_dir().join(format!("ffidx-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.ffi");
        s.save(&p).unwrap();
        let l = Segment::load(&p).unwrap();
        assert_eq!(l.len(), s.len());
        assert_eq!(l.names, s.names);
        assert_eq!(l.root_path, s.root_path);
        // 손상 감지
        let mut b = std::fs::read(&p).unwrap();
        let k = b.len() / 2;
        b[k] ^= 0xff;
        std::fs::write(&p, &b).unwrap();
        assert!(Segment::load(&p).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
