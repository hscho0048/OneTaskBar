//! Replace mode's hold on Explorer's taskbars (`native/src/shell/Takeover.cpp`), masked in place: each
//! `Shell_TrayWnd` / `Shell_SecondaryTrayWnd` becomes layered, click-through and fully transparent where it stands, so
//! the dock covers its band while its tray stays alive for UI Automation and capture (measured with
//! `otb-qa taskbar-mask-check`: buttons, tray and capture unchanged). The Windows auto-hide setting is not touched.
//!
//! Safety order: the original look goes into the guard lease first (if that cannot be written nothing is masked);
//! it is also kept on the window (`OneTaskBar.TaskbarMask.v1` / `...Color.v1`, the C++ format) so a mask left by an
//! instance that died is recognised and its original, not the mask, is recorded. The guard restores from the lease
//! if this process ends without [`Takeover::restore`].
//!
//! With Windows' auto-hide on and `hold_auto_hide` (the `DockReplaceLiveTray` setting), the taskbar would slide away
//! and its tray with it, so while replace mode holds it the auto-hide bit is turned off (only that bit; the original state goes into the lease first, and the guard or
//! [`Takeover::restore`] puts it back). Turning auto-hide on in Settings during replace mode is taken as the choice
//! for afterwards: it is recorded and applies once the app ends.
//!
//! Without `hold_auto_hide` (the default) Windows' auto-hide stays as the user set it: windows get the whole screen
//! while the dock is away, and the tray shows the list read while the taskbar was last on screen (`keep_previous`).
//!
//! Limits: the taskbar's own band (its height) is what maximised windows keep clear, not the dock's; Win+T, Win+number
//! and Win+B still move keyboard focus into the transparent taskbar (as in C++).

use std::path::PathBuf;

use otb_guard::{GuardLeaseRegistry, LeaseKind, LeaseStore, WindowLeaseEntry, query_process_info};
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, LPARAM};
use windows::Win32::UI::Shell::{ABM_GETSTATE, ABM_SETSTATE, APPBARDATA, SHAppBarMessage};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GWL_EXSTYLE, GetLayeredWindowAttributes, GetPropW, GetWindowLongPtrW, GetWindowThreadProcessId,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, RemovePropW, SetLayeredWindowAttributes, SetPropW, SetWindowLongPtrW,
    WS_EX_LAYERED, WS_EX_TRANSPARENT,
};
use windows::core::{PCWSTR, w};

const STATE: PCWSTR = w!("OneTaskBar.TaskbarMask.v1");
const COLOR: PCWSTR = w!("OneTaskBar.TaskbarMaskColor.v1");
const MARKER: isize = 1 << 16;
const WAS_LAYERED: isize = 1 << 17;
const WAS_TRANSPARENT: isize = 1 << 18;

/// A window's own look before the mask: extended style, layered colour key, alpha and flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    pub ex_style: isize,
    pub color: u32,
    pub alpha: u8,
    pub flags: u32,
}

/// The saved-state word kept on the window (`Mask`): marker, the two style bits it had, flags and alpha.
pub fn encode(look: &Look) -> isize {
    MARKER
        | if look.ex_style & WS_EX_LAYERED.0 as isize != 0 { WAS_LAYERED } else { 0 }
        | if look.ex_style & WS_EX_TRANSPARENT.0 as isize != 0 { WAS_TRANSPARENT } else { 0 }
        | ((look.flags as isize & 3) << 8)
        | look.alpha as isize
}

