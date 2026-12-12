//! Singleton WinRT Radio (Wi-Fi / Bluetooth) watcher and switcher
//! (`native/src/system/Radios.cpp`, §6.2 #12 lock-free token removal).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crossbeam_channel::Sender;
use parking_lot::Mutex;
use windows::Devices::Radios::{Radio, RadioKind as WinRtRadioKind, RadioState as WinRtRadioState};
use windows::Foundation::TypedEventHandler;

use crate::service::{BusCmd, ServiceBus, Subscription, WorkerDriver};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadioKind {
    Wifi,
    Bluetooth,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RadioState {
    pub known: bool,
    pub wifi_present: bool,
    pub wifi_on: bool,
    pub bluetooth_present: bool,
    pub bluetooth_on: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadioCommand {
    SetEnabled { kind: RadioKind, enabled: bool },
}

pub trait RadioBackend: Send + 'static {
    fn attach(&mut self, wake: Sender<BusCmd<RadioCommand>>);
    fn read_state(&mut self) -> RadioState;
    fn send_command(&mut self, cmd: RadioCommand);
    fn detach(&mut self);
}

#[derive(Default)]
struct RadioSlot {
    radio: Option<Radio>,
    token: Option<i64>,
}

#[derive(Default)]
struct RadioHandles {
    wifi: RadioSlot,
    bluetooth: RadioSlot,
}

pub struct WinRtRadioBackend {
    handles: Arc<Mutex<RadioHandles>>,
}

impl WinRtRadioBackend {
    pub fn new() -> Self {
        Self {
            handles: Arc::new(Mutex::new(RadioHandles::default())),
        }
    }

    fn unbind_slot(slot: RadioSlot) {
        if let (Some(r), Some(tok)) = (slot.radio, slot.token) {
            let _ = r.RemoveStateChanged(tok);
        }
    }
}

impl Default for WinRtRadioBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl RadioBackend for WinRtRadioBackend {
    fn attach(&mut self, wake: Sender<BusCmd<RadioCommand>>) {
        if let Ok(op) = Radio::RequestAccessAsync() {
            let _ = op.join();
        }
        let Ok(op) = Radio::GetRadiosAsync() else {
            return;
        };
        let Ok(list) = op.join() else {
            return;
        };
        let count = list.Size().unwrap_or(0);
        let mut wifi: Option<Radio> = None;
        let mut bt: Option<Radio> = None;
        for i in 0..count {
            let Ok(radio) = list.GetAt(i) else {
                continue;
            };
            match radio.Kind() {
                Ok(WinRtRadioKind::WiFi) if wifi.is_none() => wifi = Some(radio),
                Ok(WinRtRadioKind::Bluetooth) if bt.is_none() => bt = Some(radio),
                _ => {}
            }
        }

        let mut wifi_tok = None;
        if let Some(ref w) = wifi {
            let wake_c = wake.clone();
            wifi_tok = w
                .StateChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = wake_c.try_send(BusCmd::Refresh);
                    Ok(())
                }))
                .ok();
        }
        let mut bt_tok = None;
        if let Some(ref b) = bt {
            let wake_c = wake;
            bt_tok = b
                .StateChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = wake_c.try_send(BusCmd::Refresh);
                    Ok(())
                }))
                .ok();
        }

        let old = {
            let mut guard = self.handles.lock();
            std::mem::replace(
                &mut *guard,
                RadioHandles {
                    wifi: RadioSlot {
                        radio: wifi,
                        token: wifi_tok,
                    },
                    bluetooth: RadioSlot {
                        radio: bt,
                        token: bt_tok,
                    },
                },
            )
        };
        Self::unbind_slot(old.wifi);
        Self::unbind_slot(old.bluetooth);
    }

    fn read_state(&mut self) -> RadioState {
        let (wifi, bt) = {
            let guard = self.handles.lock();
            (guard.wifi.radio.clone(), guard.bluetooth.radio.clone())
        };
        RadioState {
            known: true,
            wifi_present: wifi.is_some(),
            wifi_on: wifi
                .and_then(|r| r.State().ok())
                .is_some_and(|s| s == WinRtRadioState::On),
            bluetooth_present: bt.is_some(),
            bluetooth_on: bt
                .and_then(|r| r.State().ok())
                .is_some_and(|s| s == WinRtRadioState::On),
        }
    }

    fn send_command(&mut self, cmd: RadioCommand) {
        let target = {
            let guard = self.handles.lock();
            match cmd {
                RadioCommand::SetEnabled {
                    kind: RadioKind::Wifi,
                    ..
                } => guard.wifi.radio.clone(),
                RadioCommand::SetEnabled {
                    kind: RadioKind::Bluetooth,
                    ..
                } => guard.bluetooth.radio.clone(),
            }
        };
        let Some(radio) = target else {
            return;
        };
        let RadioCommand::SetEnabled { enabled, .. } = cmd;
        let state = if enabled {
            WinRtRadioState::On
        } else {
            WinRtRadioState::Off
        };
        if let Ok(op) = radio.SetStateAsync(state) {
            let _ = op.join();
        }
    }

    fn detach(&mut self) {
        // §6.2 #12: extract radio COM pointers + tokens and drop Mutex BEFORE `RemoveStateChanged`.
        let old = {
            let mut guard = self.handles.lock();
            std::mem::take(&mut *guard)
        };
        Self::unbind_slot(old.wifi);
        Self::unbind_slot(old.bluetooth);
    }
}

