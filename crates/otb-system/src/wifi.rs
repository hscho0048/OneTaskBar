//! Singleton Wi-Fi service & Zeroizing WLAN XML profile generator
//! (`native/src/system/WifiWatcher.cpp`, `WifiScan.cpp`).

use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crossbeam_channel::Sender;
use otb_winrt::{BusCmd, ServiceBus, Subscription, WorkerDriver};
use parking_lot::Mutex;
use thiserror::Error;
use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows::Win32::NetworkManagement::WiFi::{
    L2_NOTIFICATION_DATA, WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO_LIST, WLAN_NOTIFICATION_SOURCE_ACM,
    WLAN_NOTIFICATION_SOURCE_MSM, WLAN_NOTIFICATION_SOURCE_NONE, WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory,
    WlanOpenHandle, WlanQueryInterface, WlanRegisterNotification, wlan_interface_state_connected, WLAN_AVAILABLE_NETWORK_CONNECTED,
    WLAN_AVAILABLE_NETWORK_LIST, WLAN_CONNECTION_PARAMETERS, WLAN_PROFILE_USER, WlanConnect, WlanDisconnect, WlanGetAvailableNetworkList,
    WlanScan, WlanSetProfile, dot11_BSS_type_any, WLAN_CONNECTION_NOTIFICATION_DATA, WlanDeleteProfile,
    wlan_notification_acm_connection_attempt_fail, wlan_connection_mode_profile, wlan_notification_acm_scan_complete,
    wlan_notification_acm_scan_fail,
    wlan_intf_opcode_current_connection, wlan_notification_acm_connection_complete, wlan_notification_acm_disconnected,
    wlan_notification_acm_interface_arrival, wlan_notification_acm_interface_removal, wlan_notification_msm_connected,
    wlan_notification_msm_disconnected, wlan_notification_msm_signal_quality_change,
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
    /// Wi-Fi generation of the current connection (4-7), `0` when unknown or not connected.
    pub generation: u8,
    pub networks: Vec<WifiNetwork>,
    /// What the last scan or connection attempt reported (Windows' error text), empty when it went well.
    pub notice: String,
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

#[derive(Clone)]
pub enum WifiCommand {
    RefreshScan,
    Disconnect,
    /// Join a network (its stored profile, else one made from the passphrase).
    Connect(WifiConnectRequest),
    /// Windows' end of a connection attempt (`wlanReasonCode`, 0 when it joined); sent by the WLAN notice.
    #[doc(hidden)]
    Finished { profile: String, reason: u32 },
}

/// Never prints the passphrase.
impl std::fmt::Debug for WifiCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RefreshScan => f.write_str("RefreshScan"),
            Self::Disconnect => f.write_str("Disconnect"),
            Self::Connect(req) => write!(f, "Connect({:?})", req.name),
            Self::Finished { profile, reason } => write!(f, "Finished({profile:?}, {reason})"),
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum WifiProfileError {
    #[error("이 네트워크는 Windows에 저장된 연결 프로필이 필요합니다.")]
    RequiresStoredProfile,
    #[error("SSID가 비어 있거나 32바이트를 초과합니다.")]
    InvalidSsid,
}

/// Computes exact UTF-8 byte length after XML character escaping (`WifiScan.cpp:26-37`).
fn escaped_xml_len(input: &str) -> usize {
    input
        .chars()
        .map(|ch| match ch {
            '&' | '"' | '\'' => 5, // "&amp;" / "&quot;" / "&apos;" (wait: &quot;/&apos; = 6)
            '<' | '>' => 4,
            _ => ch.len_utf8(),
        })
        .sum::<usize>()
        + input.chars().filter(|&c| c == '"' || c == '\'').count()
}

/// Appends XML-escaped text directly into `out` without triggering any reallocation.
fn escape_xml_into(input: &str, out: &mut String) {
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
}

/// Builds a `WLANProfile` XML string inside a single pre-sized `Zeroizing<String>` so neither
/// `escape_xml` nor template assembly ever reallocates and frees old plaintext heap buffers (§6.1 #5).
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

    const PREFIX: &str = "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>";
    const MID1: &str = "</name><SSIDConfig><SSID><hex>";
    const MID2: &str = "</hex><name>";
    const MID3: &str = "</name></SSID></SSIDConfig><connectionType>ESS</connectionType><connectionMode>auto</connectionMode><MSM><security><authEncryption><authentication>";
    const MID4: &str = "</authentication><encryption>";
    const MID5: &str = "</encryption><useOneX>false</useOneX></authEncryption>";
    const KEY_PRE: &str = "<sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>";
    const KEY_SUF: &str = "</keyMaterial></sharedKey>";
    const SUFFIX: &str = "</security></MSM></WLANProfile>";

    let escaped_name_len = escaped_xml_len(&req.name);
    let escaped_key_len = if needs_key {
        KEY_PRE.len() + escaped_xml_len(&req.password) + KEY_SUF.len()
    } else {
        0
    };
    let exact_total = PREFIX.len()
        + escaped_name_len
        + MID1.len()
        + req.ssid.len() * 2
        + MID2.len()
        + escaped_name_len
        + MID3.len()
        + auth.len()
        + MID4.len()
        + encryption.len()
        + MID5.len()
        + escaped_key_len
        + SUFFIX.len();

    let mut xml = Zeroizing::new(String::with_capacity(exact_total));
    let initial_cap = xml.capacity();
    xml.push_str(PREFIX);
    escape_xml_into(&req.name, &mut xml);
    xml.push_str(MID1);
    for b in &req.ssid {
        let _ = write!(&mut *xml, "{b:02X}");
    }
    xml.push_str(MID2);
    escape_xml_into(&req.name, &mut xml);
    xml.push_str(MID3);
    xml.push_str(auth);
    xml.push_str(MID4);
    xml.push_str(encryption);
    xml.push_str(MID5);
    if needs_key {
        xml.push_str(KEY_PRE);
        escape_xml_into(&req.password, &mut xml);
        xml.push_str(KEY_SUF);
    }
    xml.push_str(SUFFIX);
    debug_assert_eq!(xml.capacity(), initial_cap, "Zeroizing buffer reallocated!");
    Ok(xml)
}

