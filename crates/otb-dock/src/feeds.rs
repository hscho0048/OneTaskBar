//! What keeps the status pill and the running dots current while the dock is shown: the audio and Wi-Fi services
//! (subscriptions whose waker posts `WM_NULL` to the status window), the power source and battery level
//! (`RegisterPowerSettingNotification`, arriving as `WM_POWERBROADCAST`) and the foreground window
//! (`SetWinEventHook(EVENT_SYSTEM_FOREGROUND)`, out of context, on this thread). Everything is dropped while the dock
//! is hidden, so no worker, hook or notification runs for it then; a new subscription hands its snapshot at once.
//!
//! The input letter comes from [`crate::input_lang`], read again on a foreground change and when the owner reports a
//! switching key or `WM_INPUTLANGCHANGE` ([`crate::dock::Dock::input_changed`]).

use std::cell::Cell;
use std::sync::Arc;

use otb_system::{AudioService, AudioState, WifiService, WifiState};
use otb_theme::WifiMark;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Power::{HPOWERNOTIFY, RegisterPowerSettingNotification, UnregisterPowerSettingNotification};
use windows::Win32::System::SystemServices::{GUID_ACDC_POWER_SOURCE, GUID_BATTERY_PERCENTAGE_REMAINING};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_WINDOW_HANDLE, EVENT_SYSTEM_FOREGROUND, GetForegroundWindow, PostMessageW, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_NULL,
};

use crate::input_lang::InputWatcher;
use crate::status::{StatusScene, wifi_bars};

type AudioSub = otb_winrt::Subscription<AudioState, otb_system::AudioCommand, otb_system::audio::AudioWorkerDriver<otb_system::Win32AudioBackend>>;
type WifiSub = otb_winrt::Subscription<WifiState, otb_system::WifiCommand, otb_system::wifi::WifiWorkerDriver<otb_system::Win32WifiBackend>>;

/// The services the dock shows, shared with the rest of the app.
#[derive(Clone, Default)]
pub struct DockServices {
    pub audio: Option<Arc<AudioService>>,
    pub wifi: Option<Arc<WifiService>>,
}

thread_local! {
    /// The latest foreground window the hook saw on this thread, `0` once taken.
    static FOREGROUND: Cell<usize> = const { Cell::new(0) };
}

unsafe extern "system" fn foreground_event(_hook: HWINEVENTHOOK, _event: u32, window: HWND, _object: i32, _child: i32, _thread: u32, _time: u32) {
    FOREGROUND.with(|f| f.set(window.0 as usize));
}

/// The pill's view of a Wi-Fi state: none without an adapter, × while disconnected, bars and generation when connected.
pub fn wifi_view(state: &WifiState) -> Option<(bool, WifiMark)> {
    if !state.available {
        return None;
    }
    let bars = if state.connected { wifi_bars(Some(state.signal)) } else { 0 };
    Some((state.connected, WifiMark { bars, generation: i32::from(state.generation), traffic: -1 }))
}

pub(crate) struct Feeds {
    audio: Option<AudioSub>,
    wifi: Option<WifiSub>,
    power: Vec<HPOWERNOTIFY>,
    foreground: Option<HWINEVENTHOOK>,
    pub(crate) input: InputWatcher,
}

impl Feeds {
    /// Subscribes and registers everything for the status window `status`.
    pub(crate) fn start(services: &DockServices, status: HWND) -> Self {
        let target = status.0 as isize;
        let waker: otb_winrt::Waker = Arc::new(move || {
            // SAFETY: a stale window only makes the post fail.
            let _ = unsafe { PostMessageW(Some(HWND(target as *mut _)), WM_NULL, WPARAM(0), LPARAM(0)) };
        });
        let audio = services.audio.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&waker)));
        let wifi = services.wifi.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&waker)));
        let mut power = Vec::new();
        for setting in [GUID_ACDC_POWER_SOURCE, GUID_BATTERY_PERCENTAGE_REMAINING] {
            // SAFETY: registered for this dock's status window; unregistered in `Drop`.
            if let Ok(handle) = unsafe { RegisterPowerSettingNotification(status.into(), &setting, DEVICE_NOTIFY_WINDOW_HANDLE) } {
                power.push(handle);
            }
        }
        // SAFETY: out-of-context hook delivered through this thread's message loop; removed in `Drop`.
        let hook = unsafe {
            SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(foreground_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)
        };
        // The window in front now, before any event arrives.
        // SAFETY: plain foreground read.
        FOREGROUND.with(|f| f.set(unsafe { GetForegroundWindow() }.0 as usize));
        let input = InputWatcher::start(status);
        Self { audio, wifi, power, foreground: (!hook.is_invalid()).then_some(hook), input }
    }

    /// Takes the newest audio and Wi-Fi states into `status`; true when something it shows changed.
    pub(crate) fn poll(&self, status: &mut StatusScene) -> bool {
        let mut changed = false;
        if let Some(latest) = self.audio.as_ref().and_then(|s| s.receiver().try_iter().last()) {
            let (volume, muted) = if latest.available { (i32::from(latest.volume), latest.muted) } else { (0, true) };
            if (volume, muted) != (status.volume, status.muted) {
                status.volume = volume;
                status.muted = muted;
                changed = true;
            }
        }
        if let Some(latest) = self.wifi.as_ref().and_then(|s| s.receiver().try_iter().last()) {
            let view = wifi_view(&latest);
            if view != status.wifi {
                status.wifi = view;
                changed = true;
            }
        }
        if let Some(letter) = self.input.take()
            && letter != status.input_label
        {
            status.input_label = letter;
            changed = true;
        }
        changed
    }

    /// The foreground window the hook reported since the last call.
    pub(crate) fn take_foreground(&self) -> Option<usize> {
        let window = FOREGROUND.with(|f| f.replace(0));
        (window != 0).then_some(window)
    }
}

impl Drop for Feeds {
    fn drop(&mut self) {
        // SAFETY: removes what `start` registered on this thread.
        unsafe {
            if let Some(hook) = self.foreground.take() {
                let _ = UnhookWinEvent(hook);
            }
            for handle in self.power.drain(..) {
                let _ = UnregisterPowerSettingNotification(handle);
            }
        }
        // The subscriptions drop with the fields: the last one stops its service's worker.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wifi_view_shows_none_cross_or_bars() {
        let mut state = WifiState::default();
        assert_eq!(wifi_view(&state), None);
        state.available = true;
        assert_eq!(wifi_view(&state).map(|(c, m)| (c, m.bars)), Some((false, 0)));
        state.connected = true;
        state.signal = 60;
        state.generation = 6;
        let (connected, mark) = wifi_view(&state).expect("view");
        assert!(connected);
        assert_eq!((mark.bars, mark.generation, mark.traffic), (2, 6, -1));
    }
}
