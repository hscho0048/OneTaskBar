//! Singleton Wi-Fi service & Zeroizing WLAN XML profile generator
//! (`native/src/system/WifiWatcher.cpp`, `WifiScan.cpp`).

use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crossbeam_channel::Sender;
use otb_winrt::{BusCmd, ServiceBus, Subscription, WorkerDriver};
use parking_lot::Mutex;
use thiserror::Error;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::NetworkManagement::WiFi::{
    WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle,
};
use zeroize::Zeroizing;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WifiAuthKind {
    Open,
    #[default]
    Wpa2Psk,
    Wpa3Sae,
    EnterpriseUnsupported,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WifiNetwork {
    pub name: String,
    pub ssid: Vec<u8>,
    pub profile_name: String,
    pub signal: u8,
    pub secure: bool,
    pub auth: WifiAuthKind,
    pub connected: bool,
    pub generation: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WifiState {
    pub available: bool,
    pub connected: bool,
    pub ssid: String,
    pub signal: u8,
    pub networks: Vec<WifiNetwork>,
}

/// Password-carrying connect payload with `zeroize` drop guarantee; intentionally omits `Debug` on password
/// so secrets never hit logs or panic backtraces.
#[derive(Clone)]
pub struct WifiConnectRequest {
    pub name: String,
    pub ssid: Vec<u8>,
    pub profile_name: Option<String>,
    pub auth: WifiAuthKind,
    pub password: Zeroizing<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WifiCommand {
    RefreshScan,
    Disconnect,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum WifiProfileError {
    #[error("이 네트워크는 Windows에 저장된 연결 프로필이 필요합니다.")]
    RequiresStoredProfile,
    #[error("SSID가 비어 있거나 32바이트를 초과합니다.")]
    InvalidSsid,
}

/// Escapes XML special characters cleanly (`WifiScan.cpp:26-37`).
fn escape_xml(input: &str) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity(input.len()));
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Builds a `WLANProfile` XML string inside a `Zeroizing<String>` (`WifiScan.cpp:186-210`).
pub fn build_wlan_profile_xml(req: &WifiConnectRequest) -> Result<Zeroizing<String>, WifiProfileError> {
    if req.ssid.is_empty() || req.ssid.len() > 32 {
        return Err(WifiProfileError::InvalidSsid);
    }
    let (auth, encryption, needs_key) = match req.auth {
        WifiAuthKind::Open => ("open", "none", false),
        WifiAuthKind::Wpa2Psk => ("WPA2PSK", "AES", true),
        WifiAuthKind::Wpa3Sae => ("WPA3SAE", "AES", true),
        WifiAuthKind::EnterpriseUnsupported => return Err(WifiProfileError::RequiresStoredProfile),
    };

    let mut ssid_hex = String::with_capacity(req.ssid.len() * 2);
    for b in &req.ssid {
        let _ = write!(ssid_hex, "{b:02X}");
    }
    let escaped_name = escape_xml(&req.name);
    let escaped_key = if needs_key {
        Some(escape_xml(&req.password))
    } else {
        None
    };

    let mut xml = Zeroizing::new(String::with_capacity(512));
    xml.push_str("<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>");
    xml.push_str(&escaped_name);
    xml.push_str("</name><SSIDConfig><SSID><hex>");
    xml.push_str(&ssid_hex);
    xml.push_str("</hex><name>");
    xml.push_str(&escaped_name);
    xml.push_str("</name></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>auto</connectionMode><MSM><security><authEncryption><authentication>");
    xml.push_str(auth);
    xml.push_str("</authentication><encryption>");
    xml.push_str(encryption);
    xml.push_str("</encryption><useOneX>false</useOneX></authEncryption>");
    if let Some(key) = escaped_key {
        xml.push_str("<sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>");
        xml.push_str(&key);
        xml.push_str("</keyMaterial></sharedKey>");
    }
    xml.push_str("</security></MSM></WLANProfile>");
    Ok(xml)
}

pub trait WifiBackend: Send + 'static {
    fn attach(&mut self, wake: Sender<BusCmd<WifiCommand>>);
    fn read_state(&mut self) -> WifiState;
    fn send_command(&mut self, cmd: WifiCommand);
    fn detach(&mut self);
}

pub struct Win32WifiBackend;

impl Win32WifiBackend {
    /// Read-only adapter presence check via `WlanOpenHandle` / `WlanEnumInterfaces`.
    pub fn enumerate_adapter_count_readonly() -> Option<usize> {
        let mut negotiated = 0u32;
        let mut handle = windows::Win32::Foundation::HANDLE::default();
        // SAFETY: opens read-only WLAN handle for adapter enumeration and always closes it.
        unsafe {
            if WlanOpenHandle(2, None, &mut negotiated, &mut handle) != ERROR_SUCCESS.0 {
                return None;
            }
            let mut list = std::ptr::null_mut();
            let count = if WlanEnumInterfaces(handle, None, &mut list) == ERROR_SUCCESS.0
                && !list.is_null()
            {
                let items = (*list).dwNumberOfItems as usize;
                WlanFreeMemory(list.cast());
                Some(items)
            } else {
                Some(0)
            };
            let _ = WlanCloseHandle(handle, None);
            count
        }
    }
}

impl WifiBackend for Win32WifiBackend {
    fn attach(&mut self, _wake: Sender<BusCmd<WifiCommand>>) {}

    fn read_state(&mut self) -> WifiState {
        let count = Self::enumerate_adapter_count_readonly().unwrap_or(0);
        WifiState {
            available: count > 0,
            ..WifiState::default()
        }
    }

    fn send_command(&mut self, _cmd: WifiCommand) {}

    fn detach(&mut self) {}
}

pub struct WifiWorkerDriver<B> {
    backend: B,
    cached: WifiState,
}

impl<B: WifiBackend> WorkerDriver<WifiState, WifiCommand> for WifiWorkerDriver<B> {
    fn start(
        &mut self,
        wake: Sender<BusCmd<WifiCommand>>,
        _cancel: Arc<AtomicBool>,
    ) -> Option<WifiState> {
        self.backend.attach(wake);
        let next = self.backend.read_state();
        self.cached = next.clone();
        Some(next)
    }

    fn handle(&mut self, cmd: BusCmd<WifiCommand>) -> Option<WifiState> {
        match cmd {
            BusCmd::User(c) => {
                self.backend.send_command(c);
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

pub struct WifiService<B: WifiBackend = Win32WifiBackend> {
    bus: ServiceBus<WifiState, WifiCommand, WifiWorkerDriver<B>>,
}

impl WifiService<Win32WifiBackend> {
    pub fn new_win32() -> Self {
        Self::with_backend(false, || Win32WifiBackend)
    }
}

impl<B: WifiBackend> WifiService<B> {
    pub fn with_backend(init_com: bool, factory: impl Fn() -> B + Send + Sync + 'static) -> Self {
        Self {
            bus: ServiceBus::new("wifi", WifiState::default(), init_com, move || {
                WifiWorkerDriver {
                    backend: factory(),
                    cached: WifiState::default(),
                }
            }),
        }
    }

    pub fn subscribe(&self) -> Subscription<WifiState, WifiCommand, WifiWorkerDriver<B>> {
        self.bus.subscribe()
    }

    pub fn send(&self, cmd: WifiCommand) -> bool {
        self.bus.send(cmd)
    }

    pub fn is_worker_running(&self) -> bool {
        self.bus.is_worker_running()
    }
}

#[derive(Default)]
pub struct FakeWifiBackend {
    pub state: Arc<Mutex<WifiState>>,
}

impl WifiBackend for FakeWifiBackend {
    fn attach(&mut self, _wake: Sender<BusCmd<WifiCommand>>) {}

    fn read_state(&mut self) -> WifiState {
        self.state.lock().clone()
    }

    fn send_command(&mut self, cmd: WifiCommand) {
        if cmd == WifiCommand::Disconnect {
            let mut guard = self.state.lock();
            guard.connected = false;
            guard.ssid.clear();
        }
    }

    fn detach(&mut self) {}
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn generates_zeroizing_profile_xml_with_escaped_secret_and_rejects_enterprise() {
        let req = WifiConnectRequest {
            name: "Home&5G".into(),
            ssid: b"Home&5G".to_vec(),
            profile_name: None,
            auth: WifiAuthKind::Wpa3Sae,
            password: Zeroizing::new("p@ss<&>\"'".to_owned()),
        };
        let xml = build_wlan_profile_xml(&req).expect("profile xml");
        assert!(xml.contains("<authentication>WPA3SAE</authentication>"));
        assert!(xml.contains("<name>Home&amp;5G</name>"));
        assert!(xml.contains("<keyMaterial>p@ss&lt;&amp;&gt;&quot;&apos;</keyMaterial>"));

        let ent = WifiConnectRequest {
            auth: WifiAuthKind::EnterpriseUnsupported,
            ..req
        };
        assert_eq!(
            build_wlan_profile_xml(&ent),
            Err(WifiProfileError::RequiresStoredProfile)
        );
    }

    #[test]
    fn wifi_service_stops_idle_worker() {
        let st = Arc::new(Mutex::new(WifiState {
            available: true,
            connected: true,
            ssid: "Office".into(),
            signal: 88,
            networks: Vec::new(),
        }));
        let st_c = Arc::clone(&st);
        let svc = WifiService::with_backend(false, move || FakeWifiBackend {
            state: Arc::clone(&st_c),
        });
        let sub = svc.subscribe();
        svc.send(WifiCommand::Disconnect);
        let mut disconnected = false;
        for _ in 0..4 {
            if let Ok(s) = sub.receiver().recv_timeout(Duration::from_millis(500))
                && !s.connected
            {
                disconnected = true;
                break;
            }
        }
        assert!(disconnected);
        drop(sub);
        assert!(!svc.is_worker_running());
    }

    #[test]
    #[ignore = "read-only WLAN interface query"]
    fn live_enumerate_wifi_interfaces_readonly() {
        let _ = Win32WifiBackend::enumerate_adapter_count_readonly();
    }
}
