//! Event + debounce coordinator for PinnedTray and TrayIcons (`native/src/system/PinnedTray.cpp`, `TrayIcons.cpp`).
//!
//! Replaces unconditional 1-second pixel polling with UIA structure/property events + coalesced debounce
//! and pauses all capture when the host taskbar/tray UI is hidden (`PinnedTray.cpp:141-180`).

use std::time::{Duration, Instant};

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