pub trait WifiBackend: Send + 'static {
    fn attach(&mut self, wake: Sender<BusCmd<WifiCommand>>);
    fn read_state(&mut self) -> WifiState;
    fn send_command(&mut self, cmd: WifiCommand);
    fn detach(&mut self);
}

/// WLAN backend. Reads the first interface's current connection (`WifiWatcher::ReadNow`); while attached it listens
/// for connection (ACM) and signal (MSM) notices, which only ask the worker to read again.
// ponytail: no byte counters (`GetIfEntry2`) for the traffic arrows. Scans and connections use the first adapter, as
// does the connection read; a second Wi-Fi adapter is not offered.
#[derive(Default)]
pub struct Win32WifiBackend {
    /// What the last scan or connection attempt reported.
    notice: String,
    /// The profiles Windows had at the last read.
    profiles: Vec<String>,
    /// A profile made here from a passphrase whose first attempt has not ended: removed again if it fails, so a
    /// wrong password is not kept as a saved network.
    fresh: Option<String>,
    client: Option<HANDLE>,
    /// The notice callback's context; freed after the callback is unregistered and the handle closed.
    context: Option<Box<Sender<BusCmd<WifiCommand>>>>,
}

// SAFETY: the service bus builds the backend on its worker thread, uses it only there and drops it there
// (`otb-winrt/src/service.rs`); the WLAN client handle is not tied to a thread. The bound exists for the bus's
// generic factory.
unsafe impl Send for Win32WifiBackend {}

/// Generation from `DOT11_PHY_TYPE` (`WifiWatcher.cpp:103`): HT 4, VHT 5, HE 6, EHT 7.
fn generation_of(phy: i32) -> u8 {
    match phy {
        7 => 4,
        8 => 5,
        10 => 6,
        11 => 7,
        _ => 0,
    }
}

