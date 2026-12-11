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

/// The shell's quiet hours settings (`QuietHoursSettings`, from Rafael Rivera's MIT-licensed QuietHours IDL, as the
/// C# and C++ apps declare them). Undocumented: a Windows without them reads as unavailable.
mod quiet {
    #![allow(non_snake_case)]
    use std::ffi::c_void;
    use windows::core::{HRESULT, PCWSTR, PWSTR};

    pub const CLSID_QUIET_HOURS_SETTINGS: windows::core::GUID = windows::core::GUID::from_u128(0xF53321FA_34F8_4B7F_B9A3_361877CB94CF);

    #[windows_core::interface("6BFF4732-81EC-4FFB-AE67-B6C1BC29631F")]
    pub unsafe trait IQuietHoursSettings: windows_core::IUnknown {
        fn GetSelected(&self, profile: *mut PWSTR) -> HRESULT;
        fn SetSelected(&self, profile: PCWSTR) -> HRESULT;
        fn GetProfile(&self, profile: PCWSTR, result: *mut *mut c_void) -> HRESULT;
        fn GetAllProfileData(&self, count: *mut u32, data: *mut c_void) -> HRESULT;
        fn GetDisplayName(&self, profile: PCWSTR, name: *mut PWSTR) -> HRESULT;
        fn GetMoments(&self, manager: *mut *mut c_void) -> HRESULT;
        fn GetOff(&self, profile: *mut PWSTR) -> HRESULT;
        fn GetMomentProfile(&self, profile: *mut PWSTR) -> HRESULT;
        fn SetMomentProfile(&self, profile: PCWSTR) -> HRESULT;
        fn GetActive(&self, profile: *mut PWSTR) -> HRESULT;
    }

    /// Only called through the pointer `GetMoments` returns: never cast or queried for (its IID here is a placeholder;
    /// a query would fail or reach the wrong interface).
    #[windows_core::interface("00000000-0000-0000-0000-000000000000")]
    pub unsafe trait IQuietMomentsManager: windows_core::IUnknown {
        fn GetAll(&self, count: *mut u32, modes: *mut *mut c_void) -> HRESULT;
        fn GetMoment(&self, id: u32, moment: *mut *mut c_void) -> HRESULT;
        fn TurnOffCurrent(&self) -> HRESULT;
    }

    fn take(get: impl FnOnce(*mut PWSTR) -> HRESULT) -> Option<String> {
        let mut raw = PWSTR::null();
        if get(&mut raw).is_err() || raw.is_null() {
            return None;
        }
        // SAFETY: a CoTaskMem string from the call above, read once and freed.
        unsafe {
            let text = raw.to_string().ok();
            windows::Win32::System::Com::CoTaskMemFree(Some(raw.0 as *const _));
            text
        }
    }

    /// A profile name as the shell gives them ("Microsoft.QuietHoursProfile.…").
    pub fn is_profile(name: &str) -> bool {
        const PREFIX: &str = "microsoft.quiethoursprofile.";
        name.len() > PREFIX.len() && name.is_char_boundary(PREFIX.len()) && name[..PREFIX.len()].eq_ignore_ascii_case(PREFIX)
    }

    /// (active, off, selected) profile names; `None` when any of them is not a profile name (an undocumented
    /// interface whose methods moved in this Windows build: nothing is written through it then).
    pub fn profiles(settings: &IQuietHoursSettings) -> Option<(String, String, Option<String>)> {
        // SAFETY: plain out-string calls on the live interface.
        let (off, active, selected) = unsafe { (take(|p| settings.GetOff(p))?, take(|p| settings.GetActive(p))?, take(|p| settings.GetSelected(p))) };
        if !is_profile(&off) || !is_profile(&active) || selected.as_deref().is_some_and(|s| !is_profile(s)) {
            return None;
        }
        Some((active, off, selected))
    }

    pub fn select(settings: &IQuietHoursSettings, profile: &str) {
        let profile = windows::core::HSTRING::from(profile);
        // SAFETY: selects a profile by name on the live interface.
        let _ = unsafe { settings.SetSelected(PCWSTR(profile.as_ptr())) };
    }

