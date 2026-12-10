//! Singleton Core Audio watcher and controller (`native/src/system/AudioWatcher.{h,cpp}`, `AudioOutputs.cpp`).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crossbeam_channel::Sender;
use otb_winrt::{BusCmd, ServiceBus, Subscription, WorkerDriver};
use parking_lot::Mutex;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, eMultimedia, eRender, IMMDeviceEnumerator, MMDeviceEnumerator,
};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::core::{GUID, PWSTR};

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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioCommand {
    SetVolume(u8),
    SetMuted(bool),
    ToggleMute,
}

pub trait AudioBackend: Send + 'static {
    fn attach(&mut self, wake: Sender<BusCmd<AudioCommand>>);
    fn read_state(&mut self) -> AudioState;
    fn apply(&mut self, cmd: AudioCommand, current: &AudioState);
    fn detach(&mut self);
}

pub struct Win32AudioBackend;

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
        // SAFETY: reads active default multimedia render endpoint volume interface.
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eMultimedia)
                .ok()?;
            let mut name = String::new();
            if let Ok(store) = device.OpenPropertyStore(STGM_READ)
                && let Ok(mut pv) = store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME)
            {
                name = pv.to_string();
                let _ = PropVariantClear(&mut pv);
            }
            let vol: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
            Some((vol, name))
        }
    }
}

impl AudioBackend for Win32AudioBackend {
    fn attach(&mut self, _wake: Sender<BusCmd<AudioCommand>>) {}

    fn read_state(&mut self) -> AudioState {
        let Some((vol, device_name)) = self.read_default_endpoint() else {
            return AudioState::default();
        };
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
            }
        }
    }

    fn apply(&mut self, cmd: AudioCommand, current: &AudioState) {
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
            }
        }
    }

    fn detach(&mut self) {}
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
        Self::with_backend(true, || Win32AudioBackend)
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
        }
    }

    fn detach(&mut self) {}
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn audio_service_controls_volume_and_stops_when_idle() {
        let state = Arc::new(Mutex::new(AudioState {
            available: true,
            volume: 35,
            muted: false,
            device_name: "Speakers".into(),
            endpoints: Vec::new(),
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
