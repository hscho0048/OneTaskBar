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
//! Limits: the taskbar's own band (its height) is what maximised windows keep clear, not the dock's; Win+T, Win+number
//! and Win+B still move keyboard focus into the transparent taskbar (as in C++).

use std::path::PathBuf;

use otb_guard::{GuardLeaseRegistry, LeaseKind, LeaseStore, WindowLeaseEntry, query_process_info};
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND};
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

/// The hold on the taskbars for one run of the app.
pub struct Takeover {
    lease: PathBuf,
    held: Vec<usize>,
}

impl Takeover {
    /// `lease` is the file the guard was started with (`--lease`).
    pub fn new(lease: PathBuf) -> Self {
        Self { lease, held: Vec::new() }
    }

    /// Masks every taskbar, recording them in the lease first; `false` (nothing masked) if the lease cannot be written.
    pub fn take(&mut self) -> bool {
        self.check()
    }

    /// Re-applies the hold after Explorer may have undone it (TaskbarCreated, settings, display or theme changes, a
    /// taskbar shown again, a new monitor). Cheap when nothing changed.
    pub fn check(&mut self) -> bool {
        let bars = taskbars();
        let ids: Vec<usize> = bars.iter().map(|w| w.0 as usize).collect();
        if !bars.is_empty() && ids == self.held && bars.iter().all(|w| is_masked(*w)) {
            return true;
        }
        let me = std::process::id();
        let entries = bars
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
        let registry = GuardLeaseRegistry {
            owner_pid: me,
            owner_start_time_100ns: query_process_info(me).map_or(0, |i| i.2),
            saved_taskbar_state: None,
            windows: entries,
            appbars: Vec::new(),
        };
        if let Err(error) = LeaseStore::new(&self.lease).save_atomic(&registry) {
            tracing::warn!(%error, "takeover lease not written: taskbar left alone");
            return false;
        }
        let masked = bars.iter().filter(|w| mask(**w)).count();
        self.held = ids;
        tracing::info!(taskbars = bars.len(), masked, "taskbars held");
        masked == bars.len()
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
        if !self.held.is_empty() {
            let _ = std::fs::remove_file(&self.lease);
            tracing::info!("taskbars restored");
        }
        self.held.clear();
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
