//! Coordinated pub/sub aggregator for all live activity sources (`LiveSources.cpp:740-1260`).
//! Stops worker thread cleanly when subscriber count drops to zero.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use otb_winrt::{BusCmd, ServiceBus, Subscription, WorkerDriver};

use crate::recordings::{ActivityItem, ActivityKind};
use crate::sources::claude::ClaudeMonitor;
use crate::sources::discord::DiscordCallStatus;
use crate::sources::focus_transient::{FocusSessionState, QuietState};
use crate::sources::privacy_calls::{CaptureUse, build_privacy_and_call_items};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveSnapshot {
    pub items: Vec<ActivityItem>,
    pub discord_status: DiscordCallStatus,
    pub focus_running: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveCommand {
    Dismiss(ActivityKind),
    Keep { kind: ActivityKind, keep: bool },
    StartFocus { minutes: u32 },
    EndFocus,
    NotifyClaudeAttention,
}

pub trait LiveDataProvider: Send + 'static {
    fn collect_captures(&mut self) -> (Vec<CaptureUse>, Vec<CaptureUse>);
    fn collect_downloads(&mut self) -> Vec<ActivityItem>;
    fn collect_quiet(&mut self) -> QuietState;
    fn collect_charging(&mut self) -> Option<ActivityItem>;
    fn collect_buds(&mut self) -> Option<ActivityItem>;
}

pub struct LiveSourcesSnapshotDriver<P> {
    provider: P,
    now_clock: fn() -> Instant,
    claude: ClaudeMonitor,
    focus: FocusSessionState,
    dismissed: BTreeMap<ActivityKind, String>,
    kept: HashSet<ActivityKind>,
    last: LiveSnapshot,
}

impl<P: LiveDataProvider> LiveSourcesSnapshotDriver<P> {
    pub fn new(provider: P) -> Self {
        Self {
            provider,
            now_clock: Instant::now,
            claude: ClaudeMonitor::default(),
            focus: FocusSessionState::default(),
            dismissed: BTreeMap::new(),
            kept: HashSet::new(),
            last: LiveSnapshot::default(),
        }
    }

    fn evaluate(&mut self) -> LiveSnapshot {
        let now = (self.now_clock)();
        let mut items = Vec::new();

        let (mics, cams) = self.provider.collect_captures();
        items.extend(build_privacy_and_call_items(&mics, &cams));

        if let Some(claude_item) = self.claude.current_item(now) {
            items.push(claude_item);
        }

        items.extend(self.provider.collect_downloads());

        if let Some(focus_item) = self.focus.current_item(now) {
            items.push(focus_item);
        }

        let quiet = self.provider.collect_quiet();
        if let Some(q_item) = quiet.into_item() {
            items.push(q_item);
        }

        if let Some(charge_item) = self.provider.collect_charging() {
            items.push(charge_item);
        }
        if let Some(buds_item) = self.provider.collect_buds() {
            items.push(buds_item);
        }

        // Filter dismissed items while their identifying key matches; clear stale dismisses.
        let mut retained = Vec::with_capacity(items.len());
        let mut active_kinds = HashSet::new();
        for item in items {
            active_kinds.insert(item.kind);
            if self.dismissed.get(&item.kind) == Some(&item.key) {
                continue;
            }
            self.dismissed.remove(&item.kind);
            retained.push(item);
        }
        self.dismissed.retain(|k, _| active_kinds.contains(k));
        retained.sort_by_key(|item| item.kind);

        LiveSnapshot {
            items: retained,
            discord_status: DiscordCallStatus::default(),
            focus_running: self.focus.is_running(now),
        }
    }
}

impl<P: LiveDataProvider> WorkerDriver<LiveSnapshot, LiveCommand> for LiveSourcesSnapshotDriver<P> {
    fn start(
        &mut self,
        _wake: Sender<BusCmd<LiveCommand>>,
        _cancel: Arc<AtomicBool>,
    ) -> Option<LiveSnapshot> {
        let snap = self.evaluate();
        self.last = snap.clone();
        Some(snap)
    }

