//! Atomic `WindowLease` persistence (`write -> sync_all -> rename`) and crash recovery registry (§6.3).

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::Win32::Storage::FileSystem::{REPLACEFILE_WRITE_THROUGH, ReplaceFileW};
use windows::core::PCWSTR;

use otb_core::text::to_wide_null;

use crate::rules::{ShellWindowRole, WindowSignature, classify_window, is_browser_executable};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LeaseKind {
    Taskbar,
    Overflow,
    Osd,
    Toast,
    BrowserFullscreen,
    RoundedCorner,
    MediaFlightTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowLeaseEntry {
    pub kind: LeaseKind,
    pub hwnd: usize,
    pub pid: u32,
    pub start_time_100ns: u64,
    pub ex_style: isize,
    pub style: Option<isize>,
    pub color_ref: u32,
    pub layered_flags: u32,
    pub alpha: u8,
    pub dwm_border: Option<i32>,
    pub dwm_corner: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppBarLeaseEntry {
    pub hwnd: usize,
    pub edge: u32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardLeaseRegistry {
    pub owner_pid: u32,
    pub owner_start_time_100ns: u64,
    pub saved_taskbar_state: Option<u32>,
    pub windows: Vec<WindowLeaseEntry>,
    pub appbars: Vec<AppBarLeaseEntry>,
}

impl GuardLeaseRegistry {
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.saved_taskbar_state.is_none() && self.windows.is_empty() && self.appbars.is_empty()
    }
}

/// Abstract OS surface for lease recovery (`Win32GuardSystem` in runtime, fake mock in tests).
pub trait GuardSystem {
    fn is_process_alive(&self, pid: u32, start_time_100ns: u64) -> bool;
    fn other_instance_running(&self) -> bool;
    /// Returns `(owner_pid, process_start_time_100ns, WindowSignature)` when `hwnd` is live.
    fn window_signature(&self, hwnd: usize) -> Option<(u32, u64, WindowSignature)>;
    fn restore_window(&mut self, entry: &WindowLeaseEntry) -> bool;
    fn set_taskbar_state(&mut self, state: u32) -> bool;
    fn remove_appbar(&mut self, entry: &AppBarLeaseEntry) -> bool;
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RecoveryReport {
    pub skipped_owner_alive: bool,
    pub skipped_new_instance_active: bool,
    pub restored_windows: usize,
    pub skipped_reused_windows: usize,
    pub removed_appbars: usize,
    pub taskbar_restored: bool,
    pub failed_items: usize,
    pub lease_cleared: bool,
}

/// Manages atomic `write -> sync_all -> ReplaceFileW/rename` persistence of [`GuardLeaseRegistry`].
#[derive(Debug, Clone)]
pub struct LeaseStore {
    path: PathBuf,
}

impl LeaseStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    #[inline]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Saves `registry` atomically via temp file + `sync_all()` + `ReplaceFileW` / `rename` (§6.3).
    pub fn save_atomic(&self, registry: &GuardLeaseRegistry) -> io::Result<()> {
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_vec_pretty(registry)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

        let tmp = self
            .path
            .with_extension(format!("lease.tmp.{}", std::process::id()));
        {
            let mut file: File = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&tmp)?;
            file.write_all(&json)?;
            file.sync_all()?;
        }

        if self.path.exists() {
            let dst_w = to_wide_null(&self.path.to_string_lossy());
            let tmp_w = to_wide_null(&tmp.to_string_lossy());
            // SAFETY: `dst_w` and `tmp_w` are NUL-terminated UTF-16 paths targeting existing files.
            let res = unsafe {
                ReplaceFileW(
                    PCWSTR(dst_w.as_ptr()),
                    PCWSTR(tmp_w.as_ptr()),
                    PCWSTR::null(),
                    REPLACEFILE_WRITE_THROUGH,
                    None,
                    None,
                )
            };
            if res.is_err() {
                std::fs::rename(&tmp, &self.path)?;
            }
        } else {
            std::fs::rename(&tmp, &self.path)?;
        }
        Ok(())
    }

    pub fn load(&self) -> io::Result<Option<GuardLeaseRegistry>> {
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                let reg: GuardLeaseRegistry = serde_json::from_slice(&bytes)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                Ok(Some(reg))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn clear(&self) -> io::Result<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

#[inline]
fn role_matches_kind(kind: LeaseKind, sig: &WindowSignature) -> bool {
    let role = classify_window(sig);
    match kind {
        LeaseKind::Taskbar => role == Some(ShellWindowRole::Taskbar),
        LeaseKind::Overflow => role == Some(ShellWindowRole::Overflow),
        LeaseKind::Osd => role == Some(ShellWindowRole::SystemOsd),
        LeaseKind::Toast => role == Some(ShellWindowRole::ToastNotification),
        // After a crash the user may already have left fullscreen, so the monitor-cover/caption traits no
        // longer hold; PID + start-time + "is a browser" is enough to safely undo our style changes.
        LeaseKind::BrowserFullscreen => {
            role == Some(ShellWindowRole::BrowserFullscreen)
                || is_browser_executable(&sig.exe_name, &sig.exe_full_path)
        }
        LeaseKind::RoundedCorner | LeaseKind::MediaFlightTarget => true,
    }
}

/// Recovers crashed-process window/appbar/taskbar leases (`Takeover.cpp`, `OsdGate.cpp`, `ToastGate.cpp`, `Look.cpp`).
pub fn recover_leases(store: &LeaseStore, sys: &mut dyn GuardSystem) -> io::Result<RecoveryReport> {
    let mut report = RecoveryReport::default();
    let Some(reg) = store.load()? else {
        return Ok(report);
    };

    if reg.owner_pid != 0 && sys.is_process_alive(reg.owner_pid, reg.owner_start_time_100ns) {
        report.skipped_owner_alive = true;
        return Ok(report);
    }
    if sys.other_instance_running() {
        report.skipped_new_instance_active = true;
        return Ok(report);
    }

    for entry in &reg.windows {
        let Some((live_pid, live_start, sig)) = sys.window_signature(entry.hwnd) else {
            continue;
        };
        let pid_reused = entry.start_time_100ns != 0 && live_start != entry.start_time_100ns;
        if live_pid != entry.pid || pid_reused || !role_matches_kind(entry.kind, &sig) {
            report.skipped_reused_windows += 1;
            continue;
        }
        if sys.restore_window(entry) {
            report.restored_windows += 1;
        } else {
            report.failed_items += 1;
        }
    }

    for bar in &reg.appbars {
        if sys.remove_appbar(bar) {
            report.removed_appbars += 1;
        } else {
            report.failed_items += 1;
        }
    }

    if let Some(state) = reg.saved_taskbar_state {
        if sys.set_taskbar_state(state) {
            report.taskbar_restored = true;
        } else {
            report.failed_items += 1;
        }
    }

    if report.failed_items == 0 {
        store.clear()?;
        report.lease_cleared = true;
    }
    Ok(report)
}

/// Recovers stale crash leases on startup regardless of whether `--replace` was supplied (§6.3).
pub fn recover_stale_leases_on_startup(
    store: &LeaseStore,
    _has_replace_flag: bool,
    sys: &mut dyn GuardSystem,
) -> io::Result<RecoveryReport> {
    recover_leases(store, sys)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::rules::ZBID_ABOVELOCK_UX;

    use super::*;

    struct FakeWindow {
        pid: u32,
        start_time_100ns: u64,
        sig: WindowSignature,
        ex_style: isize,
        alpha: u8,
        dwm_corner: Option<i32>,
    }

    #[derive(Default)]
    struct MockGuardSystem {
        alive_processes: HashMap<u32, u64>,
        other_instance: bool,
        windows: HashMap<usize, FakeWindow>,
        appbars_alive: Vec<usize>,
        taskbar_state: u32,
        restore_should_fail: bool,
    }

    impl GuardSystem for MockGuardSystem {
        fn is_process_alive(&self, pid: u32, start_time_100ns: u64) -> bool {
            self.alive_processes
                .get(&pid)
                .is_some_and(|&st| st == start_time_100ns)
        }

        fn other_instance_running(&self) -> bool {
            self.other_instance
        }

        fn window_signature(&self, hwnd: usize) -> Option<(u32, u64, WindowSignature)> {
            self.windows
                .get(&hwnd)
                .map(|w| (w.pid, w.start_time_100ns, w.sig.clone()))
        }

        fn restore_window(&mut self, entry: &WindowLeaseEntry) -> bool {
            if self.restore_should_fail {
                return false;
            }
            if let Some(w) = self.windows.get_mut(&entry.hwnd) {
                match entry.kind {
                    LeaseKind::RoundedCorner => {
                        w.dwm_corner = entry.dwm_corner;
                    }
                    LeaseKind::MediaFlightTarget => {}
                    _ => {
                        w.ex_style = entry.ex_style;
                        w.alpha = entry.alpha;
                    }
                }
                true
            } else {
                false
            }
        }

        fn set_taskbar_state(&mut self, state: u32) -> bool {
            self.taskbar_state = state;
            true
        }

        fn remove_appbar(&mut self, entry: &AppBarLeaseEntry) -> bool {
            self.appbars_alive.retain(|&h| h != entry.hwnd);
            true
        }
    }

    #[test]
    fn simulates_forced_crash_and_recovers_window_hierarchy_safely() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = LeaseStore::new(dir.path().join("leases.json"));

        let mut registry = GuardLeaseRegistry {
            owner_pid: 4444,
            owner_start_time_100ns: 999_001,
            saved_taskbar_state: Some(0),
            appbars: vec![AppBarLeaseEntry {
                hwnd: 0xDEAD_BEEF,
                edge: 3,
            }],
            ..GuardLeaseRegistry::default()
        };

        registry.windows.push(WindowLeaseEntry {
            kind: LeaseKind::Taskbar,
            hwnd: 0x1001,
            pid: 700,
            start_time_100ns: 100,
            ex_style: 0,
            style: None,
            color_ref: 0,
            layered_flags: 2,
            alpha: 255,
            dwm_border: None,
            dwm_corner: None,
        });
        registry.windows.push(WindowLeaseEntry {
            kind: LeaseKind::Osd,
            hwnd: 0x2002,
            pid: 700,
            start_time_100ns: 100,
            ex_style: 0,
            style: None,
            color_ref: 0,
            layered_flags: 2,
            alpha: 255,
            dwm_border: None,
            dwm_corner: None,
        });
        // Same PID recycled onto a DIFFERENT process start timestamp (`start_time_100ns` changed)!
        registry.windows.push(WindowLeaseEntry {
            kind: LeaseKind::Osd,
            hwnd: 0x3003,
            pid: 800,
            start_time_100ns: 100,
            ex_style: 0,
            style: None,
            color_ref: 0,
            layered_flags: 2,
            alpha: 255,
            dwm_border: None,
            dwm_corner: None,
        });
        // Third-party RoundedCorner window must keep its own `ex_style`.
        registry.windows.push(WindowLeaseEntry {
            kind: LeaseKind::RoundedCorner,
            hwnd: 0x4004,
            pid: 900,
            start_time_100ns: 200,
            ex_style: 0x1111,
            style: None,
            color_ref: 0,
            layered_flags: 0,
            alpha: 255,
            dwm_border: None,
            dwm_corner: Some(2),
        });
        store.save_atomic(&registry).expect("atomic save");

        let mut sys = MockGuardSystem {
            appbars_alive: vec![0xDEAD_BEEF],
            taskbar_state: 1,
            ..MockGuardSystem::default()
        };
        sys.alive_processes.insert(4444, 999_001);
        sys.windows.insert(
            0x1001,
            FakeWindow {
                pid: 700,
                start_time_100ns: 100,
                sig: WindowSignature {
                    class_name: "Shell_TrayWnd".into(),
                    exe_name: "explorer.exe".into(),
                    ..WindowSignature::default()
                },
                ex_style: 0x0008_0020,
                alpha: 0,
                dwm_corner: None,
            },
        );
        sys.windows.insert(
            0x2002,
            FakeWindow {
                pid: 700,
                start_time_100ns: 100,
                sig: WindowSignature {
                    class_name: "XamlExplorerHostIslandWindow".into(),
                    exe_name: "explorer.exe".into(),
                    band: ZBID_ABOVELOCK_UX,
                    has_desktop_xaml_child: true,
                    ..WindowSignature::default()
                },
                ex_style: 0x0008_0000,
                alpha: 0,
                dwm_corner: None,
            },
        );
        // Same PID 800 & matching OSD class, but DIFFERENT `start_time_100ns` (555 != 100)!
        sys.windows.insert(
            0x3003,
            FakeWindow {
                pid: 800,
                start_time_100ns: 555,
                sig: WindowSignature {
                    class_name: "XamlExplorerHostIslandWindow".into(),
                    exe_name: "explorer.exe".into(),
                    band: ZBID_ABOVELOCK_UX,
                    has_desktop_xaml_child: true,
                    ..WindowSignature::default()
                },
                ex_style: 0x0008_0000,
                alpha: 120,
                dwm_corner: None,
            },
        );
        sys.windows.insert(
            0x4004,
            FakeWindow {
                pid: 900,
                start_time_100ns: 200,
                sig: WindowSignature {
                    class_name: "Chrome_WidgetWin_1".into(),
                    exe_name: "chrome.exe".into(),
                    ..WindowSignature::default()
                },
                ex_style: 0x7777,
                alpha: 255,
                dwm_corner: Some(1),
            },
        );

        let alive_report = recover_leases(&store, &mut sys).expect("recover while alive");
        assert!(alive_report.skipped_owner_alive);

        // Simulate forced termination (`taskkill /f`) + restart WITHOUT `--replace` (§6.3).
        sys.alive_processes.remove(&4444);

        // Failure leaves lease intact.
        sys.restore_should_fail = true;
        let failed = recover_stale_leases_on_startup(&store, false, &mut sys).expect("recover fail");
        assert!(failed.failed_items > 0);
        assert!(!failed.lease_cleared);
        assert!(store.load().expect("still present").is_some());

        sys.restore_should_fail = false;
        let crash_report = recover_stale_leases_on_startup(&store, false, &mut sys).expect("recover ok");
        assert_eq!(crash_report.restored_windows, 3);
        assert_eq!(crash_report.skipped_reused_windows, 1);
        assert_eq!(crash_report.removed_appbars, 1);
        assert!(crash_report.taskbar_restored);
        assert!(crash_report.lease_cleared);

        assert_eq!(sys.windows[&0x1001].alpha, 255);
        assert_eq!(sys.windows[&0x3003].alpha, 120);
        // RoundedCorner kept its runtime ex_style 0x7777 and restored dwm_corner = 2.
        assert_eq!(sys.windows[&0x4004].ex_style, 0x7777);
        assert_eq!(sys.windows[&0x4004].dwm_corner, Some(2));
        assert_eq!(sys.taskbar_state, 0);
        assert!(store.load().expect("cleared").is_none());
    }
}