/// The original look from a saved-state word and the window's current (masked) style.
pub fn decode(saved: isize, current_ex_style: isize, color: u32) -> Look {
    let managed = (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as isize;
    let mut ex_style = current_ex_style & !managed;
    if saved & WAS_LAYERED != 0 {
        ex_style |= WS_EX_LAYERED.0 as isize;
    }
    if saved & WAS_TRANSPARENT != 0 {
        ex_style |= WS_EX_TRANSPARENT.0 as isize;
    }
    Look { ex_style, color, alpha: (saved & 255) as u8, flags: ((saved >> 8) & 3) as u32 }
}

/// The taskbars: the main one and every secondary one (`Taskbars`).
pub fn taskbars() -> Vec<HWND> {
    let mut found = Vec::new();
    // SAFETY: plain window lookups.
    unsafe {
        if let Ok(main) = FindWindowW(w!("Shell_TrayWnd"), None) {
            found.push(main);
        }
        let mut next = None;
        while let Ok(window) = FindWindowExW(None, next, w!("Shell_SecondaryTrayWnd"), None) {
            found.push(window);
            next = Some(window);
        }
    }
    found
}

/// The window's look before any mask of ours (from the kept state if a mask is on, else as it is now).
pub fn original_look(window: HWND) -> Look {
    // SAFETY: reads of a window's properties, style and layered attributes.
    unsafe {
        let ex_style = GetWindowLongPtrW(window, GWL_EXSTYLE);
        let saved = GetPropW(window, STATE).0 as isize;
        if saved & MARKER != 0 {
            return decode(saved, ex_style, GetPropW(window, COLOR).0 as usize as u32);
        }
        let (mut color, mut alpha, mut flags) = (COLORREF(0), 255u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(LWA_ALPHA.0));
        if ex_style & WS_EX_LAYERED.0 as isize != 0 {
            let _ = GetLayeredWindowAttributes(window, Some(&mut color), Some(&mut alpha), Some(&mut flags));
        }
        Look { ex_style, color: color.0, alpha, flags: flags.0 }
    }
}

/// Whether our mask is on (`Masked`): the kept state, layered, alpha 0.
pub fn is_masked(window: HWND) -> bool {
    // SAFETY: reads of a window's properties, style and layered attributes.
    unsafe {
        if GetPropW(window, STATE).0 as isize & MARKER == 0 || GetWindowLongPtrW(window, GWL_EXSTYLE) & WS_EX_LAYERED.0 as isize == 0 {
            return false;
        }
        let (mut alpha, mut flags) = (255u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
        GetLayeredWindowAttributes(window, None, Some(&mut alpha), Some(&mut flags)).is_ok() && alpha == 0 && flags.0 & LWA_ALPHA.0 != 0
    }
}

/// Masks `window` (`Mask`): keeps its look on the window first, then layered + click-through + alpha 0.
pub fn mask(window: HWND) -> bool {
    if is_masked(window) {
        return true;
    }
    let look = original_look(window);
    // SAFETY: property and style writes on a live window; undone by `unmask`.
    unsafe {
        if GetPropW(window, STATE).0 as isize & MARKER == 0
            && (SetPropW(window, COLOR, Some(HANDLE(look.color as usize as *mut _))).is_err()
                || SetPropW(window, STATE, Some(HANDLE(encode(&look) as *mut _))).is_err())
        {
            return false;
        }
        SetWindowLongPtrW(window, GWL_EXSTYLE, look.ex_style | (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as isize);
        if SetLayeredWindowAttributes(window, COLORREF(0), 0, LWA_ALPHA).is_err() {
            unmask(window);
            return false;
        }
    }
    true
}

/// Takes our mask off (`Unmask`): the kept style bits and layered attributes come back, the properties go.
pub fn unmask(window: HWND) {
    // SAFETY: property and style writes on a live window, from the state `mask` kept.
    unsafe {
        let saved = GetPropW(window, STATE).0 as isize;
        if saved & MARKER == 0 {
            return;
        }
        let look = decode(saved, GetWindowLongPtrW(window, GWL_EXSTYLE), GetPropW(window, COLOR).0 as usize as u32);
        SetWindowLongPtrW(window, GWL_EXSTYLE, look.ex_style);
        if look.ex_style & WS_EX_LAYERED.0 as isize != 0 {
            let _ = SetLayeredWindowAttributes(window, COLORREF(look.color), look.alpha, LAYERED_WINDOW_ATTRIBUTES_FLAGS(look.flags));
        }
        let _ = RemovePropW(window, STATE);
        let _ = RemovePropW(window, COLOR);
    }
}

/// `ABS_AUTOHIDE`.
const AUTOHIDE: u32 = 1;

/// The taskbar state to give back at the end and the one to apply now, from the shell's state now and the original
/// already known (this run's, or a lease left by a run that ended without restoring). Unknown: now is the original.
/// Known: it stays, gaining auto-hide if the user switched it on meanwhile (their choice for afterwards). Applied:
/// the original without auto-hide, every other bit kept.
pub fn decide_state(current: u32, known: Option<u32>) -> (u32, u32) {
    let original = match known {
        Some(original) if current & AUTOHIDE != 0 => original | AUTOHIDE,
        Some(original) => original,
        None => current,
    };
    (original, original & !AUTOHIDE)
}

/// Windows' taskbar auto-hide setting now.
pub fn windows_auto_hide() -> bool {
    bar_state() & AUTOHIDE != 0
}

fn bar_state() -> u32 {
    let mut data = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, ..Default::default() };
    // SAFETY: a state query with an initialised structure.
    unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) as u32 }
}

