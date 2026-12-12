//! Singleton Core Audio watcher and controller (`native/src/system/AudioWatcher.{h,cpp}`, `AudioOutputs.cpp`).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crossbeam_channel::Sender;
use otb_winrt::{BusCmd, ServiceBus, Subscription, WorkerDriver};
use parking_lot::Mutex;
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow, ERole, IMMDeviceEnumerator,
    IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator, eMultimedia, eRender,
};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::core::{GUID, PCWSTR, PWSTR, implement};

/// `PKEY_Device_FriendlyName` (`functiondiscoverykeys_devpkey.h`).
const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioEndpointInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioState {
    pub available: bool,
    pub volume: u8,
    pub muted: bool,
    pub device_name: String,
    pub endpoints: Vec<AudioEndpointInfo>,
    /// Windows lets the default output be chosen here (the policy interface could be made); otherwise only the
    /// output in use is shown.
    pub can_switch: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioCommand {
    SetVolume(u8),
    SetMuted(bool),
    ToggleMute,
    /// Windows' default output for every role (the sound page's choice), by its endpoint id.
    SetDefaultEndpoint(String),
}

/// An MMDevice render endpoint id as Core Audio gives them (`{0.0.0.00000000}.{guid}`): only such an id is handed to
/// the undocumented policy interface.
pub fn is_render_endpoint_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("{0.0.0.00000000}.{") else { return false };
    let Some(guid) = rest.strip_suffix('}') else { return false };
    guid.len() == 36 && guid.char_indices().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() })
}

/// The undocumented `IPolicyConfig` (Windows 7 and later) the C# and C++ apps use: ten methods, then
/// `SetDefaultEndpoint`.
mod policy {
    #![allow(non_snake_case)]
    use windows::core::{HRESULT, PCWSTR};

    pub const CLSID_POLICY_CONFIG_CLIENT: windows::core::GUID = windows::core::GUID::from_u128(0x870AF99C_171D_4F9E_AF0D_E63DF40C2BC9);

    #[windows_core::interface("F8679F50-850A-41CF-9C72-430F290290C8")]
    pub unsafe trait IPolicyConfig: windows_core::IUnknown {
        fn Reserved0(&self) -> HRESULT;
        fn Reserved1(&self) -> HRESULT;
        fn Reserved2(&self) -> HRESULT;
        fn Reserved3(&self) -> HRESULT;
        fn Reserved4(&self) -> HRESULT;
        fn Reserved5(&self) -> HRESULT;
        fn Reserved6(&self) -> HRESULT;
        fn Reserved7(&self) -> HRESULT;
        fn Reserved8(&self) -> HRESULT;
        fn Reserved9(&self) -> HRESULT;
        fn SetDefaultEndpoint(&self, id: PCWSTR, role: i32) -> HRESULT;
    }

    /// Whether the policy object can be made here (asked once; a refusal is logged once).
    pub fn available() -> bool {
        use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
        // SAFETY: makes and drops the policy object on this (COM) worker thread.
        let made = unsafe { CoCreateInstance::<_, IPolicyConfig>(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) }.is_ok();
        if !made {
            tracing::warn!("Windows' output policy interface is not available; outputs are not switched here");
        }
        made
    }

    /// The device for the console, multimedia and communications roles; true when all three took it.
    pub fn set_default(id: &str) -> bool {
        use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
        // SAFETY: the policy object on this (COM) worker thread; the id outlives the calls.
        unsafe {
            let Ok(config) = CoCreateInstance::<_, IPolicyConfig>(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) else { return false };
            let wide = windows::core::HSTRING::from(id);
            (0..3).all(|role| config.SetDefaultEndpoint(PCWSTR(wide.as_ptr()), role).is_ok())
        }
    }
}

pub trait AudioBackend: Send + 'static {
    fn attach(&mut self, wake: Sender<BusCmd<AudioCommand>>);
    fn read_state(&mut self) -> AudioState;
    fn apply(&mut self, cmd: AudioCommand, current: &AudioState);
    fn detach(&mut self);
}

