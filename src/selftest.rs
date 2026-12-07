//! 자동 시험 (`FeatherFind.exe --selftest <폴더>`) — 실제 윈도에서 훑기·검색·글자 뽑기·작업 프로세스를 확인
//!
//! GitHub Actions 윈도 서버에서 돌림. 통과하면 0, 아니면 1을 돌려줌.

use crate::content::{self, worker::Worker, Store};
use crate::index::{RawEntry, Segment};
use crate::query::Query;
use crate::scan::{self, ScanProgress};
use crate::search::{self, Filter, SortBy};
use parking_lot::RwLock;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

pub fn run(args: &[String]) -> i32 {
    let Some(dir) = args.first() else {
        println!("사용: --selftest <폴더>");
        return 2;
    };
    let mut fails: Vec<String> = Vec::new();
    let mut check = |ok: bool, what: &str| {
        println!("{} {what}", if ok { "[통과]" } else { "[실패]" });
        if !ok {
            fails.push(what.to_string());
        }
    };

    // 1) 드라이브 목록
    let t = Instant::now();
    let drives = scan::drives();
    for d in &drives {
        println!("  드라이브 {} 종류={:?} 이름='{}' 파일시스템='{}' 클라우드='{}' 응답={}", d.path, d.kind, d.label, d.fs, d.provider, d.responding);
    }
    check(!drives.is_empty() && t.elapsed() < Duration::from_secs(5), "드라이브 목록 (5초 안)");

    // 2) 훑기 (긴 경로 포함)
    let seg = RwLock::new(Segment::new(dir));
    let prog = ScanProgress::default();
    let t = Instant::now();
    scan::scan_into(&seg, 0, dir, 4, false, &prog, &[]);
    let g = seg.read();
    println!("  훑기: 항목 {}개, 오류 {}개, {:?}", g.live() - 1, prog.errors.load(std::sync::atomic::Ordering::Relaxed), t.elapsed());
    check(g.live() > 5, "폴더 훑기");
    let long = (1..g.len() as u32).map(|i| g.path_of(i)).filter(|p| p.len() > 260).count();
    println!("  260자 넘는 경로 {long}개");
    check(long > 0, "260자 넘는 긴 경로도 읽음");

    // 3) 경로 찾기·상태 읽기
    let some_file = (1..g.len() as u32).find(|&i| !g.is_dir(i) && g.name_str(i).contains("SEED"));
    if let Some(i) = some_file {
        let p = g.path_of(i);
        check(g.lookup(&p) == Some(i), "경로로 항목 찾기");
        let lower = p.to_lowercase();
        check(g.lookup(&lower) == Some(i) || !cfg!(windows), "대소문자 다른 경로로 찾기 (윈도)");
        let st = scan::stat_path(&p);
        check(st.as_ref().map(|e| e.size == g.size[i as usize]).unwrap_or(false), "파일 정보 읽기(크기 일치)");
    } else {
        check(false, "SEED 파일 찾기");
    }

    // 4) 검색 — 띄어 쓴 그대로 / 낱말 따로 / 초성
    let segs = [(0u16, &*g)];
    let names = |q: &str, phrase: bool| -> Vec<String> {
        let q = Query::parse(q, phrase);
        let mut h = search::search_names(&segs, &q, &Filter { show_system: true, ..Default::default() }, 2_000_000_000, None);
        search::sort_hits(&mut h, SortBy::Relevance, &|_| Some(&*g));
        h.iter().map(|x| g.name_str(x.idx).to_string()).collect()
    };
    let a = names("seed lab", true);
    println!("  'seed lab'(그대로): {a:?}");
    check(a.iter().any(|n| n.starts_with("SEED_LAB")) && !a.iter().any(|n| n.starts_with("lab_seed")), "띄어 쓴 그대로 찾기");
    let b = names("seed lab", false);
    check(b.iter().any(|n| n.starts_with("lab_seed")), "낱말 따로 찾기");
    let c = names("ㅅㅇㄱㅎ", true);
    println!("  초성: {c:?}");
    check(c.iter().any(|n| n.contains("사업계획서")), "초성 검색");

    // 5) 저장·불러오기
    let tmp = std::env::temp_dir().join("ff-selftest.ffi");
    let saved = g.save(&tmp).is_ok();
    let loaded = Segment::load(&tmp).map(|s| s.len() == g.len()).unwrap_or(false);
    check(saved && loaded, "색인 저장·불러오기");
    drop(g);

    // 6) 바뀐 파일 반영 (폴더 다시 읽기)
    let newf = scan::join(dir, "새로 만든 SEED LAB 메모.txt");
    let _ = std::fs::write(&newf, "seed lab 새 메모");
    let root_entries = seg.read().len();
    let _ = scan::refresh_dir(&seg, 0, dir, &prog, &[]);
    check(seg.read().lookup(&newf).is_some() && seg.read().len() == root_entries + 1, "새 파일 반영(중복 없이)");
    let _ = std::fs::remove_file(&newf);
    let _ = scan::refresh_dir(&seg, 0, dir, &prog, &[]);
    check(seg.read().lookup(&newf).is_none(), "지운 파일 반영");

    // 7) 문서 글자 뽑기 + 내용 검색
    let docs: Vec<String> = {
        let g = seg.read();
        (1..g.len() as u32)
            .filter(|&i| !g.is_dir(i) && !g.is_dead(i))
            .map(|i| g.path_of(i))
            .filter(|p| {
                let e = p.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
                content::extract::is_content_ext(&e)
            })
            .collect()
    };
    let db = std::env::temp_dir().join("ff-selftest.db");
    let _ = std::fs::remove_file(&db);
    let store = Store::open(&db);
    check(store.is_ok(), "내용 색인 DB 열기");
    let mut worker = Worker::spawn();
    check(worker.is_ok(), "글자 뽑기 작업 프로세스 띄우기");
    if let (Ok(store), Ok(w)) = (store, worker.as_mut()) {
        let mut ok = 0;
        for p in &docs {
            match w.extract(p, Duration::from_secs(60)) {
                Ok(t) => {
                    println!("  뽑기 {} → {}자", p.rsplit(['\\', '/']).next().unwrap_or(""), t.chars().count());
                    let e = scan::stat_path(p).unwrap_or(RawEntry { name: String::new(), flags: 0, size: 0, mtime: 0 });
                    if store.put(p, e.size, e.mtime, content::ST_OK, &t, "").is_ok() {
                        ok += 1;
                    }
                }
                Err(e) => println!("  뽑기 실패 {p}: {e:?}"),
            }
        }
        check(ok >= 3, "문서 글자 뽑기 (작업 프로세스)");
        let cancel = AtomicBool::new(false);
        let (hits, _) = store.search(&["seed lab".into()], 50, Duration::from_secs(5), &cancel);
        for h in &hits {
            println!("  내용 일치: {} ({}곳) {}", h.path.rsplit(['\\', '/']).next().unwrap_or(""), h.count, h.snippet);
        }
        check(hits.len() >= 2, "문서 내용 검색 (띄어쓰기·붙임표 무시)");
        let (hits2, _) = store.search(&["운영계획".into()], 50, Duration::from_secs(5), &cancel);
        check(!hits2.is_empty(), "한글 내용 검색");
    }
    let _ = std::fs::remove_file(&db);

    if fails.is_empty() {
        println!("SELFTEST OK");
        0
    } else {
        println!("SELFTEST FAILED: {}", fails.join(", "));
        1
    }
}
