//! Event + debounce coordinator for PinnedTray and TrayIcons (`native/src/system/PinnedTray.cpp`, `TrayIcons.cpp`).
//!
//! Replaces unconditional 1-second pixel polling with UIA structure/property events + coalesced debounce
//! and pauses all capture when the host taskbar/tray UI is hidden (`PinnedTray.cpp:141-180`).
//!
//! Pinned tray peers are app notification icons (`SystemTrayIcon` + a class with `NotifyIcon`); Windows' own
//! indicators are not taken (the dock draws them). Limit: on Windows 11 26300 the class of a pinned app icon is not yet
//! seen on a real device; its system buttons were (`SystemTray.AccentButton`, `SystemTray.ShowDesktopButton`). If a
//! dock reports no icons with app icons pinned, start from `watch_live_tray` (pinned_tray_uia diagnosis).

use std::time::{Duration, Instant};

use windows::Win32::Foundation::RECT;

pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(80);
pub const FALLBACK_REFRESH: Duration = Duration::from_secs(30);

/// Identifies Windows overflow chevron buttons in English and Korean (`TrayIcons.cpp:58-61`).
pub fn is_overflow_chevron(automation_id: &str, name: &str) -> bool {
    let id = automation_id.to_lowercase();
    let label = name.to_lowercase();
    id.contains("chevron")
        || id.contains("overflow")
        || label.contains("숨겨진")
        || label.contains("오버플로")
        || label.contains("더 많은 아이콘")
        || label.contains("hidden")
        || label.contains("overflow")
}

/// Identifies pinned notification-area application entries (`PinnedTrayRead.cpp:31-37`).
pub fn is_pinned_tray_peer(automation_id: &str, class_name: &str, allow_classic: bool) -> bool {
    if automation_id == "SystemTrayIcon" {
        return class_name.contains("NotifyIcon");
    }
    allow_classic && class_name == "ToolbarWindow32" && !automation_id.contains("Chevron")
}

/// Whether a scan's result should be dropped for the previous list: an auto-hidden (offscreen) taskbar exposes no
/// buttons at all, which is not the same as the user having removed every icon (then the taskbar is on screen).
pub fn keep_previous(root_offscreen: bool, found: usize) -> bool {
    root_offscreen && found == 0
}

/// The button a click on `old_key` (at `old_index` in the list the dock showed) means in a fresh scan's `keys`
/// (`runtime id|name`): the same key; else the one button of the same name; else, of several with that name, the
/// one at the same place; else none (the click is refused). Names are compared between two reads of the same process
/// and locale, never as a condition of their own.
pub fn rematch(old_key: &str, old_index: usize, keys: &[&str]) -> Option<usize> {
    if let Some(exact) = keys.iter().position(|k| *k == old_key) {
        return Some(exact);
    }
    let name = |key: &str| key.split_once('|').map_or("", |(_, n)| n).to_owned();
    let wanted = name(old_key);
    let same: Vec<usize> = keys.iter().enumerate().filter(|(_, k)| name(k) == wanted).map(|(i, _)| i).collect();
    match same.as_slice() {
        [only] => Some(*only),
        [] => None,
        many => many.contains(&old_index).then_some(old_index),
    }
}

/// Most buttons one scan keeps (`PinnedTrayRead.cpp:81`).
pub const MAX_TRAY_BUTTONS: usize = 512;

fn rect_is_empty(r: &RECT) -> bool {
    r.right <= r.left || r.bottom <= r.top
}

/// True when `inner` is non-empty and lies fully inside `outer` (`IntersectRect` + `EqualRect`).
pub fn rect_contains(outer: &RECT, inner: &RECT) -> bool {
    !rect_is_empty(inner)
        && inner.left >= outer.left
        && inner.top >= outer.top
        && inner.right <= outer.right
        && inner.bottom <= outer.bottom
}

