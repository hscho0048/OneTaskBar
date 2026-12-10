//! Atomic `WindowLease` persistence (`write -> sync_all -> rename`) and crash recovery registry (§6.3).

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::Win32::Storage::FileSystem::{REPLACEFILE_WRITE_THROUGH, ReplaceFileW};
use windows::core::PCWSTR;

use otb_core::text::to_wide_null;

use crate::rules::{ShellWindowRole, WindowSignature, classify_window};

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

/// Abstract OS surface for lease recovery (`Win32GuardSystem` in runtime, `MockGuardSystem` in tests).
pub trait GuardSystem {
    fn is_process_alive(&self, pid: u32, start_time_100ns: u64) -> bool;
    fn other_instance_running(&self) -> bool;
    fn window_signature(&self, hwnd: usize) -> Option<(u32, WindowSignature)>;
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
        LeaseKind::BrowserFullscreen => role == Some(ShellWindowRole::BrowserFullscreen),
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
        let Some((live_pid, sig)) = sys.window_signature(entry.hwnd) else {
            // Window already destroyed; nothing to restore.
            continue;
        };
        if live_pid != entry.pid || !role_matches_kind(entry.kind, &sig) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct FakeWindow {
        pid: u32,
        sig: WindowSignature,
        ex_style: isize,
        alpha: u8,
        dwm_corner: Option<i32>,
    }

    struct MockGuardSystem {
        alive_processes: HashMap<u32, u64>,
        new_instance_running: bool,
        windows: HashMap<usize, FakeWindow>,
        taskbar_state: u32,
        removed_appbars: Vec<usize>,
    }

    impl GuardSystem for MockGuardSystem {
        fn is_process_alive(&self, pid: u32, start_time_100ns: u64) -> bool {
            self.alive_processes.get(&pid).copied() == Some(start_time_100ns)
        }

        fn other_instance_running(&self) -> bool {
            self.new_instance_running
        }

        fn window_signature(&self, hwnd: usize) -> Option<(u32, WindowSignature)> {
            self.windows.get(&hwnd).map(|w| (w.pid, w.sig.clone()))
        }

        fn restore_window(&mut self, entry: &WindowLeaseEntry) -> bool {
            let Some(w) = self.windows.get_mut(&entry.hwnd) else {
                return false;
            };
            w.ex_style = entry.ex_style;
            w.alpha = entry.alpha;
            if entry.dwm_corner.is_some() {
                w.dwm_corner = entry.dwm_corner;
            }
            true
        }

        fn set_taskbar_state(&mut self, state: u32) -> bool {
            self.taskbar_state = state;
            true
        }

        fn remove_appbar(&mut self, entry: &AppBarLeaseEntry) -> bool {
            self.removed_appbars.push(entry.hwnd);
            true
        }
    }

    #[test]
    fn simulates_forced_crash_and_recovers_window_hierarchy_safely() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = LeaseStore::new(dir.path().join("guard-lease.json"));

        let owner_pid = 4242;
        let owner_start = 133_700_000_000_u64;
        let reg = GuardLeaseRegistry {
            owner_pid,
            owner_start_time_100ns: owner_start,
            saved_taskbar_state: Some(0), // user did NOT have auto-hide
            windows: vec![
                WindowLeaseEntry {
                    kind: LeaseKind::Taskbar,
                    hwnd: 0x1001,
                    pid: 100,
                    start_time_100ns: 1,
                    ex_style: 0,
                    style: None,
                    color_ref: 0,
                    layered_flags: 2,
                    alpha: 255,
                    dwm_border: None,
                    dwm_corner: None,
                },
                WindowLeaseEntry {
                    kind: LeaseKind::Toast,
                    hwnd: 0x2002,
                    pid: 200,
                    start_time_100ns: 2,
                    ex_style: 0,
                    style: None,
                    color_ref: 0,
                    layered_flags: 2,
                    alpha: 255,
                    dwm_border: None,
                    dwm_corner: None,
                },
                // Stale reused HWND belonging to a different PID must NOT be touched.
                WindowLeaseEntry {
                    kind: LeaseKind::Osd,
                    hwnd: 0x3003,
                    pid: 300,
                    start_time_100ns: 3,
                    ex_style: 0,
                    style: None,
                    color_ref: 0,
                    layered_flags: 2,
                    alpha: 255,
                    dwm_border: None,
                    dwm_corner: None,
                },
            ],
            appbars: vec![AppBarLeaseEntry {
                hwnd: 0x9001,
                edge: 3,
            }],
        };
        store.save_atomic(&reg).expect("atomic lease write");

        let mut mock = MockGuardSystem {
            alive_processes: HashMap::from([(owner_pid, owner_start)]),
            new_instance_running: false,
            windows: HashMap::from([
                (
                    0x1001,
                    FakeWindow {
                        pid: 100,
                        sig: WindowSignature {
                            class_name: "Shell_TrayWnd".into(),
                            exe_name: "explorer.exe".into(),
                            ..Default::default()
                        },
                        ex_style: 0x0008_0020,
                        alpha: 0,
                        dwm_corner: None,
                    },
                ),
                (
                    0x2002,
                    FakeWindow {
                        pid: 200,
                        sig: WindowSignature {
                            class_name: "Windows.UI.Core.CoreWindow".into(),
                            exe_name: "ShellExperienceHost.exe".into(),
                            is_root: true,
                            automation_id: "ToastCenterWindow".into(),
                            ..Default::default()
                        },
                        ex_style: 0x0008_0020,
                        alpha: 0,
                        dwm_corner: None,
                    },
                ),
                (
                    0x3003,
                    FakeWindow {
                        pid: 999, // reused PID!
                        sig: WindowSignature {
                            class_name: "Notepad".into(),
                            exe_name: "notepad.exe".into(),
                            ..Default::default()
                        },
                        ex_style: 0x10,
                        alpha: 255,
                        dwm_corner: None,
                    },
                ),
            ]),
            taskbar_state: 1, // forced autohide while masked
            removed_appbars: Vec::new(),
        };

        // 1. While owner process is alive, recover_leases must leave everything alone.
        let r1 = recover_leases(&store, &mut mock).expect("check alive");
        assert!(r1.skipped_owner_alive);
        assert_eq!(mock.taskbar_state, 1);

        // 2. Simulate forced termination (owner dies without calling Restore).
        mock.alive_processes.remove(&owner_pid);
        let r2 = recover_leases(&store, &mut mock).expect("recover after crash");
        assert_eq!(r2.restored_windows, 2);
        assert_eq!(r2.skipped_reused_windows, 1);
        assert_eq!(r2.removed_appbars, 1);
        assert!(r2.taskbar_restored);
        assert!(r2.lease_cleared);

        assert_eq!(mock.windows[&0x1001].alpha, 255);
        assert_eq!(mock.windows[&0x2002].alpha, 255);
        assert_eq!(mock.windows[&0x3003].ex_style, 0x10); // untouched!
        assert_eq!(mock.taskbar_state, 0);
        assert_eq!(mock.removed_appbars, vec![0x9001]);
        assert!(store.load().expect("reload").is_none());
    }
}
