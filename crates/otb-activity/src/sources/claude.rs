//! Claude desktop answering detector (`native/src/custom/LiveSources.cpp:56, 496, 855-930`).

use std::time::{Duration, Instant};

use crate::recordings::{ActivityItem, ActivityKind};

pub const CLAUDE_ATTENTION_TTL: Duration = Duration::from_secs(10);

#[derive(Debug, Default)]
pub struct ClaudeMonitor {
    answering_since: Option<Instant>,
    last_signal: Option<Instant>,
}

impl ClaudeMonitor {
    pub fn set_stop_button_visible(&mut self, visible: bool, now: Instant) {
        if visible {
            self.answering_since.get_or_insert(now);
        } else {
            self.answering_since = None;
        }
    }

    pub fn note_signal(&mut self, now: Instant) {
        self.last_signal = Some(now);
    }

    pub fn current_item(&self, now: Instant) -> Option<ActivityItem> {
        if let Some(since) = self.answering_since {
            let secs = now.saturating_duration_since(since).as_secs_f64();
            return Some(ActivityItem {
                kind: ActivityKind::Claude,
                seconds: secs,
                title: otb_i18n::t("Claude 응답 중"),
                detail: otb_i18n::t("생성 중"),
                key: "claude|answering".to_owned(),
                ..ActivityItem::default()
            });
        }
        if let Some(sig) = self.last_signal
            && now.saturating_duration_since(sig) < CLAUDE_ATTENTION_TTL
        {
            return Some(ActivityItem {
                kind: ActivityKind::Claude,
                title: "Claude".to_owned(),
                detail: otb_i18n::t("응답 완료"),
                key: "claude|done".to_owned(),
                ..ActivityItem::default()
            });
        }
        None
    }
}