/// Connection, disconnection, interface arrival/removal and signal notices ask for a read; others are ignored.
unsafe extern "system" fn wlan_notice(data: *mut L2_NOTIFICATION_DATA, context: *mut core::ffi::c_void) {
    if data.is_null() || context.is_null() {
        return;
    }
    // SAFETY: the WLAN service passes its notice and the context registered in `attach`, alive until `detach`.
    let (notice, wake) = unsafe { (&*data, &*(context as *const Sender<BusCmd<WifiCommand>>)) };
    let code = notice.NotificationCode as i32;
    let ended = [wlan_notification_acm_connection_complete.0, wlan_notification_acm_connection_attempt_fail.0].contains(&code);
    if notice.NotificationSource == WLAN_NOTIFICATION_SOURCE_ACM
        && ended
        && !notice.pData.is_null()
        && notice.dwDataSize as usize >= std::mem::offset_of!(WLAN_CONNECTION_NOTIFICATION_DATA, strProfileXml)
    {
        // SAFETY: for these two codes the data is a `WLAN_CONNECTION_NOTIFICATION_DATA` of at least that size.
        let data = unsafe { &*(notice.pData as *const WLAN_CONNECTION_NOTIFICATION_DATA) };
        let length = data.strProfileName.iter().position(|&c| c == 0).unwrap_or(data.strProfileName.len());
        let profile = String::from_utf16_lossy(&data.strProfileName[..length]);
        let _ = wake.try_send(BusCmd::User(WifiCommand::Finished { profile, reason: data.wlanReasonCode }));
        return;
    }
    let relevant = if notice.NotificationSource == WLAN_NOTIFICATION_SOURCE_ACM {
        [
            wlan_notification_acm_connection_complete,
            wlan_notification_acm_disconnected,
            wlan_notification_acm_interface_arrival,
            wlan_notification_acm_interface_removal,
            wlan_notification_acm_scan_complete,
            wlan_notification_acm_scan_fail,
        ]
            .iter()
            .any(|c| c.0 == code)
    } else {
        [wlan_notification_msm_signal_quality_change, wlan_notification_msm_connected, wlan_notification_msm_disconnected].iter().any(|c| c.0 == code)
    };
    if relevant {
        let _ = wake.try_send(BusCmd::Refresh);
    }
}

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

/// Windows' message for a WLAN error code (`WifiScan.cpp` ErrorText).
fn error_text(code: u32) -> String {
    let text = windows::core::Error::from_hresult(windows::core::HRESULT::from_win32(code)).message();
    let text = text.trim_end().to_string();
    if text.is_empty() { otb_i18n::t(&format!("오류 {code}")) } else { text }
}

/// Whether an attempt's end removes its profile: only the one made here for that attempt, and only on failure
/// (`ConnectWifi` kept it; a wrong password would then be offered as a saved network). The end of that attempt,
/// either way, makes the profile the user's.
fn forget_after(fresh: &mut Option<String>, profile: &str, reason: u32) -> bool {
    if fresh.as_deref() != Some(profile) {
        return false;
    }
    *fresh = None;
    reason != 0
}

/// Windows' words for a connection's reason code.
fn reason_text(reason: u32) -> String {
    // The crate's wrapper hands Windows a shared slice to write into; this one passes a writable buffer.
    windows_core::link!("wlanapi.dll" "system" fn WlanReasonCodeToString(code: u32, size: u32, buffer: *mut u16, reserved: *const core::ffi::c_void) -> u32);
    // The size is in characters; Windows truncates to fit and always ends the text with a NUL inside the buffer
    // (the search below still stops at the end if it did not).
    let mut buffer = [0u16; 256];
    // SAFETY: Windows writes at most the buffer's length, NUL-terminated.
    unsafe { WlanReasonCodeToString(reason, buffer.len() as u32, buffer.as_mut_ptr(), std::ptr::null()) };
    let length = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..length]).trim_end().to_string()
}

/// One entry per name (the connected one, else one with a profile), the connected first, then by signal
/// (`WifiScan.cpp` ReadNetworks, as C#).
fn best_networks(all: Vec<WifiNetwork>) -> Vec<WifiNetwork> {
    let mut best: Vec<WifiNetwork> = Vec::new();
    for network in all {
        match best.iter_mut().find(|held| held.name == network.name) {
            None => best.push(network),
            Some(held) => {
                let better = if network.connected != held.connected { network.connected } else { !network.profile_name.is_empty() && held.profile_name.is_empty() };
                if better {
                    *held = network;
                }
            }
        }
    }
    best.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.signal.cmp(&a.signal)));
    best
}

