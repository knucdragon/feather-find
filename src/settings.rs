//! 설정 (JSON, 데이터 폴더의 settings.json)

use crate::scan::DriveKind;
use crate::search::{DirOrder, SortBy};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// 클라우드 드라이브(네이버웍스 W: 등) 파일을 결과에 보일지
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CloudShow {
    /// 모두 보이기
    All,
    /// PC 폴더에 같은 파일(이름·크기)이 있으면 클라우드 쪽은 숨김 — 1:1 동기화한 폴더가 두 번 나오지 않게
    #[default]
    HideSynced,
    /// 클라우드 드라이브 파일은 모두 숨김
    Hide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ViewMode {
    /// 웹 검색 결과처럼 (이름·위치·미리 보기 문장)
    Cards,
    /// 탐색기처럼 한 줄에 하나 (이름 | 위치 | 수정한 날짜 | 크기) — 기본
    #[default]
    List,
}

/// 화면 설정 판 — 올라가면 한 번만 새 기본값으로 바꿈
pub const UI_REV: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RootCfg {
    pub path: String,
    pub enabled: bool,
    /// 문서 내용까지 색인
    pub content: bool,
    pub kind: DriveKind,
    pub label: String,
    pub provider: String,
    /// 드라이브를 찾아서 넣은 것(true) / 사용자가 넣은 폴더(false)
    pub auto: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub roots: Vec<RootCfg>,
    pub excludes: Vec<String>,
    /// 문서 내용 색인 (전체 스위치)
    pub content_index: bool,
    /// 검색할 때 문서 내용도 보여 줌
    pub content_search: bool,
    /// 띄어 쓴 그대로 찾기 (끄면 낱말이 따로 있어도 찾음)
    pub phrase: bool,
    /// 이보다 큰 문서는 내용 색인 안 함 (MB) — `content_no_max` 가 꺼져 있을 때만
    pub content_max_mb: u32,
    /// 크기 제한 없이 모두 읽음 (아주 큰 문서는 맨 나중에)
    pub content_no_max: bool,
    /// 이보다 작은 문서는 내용 색인 안 함 (KB, 0 = 끔)
    pub content_min_kb: u32,
    /// 프로그램 파일(코드·설정·로그)도 내용 색인
    pub content_code: bool,
    /// 그림·스캔 PDF 글자 판독 (윈도 내장 판독 기능)
    pub ocr: bool,
    /// AI 질문으로 찾기 켜 둠 (검색창 옆 'AI 질문')
    pub ai_mode: bool,
    /// ChatGPT 플랜 사용 첫 안내를 봄
    pub ai_welcomed: bool,
    /// AI 2단계 — 위쪽 후보 문서의 이름·본문 일부까지 ChatGPT에 보내 가장 맞는 파일을 고름 (문서 일부가 밖으로 나가므로 기본은 끔)
    pub ai_rerank: bool,
    /// 고속 색인(NTFS 직접 읽기) — 관리자 승인을 한 번 받아 도우미를 설치함
    pub fast_index: bool,
    pub theme: Theme,
    pub view: ViewMode,
    /// 오른쪽 미리 보기 창 (Alt+P)
    pub preview: bool,
    /// 미리 보기 창 너비
    pub preview_w: f32,
    /// 목록에서 이름 칸이 차지하는 몫 (이름+위치 중)
    pub name_col: f32,
    /// 화면 설정 판 (없던 파일은 0 → 불러올 때 새 기본값으로)
    #[serde(default)]
    pub ui_rev: u32,
    pub sort: SortBy,
    /// 폴더·파일 차례 (섞어서·폴더 먼저·파일 먼저)
    pub dirs: DirOrder,
    pub show_system: bool,
    /// 클라우드 드라이브 결과 보이기
    pub cloud_results: CloudShow,
    /// Ctrl+Alt+F 로 불러오기
    pub hotkey: bool,
    pub autostart: bool,
    pub first_run_done: bool,
    /// 변경 감시가 안 되는 드라이브(네트워크·일부 클라우드)를 다시 훑는 간격(분)
    pub rescan_minutes: u32,
    /// '최근에 고친 문서'에 내가 고친 문서 보이기 (끄면 창을 열어도 목록이 안 보임 — 검색 결과에는 늘 나옴)
    pub recent_mine: bool,
    /// '최근에 고친 문서'에 다른 사람이 고친 문서도 보이기 (검색 결과에는 늘 나옴)
    pub recent_others: bool,
    /// 내 이름 (문서에 '마지막으로 저장한 사람'으로 적히는 이름) — 더한 것
    pub my_names: Vec<String>,
    /// 저절로 찾은 이름 중 내가 아니라고 뺀 것
    pub not_me: Vec<String>,
    /// OpenGL 대신 DirectX 로 그림 (OpenGL 2.0 이 없는 PC에서 처음 한 번 실패하면 저절로 켜짐)
    pub directx: bool,
    /// 창 크기
    pub win_w: f32,
    pub win_h: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            roots: Vec::new(),
            excludes: Vec::new(),
            content_index: true,
            content_search: true,
            phrase: true,
            content_max_mb: 100,
            content_no_max: true,
            content_min_kb: 0,
            content_code: false,
            ocr: true,
            ai_mode: false,
            ai_welcomed: false,
            ai_rerank: false,
            fast_index: false,
            theme: Theme::System,
            view: ViewMode::List,
            preview: true,
            preview_w: 360.0,
            name_col: 0.45,
            ui_rev: UI_REV,
            sort: SortBy::Relevance,
            dirs: DirOrder::Mixed,
            show_system: false,
            cloud_results: CloudShow::HideSynced,
            hotkey: true,
            autostart: true,
            first_run_done: false,
            rescan_minutes: 30,
            recent_mine: true,
            recent_others: false,
            my_names: Vec::new(),
            not_me: Vec::new(),
            directx: false,
            win_w: 980.0,
            win_h: 720.0,
        }
    }
}