fn set_bar_state(state: u32) -> bool {
    // SAFETY: the main taskbar's state, as `SetBarState` (`Takeover.cpp:72`).
    unsafe {
        let Ok(tray) = FindWindowW(w!("Shell_TrayWnd"), None) else { return false };
        let mut data = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: tray, lParam: LPARAM(state as isize), ..Default::default() };
        SHAppBarMessage(ABM_SETSTATE, &mut data);
    }
    true
}

/// The hold on the taskbars for one run of the app.
pub struct Takeover {
    lease: PathBuf,
    held: Vec<usize>,
    /// The shell state to give back, when this run changed it (auto-hide was on).
    original_state: Option<u32>,
    /// Hold Windows' auto-hide off while holding the taskbars.
    hold_auto_hide: bool,
    /// Shown for a tray click (`Reveal`): unmasked, auto-hide off, the state to give back in the lease.
    revealed: Option<u32>,
    /// The next `check` writes the lease again even when nothing it can see changed (the state to give back did).
    rewrite: bool,
}

/// The guard's lease is read, changed and written by several owners (the taskbar hold, the top band) with no lock
/// between them: only ever from the owner's UI thread, the first one to write it. Checked in debug builds.
pub(crate) fn lease_thread() {
    static OWNER: std::sync::OnceLock<std::thread::ThreadId> = std::sync::OnceLock::new();
    let owner = *OWNER.get_or_init(|| std::thread::current().id());
    // Tests write it from cargo's many test threads.
    debug_assert!(cfg!(test) || owner == std::thread::current().id(), "the lease is written from the owner's thread only");
}

/// Classes of the windows a tray click leads to (`takeover::InUse`): the taskbars, the overflow, menus, XAML popups.
const IN_USE_CLASSES: [&str; 6] =
    ["Shell_TrayWnd", "Shell_SecondaryTrayWnd", "TopLevelWindowForOverflowXamlIsland", "NotifyIconOverflowWindow", "#32768", "Xaml_WindowedPopupClass"];

/// Whether `class` (or an ancestor's) is one of the tray's own windows.
pub fn is_tray_class(class: &str) -> bool {
    IN_USE_CLASSES.contains(&class)
}

/// The tray in use (`takeover::InUse`): the window under the pointer or in front belongs to the taskbar, its overflow,
/// a menu or a XAML popup (a tray icon's flyout or menu).
pub fn tray_in_use() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetCursorPos, GetForegroundWindow, GetParent, WindowFromPoint};
    let belongs = |window: HWND| {
        let mut at = window;
        while !at.is_invalid() {
            let mut class = [0u16; 96];
            // SAFETY: class name of a live window (or an empty read).
            let n = unsafe { GetClassNameW(at, &mut class) }.max(0) as usize;
            if is_tray_class(&String::from_utf16_lossy(&class[..n])) {
                return true;
            }
            // SAFETY: plain parent lookup; ends at a top-level window.
            at = unsafe { GetParent(at) }.unwrap_or_default();
        }
        false
    };
    let mut pointer = windows::Win32::Foundation::POINT::default();
    // SAFETY: plain cursor and window reads.
    unsafe { (GetCursorPos(&mut pointer).is_ok() && belongs(WindowFromPoint(pointer))) || belongs(GetForegroundWindow()) }
}

impl Takeover {
    /// `lease` is the file the guard was started with (`--lease`).
    pub fn new(lease: PathBuf, hold_auto_hide: bool) -> Self {
        Self { lease, held: Vec::new(), original_state: None, hold_auto_hide, revealed: None, rewrite: false }
    }

    /// Masks every taskbar, recording them in the lease first; `false` (nothing masked) if the lease cannot be written.
    pub fn take(&mut self) -> bool {
        self.check()
    }

