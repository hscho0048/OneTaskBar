//! The standard Windows dialogs the pages open (a file, a colour) and the monitors the dock can be put on.

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW};
use windows::core::{BOOL, PCWSTR};

pub const SOUNDS: &str = "소리 파일\0*.wav;*.mp3;*.wma;*.m4a;*.aac\0\0";
pub const PICTURES: &str = "이미지\0*.png;*.jpg;*.jpeg;*.bmp;*.webp\0\0";

/// The open dialog for one existing file; empty when cancelled.
pub fn pick_file(owner: isize, title: &str, filter: &str) -> String {
    use windows::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW};
    let title: Vec<u16> = otb_i18n::t(title).encode_utf16().chain(std::iter::once(0)).collect();
    let filter: Vec<u16> = filter.encode_utf16().collect();
    let mut path = [0u16; 260];
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: HWND(owner as *mut _),
        lpstrTitle: PCWSTR(title.as_ptr()),
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: windows::core::PWSTR(path.as_mut_ptr()),
        nMaxFile: path.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    // SAFETY: the dialog writes at most nMaxFile characters into the local buffer; the strings outlive the call.
    if !unsafe { GetOpenFileNameW(&mut dialog) }.as_bool() {
        return String::new();
    }
    let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
    String::from_utf16_lossy(&path[..end])
}

/// The save dialog (asks before replacing a file); `extension` is added when none is typed. Empty when cancelled.
pub fn pick_save(owner: isize, title: &str, filter: &str, name: &str, extension: &str) -> String {
    use windows::Win32::UI::Controls::Dialogs::{GetSaveFileNameW, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OPENFILENAMEW};
    let title: Vec<u16> = otb_i18n::t(title).encode_utf16().chain(std::iter::once(0)).collect();
    let filter: Vec<u16> = filter.encode_utf16().collect();
    let extension: Vec<u16> = extension.encode_utf16().chain(std::iter::once(0)).collect();
    let mut path = [0u16; 260];
    for (slot, c) in path.iter_mut().zip(name.encode_utf16().take(200)) {
        *slot = c;
    }
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: HWND(owner as *mut _),
        lpstrTitle: PCWSTR(title.as_ptr()),
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: windows::core::PWSTR(path.as_mut_ptr()),
        nMaxFile: path.len() as u32,
        lpstrDefExt: PCWSTR(extension.as_ptr()),
        Flags: OFN_OVERWRITEPROMPT | OFN_HIDEREADONLY | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    // SAFETY: the dialog writes at most nMaxFile characters into the local buffer; the strings outlive the call.
    if !unsafe { GetSaveFileNameW(&mut dialog) }.as_bool() {
        return String::new();
    }
    let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
    String::from_utf16_lossy(&path[..end])
}

/// The colour dialog, starting from "#FFRRGGBB"; "#FFRRGGBB" or empty when cancelled.
pub fn pick_color(owner: isize, current: &str) -> String {
    use windows::Win32::UI::Controls::Dialogs::{CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW};
    let digits = current.trim_start_matches('#');
    let digits = if digits.len() == 8 { &digits[2..] } else { digits };
    let value = u32::from_str_radix(digits, 16).unwrap_or(0xFF8A3D);
    thread_local! {
        static CUSTOM: std::cell::RefCell<[windows::Win32::Foundation::COLORREF; 16]> = const { std::cell::RefCell::new([windows::Win32::Foundation::COLORREF(0); 16]) };
    }
    CUSTOM.with(|custom| {
        let mut custom = custom.borrow_mut();
        let mut dialog = CHOOSECOLORW {
            lStructSize: size_of::<CHOOSECOLORW>() as u32,
            hwndOwner: HWND(owner as *mut _),
            lpCustColors: custom.as_mut_ptr(),
            rgbResult: windows::Win32::Foundation::COLORREF(((value & 0xFF) << 16) | (value & 0xFF00) | ((value >> 16) & 0xFF)),
            Flags: CC_FULLOPEN | CC_RGBINIT,
            ..Default::default()
        };
        // SAFETY: the dialog reads and writes the sixteen custom colours of the local array.
        if !unsafe { ChooseColorW(&mut dialog) }.as_bool() {
            return String::new();
        }
        let c = dialog.rgbResult.0;
        format!("#FF{:02X}{:02X}{:02X}", c & 0xFF, (c >> 8) & 0xFF, (c >> 16) & 0xFF)
    })
}

/// The monitors: their device names and labels ("모니터 1 · 주 모니터 · 2880 × 1920 · \\.\DISPLAY1").
pub fn monitors() -> Vec<(String, String)> {
    unsafe extern "system" fn each(monitor: HMONITOR, _dc: HDC, _rect: *mut RECT, list: LPARAM) -> BOOL {
        // SAFETY: `list` is the vector below, for the call's length; the info block is initialised here.
        unsafe {
            let list = &mut *(list.0 as *mut Vec<(String, String)>);
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if !GetMonitorInfoW(monitor, (&raw mut info).cast()).as_bool() {
                return true.into();
            }
            let end = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
            let device = String::from_utf16_lossy(&info.szDevice[..end]);
            let primary = info.monitorInfo.dwFlags & 1 != 0;
            let r = info.monitorInfo.rcMonitor;
            let label = format!(
                "{} {}{} · {} × {} · {device}",
                otb_i18n::t("모니터"),
                list.len() + 1,
                if primary { otb_i18n::t(" · 주 모니터") } else { String::new() },
                r.right - r.left,
                r.bottom - r.top
            );
            list.push((device, label));
        }
        true.into()
    }
    let mut list: Vec<(String, String)> = Vec::new();
    // SAFETY: the callback writes into `list` only during this call.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(each), LPARAM(&raw mut list as isize)) };
    list
}
