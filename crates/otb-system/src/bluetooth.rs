//! The Bluetooth page's devices (`native/src/system/BluetoothDevices.cpp`, C# WirelessScan.Bluetooth, BluetoothLink,
//! BluetoothOperations) through the Win32 Bluetooth API: the registered devices with their connection, a short
//! inquiry for new ones, and the Low Energy devices Windows has (`DeviceLevels.cpp` LowEnergyDevices). Every call
//! blocks: run them on a worker thread.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Devices::Bluetooth::{
    AUTHENTICATION_REQUIREMENTS, BLUETOOTH_ADDRESS, BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BLUETOOTH_FIND_RADIO_PARAMS,
    BLUETOOTH_SERVICE_DISABLE, BLUETOOTH_SERVICE_ENABLE, BluetoothAuthenticateDeviceEx, BluetoothFindDeviceClose, BluetoothFindFirstDevice,
    BluetoothFindFirstRadio, BluetoothFindNextDevice, BluetoothFindNextRadio, BluetoothFindRadioClose, BluetoothGetDeviceInfo,
    BluetoothRemoveDevice, BluetoothSetServiceState,
};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT, CM_Get_Child, CM_Get_DevNode_PropertyW, CM_Get_DevNode_Status,
    CM_Get_Device_ID_ListW, CM_Get_Device_ID_List_SizeW, CM_Get_Sibling, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CR_BUFFER_SMALL,
    CR_SUCCESS, DN_STARTED,
};
use windows::Win32::Devices::Properties::{DEVPROP_TYPE_BOOLEAN, DEVPROPTYPE};
use windows::Win32::Foundation::{CloseHandle, DEVPROPKEY, ERROR_CANCELLED, ERROR_SUCCESS, HANDLE, HWND};
use windows::core::{GUID, PCWSTR};

/// A device on the Bluetooth page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BluetoothPeer {
    pub name: String,
    pub address: u64,
    pub paired: bool,
    pub connected: bool,
    /// A named glyph (`BluetoothPeer.Icon`).
    pub icon: &'static str,
}

impl BluetoothPeer {
    /// `BluetoothPeer.State`.
    pub fn state(&self) -> String {
        otb_i18n::t(if self.connected {
            "연결됨"
        } else if self.paired {
            "등록됨 · 연결 안 됨"
        } else {
            "새 기기 · 페어링 가능"
        })
    }
}

/// The icon from the class of device (major 1 computer, 2 phone, 4 audio, 5 peripheral).
fn icon_for_class(cod: u32) -> &'static str {
    let (major, minor) = ((cod >> 8) & 0x1F, (cod >> 2) & 0x3F);
    match major {
        1 => "computer",
        2 => "phone",
        4 if matches!(minor, 1 | 2 | 6) => "headphones",
        4 if minor == 4 => "microphone",
        4 => "volume",
        5 if minor & 32 != 0 => "mouse",
        5 if minor & 16 != 0 => "keyboard",
        _ => "bluetooth",
    }
}