/// Keeps a UIA button of the taskbar: right kind, on screen, and fully inside the taskbar root
/// (`PinnedTrayRead.cpp:82-87`). Classic `ToolbarWindow32` buttons must also sit in `TrayNotifyWnd`.
pub fn accept_tray_button(
    automation_id: &str,
    class_name: &str,
    bounds: &RECT,
    offscreen: bool,
    root: &RECT,
    root_offscreen: bool,
    classic: Option<&RECT>,
) -> bool {
    let in_classic = classic.is_some_and(|c| rect_contains(c, bounds));
    is_pinned_tray_peer(automation_id, class_name, in_classic)
        && (root_offscreen || !offscreen)
        && rect_contains(root, bounds)
}

/// Orders buttons along the taskbar: top-down when it is vertical, otherwise left-to-right.
pub fn sort_by_taskbar_axis<T>(items: &mut [T], root: &RECT, bounds: impl Fn(&T) -> RECT) {
    let vertical = root.bottom - root.top > root.right - root.left;
    items.sort_by_key(|i| {
        let b = bounds(i);
        if vertical { b.top } else { b.left }
    });
}

#[derive(Debug)]
pub struct TrayMonitor {
    host_visible: bool,
    immediate: bool,
    dirty_since: Option<Instant>,
    last_scan: Option<Instant>,
    debounce: Duration,
    fallback_interval: Duration,
}

impl Default for TrayMonitor {
    fn default() -> Self {
        Self {
            host_visible: false,
            immediate: false,
            dirty_since: None,
            last_scan: None,
            debounce: DEFAULT_DEBOUNCE,
            fallback_interval: FALLBACK_REFRESH,
        }
    }
}

impl TrayMonitor {
    pub fn host_visible(&self) -> bool {
        self.host_visible
    }

    pub fn set_host_visible(&mut self, visible: bool, now: Instant) {
        if visible && !self.host_visible {
            // Reveal after hiding must refresh promptly without `Instant` underflow (`PinnedTray.cpp:142`).
            self.immediate = true;
            self.dirty_since = Some(now.checked_sub(self.debounce).unwrap_or(now));
        }
        self.host_visible = visible;
    }

    pub fn notify_uia_event(&mut self, now: Instant) {
        if self.dirty_since.is_none() {
            self.dirty_since = Some(now);
        }
    }

    /// Returns `true` only when visible AND either reveal/debounce window elapsed after a UIA event
    /// or the 30s fallback safety interval expired (never wakes every 1s when idle/hidden).
    pub fn should_refresh(&self, now: Instant) -> bool {
        if !self.host_visible {
            return false;
        }
        if self.immediate {
            return true;
        }
        if let Some(dirty_at) = self.dirty_since
            && now.saturating_duration_since(dirty_at) >= self.debounce
        {
            return true;
        }
        self.last_scan
            .is_some_and(|last| now.saturating_duration_since(last) >= self.fallback_interval)
    }

    pub fn mark_refreshed(&mut self, now: Instant) {
        self.immediate = false;
        self.dirty_since = None;
        self.last_scan = Some(now);
    }

    /// Computes next wait deadline for a pure event+debounce worker (returns `None` when hidden).
    pub fn next_deadline(&self) -> Option<Instant> {
        if !self.host_visible {
            return None;
        }
        let dirty_due = self.dirty_since.map(|t| t + self.debounce);
        let fallback_due = self.last_scan.map(|t| t + self.fallback_interval);
        match (dirty_due, fallback_due) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rc(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: r, bottom: b }
    }

    #[test]
    fn a_click_finds_its_button_after_the_taskbar_rebuilt_it() {
        let fresh = ["9|Discord", "8|OneNote", "7|Bluetooth"];
        assert_eq!(rematch("8|OneNote", 0, &fresh), Some(1), "same key");
        assert_eq!(rematch("2|Discord", 0, &fresh), Some(0), "new runtime id, one button of that name");
        let twins = ["5|Steam", "6|Steam", "7|Zoom"];
        assert_eq!(rematch("1|Steam", 1, &twins), Some(1), "two of that name: the same place");
        assert_eq!(rematch("1|Steam", 2, &twins), None, "two of that name, the place does not say");
        assert_eq!(rematch("1|Teams", 0, &fresh), None, "gone");
    }

