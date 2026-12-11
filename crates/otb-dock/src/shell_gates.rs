//! Windows' own popups kept out of sight while this app shows its own, in replace mode (`OsdGate.cpp`,
//! `ToastGate.cpp`, C# NativeOsdGate / NativeToastGate):
//!
//! - The volume / brightness bar: Explorer's OSD hosts (`XamlExplorerHostIslandWindow`, `NativeHWNDHost` in window
//!   band 18) are kept transparent, so no native frame is painted first; a SHOW of the bar that the volume bar here
//!   answers is also hidden. Over an exclusive full-screen game (where ours cannot draw) Windows' bar is given back.
//! - The notification popup: the shell's "새 알림" CoreWindow (ShellExperienceHost / ShellHost) is kept transparent and
//!   click-through while this app shows the popups; the history and the notification centre stay Windows'.
//!
//! The same rules as the taskbar hold: a window's original look goes into the guard's lease first (if the lease
//! cannot be written nothing is touched), the look is also kept on the window itself (so a second run recognises it),
//! the lease is written from the owner's thread only, and the guard gives everything back after a crash; on exit
//! every window is given back here.

use std::cell::RefCell;
use std::path::PathBuf;

use otb_guard::{GuardLeaseRegistry, LeaseKind, LeaseStore, WindowLeaseEntry, query_process_info};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_SHOW, FindWindowExW, GA_ROOT, GetAncestor,
    GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, IsWindow, OBJID_WINDOW, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
};
use windows::core::w;

use crate::takeover::{is_masked, lease_thread, mask, original_look, unmask};

/// Which of Windows' popups a gate holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateKind {
    /// The volume / brightness bar.
    Osd,
    /// The notification popup.
    Toast,
}

impl GateKind {
    fn lease(self) -> LeaseKind {
        match self {
            Self::Osd => LeaseKind::Osd,
            Self::Toast => LeaseKind::Toast,
        }
    }
}

thread_local! {
    /// The window events since the last look: (event, window).
    static EVENTS: RefCell<Vec<(u32, isize)>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "system" fn noticed(_hook: HWINEVENTHOOK, event: u32, window: HWND, object: i32, child: i32, _thread: u32, _time: u32) {
    if window.is_invalid() || object != OBJID_WINDOW.0 || child != CHILDID_SELF as i32 {
        return;
    }
    EVENTS.with(|e| {
        let mut events = e.borrow_mut();
        // A burst is bounded; the refresh after it catches anything dropped.
        if events.len() < 512 {
            events.push((event, window.0 as isize));
        }
    });
}

fn class_of(window: HWND) -> String {
    let mut name = [0u16; 128];
    // SAFETY: reads the class name into a sized buffer.
    let length = unsafe { GetClassNameW(window, &mut name) }.max(0) as usize;
    String::from_utf16_lossy(&name[..length])
}

/// The program file name of `window`'s process, lower case.
fn exe_of(window: HWND) -> (u32, String) {
    let mut pid = 0u32;
    // SAFETY: the window's owner process.
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    let path = query_process_info(pid).map(|i| i.0).unwrap_or_default();
    let name = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    (pid, name)
}

/// The processes of this session running one of `programs` (file names in lower case).
fn processes_named(programs: &[&str]) -> Vec<u32> {
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
    use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    let mut session = 0u32;
    // SAFETY: this process's session.
    let _ = unsafe { ProcessIdToSessionId(std::process::id(), &mut session) };
    let mut found = Vec::new();
    // SAFETY: walks a process snapshot into a sized entry; the snapshot is closed.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return found };
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let length = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..length]).to_lowercase();
            let mut theirs = u32::MAX;
            if programs.contains(&name.as_str()) && ProcessIdToSessionId(entry.th32ProcessID, &mut theirs).is_ok() && theirs == session {
                found.push(entry.th32ProcessID);
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = windows::Win32::Foundation::CloseHandle(snapshot);
    }
    found
}