/// The kind a device's name says (`Widgets.cpp` FromName), else `fallback`.
// ponytail: the C++ regexes as word and substring tests; a device the regex caught by an odd spelling may fall back.
fn from_name(name: &str, fallback: &'static str) -> &'static str {
    let lower = name.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let has = |parts: &[&str]| parts.iter().any(|p| lower.contains(p));
    let word = |parts: &[&str]| words.iter().any(|w| parts.contains(w));
    // A word made of a prefix and a digit run ("fit3", "qc45").
    let numbered = |prefix: &str| words.iter().any(|w| w.strip_prefix(prefix).is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit())));
    // "galaxy s24", "galaxy z 5": the model letter, then digits.
    let galaxy = lower.split("galaxy ").skip(1).any(|rest| {
        let rest = rest.strip_prefix("note").or_else(|| rest.strip_prefix(['s', 'z', 'a', 'm']));
        rest.is_some_and(|r| r.trim_start().starts_with(|c: char| c.is_ascii_digit()))
    });
    let samsung_model = words.windows(2).any(|w| w[0] == "sm" && w[1].len() >= 2 && w[1].as_bytes()[1].is_ascii_digit());
    if lower.trim().is_empty() {
        return fallback;
    }
    if has(&["buds", "airpods", "earbud", "earphone", "in-ear", "inear", "이어폰", "이어버드", "버즈", "wf-", "ear ("]) || word(&["ear", "tws", "pods"]) {
        return "earbuds";
    }
    if has(&["watch", "gear s", "garmin", "amazfit", "mi band"]) || word(&["band"]) || numbered("fit") {
        return "watch";
    }
    if has(&["galaxy tab", "ipad"]) || word(&["tab"]) {
        return "tablet";
    }
    if galaxy || has(&["iphone", "phone", "z flip", "z fold", "zflip", "zfold"]) || numbered("pixel") || samsung_model {
        return "phone";
    }
    if has(&["headset", "headphone", "wh-"]) || word(&["bose", "jbl", "sennheiser", "momentum", "beats", "steelseries", "arctis", "hyperx"]) || numbered("qc") {
        return "headphones";
    }
    if has(&["keyboard", "키보드"]) || word(&["keys"]) {
        return "keyboard";
    }
    if has(&["mouse", "mx master", "mx anywhere", "마우스"]) {
        return "mouse";
    }
    if has(&["controller", "dualsense", "dualshock", "xbox", "gamepad", "joycon", "joy-con", "pro controller"]) {
        return "gamepad";
    }
    fallback
}

/// `RefineDeviceIcon`: a generic icon gives way to the name's; buds are earbuds even when their class says
/// headphones.
pub fn refine_icon(icon: &'static str, name: &str) -> &'static str {
    match icon {
        "" | "bluetooth" | "volume" | "devices" => from_name(name, if icon.is_empty() { "bluetooth" } else { icon }),
        "headphones" | "microphone" if from_name(name, "") == "earbuds" => "earbuds",
        _ => icon,
    }
}

/// A dual-mode device answers twice (its classic and its "LE" address): the key without the LE mark, spaces and case.
fn plain(name: &str) -> String {
    let name = name.strip_prefix("LE-").or_else(|| name.strip_prefix("LE ")).filter(|_| name.len() > 3).unwrap_or(name);
    name.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_uppercase).collect()
}

/// One entry per name (the connected, else registered, else shorter-named one), registered first, then connected,
/// then by name (`ScanBluetooth`).
fn merge(found: impl IntoIterator<Item = BluetoothPeer>) -> Vec<BluetoothPeer> {
    let mut by_name: BTreeMap<String, BluetoothPeer> = BTreeMap::new();
    for mut peer in found {
        let key = plain(&peer.name);
        match by_name.get(&key) {
            None => {
                by_name.insert(key, peer);
            }
            Some(kept) => {
                let better = (peer.connected && !kept.connected)
                    || (peer.connected == kept.connected && peer.paired && !kept.paired)
                    || (peer.connected == kept.connected && peer.paired == kept.paired && peer.name.len() < kept.name.len());
                if better {
                    if peer.icon == "bluetooth" {
                        peer.icon = kept.icon;
                    }
                    by_name.insert(key, peer);
                }
            }
        }
    }
    let mut devices: Vec<BluetoothPeer> = by_name.into_values().collect();
    devices.sort_by(|a, b| b.paired.cmp(&a.paired).then(b.connected.cmp(&a.connected)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    devices
}

fn wide_text(chars: &[u16]) -> String {
    let length = chars.iter().position(|&c| c == 0).unwrap_or(chars.len());
    String::from_utf16_lossy(&chars[..length])
}

/// The classic devices Windows remembers or (with an inquiry of `multiplier` x 1.28 s) finds.
fn collect(found: &mut BTreeMap<u64, BluetoothPeer>, inquiry: bool, multiplier: u8) {
    let search = BLUETOOTH_DEVICE_SEARCH_PARAMS {
        dwSize: size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
        fReturnAuthenticated: true.into(),
        fReturnRemembered: true.into(),
        fReturnUnknown: inquiry.into(),
        fReturnConnected: true.into(),
        fIssueInquiry: inquiry.into(),
        cTimeoutMultiplier: multiplier,
        hRadio: HANDLE::default(),
    };
    let fresh = || BLUETOOTH_DEVICE_INFO { dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32, ..Default::default() };
    let mut info = fresh();
    // SAFETY: the search walks devices into `info` (sized); the find handle is closed.
    unsafe {
        let Ok(find) = BluetoothFindFirstDevice(&search, &mut info) else { return };
        loop {
            let name = wide_text(&info.szName);
            if !name.is_empty() {
                let address = info.Address.Anonymous.ullLong;
                let peer = BluetoothPeer {
                    icon: refine_icon(icon_for_class(info.ulClassofDevice), &name),
                    name,
                    address,
                    paired: info.fAuthenticated.as_bool() || info.fRemembered.as_bool(),
                    connected: info.fConnected.as_bool(),
                };
                if found.get(&address).is_none_or(|held| !held.paired) {
                    found.insert(address, peer);
                }
            }
            info = fresh();
            if BluetoothFindNextDevice(find, &mut info).is_err() {
                break;
            }
        }
        let _ = BluetoothFindDeviceClose(find);
    }
}

/// `DEVPKEY_Device_FriendlyName` and `DEVPKEY_Device_DeviceDesc`.
const FRIENDLY_NAME: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
const DESCRIPTION: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 2 };
/// Whether the device is connected now (what the Settings app shows).
const CONNECTED: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0x83DA6326_97A6_4088_9453_A1923F573B29), pid: 15 };