    /// Re-applies the hold after Explorer may have undone it (TaskbarCreated, settings, display or theme changes, a
    /// taskbar shown again, a new monitor). Cheap when nothing changed.
    pub fn check(&mut self) -> bool {
        if self.revealed.is_some() {
            // Shown for a tray click: `reveal(false)` puts the hold back.
            return true;
        }
        let bars = taskbars();
        let ids: Vec<usize> = bars.iter().map(|w| w.0 as usize).collect();
        let current = bar_state();
        // A lease left by a run that ended without giving the taskbar back holds the real original, not what is now.
        let known = self.original_state.or_else(|| {
            if self.held.is_empty() { LeaseStore::new(&self.lease).load().ok().flatten().and_then(|r| r.saved_taskbar_state) } else { None }
        });
        if !self.hold_auto_hide {
            // Not holding auto-hide; a state a dead run left held off is given back once.
            if let Some(left) = known.filter(|_| self.held.is_empty())
                && left != current
            {
                set_bar_state(left);
                tracing::info!(left, "taskbar state from a previous run restored");
            }
        }
        let (original, apply) = if self.hold_auto_hide { decide_state(current, known) } else { (current, current) };
        let changes_state = self.hold_auto_hide && original & AUTOHIDE != 0;
        let state_ok = !changes_state || (current == apply && self.original_state == Some(original));
        if !std::mem::take(&mut self.rewrite) && !bars.is_empty() && ids == self.held && state_ok && bars.iter().all(|w| is_masked(*w)) {
            return true;
        }
        let me = std::process::id();
        let entries: Vec<WindowLeaseEntry> = bars
            .iter()
            .map(|window| {
                let look = original_look(*window);
                let mut pid = 0u32;
                // SAFETY: the taskbar's owner process.
                unsafe { GetWindowThreadProcessId(*window, Some(&mut pid)) };
                WindowLeaseEntry {
                    kind: LeaseKind::Taskbar,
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
                }
            })
            .collect();
        let before = LeaseStore::new(&self.lease).load().ok().flatten();
        // The other gates' windows (Windows' bar, its toasts) and the bands reserved by the bars share the lease.
        let mut windows: Vec<WindowLeaseEntry> = before.as_ref().map(|r| r.windows.iter().filter(|w| w.kind != LeaseKind::Taskbar).cloned().collect()).unwrap_or_default();
        windows.extend(entries);
        let registry = GuardLeaseRegistry {
            owner_pid: me,
            owner_start_time_100ns: query_process_info(me).map_or(0, |i| i.2),
            saved_taskbar_state: changes_state.then_some(original),
            windows,
            appbars: before.map(|r| r.appbars).unwrap_or_default(),
        };
        lease_thread();
        if let Err(error) = LeaseStore::new(&self.lease).save_atomic(&registry) {
            tracing::warn!(%error, "takeover lease not written: taskbar left alone");
            return false;
        }
        // Recorded first; only then the auto-hide bit comes off, and the mask goes on.
        self.original_state = changes_state.then_some(original);
        if changes_state && current != apply {
            set_bar_state(apply);
            tracing::info!(original, apply, "taskbar auto-hide held off");
        }
        let masked = bars.iter().filter(|w| mask(**w)).count();
        self.held = ids;
        tracing::info!(taskbars = bars.len(), masked, "taskbars held");
        masked == bars.len()
    }

    /// Shows the taskbar for a tray click (`Reveal`): its state goes into the lease first (if that fails, nothing
    /// changes), then the masks come off and auto-hide is switched off so its buttons are there to click. `false`
    /// puts the hold back (auto-hide as it was, masks on).
    pub fn reveal(&mut self, show: bool) -> bool {
        if !show {
            let Some(state) = self.revealed.take() else { return true };
            set_bar_state(state);
            self.held.clear();
            return self.check();
        }
        if self.revealed.is_some() || self.held.is_empty() {
            return self.revealed.is_some();
        }
        let current = bar_state();
        let Ok(Some(mut registry)) = LeaseStore::new(&self.lease).load() else { return false };
        registry.saved_taskbar_state = Some(self.original_state.unwrap_or(current));
        lease_thread();
        if LeaseStore::new(&self.lease).save_atomic(&registry).is_err() {
            return false;
        }
        for window in taskbars() {
            unmask(window);
        }
        if current & AUTOHIDE != 0 {
            set_bar_state(current & !AUTOHIDE);
        }
        self.revealed = Some(current);
        tracing::info!(state = current, "taskbar revealed for the tray");
        true
    }

    pub fn revealed(&self) -> bool {
        self.revealed.is_some()
    }

    /// Gives the taskbars back (`Restore`): any overflow left masked, then the taskbars; the lease goes.
    pub fn restore(&mut self) {
        // SAFETY: plain lookups.
        unsafe {
            for name in [w!("TopLevelWindowForOverflowXamlIsland"), w!("NotifyIconOverflowWindow")] {
                if let Ok(overflow) = FindWindowW(name, None) {
                    unmask(overflow);
                }
            }
        }
        for window in taskbars() {
            unmask(window);
        }
        if let Some(state) = self.revealed.take() {
            set_bar_state(state);
        }
        if let Some(original) = self.original_state.take() {
            set_bar_state(original);
            tracing::info!(original, "taskbar state restored");
        }
        if !self.held.is_empty() {
            // The taskbars' part of the lease goes; a band still reserved keeps its entry.
            lease_thread();
            let store = LeaseStore::new(&self.lease);
            match store.load().ok().flatten() {
                Some(mut registry) if !registry.appbars.is_empty() || registry.windows.iter().any(|w| w.kind != LeaseKind::Taskbar) => {
                    registry.windows.retain(|w| w.kind != LeaseKind::Taskbar);
                    registry.saved_taskbar_state = None;
                    let _ = store.save_atomic(&registry);
                }
                _ => {
                    let _ = std::fs::remove_file(&self.lease);
                }
            }
            tracing::info!("taskbars restored");
        }
        self.held.clear();
    }