    /// Ends the current quiet moment (an automatic rule holding it on).
    pub fn turn_off_current(settings: &IQuietHoursSettings) {
        use windows::core::Interface;
        let mut raw = std::ptr::null_mut();
        // SAFETY: the manager comes back owned; wrapped once and released on drop.
        unsafe {
            if settings.GetMoments(&mut raw).is_ok() && !raw.is_null() {
                let moments = IQuietMomentsManager::from_raw(raw);
                let _ = moments.TurnOffCurrent();
            }
        }
    }
}

/// Windows' own do-not-disturb (`DoNotDisturb.cpp`): read from the active, off and selected profiles; switched on by
/// selecting the profile it last had on (priority only at first), off by selecting the off one and, when an automatic
/// rule still holds it, ending the current moment.
pub struct QuietHoursDndBackend {
    on_profile: String,
}

/// The interface answered with something that is not a profile name once: it reads as unavailable and is never written
/// to again in this process (whichever backend instance saw it).
static BROKEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Default for QuietHoursDndBackend {
    fn default() -> Self {
        Self { on_profile: PRIORITY_ONLY_PROFILE.to_owned() }
    }
}

impl QuietHoursDndBackend {
    fn settings() -> Option<quiet::IQuietHoursSettings> {
        use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, CoCreateInstance};
        // SAFETY: creates the shell's settings object on this (COM) worker thread.
        unsafe { CoCreateInstance(&quiet::CLSID_QUIET_HOURS_SETTINGS, None, CLSCTX_LOCAL_SERVER | CLSCTX_INPROC_SERVER) }.ok()
    }

}

impl DndBackend for QuietHoursDndBackend {
    fn read_state(&mut self) -> DndState {
        if BROKEN.load(std::sync::atomic::Ordering::Relaxed) {
            return DndState::default();
        }
        let Some(settings) = Self::settings() else { return DndState::default() };
        let Some((active, off, selected)) = quiet::profiles(&settings) else {
            BROKEN.store(true, std::sync::atomic::Ordering::Relaxed);
            tracing::warn!("quiet hours settings answered unexpectedly: do-not-disturb left alone");
            return DndState::default();
        };
        evaluate_quiet_hours_profiles(&active, &off, selected.as_deref())
    }

    fn set_enabled(&mut self, enabled: bool) {
        if BROKEN.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let Some(settings) = Self::settings() else { return };
        let Some((active, off, selected)) = quiet::profiles(&settings) else {
            BROKEN.store(true, std::sync::atomic::Ordering::Relaxed);
            return;
        };
        let now = evaluate_quiet_hours_profiles(&active, &off, selected.as_deref());
        if now.enabled {
            self.on_profile = active;
        }
        quiet::select(&settings, if enabled { &self.on_profile } else { &off });
        if !enabled
            && let Some((active, off, selected)) = quiet::profiles(&settings)
            && evaluate_quiet_hours_profiles(&active, &off, selected.as_deref()).enabled
        {
            // An automatic rule is holding it on: end the current moment, as C# does.
            quiet::turn_off_current(&settings);
        }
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

pub struct DndService<B: DndBackend = QuietHoursDndBackend> {
    bus: ServiceBus<DndState, DndCommand, DndWorkerDriver<B>>,
}

impl DndService<QuietHoursDndBackend> {
    pub fn new_quiet_hours() -> Self {
        Self::with_backend(true, QuietHoursDndBackend::default)
    }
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

    /// Subscribes and calls `waker` after each new state (see [`otb_winrt::Waker`]).
    pub fn subscribe_with_wake(&self, waker: otb_winrt::Waker) -> Subscription<DndState, DndCommand, DndWorkerDriver<B>> {
        self.bus.subscribe_with_wake(Some(waker))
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
    fn only_profile_names_pass_the_guard() {
        assert!(quiet::is_profile("Microsoft.QuietHoursProfile.PriorityOnly"));
        assert!(quiet::is_profile("microsoft.quiethoursprofile.Unrestricted"));
        assert!(!quiet::is_profile("Microsoft.QuietHoursProfile."));
        assert!(!quiet::is_profile("C:\\Windows"));
        assert!(!quiet::is_profile("가나다라마바사아자차카타파하가나다라마바사"));
    }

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
