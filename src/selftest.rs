//! 자동 시험 (`FeatherFind.exe --selftest <폴더>`) — 실제 윈도에서 훑기·검색·글자 뽑기·작업 프로세스를 확인
//!
//! GitHub Actions 윈도 서버에서 돌림. 통과하면 0, 아니면 1을 돌려줌.

use crate::content::worker::{Job, OutKind, Worker};
use crate::content::{self, Store};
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
        search::sort_hits(&mut h, SortBy::Relevance, search::DirOrder::Mixed, &|_| Some(&*g));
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
    // 조건 — 검색어 없이 조건만, 크기·날짜·확장자 (실제 디스크 크기·시각으로)
    let files: Vec<u32> = (1..g.len() as u32).filter(|&i| !g.is_dir(i) && !g.is_dead(i)).collect();
    let big = files.iter().map(|&i| g.size[i as usize]).max().unwrap_or(0);
    let want_big = files.iter().filter(|&&i| g.size[i as usize] == big).count();
    let got_big = names(&format!("size:>={big}"), true).len();
    println!("  조건 size:>={big} → {got_big}개 (기대 {want_big}개)");
    check(big > 0 && got_big == want_big, "크기 조건만으로 찾기");
    let some_ext = files.iter().map(|&i| crate::query::ext_of(g.name(i)).to_ascii_lowercase()).find(|e| !e.is_empty());
    if let Some(e) = some_ext {
        let e = String::from_utf8_lossy(&e).to_string();
        let want = files.iter().filter(|&&i| crate::query::ext_of(g.name(i)).eq_ignore_ascii_case(e.as_bytes())).count();
        let got = names(&format!("ext:{e}"), true).len();
        let without = names(&format!("size:>=0 -ext:{e}"), true).len();
        println!("  조건 ext:{e} → {got}개 (기대 {want}개), 빼기 → {without}개");
        check(got == want && without == files.len() - want, "확장자 넣기·빼기 조건");
    }
    let newest = files.iter().map(|&i| g.mtime[i as usize]).max().unwrap_or(0);
    let day = crate::cond::day_text(newest);
    let got_day = names(&format!("date:{day}"), true);
    println!("  조건 date:{day} → {}개", got_day.len());
    check(!got_day.is_empty() && names("date:1990", true).is_empty(), "날짜 조건");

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
            match w.run(Job::Text, p, Duration::from_secs(60)).map(|o| o.text) {
                Ok(t) => {
                    println!("  뽑기 {} → {}자", p.rsplit(['\\', '/']).next().unwrap_or(""), t.chars().count());
                    let e = scan::stat_path(p).unwrap_or(RawEntry { name: String::new(), flags: 0, size: 0, mtime: 0 });
                    if store.put(p, e.size, e.mtime, content::ST_OK, &t, "", content::src::DOC).is_ok() {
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

    // 8) 그림·스캔 PDF 글자 판독
    let lang = content::ocr::language();
    println!("  판독 언어: {lang:?}");
    let need_ocr = std::env::var("FF_REQUIRE_OCR").is_ok();
    if let Ok(w) = worker.as_mut() {
        let run = |w: &mut Worker, job: Job, name: &str, secs: u64| {
            let p = scan::join(dir, name);
            let t = Instant::now();
            let r = w.run(job, &p, Duration::from_secs(secs));
            match &r {
                Ok(o) => println!("  {job:?} {name} → {:?} {}자 {:?}: {}", o.kind, o.text.chars().count(), t.elapsed(), o.text.chars().take(80).collect::<String>()),
                Err(e) => println!("  {job:?} {name} → 실패 {e:?}"),
            }
            r.ok()
        };
        let o = run(w, Job::Text, "캡처 기록.png", 30);
        check(o.map(|o| o.kind == OutKind::Ocr && o.text.contains("운영 계획")).unwrap_or(false), "깃털 캡처가 남긴 판독 결과 읽기");
        let cap = content::ocr::capture_data(std::path::Path::new(&scan::join(dir, "캡처 기록.png")));
        check(cap.map(|c| c.words.len() == 3 && c.from_capture && c.app == "chrome").unwrap_or(false), "깃털 캡처 낱말 자리·출처 읽기 (미리보기 형광펜)");
        let o = run(w, Job::Text, "판독시험.png", 30);
        check(o.map(|o| o.kind == OutKind::NeedOcr).unwrap_or(false), "그림은 판독 기다림으로");
        let o = run(w, Job::Text, "스캔본.pdf", 30);
        check(o.map(|o| o.kind == OutKind::NeedOcr).unwrap_or(false), "스캔 PDF 알아봄");
        let o = run(w, Job::Text, "신청서.pdf", 30);
        check(o.map(|o| o.kind == OutKind::Doc).unwrap_or(false), "글자 있는 PDF는 판독 안 함");
        let has = lang.as_deref().map(|l| !l.is_empty()).unwrap_or(false);
        if has || need_ocr {
            let norm = |t: &str| t.to_uppercase().replace(' ', "");
            let o = run(w, Job::Ocr, "판독시험.png", 90);
            let t = o.map(|o| norm(&o.text)).unwrap_or_default();
            check(t.contains("SEEDLAB") || t.contains("OCRCHECK"), "그림 글자 판독");
            if lang.as_deref().map(|l| l.starts_with("ko")).unwrap_or(false) {
                check(t.contains("판독") || t.contains("시험") || t.contains("문서"), "한글 그림 글자 판독");
            }
            let o = run(w, Job::Ocr, "작은 판독.png", 90);
            let ws = o.and_then(|o| o.words).map(|j| content::ocr::parse_words(&j)).unwrap_or_default();
            println!("  낱말 자리: {:?}", ws.iter().take(3).map(|w| (w.text.as_str(), w.l, w.t, w.r, w.b)).collect::<Vec<_>>());
            let seed = ws.iter().find(|w| w.text.to_uppercase().contains("SEED"));
            check(seed.map(|w| w.l > 10.0 && w.l < 120.0 && w.t > 60.0 && w.t < 160.0 && w.r < 450.0).unwrap_or(false), "판독 낱말 자리를 원본 좌표로 (키워서 판독한 그림)");
            let o = run(w, Job::Ocr, "스캔본.pdf", 180);
            let t = o.map(|o| norm(&o.text)).unwrap_or_default();
            check(t.contains("SEEDLAB") || t.contains("OCRCHECK"), "스캔 PDF 판독");
        } else {
            println!("  (이 PC에 판독 언어가 없어 판독 시험은 건너뜀)");
        }
    }

    // 8-1) 깃털 캡처가 윈도에서 실제로 만든 표본 (CI가 tests/fixtures/capture 를 시험 폴더의 capture 로 복사)
    //      그림 안 기록(PNG·JPG) · 공용 색인(닫힌 WAL DB를 읽기 전용으로, 짧은 이름 경로 → 이름·크기·시각) · 작업 프로세스 길
    let cdir = scan::join(dir, "capture");
    let cdb = scan::join(&cdir, "image-text.db");
    if std::path::Path::new(&cdb).exists() {
        let names = ["2026-12-08_024943_interop (2).png", "2026-12-08_024943_interop (2).jpg", "2026-12-08_024943_interop (2).bmp"];
        let bmp = scan::join(&cdir, names[2]);
        let _ = std::fs::File::create(&bmp).and_then(|f| f.set_len(1_728_054));
        if let Ok(c) = rusqlite::Connection::open_with_flags(&cdb, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) {
            for n in names {
                let mt: Option<i64> = c.query_row("SELECT mtime FROM images WHERE path LIKE ?1", [format!("%{n}")], |r| r.get(0)).ok();
                if let Some(mt) = mt {
                    let t = std::time::UNIX_EPOCH + Duration::from_millis(mt as u64);
                    let _ = std::fs::OpenOptions::new().write(true).open(scan::join(&cdir, n)).and_then(|f| f.set_modified(t));
                }
            }
        }
        std::env::set_var("FF_IMAGE_INDEX", &cdb);
        let mut w2 = Worker::spawn();
        if let Ok(w2) = w2.as_mut() {
            let mut ok = 0;
            for n in names {
                let o = w2.run(Job::Text, &scan::join(&cdir, n), Duration::from_secs(30));
                let good = o.as_ref().map(|o| o.kind == OutKind::Ocr && o.text.contains("FEATHER CAPTURE 2026")).unwrap_or(false);
                println!("  깃털 캡처 표본 {n} → {}", if good { "읽음" } else { "못 읽음" });
                ok += good as i32;
            }
            check(ok == 3, "깃털 캡처 실제 표본 PNG·JPG·BMP 글자 (그림 안 기록·공용 색인)");
            // 판독 일감이 와도 깃털 캡처가 읽어 둔 것을 씀 (스스로 다시 판독하지 않음)
            let o = w2.run(Job::Ocr, &bmp, Duration::from_secs(30));
            check(o.map(|o| o.kind == OutKind::Ocr && o.words.is_none() && o.text.contains("FEATHER")).unwrap_or(false), "판독 전에 깃털 캡처 기록 먼저 봄");
        }
        let d = content::ocr::capture_data(std::path::Path::new(&bmp));
        check(d.map(|d| d.words.len() >= 10 && d.from_capture && d.title.contains("\"따옴표\" & <꺾쇠>")).unwrap_or(false), "깃털 캡처 실제 표본 낱말 자리·출처");
        std::env::remove_var("FF_IMAGE_INDEX");
    }

    // 9) 고속 색인 도우미 (CI 서버는 관리자) + 10) 엔진 전체: 고속 색인 → 끄고 바꾸고 켜면 변경 기록으로 따라잡기 → 탐색기 통로 검색
    #[cfg(windows)]
    fast_and_engine(dir, &docs_dir_files(dir), &mut check);

    if fails.is_empty() {
        println!("SELFTEST OK");
        0
    } else {
        println!("SELFTEST FAILED: {}", fails.join(", "));
        1
    }
}

/// 시험 폴더 안 파일 (경로, 크기, 고친 시각)
#[cfg(windows)]
fn docs_dir_files(dir: &str) -> Vec<(String, u64, u32)> {
    let seg = RwLock::new(Segment::new(dir));
    let prog = ScanProgress::default();
    scan::scan_into(&seg, 0, dir, 4, false, &prog, &[]);
    let g = seg.read();
    (1..g.len() as u32).filter(|&i| !g.is_dir(i) && !g.is_dead(i)).map(|i| (g.path_of(i), g.size[i as usize], g.mtime[i as usize])).collect()
}

#[cfg(windows)]
fn fast_and_engine(dir: &str, files: &[(String, u64, u32)], check: &mut impl FnMut(bool, &str)) {
    use crate::ntfs::{self, client, helper};
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let r = helper::install(&exe);
    if let Err(e) = &r {
        println!("  도우미 설치 오류: {e}");
    }
    check(r.is_ok() && client::installed(), "고속 색인 도우미 설치(서비스 등록)");
    let v = client::hello();
    println!("  도우미 판: {v:?}");
    check(v == Ok(helper::PROTO), "도우미 켜고 연결 (파이프 주인 확인)");
    let letter = dir.chars().next().unwrap_or('C').to_ascii_uppercase();
    let cancel = AtomicBool::new(false);
    let t = Instant::now();
    match client::list(letter, &cancel, |_| {}) {
        Ok((l, id, pos)) => {
            println!("  {letter}: 디스크 목록 {}개 {:?} (저널 {id} 위치 {pos})", l.items.len(), t.elapsed());
            let user = client::my_profile_name();
            let seg = ntfs::build_segment(&l, &format!("{letter}:\\"), &[], user.as_deref());
            let mut missing = 0;
            let mut wrong = 0;
            for (p, size, mtime) in files {
                match seg.lookup(p) {
                    Some(i) => {
                        if seg.size[i as usize] != *size || seg.mtime[i as usize].abs_diff(*mtime) > 2 {
                            wrong += 1;
                            if wrong < 5 {
                                println!("  다름: {p} 크기 {} / {size}, 시각 {} / {mtime}", seg.size[i as usize], seg.mtime[i as usize]);
                            }
                        }
                    }
                    None => {
                        missing += 1;
                        if missing < 5 {
                            println!("  없음: {p}");
                        }
                    }
                }
            }
            println!("  시험 폴더 파일 {}개 중 없음 {missing}, 다름 {wrong}", files.len());
            check(!files.is_empty() && missing == 0 && wrong == 0, "디스크 목록이 폴더 훑기와 같음 (이름·크기·시각)");
            // 변경 기록
            let a = scan::join(dir, "고속 새 파일 SEED.txt");
            let _ = std::fs::write(&a, "새 파일");
            let b = scan::join(dir, "이름 바꿀 파일.txt");
            let c = scan::join(dir, "이름 바꾼 파일.txt");
            let _ = std::fs::write(&b, "x");
            let _ = std::fs::rename(&b, &c);
            std::thread::sleep(Duration::from_millis(300));
            match client::since(letter, id, pos) {
                Ok(client::Since::Paths(ps, next)) => {
                    let has = |x: &str| ps.iter().any(|p| p.eq_ignore_ascii_case(x));
                    println!("  변경 기록: {}곳, 다음 위치 {next}", ps.len());
                    check(has(&a) && has(&b) && has(&c), "변경 기록으로 새로 만듦·이름 바꿈 찾기");
                }
                Ok(client::Since::Reset) => check(false, "변경 기록 (처음부터 다시 읽으라고 함)"),
                Err(e) => {
                    println!("  변경 기록 오류: {e}");
                    check(false, "변경 기록 읽기");
                }
            }
            let _ = std::fs::remove_file(&a);
            let _ = std::fs::remove_file(&c);
        }
        Err(e) => {
            println!("  디스크 목록 오류: {e}");
            check(false, "디스크 목록 읽기 (도우미)");
        }
    }
    // 시스템 드라이브 속도
    let t = Instant::now();
    if let Ok((l, ..)) = client::list('C', &cancel, |_| {}) {
        println!("  C: 디스크 목록 {}개 {:?}", l.items.len(), t.elapsed());
    }

    // 10) 엔진 전체
    let data = std::env::temp_dir().join(format!("ff-selftest-data-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let _ = std::fs::create_dir_all(&data);
    std::env::set_var("FF_DATA", &data);
    let mut st = crate::settings::Settings::default();
    st.fast_index = true;
    st.content_index = false;
    st.first_run_done = true;
    for d in scan::drives() {
        let mut r = crate::settings::Settings::default_root(&d);
        r.enabled = d.path.to_ascii_uppercase().starts_with(letter);
        st.roots.push(r);
    }
    st.save(&data);
    let wait_ready = |eng: &std::sync::Arc<crate::engine::Engine>, secs: u64| {
        let t = Instant::now();
        loop {
            let ready = eng.slots.read().iter().filter(|s| s.cfg.read().enabled).all(|s| s.state() == crate::engine::SlotState::Ready);
            if ready || t.elapsed() > Duration::from_secs(secs) {
                return t.elapsed();
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let eng = crate::engine::Engine::start();
    let took = wait_ready(&eng, 120);
    let n = eng.total_entries();
    println!("  엔진 첫 색인 (고속): {n}개 {took:?}");
    check(n > 1000 && took < Duration::from_secs(60), "엔진 고속 첫 색인");
    let res = eng.query_sync("seed lab", true, false);
    check(res.hits.len() >= 3, "엔진 검색 (고속 색인으로)");
    // 속도·메모리 (이 PC 드라이브 전체 목록으로)
    let t = Instant::now();
    while eng.fold_bytes() == 0 && t.elapsed() < Duration::from_secs(15) {
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("  검색 띠 {} KB · 프로그램 메모리 {:?} MB", eng.fold_bytes() >> 10, crate::platform::mem_usage().map(|m| m >> 20));
    check(eng.fold_bytes() > 0, "검색 띠 만듦");
    let mut worst = Duration::ZERO;
    for qs in ["seed lab", "보고서", "ㅅㅇㄱㅎ", "*.dll", "e", "system32 drivers"] {
        let _ = eng.query_sync(qs, true, false);
        let t = Instant::now();
        let r = eng.query_sync(qs, true, false);
        let el = t.elapsed();
        worst = worst.max(el);
        println!("  검색 '{qs}': {}개 {:?}", r.hits.len(), el);
    }
    check(worst < Duration::from_millis(1500), "이름 검색 속도");
    eng.save_all();
    eng.shutdown();
    std::thread::sleep(Duration::from_millis(500));
    // 꺼진 동안 바뀐 것
    let z = scan::join(dir, "꺼진 동안 생긴 SEED LAB 파일.txt");
    let _ = std::fs::write(&z, "따라잡기");
    let eng2 = crate::engine::Engine::start();
    let took = wait_ready(&eng2, 60);
    // 준비된 뒤 곧바로 따라잡음 — 기록이 남을 때까지 잠깐 기다림
    let t = Instant::now();
    let mut log = String::new();
    while t.elapsed() < Duration::from_secs(10) {
        log = std::fs::read_to_string(data.join("log.txt")).unwrap_or_default();
        if log.contains("변경 기록으로 따라잡음") {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let caught = log.contains("변경 기록으로 따라잡음");
    println!("  다시 켬: {took:?}, 따라잡음 기록 {caught}");
    let found = (0..50).any(|_| {
        let r = eng2.query_sync("꺼진 동안 생긴", true, false);
        if r.hits.is_empty() {
            std::thread::sleep(Duration::from_millis(100));
            false
        } else {
            true
        }
    });
    check(caught && found, "꺼진 동안 바뀐 것을 변경 기록으로 따라잡기");
    // 탐색기 통로
    let a = crate::pipe::answer(&eng2, "Q\tn\t50\tseed lab");
    let rows = a.lines().filter(|l| l.starts_with("R\t")).count();
    println!("  통로 답: {} (결과 {rows}줄)", a.lines().next().unwrap_or(""));
    check(a.starts_with("H\t") && a.ends_with("E\n") && rows >= 3, "탐색기 통로 검색 답");
    eng2.shutdown();
    let _ = std::fs::remove_file(&z);
    for l in log.lines().filter(|l| l.contains("고속") || l.contains("변경 기록")) {
        println!("  기록: {l}");
    }
    // 도우미 지우기
    let r = helper::remove();
    std::thread::sleep(Duration::from_millis(500));
    check(r.is_ok() && !client::installed(), "도우미 지우기");
    std::env::remove_var("FF_DATA");
}
