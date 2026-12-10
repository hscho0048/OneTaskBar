//! Focus session countdown, Quiet Hours card, and Charging / Buds transient sources
//! (`native/src/custom/LiveSources.cpp:1068-1230`).

use std::time::{Duration, Instant};

use crate::recordings::{ActivityItem, ActivityKind, format_activity_clock};

#[derive(Debug, Default)]
pub struct FocusSessionState {
    started: Option<Instant>,
    total: Duration,
}

impl FocusSessionState {
    pub fn start(&mut self, duration: Duration, now: Instant) {
        if duration.is_zero() {
            self.started = None;
            self.total = Duration::ZERO;
            return;
        }
        self.started = Some(now);
        self.total = duration;
    }

    pub fn stop(&mut self) {
        self.started = None;
        self.total = Duration::ZERO;
    }

    pub fn is_running(&self, now: Instant) -> bool {
        self.started
            .is_some_and(|st| now.saturating_duration_since(st) < self.total)
    }

    pub fn current_item(&mut self, now: Instant) -> Option<ActivityItem> {
        let start = self.started?;
        let elapsed = now.saturating_duration_since(start);
        if elapsed >= self.total {
            self.stop();
            return None;
        }
        let rem = (self.total - elapsed).as_secs_f64();
        let total_s = self.total.as_secs_f64().max(1.0);
        let clock = format_activity_clock(rem, true, false);
        Some(ActivityItem {
            kind: ActivityKind::Focus,
            seconds: rem,
            total: total_s,
            progress: (1.0 - rem / total_s).clamp(0.0, 1.0),
            title: "집중 세션".to_owned(),
            detail: format!("{clock} 남음"),
            key: "focus|active".to_owned(),
            ..ActivityItem::default()
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuietState {
    pub available: bool,
    pub enabled: bool,
    pub automatic: bool,
    pub minutes_on: u64,
}

impl QuietState {
    pub fn into_item(self) -> Option<ActivityItem> {
        if !self.available || !self.enabled || self.automatic {
            return None;
        }
        let detail = if self.minutes_on >= 60 {
            format!("{}시간째 켜짐", self.minutes_on / 60)
        } else if self.minutes_on > 0 {
            format!("{}분째 켜짐", self.minutes_on)
        } else {
            "켜짐".to_owned()
        };
        Some(ActivityItem {
            kind: ActivityKind::Quiet,
            seconds: (self.minutes_on * 60) as f64,
            title: "방해 금지".to_owned(),
            detail,
            key: "quiet|on".to_owned(),
            ..ActivityItem::default()
        })
    }
}