    #[test]
    fn hidden_taskbar_with_no_buttons_keeps_the_last_list() {
        assert!(keep_previous(true, 0), "auto-hidden taskbar: no buttons is not an empty tray");
        assert!(!keep_previous(false, 0), "visible taskbar with none: the user removed them");
        assert!(!keep_previous(true, 3), "buttons found: take them");
    }

    #[test]
    fn button_filter_and_axis_order() {
        let root = rc(0, 0, 1000, 48);
        let tray = rc(800, 0, 1000, 48);
        let ok = |id, class, b: RECT, off, root_off, classic: Option<&RECT>| {
            accept_tray_button(id, class, &b, off, &root, root_off, classic)
        };
        assert!(ok("SystemTrayIcon", "NotifyIconGenerated", rc(10, 4, 40, 44), false, false, None));
        assert!(!ok("Start", "Button", rc(10, 4, 40, 44), false, false, None), "not a tray peer");
        assert!(!ok("SystemTrayIcon", "NotifyIcon", rc(990, 4, 1020, 44), false, false, None), "sticks out of the root");
        assert!(!ok("SystemTrayIcon", "NotifyIcon", rc(10, 10, 10, 40), false, false, None), "empty box");
        assert!(!ok("SystemTrayIcon", "NotifyIcon", rc(10, 4, 40, 44), true, false, None), "button off-screen on a shown root");
        assert!(ok("SystemTrayIcon", "NotifyIcon", rc(10, 4, 40, 44), true, true, None), "auto-hidden root keeps its pins");
        // Classic toolbar buttons only count inside TrayNotifyWnd.
        assert!(!ok("", "ToolbarWindow32", rc(10, 4, 40, 44), false, false, Some(&tray)));
        assert!(ok("", "ToolbarWindow32", rc(810, 4, 840, 44), false, false, Some(&tray)));
        assert!(!ok("", "ToolbarWindow32", rc(810, 4, 840, 44), false, false, None));

        let mut v = [rc(50, 0, 60, 10), rc(10, 0, 20, 10), rc(30, 0, 40, 10)];
        sort_by_taskbar_axis(&mut v, &root, |r| *r);
        assert_eq!(v.map(|r| r.left), [10, 30, 50]);
        let side = rc(0, 0, 48, 800);
        let mut v = [rc(0, 90, 40, 120), rc(0, 10, 40, 40)];
        sort_by_taskbar_axis(&mut v, &side, |r| *r);
        assert_eq!(v.map(|r| r.top), [10, 90]);
    }

    #[test]
    fn tray_monitor_stays_idle_when_hidden_and_coalesces_uia_bursts() {
        assert!(is_overflow_chevron("ChevronBtn", ""));
        assert!(is_overflow_chevron("Button", "숨겨진 아이콘 표시"));
        assert!(is_pinned_tray_peer("SystemTrayIcon", "NotifyIconGenerated", false));

        let t0 = Instant::now();
        let mut mon = TrayMonitor::default();
        mon.notify_uia_event(t0);
        // Hidden taskbar does zero captures/scans.
        assert!(!mon.should_refresh(t0 + Duration::from_secs(5)));
        assert!(mon.next_deadline().is_none());

        // Visible triggers refresh after reveal, then stays quiet without 1s polling.
        mon.set_host_visible(true, t0 + Duration::from_secs(6));
        assert!(mon.should_refresh(t0 + Duration::from_secs(6)));
        mon.mark_refreshed(t0 + Duration::from_secs(6));

        // 1s later: no refresh triggered unless UIA event arrives!
        assert!(!mon.should_refresh(t0 + Duration::from_secs(7)));

        // Burst of events debounces for 80ms.
        let burst = t0 + Duration::from_secs(8);
        mon.notify_uia_event(burst);
        mon.notify_uia_event(burst + Duration::from_millis(20));
        assert!(!mon.should_refresh(burst + Duration::from_millis(50)));
        assert!(mon.should_refresh(burst + Duration::from_millis(90)));
    }
}