fn node_text(instance: u32, key: &DEVPROPKEY) -> String {
    let mut kind = DEVPROPTYPE::default();
    let mut size = 0u32;
    // SAFETY: asks the size, then reads into a buffer of that many bytes.
    unsafe {
        if CM_Get_DevNode_PropertyW(instance, key, &mut kind, None, &mut size, 0) != CR_BUFFER_SMALL || size < 2 {
            return String::new();
        }
        let mut text = vec![0u16; size as usize / 2];
        if CM_Get_DevNode_PropertyW(instance, key, &mut kind, Some(text.as_mut_ptr().cast()), &mut size, 0) != CR_SUCCESS {
            return String::new();
        }
        wide_text(&text)
    }
}

/// Connected per Windows' property; when Windows does not say, a started child node (its HID part) counts.
fn node_connected(instance: u32) -> bool {
    let mut kind = DEVPROPTYPE::default();
    let mut value = [0u8; 4];
    let mut length = value.len() as u32;
    // SAFETY: reads a property into a 4-byte buffer, then walks the child nodes.
    unsafe {
        if CM_Get_DevNode_PropertyW(instance, &CONNECTED, &mut kind, Some(value.as_mut_ptr()), &mut length, 0) == CR_SUCCESS && kind == DEVPROP_TYPE_BOOLEAN && length >= 1 {
            return value[0] != 0;
        }
        let mut child = 0u32;
        if CM_Get_Child(&mut child, instance, 0) != CR_SUCCESS {
            return false;
        }
        loop {
            let (mut status, mut problem) = (Default::default(), Default::default());
            if CM_Get_DevNode_Status(&mut status, &mut problem, child, 0) == CR_SUCCESS && (status & DN_STARTED).0 != 0 && problem.0 == 0 {
                return true;
            }
            if CM_Get_Sibling(&mut child, child, 0) != CR_SUCCESS {
                return false;
            }
        }
    }
}

/// The Bluetooth address in a device instance id: the last run of exactly 12 hex digits; 0 when there is none.
fn address_in(id: &str) -> u64 {
    id.split(|c: char| !c.is_ascii_hexdigit()).filter(|run| run.len() == 12).filter_map(|run| u64::from_str_radix(run, 16).ok()).next_back().unwrap_or(0)
}

