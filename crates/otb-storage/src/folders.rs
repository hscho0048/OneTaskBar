use std::env;
use std::path::PathBuf;

use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

fn known_local_app_data() -> Option<PathBuf> {
    // SAFETY: `SHGetKnownFolderPath` allocates a wide string via CoTaskMemAlloc; we read it via
    // `PWSTR::to_string()` and immediately free it with `CoTaskMemFree`.
    unsafe {
        let ptr = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None).ok()?;
        let text = ptr.to_string().ok();
        CoTaskMemFree(Some(ptr.0 as *const _));
        text.map(PathBuf::from)
    }
}

/// Resolves the shared C#/C++/Rust data folder (`ONETASKBAR_DATA_FOLDER` or `%LOCALAPPDATA%\OneTaskBar\Data`).
pub fn legacy_data_folder() -> PathBuf {
    if let Some(val) = env::var_os("ONETASKBAR_DATA_FOLDER")
        && !val.is_empty()
    {
        return PathBuf::from(val);
    }
    known_local_app_data()
        .unwrap_or_else(env::temp_dir)
        .join("OneTaskBar")
        .join("Data")
}

/// Resolves the native runtime/log folder (`ONETASKBAR_REPORT_FOLDER` or `%LOCALAPPDATA%\OneTaskBar\Native`).
pub fn native_data_folder() -> PathBuf {
    if let Some(val) = env::var_os("ONETASKBAR_REPORT_FOLDER")
        && !val.is_empty()
    {
        return PathBuf::from(val);
    }
    known_local_app_data()
        .unwrap_or_else(env::temp_dir)
        .join("OneTaskBar")
        .join("Native")
}

/// Returns `true` when `ONETASKBAR_DATA_FOLDER` points tests at an isolated copy of the data directory.
pub fn using_test_data_override() -> bool {
    env::var_os("ONETASKBAR_DATA_FOLDER").is_some_and(|v| !v.is_empty())
}

/// Suffix that keeps an isolated copy (`ONETASKBAR_DATA_FOLDER`) apart from the real app: 8 hex digits of FNV-1a over
/// the folder in lower case. `None` for the real data folder, so the names stay the C++ ones.
pub fn instance_suffix() -> Option<String> {
    let folder = env::var_os("ONETASKBAR_DATA_FOLDER").filter(|v| !v.is_empty())?;
    Some(format!("{:08x}", fnv1a(&folder.to_string_lossy().to_lowercase())))
}

fn fnv1a(text: &str) -> u32 {
    text.bytes().fold(0x811c_9dc5, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193))
}

/// The app's single-instance mutex: `Local\\OneTaskBar.Native` (as C++), with the isolation suffix for a test copy.
pub fn instance_mutex_name() -> String {
    with_suffix("Local\\OneTaskBar.Native")
}

/// The hidden control window's class (`AppControl::kClass`), suffixed the same way so a test copy's `--stop` never
/// reaches the real app.
pub fn control_class_name() -> String {
    with_suffix("OneTaskBar.Native.Control")
}

fn with_suffix(base: &str) -> String {
    match instance_suffix() {
        Some(suffix) => format!("{base}.{suffix}"),
        None => base.to_owned(),
    }
}

#[cfg(test)]
mod instance_name_tests {
    use super::*;

    #[test]
    fn hash_is_stable_and_case_blind() {
        assert_eq!(fnv1a(""), 0x811c_9dc5);
        assert_eq!(fnv1a("a"), 0xe40c_292c, "FNV-1a reference value");
        assert_eq!(fnv1a(&r"C:\QA\Data".to_lowercase()), fnv1a(r"c:\qa\data"));
    }
}
