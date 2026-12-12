//! Singleton WMI display brightness watcher & controller (`native/src/system/Brightness.cpp`), with external monitors
//! over DDC/CI as the setting asks (`crate::ddc`).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crossbeam_channel::Sender;
use otb_winrt::{BusCmd, ServiceBus, Subscription, WorkerDriver};
use parking_lot::Mutex;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoSetProxyBlanket,
    EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Variant::{VT_BSTR, VT_I4, VT_UI1, VARIANT, VariantClear};
use windows::Win32::System::Wmi::{
    IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WbemLocator,
};
use windows::core::{BSTR, HSTRING, PCWSTR};

const RPC_C_AUTHN_WINNT: u32 = 10;
const RPC_C_AUTHZ_NONE: u32 = 0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BrightnessState {
    pub available: bool,
    pub level: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrightnessCommand {
    SetLevel(u8),
    Nudge(i8),
}

pub trait BrightnessBackend: Send + 'static {
    fn read_state(&mut self) -> BrightnessState;
    fn set_level(&mut self, level: u8);
}

/// The built-in panel through WMI and, as `MonitorBrightnessMode` asks, the external monitors through DDC/CI.
#[derive(Default)]
pub struct WmiBrightnessBackend {
    /// The built-in panel answered at the last read.
    built_in: bool,
    /// The external level last read or set (DDC/CI is slow: read once, then followed).
    external: Option<u8>,
}

impl WmiBrightnessBackend {
    fn connect() -> Option<IWbemServices> {
        // SAFETY: connects read/write WMI proxy to `ROOT\WMI` with impersonation blanket.
        unsafe {
            let locator: IWbemLocator =
                CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).ok()?;
            let ns = BSTR::from("ROOT\\WMI");
            let services = locator
                .ConnectServer(&ns, &BSTR::new(), &BSTR::new(), &BSTR::new(), 0, &BSTR::new(), None)
                .ok()?;
            let _ = CoSetProxyBlanket(
                &services,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                None,
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            );
            Some(services)
        }
    }

    pub fn read_current_readonly() -> BrightnessState {
        let Some(services) = Self::connect() else {
            return BrightnessState::default();
        };
        // SAFETY: executes read-only WQL query against `WmiMonitorBrightness`.
        unsafe {
            let wql = BSTR::from("WQL");
            let query = BSTR::from("SELECT CurrentBrightness FROM WmiMonitorBrightness WHERE Active=TRUE");
            let Ok(rows) = services.ExecQuery(
                &wql,
                &query,
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            ) else {
                return BrightnessState::default();
            };
            let mut objs = [None];
            let mut returned = 0u32;
            if rows.Next(2000, &mut objs, &mut returned).is_err() || returned == 0 {
                return BrightnessState::default();
            }
            let Some(row) = objs[0].take() else {
                return BrightnessState::default();
            };
            let prop = HSTRING::from("CurrentBrightness");
            let mut var = VARIANT::default();
            let level = if row
                .Get(PCWSTR(prop.as_ptr()), 0, &mut var, None, None)
                .is_ok()
            {
                let vt = var.Anonymous.Anonymous.vt;
                if vt == VT_UI1 {
                    Some(var.Anonymous.Anonymous.Anonymous.bVal.min(100))
                } else if vt == VT_I4 {
                    Some(
                        var.Anonymous
                            .Anonymous
                            .Anonymous
                            .lVal
                            .clamp(0, 100) as u8,
                    )
                } else {
                    None
                }
            } else {
                None
            };
            let _ = VariantClear(&mut var);
            match level {
                Some(l) => BrightnessState {
                    available: true,
                    level: l,
                },
                None => BrightnessState::default(),
            }
        }
    }
}

impl BrightnessBackend for WmiBrightnessBackend {
    fn read_state(&mut self) -> BrightnessState {
        let panel = Self::read_current_readonly();
        self.built_in = panel.available;
        if panel.available || !crate::ddc::applies(crate::ddc::mode(), false) {
            return panel;
        }
        if self.external.is_none() {
            self.external = crate::ddc::read();
        }
        self.external.map_or_else(BrightnessState::default, |level| BrightnessState { available: true, level })
    }

    fn set_level(&mut self, level: u8) {
        if crate::ddc::applies(crate::ddc::mode(), self.built_in) && crate::ddc::set(level) {
            self.external = Some(level.min(100));
        }
        if self.built_in {
            Self::set_panel(level);
        }
    }
}