    fn handle(&mut self, cmd: BusCmd<LiveCommand>) -> Option<LiveSnapshot> {
        let now = (self.now_clock)();
        match cmd {
            BusCmd::User(LiveCommand::Dismiss(kind)) => {
                if let Some(cur) = self.last.items.iter().find(|i| i.kind == kind) {
                    self.dismissed.insert(kind, cur.key.clone());
                }
            }
            BusCmd::User(LiveCommand::Keep { kind, keep }) if kind.can_keep() => {
                if keep {
                    self.kept.insert(kind);
                } else {
                    self.kept.remove(&kind);
                }
            }
            BusCmd::User(LiveCommand::Keep { .. }) => {}
            BusCmd::User(LiveCommand::StartFocus { minutes }) => {
                self.focus.start(Duration::from_secs(u64::from(minutes) * 60), now);
            }
            BusCmd::User(LiveCommand::EndFocus) => {
                self.focus.stop();
            }
            BusCmd::User(LiveCommand::NotifyClaudeAttention) => {
                self.claude.note_signal(now);
            }
            BusCmd::Refresh => {}
            BusCmd::Shutdown => return None,
        }

        let next = self.evaluate();
        if next == self.last {
            None
        } else {
            self.last = next.clone();
            Some(next)
        }
    }

    fn stop(&mut self) {}
}

pub struct LiveSourcesService<P: LiveDataProvider> {
    bus: ServiceBus<LiveSnapshot, LiveCommand, LiveSourcesSnapshotDriver<P>>,
}

impl<P: LiveDataProvider> LiveSourcesService<P> {
    pub fn with_provider(factory: impl Fn() -> P + Send + Sync + 'static) -> Self {
        Self {
            bus: ServiceBus::new(
                "live-sources",
                LiveSnapshot::default(),
                false,
                move || LiveSourcesSnapshotDriver::new(factory()),
            ),
        }
    }

    pub fn subscribe(&self) -> Subscription<LiveSnapshot, LiveCommand, LiveSourcesSnapshotDriver<P>> {
        self.bus.subscribe()
    }

    pub fn send(&self, cmd: LiveCommand) -> bool {
        self.bus.send(cmd)
    }

    pub fn is_worker_running(&self) -> bool {
        self.bus.is_worker_running()
    }
}

#[cfg(test)]
#[derive(Default)]
pub struct FakeLiveDataProvider {
    pub captures: Arc<parking_lot::Mutex<(Vec<CaptureUse>, Vec<CaptureUse>)>>,
}

#[cfg(test)]
impl LiveDataProvider for FakeLiveDataProvider {
    fn collect_captures(&mut self) -> (Vec<CaptureUse>, Vec<CaptureUse>) {
        self.captures.lock().clone()
    }
    fn collect_downloads(&mut self) -> Vec<ActivityItem> {
        Vec::new()
    }
    fn collect_quiet(&mut self) -> QuietState {
        QuietState::default()
    }
    fn collect_charging(&mut self) -> Option<ActivityItem> {
        None
    }
    fn collect_buds(&mut self) -> Option<ActivityItem> {
        None
    }
}

#[cfg(test)]
mod tests {
    use parking_lot::Mutex;

    use super::*;

    #[test]
    fn coordinator_orders_and_dismisses_items_and_stops_when_idle() {
        let caps = Arc::new(Mutex::new((
            vec![CaptureUse {
                app: r"C:\Apps\Discord\Discord.exe".into(),
                elapsed_seconds: 15.0,
            }],
            Vec::new(),
        )));
        let caps_c = Arc::clone(&caps);
        let svc = LiveSourcesService::with_provider(move || FakeLiveDataProvider {
            captures: Arc::clone(&caps_c),
        });

        let sub = svc.subscribe();
        svc.send(LiveCommand::StartFocus { minutes: 25 });
        let mut got_two = false;
        for _ in 0..4 {
            if let Ok(s) = sub.receiver().recv_timeout(Duration::from_millis(500))
                && s.items.len() == 2
            {
                assert_eq!(s.items[0].kind, ActivityKind::Call);
                assert_eq!(s.items[1].kind, ActivityKind::Focus);
                got_two = true;
                break;
            }
        }
        assert!(got_two);

        // Dismiss Call hides only Call; Focus remains.
        svc.send(LiveCommand::Dismiss(ActivityKind::Call));
        let mut dismissed_call = false;
        for _ in 0..4 {
            if let Ok(s) = sub.receiver().recv_timeout(Duration::from_millis(500))
                && s.items.len() == 1
                && s.items[0].kind == ActivityKind::Focus
            {
                dismissed_call = true;
                break;
            }
        }
        assert!(dismissed_call);

        drop(sub);
        assert!(!svc.is_worker_running());
    }
}
