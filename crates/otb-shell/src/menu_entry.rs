//! The desktop's right-click entry "위젯 추가" (`shell/DesktopMenuEntry.cpp`): a shell verb under this user's
//! `DesktopBackground` that starts this program with `--open-panel widgets`. Written by the copy outside the package
//! ([`crate::outside`]), so Explorer sees it.

use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, REG_SZ, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW};
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::core::HSTRING;

const KEY: &str = r"Software\Classes\DesktopBackground\Shell\OneTaskBar.Widgets";

fn executable() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The verb's command for `executable`.
pub fn command(executable: &str) -> String {
    format!("\"{executable}\" --open-panel widgets")
}

fn write(key: &str, name: Option<&str>, value: &str) -> bool {
    let wide: Vec<u16> = value.encode_utf16().chain([0]).collect();
    let name = name.map(HSTRING::from);
    // SAFETY: a string value of this user's key; the buffer outlives the call.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            name.as_ref().map_or(windows::core::PCWSTR::null(), |n| windows::core::PCWSTR(n.as_ptr())),
            REG_SZ.0,
            Some(wide.as_ptr().cast()),
            (wide.len() * 2) as u32,
        )
        .is_ok()
    }
}

/// The entry is there and starts this copy.
pub fn present() -> bool {
    let mut value = [0u16; 1024];
    let mut size = (value.len() * 2) as u32;
    // SAFETY: reads one string value into a sized buffer.
    let read = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(format!(r"{KEY}\command")), None, RRF_RT_REG_SZ, None, Some(value.as_mut_ptr().cast()), Some(&mut size))
    };
    if read.is_err() {
        return false;
    }
    let length = value.iter().position(|&c| c == 0).unwrap_or(value.len());
    String::from_utf16_lossy(&value[..length]) == command(&executable())
}

/// In the copy outside the package: writes or removes the entry.
pub fn apply(on: bool) -> bool {
    let done = if on {
        let exe = executable();
        write(KEY, Some("MUIVerb"), "위젯 추가") && write(KEY, Some("Icon"), &format!("\"{exe}\",0")) && write(KEY, Some("Position"), "Bottom") && write(&format!(r"{KEY}\command"), None, &command(&exe))
    } else {
        // SAFETY: removes only our own key.
        let status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(KEY)) };
        status.is_ok() || status == ERROR_FILE_NOT_FOUND
    };
    tracing::info!(on, done, "desktop menu entry");
    done
}