pub struct RadioWorkerDriver<B> {
    backend: B,
    cached: RadioState,
}

impl<B: RadioBackend> WorkerDriver<RadioState, RadioCommand> for RadioWorkerDriver<B> {
    fn start(
        &mut self,
        wake: Sender<BusCmd<RadioCommand>>,
        _cancel: Arc<AtomicBool>,
    ) -> Option<RadioState> {
        self.backend.attach(wake);
        let next = self.backend.read_state();
        self.cached = next;
        Some(next)
    }

    fn handle(&mut self, cmd: BusCmd<RadioCommand>) -> Option<RadioState> {
        match cmd {
            BusCmd::User(c) => {
                self.backend.send_command(c);
                let next = self.backend.read_state();
                if next == self.cached {
                    None
                } else {
                    self.cached = next;
                    Some(next)
                }
            }
            BusCmd::Refresh => {
                let next = self.backend.read_state();
                if next == self.cached {
                    None
                } else {
                    self.cached = next;
                    Some(next)
                }
            }
            BusCmd::Shutdown => None,
        }
    }

    fn stop(&mut self) {
        self.backend.detach();
    }
}

pub struct RadiosService<B: RadioBackend = WinRtRadioBackend> {
    bus: ServiceBus<RadioState, RadioCommand, RadioWorkerDriver<B>>,
}

impl RadiosService<WinRtRadioBackend> {
    pub fn new_winrt() -> Self {
        Self::with_backend(true, WinRtRadioBackend::new)
    }
}

impl<B: RadioBackend> RadiosService<B> {
    pub fn with_backend(init_com: bool, factory: impl Fn() -> B + Send + Sync + 'static) -> Self {
        Self {
            bus: ServiceBus::new("radios", RadioState::default(), init_com, move || {
                RadioWorkerDriver {
                    backend: factory(),
                    cached: RadioState::default(),
                }
            }),
        }
    }

    pub fn subscribe(&self) -> Subscription<RadioState, RadioCommand, RadioWorkerDriver<B>> {
        self.bus.subscribe()
    }

    /// Subscribes and calls `waker` after each new state (see [`crate::Waker`]).
    pub fn subscribe_with_wake(&self, waker: crate::Waker) -> Subscription<RadioState, RadioCommand, RadioWorkerDriver<B>> {
        self.bus.subscribe_with_wake(Some(waker))
    }

    pub fn send(&self, cmd: RadioCommand) -> bool {
        self.bus.send(cmd)
    }

    pub fn is_worker_running(&self) -> bool {
        self.bus.is_worker_running()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    struct FakeRadioBackend {
        state: Arc<Mutex<RadioState>>,
    }

    impl RadioBackend for FakeRadioBackend {
        fn attach(&mut self, _wake: Sender<BusCmd<RadioCommand>>) {}
        fn read_state(&mut self) -> RadioState {
            *self.state.lock()
        }
        fn send_command(&mut self, cmd: RadioCommand) {
            let mut guard = self.state.lock();
            match cmd {
                RadioCommand::SetEnabled {
                    kind: RadioKind::Wifi,
                    enabled,
                } => guard.wifi_on = enabled,
                RadioCommand::SetEnabled {
                    kind: RadioKind::Bluetooth,
                    enabled,
                } => guard.bluetooth_on = enabled,
            }
        }
        fn detach(&mut self) {
            assert!(self.state.try_lock().is_some());
        }
    }

    #[test]
    fn updates_radio_state_via_channel_and_stops_when_unsubscribed() {
        let store = Arc::new(Mutex::new(RadioState {
            known: true,
            wifi_present: true,
            wifi_on: true,
            bluetooth_present: true,
            bluetooth_on: false,
        }));
        let store_c = Arc::clone(&store);
        let svc = RadiosService::with_backend(false, move || FakeRadioBackend {
            state: Arc::clone(&store_c),
        });

        let sub = svc.subscribe();
        svc.send(RadioCommand::SetEnabled {
            kind: RadioKind::Bluetooth,
            enabled: true,
        });
        let mut bt_on = false;
        for _ in 0..4 {
            if let Ok(s) = sub.receiver().recv_timeout(Duration::from_millis(500))
                && s.bluetooth_on
            {
                bt_on = true;
                break;
            }
        }
        assert!(bt_on);
        drop(sub);
        assert!(!svc.is_worker_running());
    }

    #[test]
    #[ignore = "read-only live WinRT radio enumeration"]
    fn live_read_radios_readonly() {
        let svc = RadiosService::new_winrt();
        let sub = svc.subscribe();
        let state = sub
            .receiver()
            .recv_timeout(Duration::from_secs(3))
            .expect("radio snapshot");
        let _ = state.known;
        drop(sub);
        assert!(!svc.is_worker_running());
    }
}