/// The Low Energy devices Windows has (mice, keyboards, pens) that the classic search never lists.
fn low_energy() -> Vec<BluetoothPeer> {
    let mut devices = Vec::new();
    let filter = windows::core::w!("BTHLE");
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    let mut size = 0u32;
    // SAFETY: the id list is read into a buffer of the size Windows gave; each id is NUL-terminated in it.
    unsafe {
        if CM_Get_Device_ID_List_SizeW(&mut size, filter, flags) != CR_SUCCESS || !(2..=262_144).contains(&size) {
            return devices;
        }
        let mut buffer = vec![0u16; size as usize];
        if CM_Get_Device_ID_ListW(filter, &mut buffer, flags) != CR_SUCCESS {
            return devices;
        }
        for id in buffer.split(|&c| c == 0).filter(|id| !id.is_empty()).take(256) {
            let text = String::from_utf16_lossy(id);
            // The device itself (BTHLE\DEV_<address>\...), not its services.
            if !text.to_ascii_uppercase().starts_with("BTHLE\\DEV_") {
                continue;
            }
            let mut wide: Vec<u16> = id.to_vec();
            wide.push(0);
            let mut instance = 0u32;
            if CM_Locate_DevNodeW(&mut instance, PCWSTR(wide.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS {
                continue;
            }
            let mut name = node_text(instance, &FRIENDLY_NAME);
            if name.is_empty() {
                name = node_text(instance, &DESCRIPTION);
            }
            if name.is_empty() {
                continue;
            }
            devices.push(BluetoothPeer { icon: refine_icon("bluetooth", &name), address: address_in(&text), connected: node_connected(instance), paired: true, name });
        }
    }
    devices
}

/// The paired devices connected now (the watcher's starting point).
pub fn connected_addresses() -> Vec<u64> {
    let mut found = BTreeMap::new();
    collect(&mut found, false, 0);
    found.into_values().filter(|p| p.connected).map(|p| p.address).collect()
}

/// The name of the device at `address` when it is paired and connected.
pub fn connected_paired_name(address: u64) -> Option<String> {
    let mut info = BLUETOOTH_DEVICE_INFO { dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32, Address: BLUETOOTH_ADDRESS { Anonymous: windows::Win32::Devices::Bluetooth::BLUETOOTH_ADDRESS_0 { ullLong: address } }, ..Default::default() };
    // SAFETY: a device query by address into a sized block.
    let found = unsafe { BluetoothGetDeviceInfo(None, &mut info) } == ERROR_SUCCESS.0;
    (found && (info.fAuthenticated.as_bool() || info.fRemembered.as_bool()) && info.fConnected.as_bool()).then(|| wide_text(&info.szName))
}

/// `DEVPKEY_Bluetooth_Battery` on a device node.
const BATTERY: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5), pid: 2 };