/// The undocumented `GetWindowBand` (user32), looked up once.
fn band_of(window: HWND) -> Option<u32> {
    use std::sync::OnceLock;
    type BandFn = unsafe extern "system" fn(HWND, *mut u32) -> windows::core::BOOL;
    static BAND: OnceLock<Option<BandFn>> = OnceLock::new();
    let band = BAND.get_or_init(|| {
        // SAFETY: user32 stays loaded; the export, when present, has this signature.
        unsafe {
            let module = windows::Win32::System::LibraryLoader::GetModuleHandleW(w!("user32.dll")).ok()?;
            windows::Win32::System::LibraryLoader::GetProcAddress(module, windows::core::s!("GetWindowBand")).map(|f| std::mem::transmute::<_, BandFn>(f))
        }
    });
    let mut value = 0u32;
    // SAFETY: the function writes one DWORD.
    band.filter(|f| unsafe { f(window, &mut value) }.as_bool()).map(|_| value)
}

/// `NativeOsdGate.Eligible`: one of Explorer's two OSD host classes in band 18; `content` also asks for what makes it
/// the volume bar.
fn osd_eligible(window: HWND, content: bool) -> bool {
    // SAFETY: plain window query.
    if window.is_invalid() || !unsafe { IsWindow(Some(window)) }.as_bool() {
        return false;
    }
    let class = class_of(window);
    let (island, host) = (class == "XamlExplorerHostIslandWindow", class == "NativeHWNDHost");
    if !(island || host) || band_of(window) != Some(18) || exe_of(window).1 != "explorer.exe" {
        return false;
    }
    if !content {
        return true;
    }
    // SAFETY: plain child lookups.
    unsafe {
        if host {
            FindWindowExW(Some(window), None, w!("DirectUIHWND"), None).is_ok()
        } else {
            FindWindowExW(Some(window), None, w!("Windows.UI.Composition.DesktopWindowContentBridge"), w!("DesktopWindowXamlSource")).is_ok()
        }
    }
}

/// `NativeToastGate.Eligible`: the shell's root CoreWindow titled "New notification" (other shell CoreWindows, Start
/// and the notification centre, are left alone).
fn toast_eligible(window: HWND) -> bool {
    // SAFETY: plain window queries.
    unsafe {
        if window.is_invalid() || !IsWindow(Some(window)).as_bool() || GetAncestor(window, GA_ROOT) != window || class_of(window) != "Windows.UI.Core.CoreWindow" {
            return false;
        }
        let mut title = [0u16; 128];
        let length = GetWindowTextW(window, &mut title).max(0) as usize;
        let title = String::from_utf16_lossy(&title[..length]);
        if !["New notification", "새 알림", "새로운 알림"].contains(&title.as_str()) {
            return false;
        }
    }
    matches!(exe_of(window).1.as_str(), "shellexperiencehost.exe" | "shellhost.exe")
}

/// One gate: what it holds (in the lease too) and its window-event hooks.
pub struct WindowGate {
    kind: GateKind,
    lease: PathBuf,
    held: Vec<WindowLeaseEntry>,
    hooks: Vec<HWINEVENTHOOK>,
    /// The processes the hooks watch.
    watched: Vec<u32>,
    active: bool,
}

impl WindowGate {
    /// Starts holding (`active` says whether this app shows its own popups now); `lease` is the guard's file.
    pub fn new(kind: GateKind, lease: PathBuf, active: bool) -> Self {
        let mut gate = Self { kind, lease, held: Vec::new(), hooks: Vec::new(), watched: Vec::new(), active };
        gate.rehook();
        gate.refresh();
        gate
    }

    /// The window-event hooks, one per watched process only (Explorer for the bar; ShellExperienceHost and ShellHost
    /// for the popup): other apps' windows never wake this thread (C++ hooked every process). Called again when Explorer
    /// restarted (`TaskbarCreated`), which also finds a restarted popup host.
    pub fn rehook(&mut self) {
        for hook in self.hooks.drain(..) {
            // SAFETY: a hook made here before.
            let _ = unsafe { UnhookWinEvent(hook) };
        }
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let (ranges, programs): (&[(u32, u32)], &[&str]) = match self.kind {
            GateKind::Osd => (&[(EVENT_OBJECT_CREATE, EVENT_OBJECT_SHOW)], &["explorer.exe"]),
            GateKind::Toast => (&[(EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE), (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE)], &["shellexperiencehost.exe", "shellhost.exe"]),
        };
        self.watched = processes_named(programs);
        for &pid in &self.watched {
            for &(from, to) in ranges {
                // SAFETY: an out-of-context hook on one process, delivered on this thread's messages; unhooked here or on drop.
                let hook = unsafe { SetWinEventHook(from, to, None, Some(noticed), pid, 0, flags) };
                if !hook.is_invalid() {
                    self.hooks.push(hook);
                }
            }
        }
        tracing::debug!(kind = ?self.kind, hooks = self.hooks.len(), "gate watching");
    }