    /// Whether the user wants the taskbar hidden automatically: the original this run holds off, else Windows' state
    /// now. The dock then auto-hides itself.
    /// The settings page's "작업표시줄 자동 숨기기" while holding (`takeover::SetAutoHide`): the auto-hide given back when
    /// the app lets go changes, recorded in the lease first. False when not holding (nothing changes, as in C++).
    pub fn set_user_auto_hide(&mut self, on: bool) -> bool {
        if self.held.is_empty() {
            return false;
        }
        let base = self.original_state.unwrap_or_else(bar_state);
        let want = if on { base | AUTOHIDE } else { base & !AUTOHIDE };
        if !self.hold_auto_hide || !on {
            // Not held off: Windows' own state is the one to change.
            set_bar_state(want);
        }
        self.original_state = (self.hold_auto_hide && on).then_some(want);
        self.rewrite = true;
        self.check()
    }

    pub fn user_auto_hide(&self) -> bool {
        self.original_state.map_or_else(windows_auto_hide, |s| s & AUTOHIDE != 0)
    }

    pub fn holding(&self) -> bool {
        !self.held.is_empty()
    }
}

impl Drop for Takeover {
    fn drop(&mut self) {
        self.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_EX_TOOLWINDOW, WS_OVERLAPPED};

    #[test]
    fn state_word_round_trips_the_look() {
        let plain = Look { ex_style: 0x100, color: 0, alpha: 255, flags: LWA_ALPHA.0 };
        let masked_style = plain.ex_style | (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as isize;
        assert_eq!(decode(encode(&plain), masked_style, 0), plain);
        let layered = Look { ex_style: 0x100 | WS_EX_LAYERED.0 as isize, color: 0x00ff00, alpha: 200, flags: 3 };
        assert_eq!(decode(encode(&layered), masked_style, 0x00ff00), layered);
    }

    #[test]
    fn auto_hide_is_held_off_and_the_original_kept() {
        const ON_TOP: u32 = 2;
        // First start, auto-hide on: it is the original; applied without auto-hide, other bits kept.
        assert_eq!(decide_state(AUTOHIDE | ON_TOP, None), (AUTOHIDE | ON_TOP, ON_TOP));
        // First start, auto-hide off: nothing to change.
        assert_eq!(decide_state(ON_TOP, None), (ON_TOP, ON_TOP));
        // A lease left by a dead run: its original wins over the state that run left (auto-hide off).
        assert_eq!(decide_state(ON_TOP, Some(AUTOHIDE | ON_TOP)), (AUTOHIDE | ON_TOP, ON_TOP));
        // The user switches auto-hide on during the run: kept for afterwards, held off now.
        assert_eq!(decide_state(AUTOHIDE, Some(0)), (AUTOHIDE, 0));
        assert_eq!(decide_state(0, Some(AUTOHIDE)), (AUTOHIDE, 0), "held off by us: original unchanged");
    }

    #[test]
    fn tray_windows_are_known_by_class() {
        assert!(is_tray_class("Shell_TrayWnd") && is_tray_class("#32768") && is_tray_class("Xaml_WindowedPopupClass"));
        assert!(!is_tray_class("Chrome_WidgetWin_1") && !is_tray_class(""));
    }

    #[test]
    fn mask_and_unmask_restore_a_window_exactly() {
        // SAFETY: a throwaway window of this test, destroyed at the end.
        let window = unsafe {
            CreateWindowExW(WS_EX_TOOLWINDOW, w!("STATIC"), w!("otb takeover test"), WS_OVERLAPPED, 0, 0, 10, 10, None, None, None, None).expect("window")
        };
        let before = original_look(window);
        assert!(!is_masked(window));
        assert!(mask(window));
        assert!(is_masked(window));
        // A second instance would record the original, not the mask.
        assert_eq!(original_look(window), before);
        unmask(window);
        assert!(!is_masked(window));
        assert_eq!(original_look(window), before);
        // SAFETY: plain reads and the cleanup of this test's window.
        unsafe {
            assert_eq!(GetPropW(window, STATE).0 as isize, 0, "properties removed");
            let _ = DestroyWindow(window);
        }
    }
}
