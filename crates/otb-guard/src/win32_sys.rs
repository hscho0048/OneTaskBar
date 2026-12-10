//! CLI argument compatibility (`OneTaskBarNative.exe --guard <pid>`, `Takeover.cpp:255`),
//! emergency chord detector (`Ctrl+Shift+Tab+1`), and Win32 runtime `GuardSystem` adapter.

use std::path::PathBuf;

use otb_core::text::to_wide_null;
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenMutexW, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, SYNCHRONIZATION_ACCESS_RIGHTS, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{ABM_REMOVE, ABM_SETSTATE, APPBARDATA, SHAppBarMessage};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetWindowLongPtrW, GetWindowThreadProcessId, IsWindow,
    LWA_ALPHA, LWA_COLORKEY, LAYERED_WINDOW_ATTRIBUTES_FLAGS, SetLayeredWindowAttributes,
    SetWindowLongPtrW, WS_EX_LAYERED,
};
use windows::core::PCWSTR;

use crate::lease::{AppBarLeaseEntry, GuardSystem, WindowLeaseEntry};
use crate::rules::WindowSignature;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardCliOptions {
    pub watched_pid: u32,
    pub watched_start_100ns: Option<u64>,
    pub lease_path: Option<PathBuf>,
    pub dump_dir: Option<PathBuf>,
}

/// Parses `--guard <pid>` (`OneTaskBarNative.exe --guard <pid>`, `Takeover.cpp:255`) plus optional flags.
pub fn parse_guard_cli(args: &[String]) -> Option<GuardCliOptions> {
    let mut watched_pid = None;
    let mut watched_start_100ns = None;
    let mut lease_path = None;
    let mut dump_dir = None;

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--guard" => {
                if let Some(val) = args.get(i + 1)
                    && let Ok(pid) = val.parse::<u32>()
                {
                    watched_pid = Some(pid);
                    i += 2;
                    continue;
                }
            }
            "--watched-start" => {
                if let Some(val) = args.get(i + 1)
                    && let Ok(st) = val.parse::<u64>()
                {
                    watched_start_100ns = Some(st);
                    i += 2;
                    continue;
                }
            }
            "--lease" => {
                if let Some(val) = args.get(i + 1) {
                    lease_path = Some(PathBuf::from(val));
                    i += 2;
                    continue;
                }
            }
            "--dump-dir" => {
                if let Some(val) = args.get(i + 1) {
                    dump_dir = Some(PathBuf::from(val));
                    i += 2;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }

    watched_pid.map(|pid| GuardCliOptions {
        watched_pid: pid,
        watched_start_100ns,
        lease_path,
        dump_dir,
    })
}

/// Edge-triggered emergency exit chord detector (`Ctrl+Shift+Tab+1`, `Takeover.cpp:196-212`).
#[derive(Debug, Default)]
pub struct EmergencyChordDetector {
    latched: bool,
}

impl EmergencyChordDetector {
    pub fn on_key(&mut self, is_down: bool, ctrl: bool, shift: bool, tab: bool, key_one: bool) -> bool {
        if !is_down {
            self.latched = false;
            return false;
        }
        if ctrl && shift && tab && key_one && !self.latched {
            self.latched = true;
            return true;
        }
        false
    }
}

/// Live Windows OS implementation of [`GuardSystem`] used only by `otb-guard-bin` at runtime.
pub struct Win32GuardSystem;