    /// Finds the watched processes again when none was running or one has gone (the popup host starts on demand and
    /// can be made again): asked when a notification arrives, not on a timer.
    pub fn ensure_watching(&mut self) {
        let gone = self.watched.is_empty() || self.watched.iter().any(|&pid| query_process_info(pid).is_none());
        if gone {
            self.rehook();
            self.refresh();
        }
    }

    /// Masks what exists now, or (no longer active) gives everything back.
    pub fn refresh(&mut self) {
        if !self.active {
            self.release();
            return;
        }
        let (class, limit) = match self.kind {
            GateKind::Osd => (None, 64),
            GateKind::Toast => (Some(w!("Windows.UI.Core.CoreWindow")), 80),
        };
        let classes: Vec<windows::core::PCWSTR> = match class {
            Some(c) => vec![c],
            None => vec![w!("XamlExplorerHostIslandWindow"), w!("NativeHWNDHost")],
        };
        for class in classes {
            let mut window: Option<HWND> = None;
            for _ in 0..limit {
                // SAFETY: walks the top-level windows of the class.
                let Ok(next) = (unsafe { FindWindowExW(None, window, class, None) }) else { break };
                window = Some(next);
                self.acquire(next);
            }
        }
    }

    /// This app shows its own popups (true) or not; on change the windows are masked or given back.
    pub fn set_active(&mut self, active: bool) {
        if active != self.active {
            self.active = active;
            self.refresh();
        }
    }

    fn eligible(&self, window: HWND) -> bool {
        match self.kind {
            GateKind::Osd => osd_eligible(window, false),
            GateKind::Toast => toast_eligible(window),
        }
    }

    /// The lease with this gate's windows as held now (the others' entries kept); false when it cannot be written.
    fn save(&self) -> bool {
        lease_thread();
        let store = LeaseStore::new(&self.lease);
        let me = std::process::id();
        let mut registry = store.load().ok().flatten().unwrap_or_else(|| GuardLeaseRegistry {
            owner_pid: me,
            owner_start_time_100ns: query_process_info(me).map_or(0, |i| i.2),
            ..GuardLeaseRegistry::default()
        });
        let kind = self.kind.lease();
        registry.windows.retain(|w| w.kind != kind);
        registry.windows.extend(self.held.iter().cloned());
        if registry.is_empty() {
            return std::fs::remove_file(&self.lease).is_ok() || !self.lease.exists();
        }
        match store.save_atomic(&registry) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, kind = ?self.kind, "gate lease not written: window left alone");
                false
            }
        }
    }

    /// Holds `window`: recorded in the lease first, then masked; given back if the mask does not take.
    fn acquire(&mut self, window: HWND) {
        if !self.active || !self.eligible(window) {
            return;
        }
        let known = self.held.iter().any(|e| e.hwnd == window.0 as usize);
        if known && is_masked(window) {
            return;
        }
        if !known {
            let look = original_look(window);
            let (pid, _) = exe_of(window);
            self.held.push(WindowLeaseEntry {
                kind: self.kind.lease(),
                hwnd: window.0 as usize,
                pid,
                start_time_100ns: query_process_info(pid).map_or(0, |i| i.2),
                ex_style: look.ex_style,
                style: None,
                color_ref: look.color,
                layered_flags: look.flags,
                alpha: look.alpha,
                dwm_border: None,
                dwm_corner: None,
            });
            if !self.save() {
                self.held.pop();
                return;
            }
        }
        if !mask(window) {
            unmask(window);
            self.held.retain(|e| e.hwnd != window.0 as usize);
            self.save();
            tracing::debug!(kind = ?self.kind, "window did not take the mask");
        }
    }

    fn give_back(&mut self, window: isize) {
        let before = self.held.len();
        self.held.retain(|e| e.hwnd != window as usize);
        if self.held.len() != before {
            unmask(HWND(window as *mut _));
            self.save();
        }
    }

    /// Gives every window back and takes this gate's part out of the lease.
    pub fn release(&mut self) {
        if self.held.is_empty() {
            return;
        }
        for entry in &self.held {
            unmask(HWND(entry.hwnd as *mut _));
        }
        self.held.clear();
        self.save();
    }

    /// The window events since the last frame. For the OSD gate, returns the bars that just showed (the owner asks the
    /// volume bar whether it shows instead, then hides Windows' with [`hide_window`]).
    pub fn take_events(&mut self) -> Vec<HWND> {
        let events = EVENTS.with(|e| std::mem::take(&mut *e.borrow_mut()));
        let mut shown = Vec::new();
        for (event, window) in events {
            let handle = HWND(window as *mut _);
            if event == EVENT_OBJECT_DESTROY {
                if self.held.iter().any(|e| e.hwnd == window as usize) {
                    self.held.retain(|e| e.hwnd != window as usize);
                    self.save();
                }
                continue;
            }
            match self.kind {
                GateKind::Toast => {
                    if [EVENT_OBJECT_CREATE, EVENT_OBJECT_SHOW, EVENT_OBJECT_NAMECHANGE].contains(&event) {
                        self.acquire(handle);
                    }
                }
                GateKind::Osd => {
                    // SAFETY: plain window query.
                    let root = unsafe { GetAncestor(handle, GA_ROOT) };
                    let root = if root.is_invalid() { handle } else { root };
                    if event == EVENT_OBJECT_CREATE {
                        self.acquire(root);
                    } else if event == EVENT_OBJECT_SHOW && root == handle && osd_eligible(handle, true) {
                        // Over an exclusive full-screen game ours cannot be drawn: Windows' bar is given back there.
                        use windows::Win32::UI::Shell::{QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
                        // SAFETY: a plain state query.
                        if unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN) {
                            self.give_back(window);
                            continue;
                        }
                        self.acquire(handle);
                        shown.push(handle);
                    }
                }
            }
        }
        shown
    }
}

