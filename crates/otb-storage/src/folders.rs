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