impl Settings {
    pub fn load(dir: &Path) -> Settings {
        let p = dir.join("settings.json");
        let mut s: Settings = std::fs::read_to_string(&p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        s.migrate();
        s
    }

    /// 0.3.0: 결과를 탐색기처럼 한 줄 목록(이름 옆에 위치)으로, 오른쪽에 미리 보기 창
    fn migrate(&mut self) {
        if self.ui_rev < 1 {
            self.view = ViewMode::List;
            self.preview = true;
        }
        self.ui_rev = UI_REV;
        self.name_col = self.name_col.clamp(0.2, 0.8);
        self.preview_w = self.preview_w.clamp(300.0, 900.0);
    }

    pub fn save(&self, dir: &Path) {
        let _ = std::fs::create_dir_all(dir);
        let p = dir.join("settings.json");
        let tmp = dir.join("settings.json.tmp");
        if let Ok(s) = serde_json::to_string_pretty(self) {
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
    }

    /// 처음 보는 드라이브의 기본값
    pub fn default_root(d: &crate::scan::DriveInfo) -> RootCfg {
        let (enabled, content) = match d.kind {
            DriveKind::Local => (true, true),
            DriveKind::Usb => (true, true),
            // 클라우드: 이름은 찾되 내용은 내려받아야 하므로 기본은 끔
            DriveKind::Cloud => (true, false),
            DriveKind::Network => (false, false),
            DriveKind::Optical => (false, false),
            DriveKind::Folder => (true, true),
        };
        RootCfg {
            path: d.path.clone(),
            enabled,
            content,
            kind: d.kind,
            label: d.label.clone(),
            provider: d.provider.clone(),
            auto: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_settings_move_to_list() {
        let old: Settings = serde_json::from_str(r#"{"view":"Cards","theme":"Dark"}"#).unwrap();
        assert_eq!(old.ui_rev, 0);
        let mut s = old;
        s.migrate();
        assert_eq!(s.view, ViewMode::List);
        assert!(s.preview);
        assert_eq!(s.theme, Theme::Dark);
        // 새로 고른 보기는 그대로 둠
        let mut s: Settings = serde_json::from_str(r#"{"view":"Cards","ui_rev":1,"preview":false}"#).unwrap();
        s.migrate();
        assert_eq!(s.view, ViewMode::Cards);
        assert!(!s.preview);
        assert_eq!(Settings::default().view, ViewMode::List);
    }
}