/// Hides Windows' bar that the volume bar here answered.
pub fn hide_window(window: HWND) {
    // SAFETY: an asynchronous show request to another process's window.
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::ShowWindowAsync(window, windows::Win32::UI::WindowsAndMessaging::SW_HIDE) };
}

impl Drop for WindowGate {
    fn drop(&mut self) {
        for hook in self.hooks.drain(..) {
            // SAFETY: a hook made in `new`.
            let _ = unsafe { UnhookWinEvent(hook) };
        }
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_is_found_and_nothing_else_is_watched() {
        // The desktop's shell window belongs to Explorer: its process is among the watched ones; a session without a
        // desktop (a service) finds none and hooks nothing.
        // SAFETY: plain window queries.
        let shell = unsafe { windows::Win32::UI::WindowsAndMessaging::GetShellWindow() };
        if !shell.is_invalid() {
            let mut pid = 0u32;
            // SAFETY: the shell window's owner process.
            unsafe { GetWindowThreadProcessId(shell, Some(&mut pid)) };
            assert!(processes_named(&["explorer.exe"]).contains(&pid));
        }
        assert!(processes_named(&["no-such-program.exe"]).is_empty());
    }

    #[test]
    fn gates_keep_the_other_holders_entries_in_the_lease() {
        let dir = std::env::temp_dir().join(format!("otb-gate-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let lease = dir.join("lease.json");
        let entry = |kind, hwnd| WindowLeaseEntry { kind, hwnd, pid: 1, start_time_100ns: 1, ex_style: 0, style: None, color_ref: 0, layered_flags: 0, alpha: 255, dwm_border: None, dwm_corner: None };
        let registry = GuardLeaseRegistry { owner_pid: 1, owner_start_time_100ns: 1, saved_taskbar_state: None, windows: vec![entry(LeaseKind::Taskbar, 10)], appbars: Vec::new() };
        LeaseStore::new(&lease).save_atomic(&registry).expect("lease");
        let mut gate = WindowGate { kind: GateKind::Toast, lease: lease.clone(), held: vec![entry(LeaseKind::Toast, 20)], hooks: Vec::new(), watched: Vec::new(), active: true };
        assert!(gate.save());
        let read = LeaseStore::new(&lease).load().expect("read").expect("some");
        assert_eq!(read.windows.iter().map(|w| (w.kind, w.hwnd)).collect::<Vec<_>>(), [(LeaseKind::Taskbar, 10), (LeaseKind::Toast, 20)]);
        gate.held.clear();
        assert!(gate.save());
        let read = LeaseStore::new(&lease).load().expect("read").expect("some");
        assert_eq!(read.windows.iter().map(|w| w.kind).collect::<Vec<_>>(), [LeaseKind::Taskbar], "the taskbar's entry stays");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