impl Win32WifiBackend {
    /// The first adapter's id.
    fn adapter(client: HANDLE) -> Option<windows::core::GUID> {
        // SAFETY: WLAN query on an open client; the list is freed.
        unsafe {
            let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
            if WlanEnumInterfaces(client, None, &mut list) != ERROR_SUCCESS.0 || list.is_null() {
                return None;
            }
            let id = ((*list).dwNumberOfItems > 0).then(|| (*list).InterfaceInfo[0].InterfaceGuid);
            WlanFreeMemory(list.cast());
            id
        }
    }

    /// Windows' last list of the networks in reach.
    fn networks(client: HANDLE, adapter: &windows::core::GUID) -> Vec<WifiNetwork> {
        let mut all = Vec::new();
        // SAFETY: WLAN query on an open client; `Network` is a trailing array of `dwNumberOfItems` entries; freed.
        unsafe {
            let mut list: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
            if WlanGetAvailableNetworkList(client, adapter, 0, None, &mut list) != ERROR_SUCCESS.0 || list.is_null() {
                return all;
            }
            let items = std::slice::from_raw_parts((*list).Network.as_ptr(), (*list).dwNumberOfItems as usize);
            for item in items {
                let length = (item.dot11Ssid.uSSIDLength as usize).min(32);
                if length == 0 {
                    continue;
                }
                let ssid = item.dot11Ssid.ucSSID[..length].to_vec();
                let profile_len = item.strProfileName.iter().position(|&c| c == 0).unwrap_or(item.strProfileName.len());
                let auth = item.dot11DefaultAuthAlgorithm.0;
                let secure = item.bSecurityEnabled.as_bool();
                let phys = (item.uNumberOfPhyTypes as usize).min(item.dot11PhyTypes.len());
                all.push(WifiNetwork {
                    name: String::from_utf8_lossy(&ssid).into_owned(),
                    ssid,
                    profile_name: String::from_utf16_lossy(&item.strProfileName[..profile_len]),
                    signal: item.wlanSignalQuality.min(100) as u8,
                    secure,
                    // DOT11_AUTH_ALGO_RSNA_PSK (7) and WPA3-SAE (9) can be made from a passphrase; others need a profile.
                    auth: match (secure, auth) {
                        (false, _) => WifiAuthKind::Open,
                        (true, 7) => WifiAuthKind::Wpa2Psk,
                        (true, 9) => WifiAuthKind::Wpa3Sae,
                        _ => WifiAuthKind::EnterpriseUnsupported,
                    },
                    connected: item.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
                    generation: item.dot11PhyTypes[..phys].iter().map(|p| generation_of(p.0)).max().unwrap_or(0),
                });
            }
            WlanFreeMemory(list.cast());
        }
        best_networks(all)
    }

    /// Joins `req`'s network: with its stored profile, else a profile made from the passphrase (`ConnectWifi`).
    /// The profile is built and handed over in zeroed-on-drop buffers and never logged.
    fn connect(client: HANDLE, adapter: &windows::core::GUID, req: &WifiConnectRequest) -> Result<(), String> {
        let profile = match &req.profile_name {
            Some(name) if !name.is_empty() => name.clone(),
            _ => {
                let xml = build_wlan_profile_xml(req).map_err(|e| otb_i18n::t(&e.to_string()))?;
                // UTF-16 is never longer in units than UTF-8 in bytes: the room is made once.
                let mut wide = Zeroizing::new(Vec::<u16>::with_capacity(xml.len() + 1));
                wide.extend(xml.encode_utf16());
                wide.push(0);
                let mut reason = 0u32;
                // A per-user profile (as `ConnectWifi`): no administrator needed, the passphrase not shared with
                // the PC's other users.
                // SAFETY: the NUL-terminated profile outlives the call on an open client.
                let code = unsafe { WlanSetProfile(client, adapter, WLAN_PROFILE_USER, windows::core::PCWSTR(wide.as_ptr()), None, true, None, &mut reason) };
                if code != ERROR_SUCCESS.0 {
                    return Err(error_text(code));
                }
                req.name.clone()
            }
        };
        let name = windows::core::HSTRING::from(profile.as_str());
        let parameters = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: windows::core::PCWSTR(name.as_ptr()),
            dot11BssType: dot11_BSS_type_any,
            ..Default::default()
        };
        // SAFETY: the parameters and the profile name outlive the call.
        let code = unsafe { WlanConnect(client, adapter, &parameters, None) };
        if code != ERROR_SUCCESS.0 { Err(error_text(code)) } else { Ok(()) }
    }
}

