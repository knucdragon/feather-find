//! 윈도용 리소스(아이콘·매니페스트·버전 정보)를 실행 파일에 넣음
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon/app.ico");
    println!("cargo:rerun-if-changed=res/app.manifest");
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    // 리소스는 MinGW(windres)로 만드는 배포용 빌드에만 넣음 — MSVC 는 시험용 빌드
    if !target.contains("windows") || !target.contains("gnu") {
        return;
    }
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let ver = std::env::var("CARGO_PKG_VERSION").unwrap();
    let mut nums: Vec<u32> = ver.split('.').map(|x| x.parse().unwrap_or(0)).collect();
    nums.resize(4, 0);
    let vc = format!("{},{},{},{}", nums[0], nums[1], nums[2], nums[3]);
    let icon = root.join("assets/icon/app.ico").to_string_lossy().replace('\\', "/");
    let manifest = root.join("res/app.manifest").to_string_lossy().replace('\\', "/");
    let rc = format!(
        r#"#pragma code_page(65001)
1 ICON "{icon}"
1 24 "{manifest}"
1 VERSIONINFO
FILEVERSION {vc}
PRODUCTVERSION {vc}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "041204B0"
    BEGIN
      VALUE "CompanyName", "깃털x"
      VALUE "FileDescription", "깃털 찾기"
      VALUE "FileVersion", "{ver}"
      VALUE "InternalName", "FeatherFind"
      VALUE "OriginalFilename", "FeatherFind.exe"
      VALUE "ProductName", "깃털 찾기"
      VALUE "ProductVersion", "{ver}"
      VALUE "LegalCopyright", "깃털x"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x412, 1200
  END
END
"#
    );
    let rc_path = out.join("app.rc");
    std::fs::write(&rc_path, rc).unwrap();
    let obj = out.join("app_res.o");
    let windres = std::env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".into());
    let st = std::process::Command::new(&windres)
        .arg("-c")
        .arg("65001")
        .arg(&rc_path)
        .arg("-O")
        .arg("coff")
        .arg("-o")
        .arg(&obj)
        .status()
        .expect("windres 를 찾을 수 없음");
    assert!(st.success(), "리소스 컴파일 실패");
    println!("cargo:rustc-link-arg-bins={}", obj.display());
}
