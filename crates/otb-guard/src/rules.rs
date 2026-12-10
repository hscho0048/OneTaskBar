//! Locale-independent OS window identification rules (§6.3, P1).
//!
//! Replaces localized title checks in `native/src/system/ToastGate.cpp:40` (`"새 알림"`, `"New notification"`)
//! and `native/src/system/NotificationCenterRoute.cpp:38` (`"알림 센터"`, `"Notification Center"`) with
//! process executable name + Win32 class + ZBID band + UIA/child signals that work on any OS locale.

/// Desktop/shell Z-order band constants observed on Windows 10/11 (`OsdGate.cpp:52`).
pub const ZBID_DESKTOP: u32 = 1;
pub const ZBID_IMMERSIVE_NOTIFICATION: u32 = 4;
pub const ZBID_ABOVELOCK_UX: u32 = 18;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowSignature {
    pub class_name: String,
    pub exe_name: String,
    pub exe_full_path: String,
    pub is_root: bool,
    pub visible: bool,
    pub style: isize,
    pub band: u32,
    pub has_desktop_xaml_child: bool,
    pub has_direct_ui_child: bool,
    pub automation_id: String,
    /// Optional window text used only for empty-title UI checks, never required for locale matching.
    pub title_non_empty: bool,
    pub covers_monitor: bool,
}

impl Default for WindowSignature {
    fn default() -> Self {
        Self {
            class_name: String::new(),
            exe_name: String::new(),
            exe_full_path: String::new(),
            is_root: true,
            visible: true,
            style: 0,
            band: ZBID_DESKTOP,
            has_desktop_xaml_child: false,
            has_direct_ui_child: false,
            automation_id: String::new(),
            title_non_empty: false,
            covers_monitor: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellWindowRole {
    Taskbar,
    Overflow,
    SystemOsd,
    ToastNotification,
    NotificationCenter,
    BrowserFullscreen,
}

#[inline]
fn exe_is(sig: &WindowSignature, expected: &str) -> bool {
    sig.exe_name.eq_ignore_ascii_case(expected)
}

#[inline]
fn exe_base_name(sig: &WindowSignature) -> &str {
    let file = sig.exe_name.rsplit(['\\', '/']).next().unwrap_or(&sig.exe_name);
    match file.rfind('.') {
        Some(dot) => &file[..dot],
        None => file,
    }
}

/// Returns `true` if the path belongs to a known web browser (`Look.cpp:39-49`).
pub fn is_browser_executable(exe_name: &str, full_path: &str) -> bool {
    let file = exe_name.rsplit(['\\', '/']).next().unwrap_or(exe_name);
    let stem = match file.rfind('.') {
        Some(dot) => &file[..dot],
        None => file,
    };
    const KNOWN: [&str; 8] = [
        "whale",
        "chrome",
        "msedge",
        "firefox",
        "brave",
        "opera",
        "vivaldi",
        "samsunginternet",
    ];
    if KNOWN.iter().any(|k| stem.eq_ignore_ascii_case(k)) {
        return true;
    }
    stem.eq_ignore_ascii_case("Internet")
        && full_path.to_ascii_lowercase().contains("\\samsung\\")
}

/// Classifies a window purely from locale-independent structural traits (§6.3).
pub fn classify_window(sig: &WindowSignature) -> Option<ShellWindowRole> {
    if (sig.class_name == "Shell_TrayWnd" || sig.class_name == "Shell_SecondaryTrayWnd")
        && (exe_is(sig, "explorer.exe") || sig.exe_name.is_empty())
    {
        return Some(ShellWindowRole::Taskbar);
    }

    if (sig.class_name == "TopLevelWindowForOverflowXamlIsland"
        || sig.class_name == "NotifyIconOverflowWindow")
        && (exe_is(sig, "explorer.exe") || sig.exe_name.is_empty())
    {
        return Some(ShellWindowRole::Overflow);
    }

    // System volume/brightness OSD (`OsdGate.cpp:43-58`)
    if (sig.class_name == "XamlExplorerHostIslandWindow" || sig.class_name == "NativeHWNDHost")
        && sig.band == ZBID_ABOVELOCK_UX
        && exe_is(sig, "explorer.exe")
    {
        return Some(ShellWindowRole::SystemOsd);
    }

    // ShellExperienceHost / ShellHost toast vs notification center — classified via AutomationId / band, never localized titles.
    if sig.is_root
        && sig.class_name == "Windows.UI.Core.CoreWindow"
        && (exe_is(sig, "ShellExperienceHost.exe") || exe_is(sig, "ShellHost.exe"))
    {
        if sig.automation_id == "NotificationCenter"
            || sig.automation_id == "ControlCenter"
            || sig.automation_id == "ActionCenterWindow"
        {
            return Some(ShellWindowRole::NotificationCenter);
        }
        if sig.automation_id == "ToastCenterWindow"
            || sig.automation_id == "ToastWindow"
            || sig.band == ZBID_ABOVELOCK_UX
            || sig.band == ZBID_IMMERSIVE_NOTIFICATION
            || (sig.automation_id.is_empty() && sig.has_desktop_xaml_child)
        {
            return Some(ShellWindowRole::ToastNotification);
        }
    }

    // Captionless monitor-covering browser fullscreen (`Look.cpp:39-59`).
    const WS_CAPTION: isize = 0x00C0_0000;
    if is_browser_executable(exe_base_name(sig), &sig.exe_full_path)
        && (sig.style & WS_CAPTION) == 0
        && sig.covers_monitor
    {
        return Some(ShellWindowRole::BrowserFullscreen);
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_toast_osd_and_notification_center_across_all_windows_locales() {
        let toast_ja_or_zh = WindowSignature {
            class_name: "Windows.UI.Core.CoreWindow".into(),
            exe_name: "ShellExperienceHost.exe".into(),
            is_root: true,
            band: ZBID_ABOVELOCK_UX,
            automation_id: "ToastCenterWindow".into(),
            title_non_empty: true,
            ..Default::default()
        };
        assert_eq!(classify_window(&toast_ja_or_zh), Some(ShellWindowRole::ToastNotification));

        let center = WindowSignature {
            class_name: "Windows.UI.Core.CoreWindow".into(),
            exe_name: "ShellHost.exe".into(),
            is_root: true,
            band: ZBID_DESKTOP,
            automation_id: "NotificationCenter".into(),
            ..Default::default()
        };
        assert_eq!(classify_window(&center), Some(ShellWindowRole::NotificationCenter));

        let osd = WindowSignature {
            class_name: "XamlExplorerHostIslandWindow".into(),
            exe_name: "explorer.exe".into(),
            band: ZBID_ABOVELOCK_UX,
            has_desktop_xaml_child: true,
            ..Default::default()
        };
        assert_eq!(classify_window(&osd), Some(ShellWindowRole::SystemOsd));

        let start_host = WindowSignature {
            class_name: "Windows.UI.Core.CoreWindow".into(),
            exe_name: "StartMenuExperienceHost.exe".into(),
            is_root: true,
            band: ZBID_ABOVELOCK_UX,
            ..Default::default()
        };
        assert_eq!(classify_window(&start_host), None);
    }
}