impl WifiBackend for Win32WifiBackend {
    fn attach(&mut self, wake: Sender<BusCmd<WifiCommand>>) {
        let mut negotiated = 0u32;
        let mut client = HANDLE::default();
        // SAFETY: opens this backend's WLAN client (closed in `detach`) and registers the notice callback with a
        // boxed context that outlives the registration.
        unsafe {
            if WlanOpenHandle(2, None, &mut negotiated, &mut client) != ERROR_SUCCESS.0 {
                return;
            }
            let context = Box::new(wake);
            let pointer: *const Sender<BusCmd<WifiCommand>> = &*context;
            let _ = WlanRegisterNotification(
                client,
                WLAN_NOTIFICATION_SOURCE_ACM | WLAN_NOTIFICATION_SOURCE_MSM,
                true,
                Some(wlan_notice),
                Some(pointer.cast()),
                None,
                None,
            );
            self.client = Some(client);
            self.context = Some(context);
        }
    }

    fn read_state(&mut self) -> WifiState {
        let Some(client) = self.client else {
            let count = Self::enumerate_adapter_count_readonly().unwrap_or(0);
            return WifiState { available: count > 0, ..WifiState::default() };
        };
        let mut state = WifiState::default();
        // SAFETY: WLAN queries on the open client; every returned buffer is freed with `WlanFreeMemory`.
        unsafe {
            let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
            if WlanEnumInterfaces(client, None, &mut list) != ERROR_SUCCESS.0 || list.is_null() {
                return state;
            }
            if (*list).dwNumberOfItems > 0 {
                state.available = true;
                let first = &(*list).InterfaceInfo[0];
                if first.isState == wlan_interface_state_connected {
                    let mut size = 0u32;
                    let mut data: *mut core::ffi::c_void = std::ptr::null_mut();
                    if WlanQueryInterface(client, &first.InterfaceGuid, wlan_intf_opcode_current_connection, None, &mut size, &mut data, None)
                        == ERROR_SUCCESS.0
                        && !data.is_null()
                    {
                        let connection = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
                        let association = &connection.wlanAssociationAttributes;
                        let ssid = &association.dot11Ssid;
                        let length = (ssid.uSSIDLength as usize).min(ssid.ucSSID.len());
                        state.connected = true;
                        state.signal = association.wlanSignalQuality.min(100) as u8;
                        state.generation = generation_of(association.dot11PhyType.0);
                        state.ssid = String::from_utf8_lossy(&ssid.ucSSID[..length]).into_owned();
                        WlanFreeMemory(data);
                    }
                }
            }
            WlanFreeMemory(list.cast());
            if let Some(adapter) = Self::adapter(client) {
                state.networks = Self::networks(client, &adapter);
                self.profiles = state.networks.iter().filter(|n| !n.profile_name.is_empty()).map(|n| n.profile_name.clone()).collect();
            }
        }
        state.notice = self.notice.clone();
        state
    }