/// Core Audio backend. While attached it listens for the default endpoint's volume and mute
/// (`IAudioEndpointVolumeCallback`) and for device changes (`IMMNotificationClient`); both only ask the worker to
/// read again. The volume callback follows the default endpoint when it changes.
#[derive(Default)]
pub struct Win32AudioBackend {
    wake: Option<Sender<BusCmd<AudioCommand>>>,
    enumerator: Option<IMMDeviceEnumerator>,
    devices: Option<IMMNotificationClient>,
    /// The endpoint id the volume callback is registered on, its volume interface and the callback.
    bound: Option<(String, IAudioEndpointVolume, IAudioEndpointVolumeCallback)>,
    /// Whether the policy interface could be made, asked once.
    can_switch: Option<bool>,
}

// SAFETY: the service bus builds the backend on its worker thread after joining the MTA (`ServiceBus` worker,
// `otb-winrt/src/service.rs`), uses it only there and drops it there; Core Audio objects are free-threaded in the MTA.
// The bound exists for the bus's generic factory, not to move a live backend between threads.
unsafe impl Send for Win32AudioBackend {}

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeEvents {
    wake: Sender<BusCmd<AudioCommand>>,
}

impl IAudioEndpointVolumeCallback_Impl for VolumeEvents_Impl {
    fn OnNotify(&self, _data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        // Called on a Core Audio thread: only ask for a read (a full queue already holds one).
        let _ = self.wake.try_send(BusCmd::Refresh);
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct DeviceEvents {
    wake: Sender<BusCmd<AudioCommand>>,
}

impl DeviceEvents_Impl {
    fn refresh(&self) -> windows::core::Result<()> {
        let _ = self.wake.try_send(BusCmd::Refresh);
        Ok(())
    }
}

impl IMMNotificationClient_Impl for DeviceEvents_Impl {
    fn OnDeviceStateChanged(&self, _id: &PCWSTR, _state: DEVICE_STATE) -> windows::core::Result<()> {
        self.refresh()
    }
    fn OnDeviceAdded(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        self.refresh()
    }
    fn OnDeviceRemoved(&self, _id: &PCWSTR) -> windows::core::Result<()> {
        self.refresh()
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _id: &PCWSTR) -> windows::core::Result<()> {
        if flow == eRender && role == eMultimedia {
            return self.refresh();
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _id: &PCWSTR, _key: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

impl Win32AudioBackend {
    /// Converts a COM-allocated `PWSTR` (`IMMDevice::GetId`) and frees it via `CoTaskMemFree`.
    unsafe fn take_co_task_pwstr(pw: PWSTR) -> String {
        if pw.is_null() {
            return String::new();
        }
        // SAFETY: `pw` comes from `IMMDevice::GetId` (`CoTaskMemAlloc`); freed below unconditionally.
        let text = unsafe { pw.to_string().unwrap_or_default() };
        // SAFETY: balances COM task-allocator allocation.
        unsafe { CoTaskMemFree(Some(pw.0.cast())) };
        text
    }

    pub fn list_render_endpoints_readonly() -> Vec<AudioEndpointInfo> {
        // SAFETY: queries default + active Core Audio render endpoints read-only.
        unsafe {
            let Ok(enumerator): windows::core::Result<IMMDeviceEnumerator> =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            else {
                return Vec::new();
            };

            let default_id = enumerator
                .GetDefaultAudioEndpoint(eRender, eMultimedia)
                .ok()
                .and_then(|d| d.GetId().ok())
                .map(|pw| Self::take_co_task_pwstr(pw))
                .unwrap_or_default();

            let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else {
                return Vec::new();
            };
            let count = collection.GetCount().unwrap_or(0);
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count {
                let Ok(dev) = collection.Item(i) else {
                    continue;
                };
                let id = dev
                    .GetId()
                    .ok()
                    .map(|pw| Self::take_co_task_pwstr(pw))
                    .unwrap_or_default();
                let mut name = String::new();
                if let Ok(store) = dev.OpenPropertyStore(STGM_READ)
                    && let Ok(mut pv) = store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME)
                {
                    name = pv.to_string();
                    let _ = PropVariantClear(&mut pv);
                }
                let is_default = !default_id.is_empty() && id == default_id;
                out.push(AudioEndpointInfo {
                    id,
                    name,
                    is_default,
                });
            }
            out
        }
    }

    fn read_default_endpoint(&self) -> Option<(IAudioEndpointVolume, String)> {
        self.read_default_endpoint_with_id().map(|(vol, name, _)| (vol, name))
    }

    /// The default render endpoint's volume interface, friendly name and id.
    fn read_default_endpoint_with_id(&self) -> Option<(IAudioEndpointVolume, String, String)> {
        // SAFETY: reads active default multimedia render endpoint volume interface.
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eMultimedia)
                .ok()?;
            let id = device.GetId().ok().map(|pw| Self::take_co_task_pwstr(pw)).unwrap_or_default();
            let mut name = String::new();
            if let Ok(store) = device.OpenPropertyStore(STGM_READ)
                && let Ok(mut pv) = store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME)
            {
                name = pv.to_string();
                let _ = PropVariantClear(&mut pv);
            }
            let vol: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
            Some((vol, name, id))
        }
    }
}

impl AudioBackend for Win32AudioBackend {
    fn attach(&mut self, wake: Sender<BusCmd<AudioCommand>>) {
        // SAFETY: registers this backend's device listener on its own enumerator; removed in `detach`.
        unsafe {
            if let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) {
                let devices: IMMNotificationClient = DeviceEvents { wake: wake.clone() }.into();
                if enumerator.RegisterEndpointNotificationCallback(&devices).is_ok() {
                    self.devices = Some(devices);
                }
                self.enumerator = Some(enumerator);
            }
        }
        self.wake = Some(wake);
    }

