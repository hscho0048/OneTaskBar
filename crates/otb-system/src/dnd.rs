//! Singleton Windows Focus Assist / Do Not Disturb service
//! (`native/src/system/DoNotDisturb.cpp`).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crossbeam_channel::Sender;
use otb_winrt::{BusCmd, ServiceBus, Subscription, WorkerDriver};
use parking_lot::Mutex;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DndState {
    pub available: bool,
    pub enabled: bool,
    pub automatic: bool,
    pub active_profile: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DndCommand {
    SetEnabled(bool),
    Toggle,
}

pub trait DndBackend: Send + 'static {
    fn read_state(&mut self) -> DndState;
    fn set_enabled(&mut self, enabled: bool);
}

pub const PRIORITY_ONLY_PROFILE: &str = "Microsoft.QuietHoursProfile.PriorityOnly";

/// Determines Focus Assist state from Windows active/off/selected profile names (`DoNotDisturb.cpp:69-85`).
pub fn evaluate_quiet_hours_profiles(
    active: &str,
    off: &str,
    selected: Option<&str>,
) -> DndState {
    if active.is_empty() || off.is_empty() {
        return DndState::default();
    }
    let is_off = active.eq_ignore_ascii_case(off)
        || active.to_ascii_lowercase().ends_with(".unrestricted");
    let enabled = !is_off;
    let automatic = enabled
        && selected.is_some_and(|sel| {
            sel.eq_ignore_ascii_case(off)
                || sel.to_ascii_lowercase().ends_with(".unrestricted")
        });
    DndState {
        available: true,
        enabled,
        automatic,
        active_profile: active.to_owned(),
    }
}

pub struct NullWin32DndBackend;

impl DndBackend for NullWin32DndBackend {
    fn read_state(&mut self) -> DndState {
        DndState::default()
    }

    fn set_enabled(&mut self, _enabled: bool) {}
}

pub struct DndWorkerDriver<B> {
    backend: B,
    cached: DndState,
}

impl<B: DndBackend> WorkerDriver<DndState, DndCommand> for DndWorkerDriver<B> {
    fn start(
        &mut self,
        _wake: Sender<BusCmd<DndCommand>>,
        _cancel: Arc<AtomicBool>,
    ) -> Option<DndState> {
        let next = self.backend.read_state();
        self.cached = next.clone();
        Some(next)
    }

    fn handle(&mut self, cmd: BusCmd<DndCommand>) -> Option<DndState> {
        match cmd {
            BusCmd::User(DndCommand::SetEnabled(v)) => self.backend.set_enabled(v),
            BusCmd::User(DndCommand::Toggle) => self.backend.set_enabled(!self.cached.enabled),
            BusCmd::Refresh => {}
            BusCmd::Shutdown => return None,
        }
        let next = self.backend.read_state();
        if next == self.cached {
            None
        } else {
            self.cached = next.clone();
            Some(next)
        }
    }

    fn stop(&mut self) {}
}

pub struct DndService<B: DndBackend = NullWin32DndBackend> {
    bus: ServiceBus<DndState, DndCommand, DndWorkerDriver<B>>,
}

impl<B: DndBackend> DndService<B> {
    pub fn with_backend(init_com: bool, factory: impl Fn() -> B + Send + Sync + 'static) -> Self {
        Self {
            bus: ServiceBus::new("dnd", DndState::default(), init_com, move || {
                DndWorkerDriver {
                    backend: factory(),
                    cached: DndState::default(),
                }
            }),
        }
    }

    pub fn subscribe(&self) -> Subscription<DndState, DndCommand, DndWorkerDriver<B>> {
        self.bus.subscribe()
    }

    pub fn send(&self, cmd: DndCommand) -> bool {
        self.bus.send(cmd)
    }

    pub fn is_worker_running(&self) -> bool {
        self.bus.is_worker_running()
    }
}

#[derive(Default)]
pub struct FakeDndBackend {
    pub state: Arc<Mutex<DndState>>,
}

impl DndBackend for FakeDndBackend {
    fn read_state(&mut self) -> DndState {
        self.state.lock().clone()
    }

    fn set_enabled(&mut self, enabled: bool) {
        let mut guard = self.state.lock();
        guard.enabled = enabled;
        guard.active_profile = if enabled {
            PRIORITY_ONLY_PROFILE.to_owned()
        } else {
            "Microsoft.QuietHoursProfile.Off".to_owned()
        };
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn evaluates_automatic_quiet_hours_and_toggles_cleanly() {
        let auto = evaluate_quiet_hours_profiles(
            "Microsoft.QuietHoursProfile.PriorityOnly",
            "Microsoft.QuietHoursProfile.Unrestricted",
            Some("Microsoft.QuietHoursProfile.Unrestricted"),
        );
        assert!(auto.available && auto.enabled && auto.automatic);

        let st = Arc::new(Mutex::new(DndState {
            available: true,
            enabled: false,
            automatic: false,
            active_profile: "Microsoft.QuietHoursProfile.Off".into(),
        }));
        let st_c = Arc::clone(&st);
        let svc = DndService::with_backend(false, move || FakeDndBackend {
            state: Arc::clone(&st_c),
        });
        let sub = svc.subscribe();
        svc.send(DndCommand::Toggle);
        let mut enabled = false;
        for _ in 0..4 {
            if let Ok(s) = sub.receiver().recv_timeout(Duration::from_millis(500))
                && s.enabled
            {
                enabled = true;
                break;
            }
        }
        assert!(enabled);
        drop(sub);
        assert!(!svc.is_worker_running());
    }
}