    fn send_command(&mut self, cmd: WifiCommand) {
        let Some(client) = self.client else { return };
        let Some(adapter) = Self::adapter(client) else {
            self.notice = otb_i18n::t("Wi-Fi 어댑터를 찾지 못했습니다.");
            return;
        };
        self.notice.clear();
        match cmd {
            // The scan's end (or failure) comes back as a notice that asks for a read.
            WifiCommand::RefreshScan => {
                // SAFETY: asks the open client to scan the adapter.
                let code = unsafe { WlanScan(client, &adapter, None, None, None) };
                if code != ERROR_SUCCESS.0 {
                    self.notice = otb_i18n::t("재검색을 완료하지 못해 Windows의 마지막 네트워크 목록을 표시합니다.");
                }
            }
            WifiCommand::Disconnect => {
                // SAFETY: disconnects the adapter on the open client.
                let code = unsafe { WlanDisconnect(client, &adapter, None) };
                if code != ERROR_SUCCESS.0 {
                    self.notice = error_text(code);
                }
            }
            WifiCommand::Connect(req) => {
                // A profile made here (none of that name before) is the user's only once an attempt with it ends well.
                let making = req.profile_name.as_deref().is_none_or(str::is_empty) && !self.profiles.contains(&req.name);
                self.fresh = making.then(|| req.name.clone());
                if let Err(text) = Self::connect(client, &adapter, &req) {
                    if let Some(made) = self.fresh.take() {
                        // SAFETY: removes the profile set for this attempt on the open client.
                        let _ = unsafe { WlanDeleteProfile(client, &adapter, &windows::core::HSTRING::from(made.as_str()), None) };
                    }
                    tracing::warn!(network = %req.name, "Wi-Fi connection refused");
                    self.notice = text;
                }
            }
            WifiCommand::Finished { profile, reason } => {
                if forget_after(&mut self.fresh, &profile, reason) {
                    // SAFETY: removes the profile this attempt made on the open client.
                    let _ = unsafe { WlanDeleteProfile(client, &adapter, &windows::core::HSTRING::from(profile.as_str()), None) };
                    tracing::warn!(network = %profile, reason, "Wi-Fi attempt failed; its new profile was removed");
                    self.notice = format!("{} {}", reason_text(reason), otb_i18n::t("저장하지 않았습니다. 비밀번호를 다시 입력해 주세요."));
                } else if reason != 0 {
                    self.notice = reason_text(reason);
                }
            }
        }
    }

    fn detach(&mut self) {
        if let Some(client) = self.client.take() {
            // SAFETY: unregisters the notices first, then closes the client; no callback can run afterwards, so the
            // context is freed after.
            unsafe {
                let _ = WlanRegisterNotification(client, WLAN_NOTIFICATION_SOURCE_NONE, true, None, None, None, None);
                let _ = WlanCloseHandle(client, None);
            }
        }
        self.context = None;
    }
}

impl Drop for Win32WifiBackend {
    fn drop(&mut self) {
        self.detach();
    }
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
        Self::with_backend(false, Win32WifiBackend::default)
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

    /// Subscribes and calls `waker` after each new state (see [`otb_winrt::Waker`]).
    pub fn subscribe_with_wake(&self, waker: otb_winrt::Waker) -> Subscription<WifiState, WifiCommand, WifiWorkerDriver<B>> {
        self.bus.subscribe_with_wake(Some(waker))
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
        let mut guard = self.state.lock();
        match cmd {
            WifiCommand::Disconnect => {
                guard.connected = false;
                guard.ssid.clear();
                guard.networks.iter_mut().for_each(|n| n.connected = false);
            }
            // The sample joins any network whose passphrase is not "wrong" (nothing reaches Windows).
            WifiCommand::Connect(req) => {
                if req.password.as_str() == "wrong" {
                    guard.notice = otb_i18n::t("네트워크 보안 키가 올바르지 않습니다.");
                    return;
                }
                guard.notice.clear();
                guard.connected = true;
                guard.ssid = req.name.clone();
                for n in &mut guard.networks {
                    n.connected = n.name == req.name;
                }
            }
            WifiCommand::RefreshScan | WifiCommand::Finished { .. } => {}
        }
    }