    fn read_state(&mut self) -> AudioState {
        let Some((vol, device_name, id)) = self.read_default_endpoint_with_id() else {
            self.unbind();
            return AudioState::default();
        };
        self.bind(&vol, id);
        // SAFETY: reads scalar volume and mute boolean from valid `IAudioEndpointVolume`.
        unsafe {
            let level = vol.GetMasterVolumeLevelScalar().unwrap_or(0.0);
            let muted = vol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
            AudioState {
                available: true,
                volume: (level * 100.0).round().clamp(0.0, 100.0) as u8,
                muted,
                device_name,
                endpoints: Self::list_render_endpoints_readonly(),
                can_switch: *self.can_switch.get_or_insert_with(policy::available),
            }
        }
    }

    fn apply(&mut self, cmd: AudioCommand, current: &AudioState) {
        if let AudioCommand::SetDefaultEndpoint(id) = &cmd {
            // Only an endpoint id Windows itself listed goes to the undocumented interface.
            if current.can_switch && is_render_endpoint_id(id) && current.endpoints.iter().any(|e| e.id == *id) && !policy::set_default(id) {
                tracing::warn!("Windows kept the default output as it was");
            }
            return;
        }
        let Some((vol, _)) = self.read_default_endpoint() else {
            return;
        };
        // SAFETY: sets scalar volume or mute flag on valid `IAudioEndpointVolume`.
        unsafe {
            match cmd {
                AudioCommand::SetVolume(v) => {
                    let scalar = f32::from(v.min(100)) / 100.0;
                    let _ = vol.SetMasterVolumeLevelScalar(scalar, std::ptr::null());
                }
                AudioCommand::SetMuted(m) => {
                    let _ = vol.SetMute(m, std::ptr::null());
                }
                AudioCommand::ToggleMute => {
                    let _ = vol.SetMute(!current.muted, std::ptr::null());
                }
                AudioCommand::SetDefaultEndpoint(_) => {}
            }
        }
    }