impl WmiBrightnessBackend {
    fn set_panel(level: u8) {
        let _ = COINIT_MULTITHREADED;
        let Some(services) = Self::connect() else {
            return;
        };
        // SAFETY: calls `WmiSetBrightness` on active monitor brightness WMI instance.
        unsafe {
            let wql = BSTR::from("WQL");
            let query = BSTR::from("SELECT * FROM WmiMonitorBrightnessMethods WHERE Active=TRUE");
            let Ok(rows) = services.ExecQuery(
                &wql,
                &query,
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            ) else {
                return;
            };
            let mut objs = [None];
            let mut returned = 0u32;
            if rows.Next(2000, &mut objs, &mut returned).is_err() || returned == 0 {
                return;
            }
            let Some(row) = objs[0].take() else {
                return;
            };
            let path_prop = HSTRING::from("__PATH");
            let mut path_var = VARIANT::default();
            if row
                .Get(PCWSTR(path_prop.as_ptr()), 0, &mut path_var, None, None)
                .is_err()
                || path_var.Anonymous.Anonymous.vt != VT_BSTR
            {
                let _ = VariantClear(&mut path_var);
                return;
            }
            // SAFETY: reads `BSTR` payload after checking `vt == VT_BSTR`.
            let instance_path = (*path_var.Anonymous.Anonymous.Anonymous.bstrVal).clone();
            let _ = VariantClear(&mut path_var);

            let class_name = BSTR::from("WmiMonitorBrightnessMethods");
            let method_name = BSTR::from("WmiSetBrightness");
            let mut class_obj = None;
            if services
                .GetObject(&class_name, Default::default(), None, Some(&mut class_obj), None)
                .is_err()
            {
                return;
            }
            let Some(class_obj) = class_obj else {
                return;
            };
            let mut in_sig = None;
            if class_obj
                .GetMethod(&method_name, 0, &mut in_sig, std::ptr::null_mut())
                .is_err()
            {
                return;
            }
            let Some(in_sig) = in_sig else {
                return;
            };
            let Ok(in_inst) = in_sig.SpawnInstance(0) else {
                return;
            };

            let mut timeout = VARIANT::from(0i32);
            let mut brightness = VARIANT::from(level.min(100));
            let k_timeout = HSTRING::from("Timeout");
            let k_brightness = HSTRING::from("Brightness");
            let _ = in_inst.Put(PCWSTR(k_timeout.as_ptr()), 0, &timeout, 0);
            let _ = in_inst.Put(PCWSTR(k_brightness.as_ptr()), 0, &brightness, 0);
            let _ = VariantClear(&mut timeout);
            let _ = VariantClear(&mut brightness);

            let _ = services.ExecMethod(
                &instance_path,
                &method_name,
                Default::default(),
                None,
                &in_inst,
                None,
                None,
            );
        }
    }
}

pub struct BrightnessWorkerDriver<B> {
    backend: B,
    cached: BrightnessState,
}

impl<B: BrightnessBackend> WorkerDriver<BrightnessState, BrightnessCommand>
    for BrightnessWorkerDriver<B>
{
    fn start(
        &mut self,
        _wake: Sender<BusCmd<BrightnessCommand>>,
        _cancel: Arc<AtomicBool>,
    ) -> Option<BrightnessState> {
        let next = self.backend.read_state();
        self.cached = next;
        Some(next)
    }

    fn handle(&mut self, cmd: BusCmd<BrightnessCommand>) -> Option<BrightnessState> {
        match cmd {
            BusCmd::User(BrightnessCommand::SetLevel(lvl)) => {
                self.backend.set_level(lvl.min(100));
            }
            BusCmd::User(BrightnessCommand::Nudge(delta)) => {
                let target = (i16::from(self.cached.level) + i16::from(delta)).clamp(0, 100) as u8;
                self.backend.set_level(target);
            }
            BusCmd::Refresh => {}
            BusCmd::Shutdown => return None,
        }
        let next = self.backend.read_state();
        if next == self.cached {
            None
        } else {
            self.cached = next;
            Some(next)
        }
    }

    fn stop(&mut self) {}
}

pub struct BrightnessService<B: BrightnessBackend = WmiBrightnessBackend> {
    bus: ServiceBus<BrightnessState, BrightnessCommand, BrightnessWorkerDriver<B>>,
}

impl BrightnessService<WmiBrightnessBackend> {
    pub fn new_wmi() -> Self {
        Self::with_backend(true, WmiBrightnessBackend::default)
    }
}

impl<B: BrightnessBackend> BrightnessService<B> {
    pub fn with_backend(init_com: bool, factory: impl Fn() -> B + Send + Sync + 'static) -> Self {
        Self {
            bus: ServiceBus::new("brightness", BrightnessState::default(), init_com, move || {
                BrightnessWorkerDriver {
                    backend: factory(),
                    cached: BrightnessState::default(),
                }
            }),
        }
    }

    pub fn subscribe(
        &self,
    ) -> Subscription<BrightnessState, BrightnessCommand, BrightnessWorkerDriver<B>> {
        self.bus.subscribe()
    }

    /// Subscribes and calls `waker` after each new state (see [`otb_winrt::Waker`]).
    pub fn subscribe_with_wake(&self, waker: otb_winrt::Waker) -> Subscription<BrightnessState, BrightnessCommand, BrightnessWorkerDriver<B>> {
        self.bus.subscribe_with_wake(Some(waker))
    }

    pub fn send(&self, cmd: BrightnessCommand) -> bool {
        self.bus.send(cmd)
    }

    pub fn is_worker_running(&self) -> bool {
        self.bus.is_worker_running()
    }
}

#[derive(Default)]
pub struct FakeBrightnessBackend {
    pub state: Arc<Mutex<BrightnessState>>,
}

impl BrightnessBackend for FakeBrightnessBackend {
    fn read_state(&mut self) -> BrightnessState {
        *self.state.lock()
    }

    fn set_level(&mut self, level: u8) {
        let mut guard = self.state.lock();
        guard.level = level.min(100);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn brightness_service_nudges_clamped_and_stops_when_idle() {
        let st = Arc::new(Mutex::new(BrightnessState {
            available: true,
            level: 95,
        }));
        let st_c = Arc::clone(&st);
        let svc = BrightnessService::with_backend(false, move || FakeBrightnessBackend {
            state: Arc::clone(&st_c),
        });

        let sub = svc.subscribe();
        svc.send(BrightnessCommand::Nudge(10));
        let mut hit_100 = false;
        for _ in 0..4 {
            if let Ok(s) = sub.receiver().recv_timeout(Duration::from_millis(500))
                && s.level == 100
            {
                hit_100 = true;
                break;
            }
        }
        assert!(hit_100);
        drop(sub);
        assert!(!svc.is_worker_running());
    }

    #[test]
    #[ignore = "read-only WMI monitor brightness query"]
    fn live_read_brightness_readonly() {
        let _com = otb_winrt::ComApartment::mta();
        let state = WmiBrightnessBackend::read_current_readonly();
        let _ = (state.available, state.level);
    }
}