impl GuardSystem for Win32GuardSystem {
    fn is_process_alive(&self, pid: u32, start_time_100ns: u64) -> bool {
        // SAFETY: queries `pid` status and creation timestamp via limited query handle.
        unsafe {
            let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return false;
            };
            let mut exit_code = 0u32;
            let mut created = Default::default();
            let mut exited = Default::default();
            let mut kernel = Default::default();
            let mut user = Default::default();
            let still_active = GetExitCodeProcess(h, &mut exit_code).is_ok() && exit_code == 259;
            let time_ok = GetProcessTimes(h, &mut created, &mut exited, &mut kernel, &mut user).is_ok();
            let _ = CloseHandle(h);
            if !still_active {
                return false;
            }
            if start_time_100ns == 0 || !time_ok {
                return true;
            }
            let raw = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
            raw == start_time_100ns
        }
    }

    fn other_instance_running(&self) -> bool {
        let name = to_wide_null("Local\\OneTaskBar.Native");
        // SAFETY: checks whether a newly launched main instance owns the singleton mutex (`Takeover.cpp:276`).
        unsafe {
            let Ok(h) = OpenMutexW(
                SYNCHRONIZATION_ACCESS_RIGHTS(PROCESS_SYNCHRONIZE.0),
                false,
                PCWSTR(name.as_ptr()),
            ) else {
                return false;
            };
            let _ = CloseHandle(h);
            true
        }
    }

    fn window_signature(&self, hwnd_raw: usize) -> Option<(u32, WindowSignature)> {
        let hwnd = HWND(hwnd_raw as *mut _);
        // SAFETY: probes valid/invalid window handle class and PID.
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                return None;
            }
            let mut cls_buf = [0u16; 128];
            let cls_len = GetClassNameW(hwnd, &mut cls_buf);
            let class_name = String::from_utf16_lossy(&cls_buf[..cls_len as usize]);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            Some((
                pid,
                WindowSignature {
                    class_name,
                    style,
                    ..Default::default()
                },
            ))
        }
    }

    fn restore_window(&mut self, entry: &WindowLeaseEntry) -> bool {
        let hwnd = HWND(entry.hwnd as *mut _);
        // SAFETY: restores original `GWL_EXSTYLE`, layered attributes, style, and DWM attributes on valid HWND.
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                return true;
            }
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, entry.ex_style);
            if (entry.ex_style & (WS_EX_LAYERED.0 as isize)) != 0 {
                let flags = entry.layered_flags & (LWA_ALPHA.0 | LWA_COLORKEY.0);
                let _ = SetLayeredWindowAttributes(
                    hwnd,
                    windows::Win32::Foundation::COLORREF(entry.color_ref),
                    entry.alpha,
                    LAYERED_WINDOW_ATTRIBUTES_FLAGS(if flags != 0 { flags } else { LWA_ALPHA.0 }),
                );
            }
            if let Some(orig_style) = entry.style {
                SetWindowLongPtrW(hwnd, GWL_STYLE, orig_style);
            }
            if let Some(border) = entry.dwm_border {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(34),
                    (&border as *const i32).cast(),
                    std::mem::size_of::<i32>() as u32,
                );
            }
            if let Some(corner) = entry.dwm_corner {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(33),
                    (&corner as *const i32).cast(),
                    std::mem::size_of::<i32>() as u32,
                );
            }
            true
        }
    }

    fn set_taskbar_state(&mut self, state: u32) -> bool {
        // SAFETY: `APPBARDATA` initialized with exact struct size.
        unsafe {
            let mut data = APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                lParam: windows::Win32::Foundation::LPARAM(state as isize),
                ..Default::default()
            };
            SHAppBarMessage(ABM_SETSTATE, &mut data);
            true
        }
    }

    fn remove_appbar(&mut self, entry: &AppBarLeaseEntry) -> bool {
        // SAFETY: unregisters crashed appbar entry cleanly via `ABM_REMOVE`.
        unsafe {
            let mut data = APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: HWND(entry.hwnd as *mut _),
                uEdge: entry.edge,
                ..Default::default()
            };
            SHAppBarMessage(ABM_REMOVE, &mut data);
            true
        }
    }
}

/// Blocks on `pid` until exit and returns its Windows exit code if obtainable (`Takeover.cpp:266-274`).
pub fn wait_for_watched_process(pid: u32) -> Option<u32> {
    // SAFETY: waits for `pid` termination with read-only `PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION`.
    unsafe {
        let handle = OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            pid,
        )
        .ok()?;
        let _ = WaitForSingleObject(handle, u32::MAX);
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code).is_ok();
        let _ = CloseHandle(handle);
        ok.then_some(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_guard_cli_matching_takeover_format_and_chord_latches() {
        let args = vec![
            "OneTaskBarNative.exe".into(),
            "--guard".into(),
            "9876".into(),
            "--lease".into(),
            "C:\\temp\\lease.json".into(),
        ];
        let parsed = parse_guard_cli(&args).expect("guard cli");
        assert_eq!(parsed.watched_pid, 9876);
        assert_eq!(parsed.lease_path, Some(PathBuf::from("C:\\temp\\lease.json")));

        let mut chord = EmergencyChordDetector::default();
        assert!(!chord.on_key(true, true, true, true, false));
        assert!(chord.on_key(true, true, true, true, true));
        // Repeated keydown while latched does not re-fire until key release.
        assert!(!chord.on_key(true, true, true, true, true));
        assert!(!chord.on_key(false, true, true, true, false));
        assert!(chord.on_key(true, true, true, true, true));
    }
}