    fn detach(&mut self) {
        self.unbind();
        if let (Some(enumerator), Some(devices)) = (self.enumerator.take(), self.devices.take()) {
            // SAFETY: removes the listener registered in `attach`.
            let _ = unsafe { enumerator.UnregisterEndpointNotificationCallback(&devices) };
        }
        self.wake = None;
    }
}

impl Win32AudioBackend {
    /// Keeps the volume callback on the default endpoint `id` (moves it when the default changed).
    fn bind(&mut self, vol: &IAudioEndpointVolume, id: String) {
        if self.bound.as_ref().is_some_and(|(bound, _, _)| *bound == id) {
            return;
        }
        self.unbind();
        let Some(wake) = self.wake.clone() else {
            return;
        };
        let callback: IAudioEndpointVolumeCallback = VolumeEvents { wake }.into();
        // SAFETY: registers on the live endpoint; `unbind` removes it before the interface is dropped.
        if unsafe { vol.RegisterControlChangeNotify(&callback) }.is_ok() {
            self.bound = Some((id, vol.clone(), callback));
        }
    }

    fn unbind(&mut self) {
        if let Some((_, vol, callback)) = self.bound.take() {
            // SAFETY: removes the callback registered in `bind`.
            let _ = unsafe { vol.UnregisterControlChangeNotify(&callback) };
        }
    }
}

impl Drop for Win32AudioBackend {
    fn drop(&mut self) {
        self.detach();
    }
}

pub struct AudioWorkerDriver<B> {
    backend: B,
    cached: AudioState,
}

impl<B: AudioBackend> WorkerDriver<AudioState, AudioCommand> for AudioWorkerDriver<B> {
    fn start(
        &mut self,
        wake: Sender<BusCmd<AudioCommand>>,
        _cancel: Arc<AtomicBool>,
    ) -> Option<AudioState> {
        self.backend.attach(wake);
        let next = self.backend.read_state();
        self.cached = next.clone();
        Some(next)
    }