/// The battery Windows reports for the connected device called `name` (its BTHENUM / BTHLE nodes, matched by name
/// as `BudsDeviceData.Battery` does): 0-100, `None` when no node says.
pub fn device_battery(name: &str) -> Option<u8> {
    let wanted = plain(name);
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    for filter in [windows::core::w!("BTHLE"), windows::core::w!("BTHENUM")] {
        let mut size = 0u32;
        // SAFETY: the id list is read into a buffer of the size Windows gave; each id is NUL-terminated in it.
        unsafe {
            if CM_Get_Device_ID_List_SizeW(&mut size, filter, flags) != CR_SUCCESS || !(2..=262_144).contains(&size) {
                continue;
            }
            let mut buffer = vec![0u16; size as usize];
            if CM_Get_Device_ID_ListW(filter, &mut buffer, flags) != CR_SUCCESS {
                continue;
            }
            for id in buffer.split(|&c| c == 0).filter(|id| !id.is_empty()).take(256) {
                let mut wide: Vec<u16> = id.to_vec();
                wide.push(0);
                let mut instance = 0u32;
                if CM_Locate_DevNodeW(&mut instance, PCWSTR(wide.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS {
                    continue;
                }
                let mut kind = DEVPROPTYPE::default();
                let mut value = [0u8; 8];
                let mut length = value.len() as u32;
                if CM_Get_DevNode_PropertyW(instance, &BATTERY, &mut kind, Some(value.as_mut_ptr()), &mut length, 0) != CR_SUCCESS || length == 0 {
                    continue;
                }
                let percent = if length >= 4 { i32::from_le_bytes([value[0], value[1], value[2], value[3]]) } else { i32::from(value[0]) };
                let mut node = node_text(instance, &FRIENDLY_NAME);
                if node.is_empty() {
                    node = node_text(instance, &DESCRIPTION);
                }
                if (0..=100).contains(&percent) && plain(&node) == wanted {
                    return Some(percent as u8);
                }
            }
        }
    }
    None
}

/// Every radio's handle, each closed after `body`.
fn each_radio(mut body: impl FnMut(HANDLE)) -> bool {
    let search = BLUETOOTH_FIND_RADIO_PARAMS { dwSize: size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32 };
    let mut radio = HANDLE::default();
    // SAFETY: walks the radios; every handle and the find handle are closed.
    unsafe {
        let Ok(find) = BluetoothFindFirstRadio(&search, &mut radio) else { return false };
        loop {
            body(radio);
            let _ = CloseHandle(radio);
            if BluetoothFindNextRadio(find, &mut radio).is_err() {
                break;
            }
        }
        let _ = BluetoothFindRadioClose(find);
    }
    true
}

/// The devices (registered first, then connected, then by name) and a notice when the search could not start.
pub fn scan(cancel: &AtomicBool) -> (Vec<BluetoothPeer>, String) {
    if !each_radio(|_| {}) {
        return (Vec::new(), otb_i18n::t("블루투스 검색을 시작하지 못했습니다. 장치 상태를 확인해 주세요."));
    }
    let mut found = BTreeMap::new();
    collect(&mut found, false, 0);
    // A 3 x 1.28 s inquiry, about as long as the C# watcher's 4.5 s.
    if !cancel.load(Ordering::Acquire) {
        collect(&mut found, true, 3);
    }
    let mut extra = 0u64;
    for mut device in low_energy() {
        if device.address == 0 {
            device.address = 0xFE00_0000_0000 | (found.len() as u64 + extra);
            extra += 1;
        }
        match found.get_mut(&device.address) {
            None => {
                found.insert(device.address, device);
            }
            Some(held) => held.connected |= device.connected,
        }
    }
    (merge(found.into_values()), String::new())
}

/// The A2DP sink, hands-free, headset and HID services `BluetoothLink` switches.
const SERVICES: [GUID; 4] = [
    GUID::from_u128(0x0000110B_0000_1000_8000_00805F9B34FB),
    GUID::from_u128(0x0000111E_0000_1000_8000_00805F9B34FB),
    GUID::from_u128(0x00001108_0000_1000_8000_00805F9B34FB),
    GUID::from_u128(0x00001124_0000_1000_8000_00805F9B34FB),
];

/// `BluetoothLink.Set`: switching a service off ends the link; switching it on again lets the device connect when it
/// next can. Returns the status text.
pub fn set_link(address: u64, connect: bool) -> String {
    let mut any = false;
    each_radio(|radio| {
        let mut info = BLUETOOTH_DEVICE_INFO { dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32, Address: BLUETOOTH_ADDRESS { Anonymous: windows::Win32::Devices::Bluetooth::BLUETOOTH_ADDRESS_0 { ullLong: address } }, ..Default::default() };
        // SAFETY: device info and service switches on a live radio handle.
        unsafe {
            if BluetoothGetDeviceInfo(Some(radio), &mut info) != ERROR_SUCCESS.0 {
                return;
            }
            for service in &SERVICES {
                if connect {
                    BluetoothSetServiceState(Some(radio), &info, service, BLUETOOTH_SERVICE_DISABLE);
                    std::thread::sleep(std::time::Duration::from_millis(120));
                    any |= BluetoothSetServiceState(Some(radio), &info, service, BLUETOOTH_SERVICE_ENABLE) == ERROR_SUCCESS.0;
                } else {
                    any |= BluetoothSetServiceState(Some(radio), &info, service, BLUETOOTH_SERVICE_DISABLE) == ERROR_SUCCESS.0;
                }
            }
            if !connect {
                std::thread::sleep(std::time::Duration::from_millis(700));
                for service in &SERVICES {
                    BluetoothSetServiceState(Some(radio), &info, service, BLUETOOTH_SERVICE_ENABLE);
                }
            }
        }
    });
    otb_i18n::t(match (any, connect) {
        (true, true) => "연결했습니다",
        (true, false) => "연결을 끊었습니다",
        (false, true) => "연결하지 못했습니다. 기기가 켜져 있고 가까이 있는지 확인해 주세요.",
        (false, false) => "연결을 끊지 못했습니다.",
    })
}

/// How a pairing or removal ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairOutcome {
    Paired,
    Unpaired,
    Canceled,
    Failed,
}

/// `BluetoothOperations.Pair`: pairs a new device (Windows asks for the code over `owner`) or removes a registered
/// one.
pub fn pair(address: u64, paired: bool, owner: HWND) -> PairOutcome {
    let target = BLUETOOTH_ADDRESS { Anonymous: windows::Win32::Devices::Bluetooth::BLUETOOTH_ADDRESS_0 { ullLong: address } };
    if paired {
        // SAFETY: removes the device by its address.
        return if unsafe { BluetoothRemoveDevice(&target) } == ERROR_SUCCESS.0 { PairOutcome::Unpaired } else { PairOutcome::Failed };
    }
    let mut info = BLUETOOTH_DEVICE_INFO { dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32, Address: target, ..Default::default() };
    // SAFETY: Windows' pairing dialog over the owner window; blocks until it ends.
    let result = unsafe { BluetoothAuthenticateDeviceEx(Some(owner), None, &mut info, None, AUTHENTICATION_REQUIREMENTS(0)) };
    match result {
        r if r == ERROR_SUCCESS.0 => PairOutcome::Paired,
        r if r == ERROR_CANCELLED.0 => PairOutcome::Canceled,
        _ => PairOutcome::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(name: &str, address: u64, paired: bool, connected: bool, icon: &'static str) -> BluetoothPeer {
        BluetoothPeer { name: name.into(), address, paired, connected, icon }
    }

    /// Reads the radio's devices and runs an inquiry; links, pairs and removes nothing.
    #[test]
    #[ignore = "live Bluetooth (read-only)"]
    fn live_scan_readonly() {
        let (devices, notice) = scan(&AtomicBool::new(false));
        println!("{} devices; notice {notice:?}", devices.len());
    }

    #[test]
    fn names_and_classes_give_the_icon() {
        assert_eq!(icon_for_class(0x240404), "headphones");
        assert_eq!(icon_for_class(0x5A020C), "phone");
        assert_eq!(icon_for_class(0x002580), "mouse");
        assert_eq!(refine_icon("headphones", "Galaxy Buds4 Pro"), "earbuds", "buds without a word break");
        assert_eq!(refine_icon("bluetooth", "Galaxy Watch6"), "watch");
        assert_eq!(refine_icon("bluetooth", "Galaxy S24 Ultra"), "phone");
        assert_eq!(refine_icon("bluetooth", "Galaxy Tab S9"), "tablet");
        assert_eq!(refine_icon("bluetooth", "MX Master 3S"), "mouse");
        assert_eq!(refine_icon("bluetooth", "WH-1000XM5"), "headphones");
        assert_eq!(refine_icon("bluetooth", "Xbox Wireless Controller"), "gamepad");
        assert_eq!(refine_icon("computer", "My Laptop"), "computer", "a specific class stays");
        assert_eq!(refine_icon("bluetooth", "Unknown thing"), "bluetooth");
    }

    #[test]
    fn a_dual_mode_device_shows_once_and_the_list_is_ordered() {
        let devices = merge([
            peer("Galaxy Buds2 Pro", 1, true, false, "earbuds"),
            peer("LE-Galaxy Buds2 Pro", 2, true, true, "bluetooth"),
            peer("Speaker", 3, false, false, "volume"),
            peer("keyboard", 4, true, false, "keyboard"),
        ]);
        let names: Vec<_> = devices.iter().map(|d| (d.name.as_str(), d.connected, d.icon)).collect();
        assert_eq!(names, [("LE-Galaxy Buds2 Pro", true, "earbuds"), ("keyboard", false, "keyboard"), ("Speaker", false, "volume")]);
        assert_eq!(address_in("BTHLE\\DEV_A1B2C3D4E5F6\\7&123"), 0xA1B2C3D4E5F6);
        assert_eq!(address_in("BTHENUM\\{0000110b}_LOCALMFG&0002\\7&2&A1B2C3D4E5F6_C00000000"), 0xA1B2C3D4E5F6);
    }
}
