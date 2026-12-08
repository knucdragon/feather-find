//! 깃털파인더 — PC 안 파일 이름과 문서 속 글자를 치는 대로 바로 찾는 프로그램 (깃털x)
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod content;
mod engine;
mod fold;
mod usage;
mod index;
mod ntfs;
mod pipe;
mod platform;
mod query;
mod scan;
mod search;
mod selftest;
mod settings;
mod ui;
#[cfg(windows)]
mod win;

use std::sync::Arc;

fn app_icon() -> egui::IconData {
    use resvg::{tiny_skia, usvg};
    let svg = include_bytes!("../assets/icon/feather-find.svg");
    let px = 64u32;
    let mut rgba = vec![0u8; (px * px * 4) as usize];
    if let Ok(tree) = usvg::Tree::from_data(svg, &usvg::Options::default()) {
        if let Some(mut pm) = tiny_skia::Pixmap::new(px, px) {
            let s = px as f32 / tree.size().width().max(tree.size().height());
            resvg::render(&tree, tiny_skia::Transform::from_scale(s, s), &mut pm.as_mut());
            // 미리 곱한 알파 → 보통 알파
            for (o, c) in rgba.chunks_exact_mut(4).zip(pm.pixels()) {
                let d = c.demultiply();
                o.copy_from_slice(&[d.red(), d.green(), d.blue(), d.alpha()]);
            }
        }
    }
    egui::IconData { rgba, width: px, height: px }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // 개발용: 문서에서 뽑은 글자 보기
    if let Some(k) = args.iter().position(|a| a == "--dump") {
        for f in &args[k + 1..] {
            match content::extract::extract(std::path::Path::new(f)) {
                Ok(t) => println!("== {f}\n{t}\n"),
                Err(e) => println!("== {f}\n[오류] {e}\n"),
            }
        }
        return;
    }
    // 자동 시험 (CI)
    if let Some(k) = args.iter().position(|a| a == "--selftest") {
        std::process::exit(selftest::run(&args[k + 1..]));
    }
    // 글자 뽑기 작업 프로세스
    if args.iter().any(|a| a == "--extract") {
        content::worker::serve();
        return;
    }
    let background = args.iter().any(|a| a == "--background");
    #[cfg(windows)]
    {
        // 고속 색인 도우미 (서비스로 실행 · 관리자 권한으로 설치/지우기)
        if args.iter().any(|a| a == "--helper-service") {
            std::process::exit(ntfs::helper::run_service());
        }
        if let Some(k) = args.iter().position(|a| a == "--helper-install") {
            let client = args.get(k + 1).cloned().unwrap_or_default();
            let r = ntfs::helper::install(&client);
            if let Err(e) = &r {
                platform::log(&format!("도우미 설치 실패: {e}"));
            }
            std::process::exit(if r.is_ok() { 0 } else { 2 });
        }
        if args.iter().any(|a| a == "--helper-remove") {
            let r = ntfs::helper::remove();
            std::process::exit(if r.is_ok() { 0 } else { 2 });
        }
        if args.iter().any(|a| a == "--quit" || a == "/quit") {
            win::quit_existing();
            win::wait_exit(8000);
            return;
        }
        // 지울 때 (MSI): 끄고, 시작 프로그램 등록·색인 파일 정리
        if args.iter().any(|a| a == "--cleanup") {
            win::quit_existing();
            win::wait_exit(8000);
            platform::set_autostart(false);
            // 고속 색인 도우미에게 알림 → 실행 파일이 지워지면 도우미도 스스로 정리
            ntfs::client::bye();
            let _ = std::fs::remove_dir_all(platform::data_dir());
            return;
        }
        // 깃털 탐색기 등: `--query 검색어` → 떠 있는 깃털파인더 창을 그 검색어로
        if let Some(k) = args.iter().position(|a| a == "--query") {
            let q = args.get(k + 1).cloned().unwrap_or_default();
            if pipe::ask(&format!("S\t{q}")).is_some() {
                return;
            }
            std::env::set_var("FF_QUERY", &q);
        }
        if !win::single_instance(!background) {
            return;
        }
    }
    let eng = engine::Engine::start();
    if background {
        eng.start_hidden();
    }
    #[cfg(windows)]
    pipe::start(eng.clone());
    let st = eng.settings.read().clone();
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("깃털파인더")
            .with_app_id("FeatherFind")
            .with_inner_size([st.win_w.max(680.0), st.win_h.max(440.0)])
            .with_min_inner_size([680.0, 440.0])
            .with_decorations(false)
            .with_resizable(true)
            .with_visible(!background)
            .with_icon(Arc::new(app_icon())),
        renderer: eframe::Renderer::Glow,
        centered: true,
        ..Default::default()
    };
    let e2 = eng.clone();
    let r = eframe::run_native("깃털파인더", opts, Box::new(move |cc| Ok(Box::new(ui::App::new(cc, e2)))));
    if let Err(e) = r {
        platform::log(&format!("화면을 띄우지 못함: {e}"));
    }
    eng.shutdown();
    #[cfg(windows)]
    win::remove_tray();
}
