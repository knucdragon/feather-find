//! 설정 (JSON, 데이터 폴더의 settings.json)

use crate::scan::DriveKind;
use crate::search::SortBy;
use serde::{Deserialize, Serialize};
use std::path::Path;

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
    #[default]
    Cards,
    /// 촘촘한 목록 (이름·위치·크기·날짜)
    List,
}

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
    /// 이보다 큰 문서는 내용 색인 안 함 (MB)
    pub content_max_mb: u32,
    /// 그림·스캔 PDF 글자 판독 (윈도 내장 판독 기능)
    pub ocr: bool,
    /// 고속 색인(NTFS 직접 읽기) — 관리자 승인을 한 번 받아 도우미를 설치함
    pub fast_index: bool,
    pub theme: Theme,
    pub view: ViewMode,
    pub sort: SortBy,
    pub show_system: bool,
    /// Ctrl+Alt+F 로 불러오기
    pub hotkey: bool,
    pub autostart: bool,
    pub first_run_done: bool,
    /// 변경 감시가 안 되는 드라이브(네트워크·일부 클라우드)를 다시 훑는 간격(분)
    pub rescan_minutes: u32,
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
            ocr: true,
            fast_index: false,
            theme: Theme::System,
            view: ViewMode::Cards,
            sort: SortBy::Relevance,
            show_system: false,
            hotkey: true,
            autostart: true,
            first_run_done: false,
            rescan_minutes: 30,
            win_w: 980.0,
            win_h: 720.0,
        }
    }
}

impl Settings {
    pub fn load(dir: &Path) -> Settings {
        let p = dir.join("settings.json");
        std::fs::read_to_string(&p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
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