    fn detach(&mut self) {}
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn one_entry_per_name_connected_first_and_the_passphrase_never_printed() {
        let net = |name: &str, signal, profile: &str, connected| WifiNetwork { name: name.into(), signal, profile_name: profile.into(), connected, ..Default::default() };
        let best = best_networks(vec![net("Cafe", 90, "", false), net("Home", 40, "", false), net("Home", 30, "Home", false), net("Office", 20, "", true)]);
        let names: Vec<_> = best.iter().map(|n| (n.name.as_str(), n.profile_name.as_str())).collect();
        assert_eq!(names, [("Office", ""), ("Cafe", ""), ("Home", "Home")]);
        let cmd = WifiCommand::Connect(WifiConnectRequest {
            name: "Home".into(),
            ssid: b"Home".to_vec(),
            profile_name: None,
            auth: WifiAuthKind::Wpa2Psk,
            password: Zeroizing::new("hunter2".into()),
        });
        assert!(!format!("{cmd:?}").contains("hunter2"));
    }

    #[test]
    fn only_a_profile_made_for_a_failed_attempt_is_removed() {
        let mut fresh = Some("Home".to_string());
        assert!(!forget_after(&mut fresh, "Office", 13), "another network's end leaves it");
        assert!(forget_after(&mut fresh, "Home", 13), "the new profile and a failure: removed");
        assert_eq!(fresh, None);
        let mut fresh = Some("Home".to_string());
        assert!(!forget_after(&mut fresh, "Home", 0), "joined: it is the user's");
        assert!(!forget_after(&mut fresh, "Home", 13), "a later failure keeps a profile that once worked");
        let mut existing = None;
        assert!(!forget_after(&mut existing, "Office", 13), "a profile from before is never removed");
    }

    #[test]
    fn profile_xml_escapes_the_name_and_the_passphrase() {
        let req = WifiConnectRequest {
            name: "A&B <\"5G\">'".into(),
            ssid: "A&B <\"5G\">'".as_bytes().to_vec(),
            profile_name: None,
            auth: WifiAuthKind::Wpa2Psk,
            password: Zeroizing::new("p&<>\"'w".into()),
        };
        let xml = build_wlan_profile_xml(&req).expect("profile xml");
        assert!(xml.contains("<name>A&amp;B &lt;&quot;5G&quot;&gt;&apos;</name>"));
        assert!(xml.contains("<keyMaterial>p&amp;&lt;&gt;&quot;&apos;w</keyMaterial>"));
        assert_eq!(xml.matches("<name>").count(), 2, "the structure is unchanged");
        let open = WifiConnectRequest { auth: WifiAuthKind::Open, ..req };
        assert!(!build_wlan_profile_xml(&open).expect("open").contains("keyMaterial"));
    }

    #[test]
    fn generates_zeroizing_profile_xml_with_exact_single_allocation() {
        let req = WifiConnectRequest {
            name: "Home&5G".into(),
            ssid: b"Home&5G".to_vec(),
            profile_name: None,
            auth: WifiAuthKind::Wpa3Sae,
            // Huge password with every XML-escapable char forces multi-hundred-byte output
            // that would have reallocated the old fixed 512B/len buffer!
            password: Zeroizing::new("&<>\"'".repeat(120)),
        };
        let xml = build_wlan_profile_xml(&req).expect("profile xml");
        assert_eq!(xml.len(), xml.capacity());
        assert!(xml.contains("<authentication>WPA3SAE</authentication>"));
        assert!(xml.contains("<name>Home&amp;5G</name>"));
        assert!(xml.contains("&amp;&lt;&gt;&quot;&apos;"));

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
            generation: 6,
            networks: Vec::new(),
            notice: String::new(),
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

#[cfg(test)]
mod live_tests {
    use super::*;

    /// Live WLAN: reads the current connection through an attached backend and detaches cleanly.
    #[test]
    #[ignore = "reads the machine's Wi-Fi adapter"]
    fn reads_the_current_connection() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut backend = Win32WifiBackend::default();
        backend.attach(tx);
        assert!(backend.client.is_some(), "WLAN client opened");
        let state = backend.read_state();
        // The network name stays out of the log; only its length is shown.
        println!(
            "available={} connected={} ssid_len={} signal={} generation={}",
            state.available,
            state.connected,
            state.ssid.len(),
            state.signal,
            state.generation
        );
        assert!(!state.connected || (state.signal > 0 && !state.ssid.is_empty()));
        backend.detach();
        assert!(backend.client.is_none() && backend.context.is_none());
    }
}
