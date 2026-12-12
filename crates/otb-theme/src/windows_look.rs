//! Windows' own colour settings the glass depends on (`Personalize` in the user's registry, `style::WindowsDark`).

use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::core::{PCWSTR, w};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowsLook {
    /// Apps in dark mode (`AppsUseLightTheme` 0).
    pub apps_dark: bool,
    /// The shell (taskbar, Start) in dark mode (`SystemUsesLightTheme` 0).
    pub system_dark: bool,
    /// "Transparency effects": off, the host backdrop is an opaque fill instead of the blurred desktop.
    pub transparency: bool,
}

impl Default for WindowsLook {
    /// Light, with transparency, as Windows starts.
    fn default() -> Self {
        Self { apps_dark: false, system_dark: false, transparency: true }
    }
}

impl WindowsLook {
    pub fn read() -> Self {
        let get = |name: PCWSTR, default: u32| {
            let mut value = default;
            let mut size = size_of::<u32>() as u32;
            // SAFETY: reads one DWORD into a local of the stated size.
            let read = unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
                    name,
                    RRF_RT_REG_DWORD,
                    None,
                    Some((&mut value as *mut u32).cast()),
                    Some(&mut size),
                )
            };
            if read.is_ok() { value } else { default }
        };
        Self {
            apps_dark: get(w!("AppsUseLightTheme"), 1) == 0,
            system_dark: get(w!("SystemUsesLightTheme"), 1) == 0,
            transparency: get(w!("EnableTransparency"), 1) != 0,
        }
    }
}