    fn handle(&mut self, cmd: BusCmd<AudioCommand>) -> Option<AudioState> {
        match cmd {
            BusCmd::User(c) => {
                self.backend.apply(c, &self.cached);
                let next = self.backend.read_state();
                if next == self.cached {
                    None
                } else {
                    self.cached = next.clone();
                    Some(next)
                }
            }
            BusCmd::Refresh => {
                let next = self.backend.read_state();
                if next == self.cached {
                    None
                } else {
                    self.cached = next.clone();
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

pub struct AudioService<B: AudioBackend = Win32AudioBackend> {
    bus: ServiceBus<AudioState, AudioCommand, AudioWorkerDriver<B>>,
}

impl AudioService<Win32AudioBackend> {
    pub fn new_win32() -> Self {
        Self::with_backend(true, Win32AudioBackend::default)
    }
}

impl<B: AudioBackend> AudioService<B> {
    pub fn with_backend(init_com: bool, factory: impl Fn() -> B + Send + Sync + 'static) -> Self {
        Self {
            bus: ServiceBus::new("audio", AudioState::default(), init_com, move || {
                AudioWorkerDriver {
                    backend: factory(),
                    cached: AudioState::default(),
                }
            }),
        }
    }

    /// Subscribes and calls `waker` after each new state (see [`otb_winrt::Waker`]).
    pub fn subscribe_with_wake(&self, waker: otb_winrt::Waker) -> Subscription<AudioState, AudioCommand, AudioWorkerDriver<B>> {
        self.bus.subscribe_with_wake(Some(waker))
    }

    pub fn subscribe(&self) -> Subscription<AudioState, AudioCommand, AudioWorkerDriver<B>> {
        self.bus.subscribe()
    }

    pub fn send(&self, cmd: AudioCommand) -> bool {
        self.bus.send(cmd)
    }

    pub fn is_worker_running(&self) -> bool {
        self.bus.is_worker_running()
    }
}

#[derive(Default)]
pub struct FakeAudioBackend {
    pub state: Arc<Mutex<AudioState>>,
}

impl AudioBackend for FakeAudioBackend {
    fn attach(&mut self, _wake: Sender<BusCmd<AudioCommand>>) {}

    fn read_state(&mut self) -> AudioState {
        self.state.lock().clone()
    }

    fn apply(&mut self, cmd: AudioCommand, _current: &AudioState) {
        let mut guard = self.state.lock();
        match cmd {
            AudioCommand::SetVolume(v) => guard.volume = v.min(100),
            AudioCommand::SetMuted(m) => guard.muted = m,
            AudioCommand::ToggleMute => guard.muted = !guard.muted,
            AudioCommand::SetDefaultEndpoint(id) => {
                for e in &mut guard.endpoints {
                    e.is_default = e.id == id;
                }
            }
        }
    }

    fn detach(&mut self) {}
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn only_render_endpoint_ids_reach_the_policy_interface() {
        assert!(is_render_endpoint_id("{0.0.0.00000000}.{8f6c2a1e-1b2c-4d5e-9f00-0123456789ab}"));
        assert!(!is_render_endpoint_id("{0.0.1.00000000}.{8f6c2a1e-1b2c-4d5e-9f00-0123456789ab}"), "a capture device");
        assert!(!is_render_endpoint_id("{0.0.0.00000000}.{not-a-guid}"));
        assert!(!is_render_endpoint_id(""));
    }

    #[test]
    fn audio_service_controls_volume_and_stops_when_idle() {
        let state = Arc::new(Mutex::new(AudioState {
            available: true,
            volume: 35,
            muted: false,
            device_name: "Speakers".into(),
            endpoints: Vec::new(),
            can_switch: true,
        }));
        let st_c = Arc::clone(&state);
        let svc = AudioService::with_backend(false, move || FakeAudioBackend {
            state: Arc::clone(&st_c),
        });

        assert!(!svc.is_worker_running());
        let sub = svc.subscribe();
        svc.send(AudioCommand::SetVolume(80));
        let mut got_80 = false;
        for _ in 0..4 {
            if let Ok(s) = sub.receiver().recv_timeout(Duration::from_millis(500))
                && s.volume == 80
            {
                got_80 = true;
                break;
            }
        }
        assert!(got_80);
        drop(sub);
        assert!(!svc.is_worker_running());
    }

    #[test]
    #[ignore = "read-only Core Audio endpoint query"]
    fn live_list_audio_endpoints_readonly() {
        let _com = otb_winrt::ComApartment::mta();
        let endpoints = Win32AudioBackend::list_render_endpoints_readonly();
        let _ = endpoints.len();
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;
    use std::time::Duration;

    /// Live Core Audio: a volume change must reach the callback as a refresh. The level moves by 1 % and is put
    /// straight back.
    #[test]
    #[ignore = "uses the machine's default audio endpoint"]
    fn volume_callback_asks_for_a_refresh() {
        let _com = otb_winrt::ComApartment::mta();
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut backend = Win32AudioBackend::default();
        backend.attach(tx);
        let state = backend.read_state();
        println!("volume={} muted={}", state.volume, state.muted);
        assert!(state.available, "no default render endpoint");
        assert!(backend.bound.is_some(), "volume callback registered");
        let (vol, _, _) = backend.read_default_endpoint_with_id().expect("endpoint");
        // SAFETY: nudges the level by 1 % and puts it straight back on the live endpoint.
        let got = unsafe {
            let level = vol.GetMasterVolumeLevelScalar().expect("level");
            let nudged = if level > 0.5 { level - 0.01 } else { level + 0.01 };
            let _ = vol.SetMasterVolumeLevelScalar(nudged, std::ptr::null());
            let got = rx.recv_timeout(Duration::from_secs(2));
            let _ = vol.SetMasterVolumeLevelScalar(level, std::ptr::null());
            got
        };
        backend.detach();
        assert!(matches!(got, Ok(BusCmd::Refresh)), "{got:?}");
    }
}
