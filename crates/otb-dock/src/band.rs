//! The dock's own band in replace mode (`Dock::Reserve`): maximised windows keep clear of the dock and its gap on both
//! sides, as they do of the Windows taskbar. The hidden taskbar keeps its own reservation (this app does not turn its
//! auto-hide on), so the dock reserves only what that leaves short: `own_band`. Fail closed, as the top bar's band: the
//! appbar is recorded in the guard's lease first (a crash gives it back) and not made without that record.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Shell::{ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, APPBARDATA, SHAppBarMessage};

use crate::layout::Edge;

/// What the dock's band adds on its edge, in pixels: the dock (`needed`, its gap included on both sides) less what is
/// already clear of windows there apart from this band (`clear` from the monitor's edge to the work area's, `own` this
/// band's current part of it). Nothing while the dock hides itself (it slides over the windows, as C++).
pub fn own_band(needed: i32, clear: i32, own: i32, auto_hide: bool) -> i32 {
    if auto_hide {
        return 0;
    }
    (needed - (clear - own).max(0)).max(0)
}

/// How far the work area stands in from the monitor on `edge`.
pub fn clear_on(edge: Edge, monitor: &RECT, work: &RECT) -> i32 {
    match edge {
        Edge::Bottom => monitor.bottom - work.bottom,
        Edge::Top => work.top - monitor.top,
        Edge::Left => work.left - monitor.left,
        Edge::Right => monitor.right - work.right,
    }
}

fn abe(edge: Edge) -> u32 {
    match edge {
        Edge::Bottom => ABE_BOTTOM,
        Edge::Top => ABE_TOP,
        Edge::Left => ABE_LEFT,
        Edge::Right => ABE_RIGHT,
    }
}

/// Records `window`'s appbar on `edge` in the guard's lease; false when it could not be written.
pub(crate) fn lease_appbar(lease: &Path, window: HWND, edge: u32) -> bool {
    use otb_guard::{AppBarLeaseEntry, GuardLeaseRegistry, LeaseStore, query_process_info};
    let store = LeaseStore::new(lease);
    let me = std::process::id();
    let mut registry = store.load().ok().flatten().unwrap_or_else(|| GuardLeaseRegistry {
        owner_pid: me,
        owner_start_time_100ns: query_process_info(me).map_or(0, |i| i.2),
        ..GuardLeaseRegistry::default()
    });
    registry.appbars.retain(|a| a.hwnd != window.0 as usize);
    registry.appbars.push(AppBarLeaseEntry { hwnd: window.0 as usize, edge });
    crate::takeover::lease_thread();
    store.save_atomic(&registry).inspect_err(|error| tracing::warn!(%error, "band lease not written: band not reserved")).is_ok()
}

/// Gives `window`'s appbar back and removes its record.
pub(crate) fn release_appbar(lease: &Path, window: HWND) {
    let mut data = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: window, ..Default::default() };
    // SAFETY: removes this app's own appbar registration (harmless when it was never made).
    unsafe { SHAppBarMessage(ABM_REMOVE, &mut data) };
    crate::takeover::lease_thread();
    let store = otb_guard::LeaseStore::new(lease);
    if let Ok(Some(mut registry)) = store.load() {
        registry.appbars.retain(|a| a.hwnd != window.0 as usize);
        if registry.is_empty() {
            let _ = std::fs::remove_file(lease);
        } else {
            let _ = store.save_atomic(&registry);
        }
    }
}

/// The dock's appbar, given back on drop.
pub struct DockBand {
    window: HWND,
    lease: PathBuf,
    pub edge: Edge,
    pub monitor: RECT,
    pub band: i32,
}

impl DockBand {
    /// Registers `window` and reserves `band` pixels on `edge` of `monitor`.
    pub fn reserve(window: HWND, lease: &Path, edge: Edge, monitor: RECT, band: i32) -> Option<Self> {
        if band <= 0 || !lease_appbar(lease, window, abe(edge)) {
            return None;
        }
        let mut data = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: window, uCallbackMessage: windows::Win32::UI::WindowsAndMessaging::WM_APP + 152, ..Default::default() };
        // SAFETY: registers the dock's own window as an appbar; removed in `Drop`.
        if unsafe { SHAppBarMessage(ABM_NEW, &mut data) } == 0 {
            release_appbar(lease, window);
            return None;
        }
        let mut held = Self { window, lease: lease.to_path_buf(), edge, monitor, band: 0 };
        held.set(edge, monitor, band);
        Some(held)
    }

    /// Moves the reservation to `band` pixels on `edge` of `monitor` (next to any other appbar there).
    pub fn set(&mut self, edge: Edge, monitor: RECT, band: i32) {
        let hold = |rc: &mut RECT| match edge {
            Edge::Top => rc.bottom = rc.top + band,
            Edge::Left => rc.right = rc.left + band,
            Edge::Right => rc.left = rc.right - band,
            Edge::Bottom => rc.top = rc.bottom - band,
        };
        let mut data = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: self.window, uEdge: abe(edge), rc: monitor, ..Default::default() };
        hold(&mut data.rc);
        // SAFETY: asks for and sets this appbar's own place.
        unsafe {
            SHAppBarMessage(ABM_QUERYPOS, &mut data);
            hold(&mut data.rc);
            SHAppBarMessage(ABM_SETPOS, &mut data);
        }
        (self.edge, self.monitor, self.band) = (edge, monitor, band);
        tracing::info!(band, ?edge, "dock band reserved");
    }
}

impl Drop for DockBand {
    fn drop(&mut self) {
        release_appbar(&self.lease, self.window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_band_adds_only_what_the_taskbar_leaves_short() {
        // 100 %: dock 44 + 12 both sides = 68; the hidden taskbar keeps 48 → 20 more.
        assert_eq!(own_band(68, 48, 0, false), 20);
        // Once reserved the work area stands in 68, 20 of them ours: unchanged.
        assert_eq!(own_band(68, 68, 20, false), 20);
        // Windows' auto-hide on (nothing kept by the taskbar): the whole band; another edge alike.
        assert_eq!(own_band(68, 0, 0, false), 68);
        // A tall taskbar already keeps more than the dock needs; the dock's own auto-hide reserves nothing.
        assert_eq!(own_band(68, 96, 0, false), 0);
        assert_eq!(own_band(68, 48, 20, true), 0);
        let (monitor, work) = (RECT { left: 0, top: 0, right: 1440, bottom: 960 }, RECT { left: 0, top: 0, right: 1440, bottom: 912 });
        assert_eq!(clear_on(Edge::Bottom, &monitor, &work), 48);
        assert_eq!(clear_on(Edge::Left, &monitor, &work), 0);
    }
}
