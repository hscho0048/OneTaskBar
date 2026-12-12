//! The exe's resources (the C++ app's `res/app.rc.in`, in the archive tag): the application manifest (per-monitor v2 DPI, Windows 10+, common
//! controls 6), the icon and the version block whose product version is "<version> <build code>" (the packaging checks
//! it). `OTB_BUILD_CODE` sets the build code (default A1A4). Compiled with the Windows SDK's rc.exe (`RC` to name one);
//! without it the exe builds without resources and says so.

use std::path::{Path, PathBuf};

fn rc() -> Option<PathBuf> {
    if let Some(named) = std::env::var_os("RC") {
        return Some(PathBuf::from(named));
    }
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(kits).ok()?.flatten().map(|e| e.path()).filter(|p| p.join("x64").join("rc.exe").is_file()).collect();
    versions.sort();
    let newest = versions.pop()?;
    let host = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    [host, "x64"].iter().map(|arch| newest.join(arch).join("rc.exe")).find(|p| p.is_file())
}

fn main() {
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let root = dir.join("..").join("..");
    let app = root.join("crates").join("otb-app").join("res");
    let (manifest, icon) = (app.join("app.manifest"), root.join("assets").join("OneTaskBar.ico"));
    println!("cargo:rerun-if-changed={}", manifest.display());
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-env-changed=OTB_BUILD_CODE");
    println!("cargo:rerun-if-env-changed=RC");
    if !std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e == "msvc") {
        return;
    }
    let version = std::env::var("CARGO_PKG_VERSION").expect("version");
    let code = std::env::var("OTB_BUILD_CODE").unwrap_or_else(|_| "A1A4".into());
    let tuple = version.split('.').chain(["0"]).collect::<Vec<_>>().join(",");
    let path = |p: &Path| p.display().to_string().replace('\\', "\\\\");
    let script = format!(
        r#"1 24 "{manifest}"
1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {tuple}
PRODUCTVERSION {tuple}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "One TaskBar"
      VALUE "ProductName", "One TaskBar"
      VALUE "CompanyName", "OneTaskBar contributors"
      VALUE "LegalCopyright", "Copyright 2026 OneTaskBar contributors. MIT License."
      VALUE "ProductVersion", "{version} {code}"
      VALUE "FileVersion", "{version}.0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        manifest = path(&manifest),
        icon = path(&icon),
    );
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("out dir"));
    let (source, res) = (out.join("app.rc"), out.join("app.res"));
    std::fs::write(&source, script).expect("resource script");
    let Some(compiler) = rc() else {
        println!("cargo:warning=rc.exe not found (Windows SDK): built without icon, manifest and version");
        return;
    };
    let status = std::process::Command::new(compiler).args(["/nologo", "/fo"]).arg(&res).arg(&source).status();
    if !status.is_ok_and(|s| s.success()) {
        panic!("rc.exe could not compile {}", source.display());
    }
    println!("cargo:rustc-link-arg-bins={}", res.display());
}
