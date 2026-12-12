//! Samsung Galaxy Buds model matching & Bluetooth HCI debounce controller
//! (`native/src/system/BudsModel.cpp`, `BudsWatcher.cpp`).

use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::dnd::DndState;

/// Default settle delay after HCI ACL connection before reading device name & battery (`BudsWatcher.cpp:100`).
pub const BUDS_SETTLE_DELAY: Duration = Duration::from_millis(400);

/// Matches Samsung Galaxy Buds model names in English and Korean (`BudsModel.cpp:7-10`).
pub fn is_buds_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    if lower.contains("버즈") {
        return true;
    }
    if let Some(idx) = lower.find("galaxy") {
        let tail = lower[idx + "galaxy".len()..].trim_start();
        if tail.starts_with("buds") {
            return true;
        }
    }
    let mut search = lower.as_str();
    while let Some(idx) = search.find("buds") {
        let after = search[idx + 4..].trim_start();
        let next_ok = after.starts_with(|c: char| c.is_ascii_digit())
            || ["pro", "live", "fe", "plus", "core", "on", "able"]
                .iter()
                .any(|kw| after.starts_with(kw));
        if next_ok {
            return true;
        }
        search = &search[idx + 4..];
    }
    false
}

/// Normalizes a device name to a canonical model key (`BudsModel.cpp:12-36`).
pub fn buds_model_name(name: &str) -> Option<&'static str> {
    let mut value: String = name
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_uppercase)
        .collect();

    let korean_replacements = [
        ("갤럭시", "GALAXY"),
        ("버즈", "BUDS"),
        ("프로", "PRO"),
        ("코어", "CORE"),
        ("라이브", "LIVE"),
        ("플러스", "PLUS"),
        ("BUDS온", "BUDSON"),
        ("BUDS에이블", "BUDSON"),
        ("BUDSABLE", "BUDSON"),
    ];
    for (from, to) in korean_replacements {
        if value.contains(from) {
            value = value.replace(from, to);
        }
    }

    let models = [
        ("BUDS4PRO", "Buds4Pro"),
        ("BUDS4", "Buds4"),
        ("BUDS3FE", "Buds3FE"),
        ("BUDS3PRO", "Buds3Pro"),
        ("BUDS3", "Buds3"),
        ("BUDS2PRO", "Buds2Pro"),
        ("BUDS2", "Buds2"),
        ("BUDSCORE", "BudsCore"),
        ("BUDSFE", "BudsFE"),
        ("BUDSLIVE", "BudsLive"),
        ("BUDSPRO", "BudsPro"),
        ("BUDSON", "BudsOn"),
        ("GALAXYBUDS", "Buds"),
    ];

    for (key, model) in models {
        if value.contains(key) {
            if key == "BUDSON" {
                let lower = name.to_lowercase();
                let valid = ["buds on", "budson", "buds able", "budsable", "버즈 온", "버즈온", "버즈 에이블", "버즈에이블"]
                    .iter()
                    .any(|pat| {
                        lower.find(pat).is_some_and(|at| {
                            let rest = &lower[at + pat.len()..];
                            rest.is_empty()
                                || rest.starts_with(|c: char| {
                                    c.is_whitespace() || matches!(c, '(' | '_' | '-')
                                })
                        })
                    });
                if !valid {
                    continue;
                }
            }
            return Some(model);
        }
    }
    None
}

/// Validates `DEV_BROADCAST_HANDLE::dbch_size` before reading trailing `HciEventInfo` payload
/// (`BudsWatcher.cpp:128-133` safety fix: ensures `dbch_size` covers fixed header + `HciEventInfo`).
pub fn validate_dev_broadcast_handle_len(dbch_size: u32, min_required_bytes: usize) -> bool {
    usize::try_from(dbch_size).is_ok_and(|sz| sz >= min_required_bytes)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudsConnectionNotice {
    pub address: u64,
    pub device_name: String,
    pub model: Option<&'static str>,
    pub detail: String,
}

/// Pure-state debounce coordinator replacing Win32 `SetTimer(400ms)` (`BudsWatcher.cpp:91-118`).
#[derive(Debug)]
pub struct BudsConnectionDebouncer {
    connected: HashSet<u64>,
    pending: Option<(u64, Instant)>,
    settle_delay: Duration,
}

impl Default for BudsConnectionDebouncer {
    fn default() -> Self {
        Self {
            connected: HashSet::new(),
            pending: None,
            settle_delay: BUDS_SETTLE_DELAY,
        }
    }
}

impl BudsConnectionDebouncer {
    pub fn on_hci_event(&mut self, address: u64, connects: bool, now: Instant) {
        if !connects {
            self.connected.remove(&address);
            if self.pending.is_some_and(|(a, _)| a == address) {
                self.pending = None;
            }
            return;
        }
        if self.connected.insert(address) {
            self.pending = Some((address, now + self.settle_delay));
        }
    }

    /// The address waiting to settle, once its time has come.
    pub fn pending_address(&self, now: Instant) -> Option<u64> {
        self.pending.filter(|(_, due)| now >= *due).map(|(a, _)| a)
    }

    pub fn clear_pending(&mut self) {
        self.pending = None;
    }

    pub fn take_ready(
        &mut self,
        now: Instant,
        device_name: &str,
        battery_pct: Option<u8>,
        dnd: &DndState,
        accepts_notifications: bool,
    ) -> Option<BudsConnectionNotice> {
        let (addr, due) = self.pending?;
        if now < due {
            return None;
        }
        self.pending = None;
        if !is_buds_name(device_name) || !dnd.available || dnd.enabled || !accepts_notifications {
            return None;
        }
        let detail = match battery_pct {
            Some(pct) => format!("연결됨 · 배터리 {pct}%"),
            None => "연결됨".to_owned(),
        };
        Some(BudsConnectionNotice {
            address: addr,
            device_name: device_name.to_owned(),
            model: buds_model_name(device_name),
            detail,
        })
    }
}

/// The watcher (`BudsWatcher`): a hidden top-level window (device-node changes are broadcast only to those) told of
/// the radio's ACL connections (`GUID_BLUETOOTH_HCI_EVENT`); a Buds device that connects is reported 400 ms later
/// with its battery, unless do-not-disturb or a full-screen app holds notifications. Events only: nothing is polled.
pub struct BudsWatcher {
    window: windows::Win32::Foundation::HWND,
}

mod watch {
    use std::cell::RefCell;

    use windows::Win32::Devices::Bluetooth::{BLUETOOTH_FIND_RADIO_PARAMS, BLUETOOTH_RADIO_INFO, BluetoothFindFirstRadio, BluetoothFindRadioClose, BluetoothGetRadioInfo};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        DBT_CUSTOMEVENT, DBT_DEVICEQUERYREMOVE, DBT_DEVICEREMOVECOMPLETE, DBT_DEVNODES_CHANGED, DBT_DEVTYP_HANDLE, DEV_BROADCAST_HANDLE, DEV_BROADCAST_HDR, DefWindowProcW,
        DEVICE_NOTIFY_WINDOW_HANDLE, HDEVNOTIFY, KillTimer, RegisterDeviceNotificationW, SetTimer, UnregisterDeviceNotification, WM_DEVICECHANGE, WM_TIMER,
    };

    use super::{BudsConnectionDebouncer, BudsConnectionNotice, validate_dev_broadcast_handle_len};

    /// `GUID_BLUETOOTH_HCI_EVENT` (bthdef.h).
    const HCI_EVENT: windows::core::GUID = windows::core::GUID::from_u128(0xfc240062_1541_49be_b463_84c4dcd7bf7f);
    const SETTLE: usize = 1;

    /// `BTH_HCI_EVENT_INFO`.
    #[repr(C)]
    struct HciEventInfo {
        address: u64,
        connection_type: u8,
        connected: u8,
    }

    #[derive(Default)]
    pub(super) struct State {
        pub radio: Option<HANDLE>,
        pub notification: Option<HDEVNOTIFY>,
        pub debounce: BudsConnectionDebouncer,
        pub ready: Vec<BudsConnectionNotice>,
    }

    thread_local! {
        pub(super) static STATE: RefCell<State> = RefCell::new(State::default());
    }

    /// Registers for the radio's connection events (again after the radio came back).
    pub(super) fn register(window: HWND) {
        unregister();
        // The devices connected now are not news.
        for peer in crate::bluetooth::connected_addresses() {
            STATE.with(|s| s.borrow_mut().debounce.on_hci_event(peer, true, std::time::Instant::now() - std::time::Duration::from_secs(3600)));
        }
        STATE.with(|s| s.borrow_mut().debounce.clear_pending());
        let search = BLUETOOTH_FIND_RADIO_PARAMS { dwSize: size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32 };
        let mut radio = HANDLE::default();
        // SAFETY: finds the first radio (kept open for the registration, closed in `unregister`).
        let Ok(find) = (unsafe { BluetoothFindFirstRadio(&search, &mut radio) }) else { return };
        // SAFETY: closes the find handle only.
        let _ = unsafe { BluetoothFindRadioClose(find) };
        let mut filter = DEV_BROADCAST_HANDLE {
            dbch_size: size_of::<DEV_BROADCAST_HANDLE>() as u32,
            dbch_devicetype: DBT_DEVTYP_HANDLE.0,
            dbch_handle: radio,
            dbch_eventguid: HCI_EVENT,
            ..Default::default()
        };
        // SAFETY: the filter is read during the call; the window outlives the registration.
        let notification = unsafe { RegisterDeviceNotificationW(HANDLE(window.0), (&mut filter as *mut DEV_BROADCAST_HANDLE).cast(), DEVICE_NOTIFY_WINDOW_HANDLE) }.ok();
        tracing::debug!(watching = notification.is_some(), "Buds connections");
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            (s.radio, s.notification) = (Some(radio), notification);
        });
    }

    pub(super) fn unregister() {
        let (radio, notification) = STATE.with(|s| {
            let mut s = s.borrow_mut();
            (s.radio.take(), s.notification.take())
        });
        // SAFETY: ends the registration and closes the radio opened in `register`.
        unsafe {
            if let Some(n) = notification {
                let _ = UnregisterDeviceNotification(n);
            }
            if let Some(r) = radio {
                let _ = CloseHandle(r);
            }
        }
    }

    pub(super) unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if message == WM_TIMER && w.0 == SETTLE {
            // SAFETY: the window's own timer.
            let _ = unsafe { KillTimer(Some(window), SETTLE) };
            super::report();
            return LRESULT(0);
        }
        if message == WM_DEVICECHANGE {
            if w.0 == DBT_CUSTOMEVENT as usize && l.0 != 0 {
                // SAFETY: Windows passes a DEV_BROADCAST_HDR; its size is checked before the handle form is read.
                let header = unsafe { &*(l.0 as *const DEV_BROADCAST_HANDLE) };
                let needed = std::mem::offset_of!(DEV_BROADCAST_HANDLE, dbch_data) + size_of::<HciEventInfo>();
                if header.dbch_devicetype == DBT_DEVTYP_HANDLE.0 && header.dbch_eventguid == HCI_EVENT && validate_dev_broadcast_handle_len(header.dbch_size, needed) {
                    // SAFETY: the size covers the event's data after the header.
                    let info = unsafe { &*(header.dbch_data.as_ptr() as *const HciEventInfo) };
                    let _ = info.connection_type;
                    let connects = info.connected != 0;
                    STATE.with(|s| s.borrow_mut().debounce.on_hci_event(info.address, connects, std::time::Instant::now()));
                    if connects {
                        // SAFETY: a timer on this window.
                        unsafe { SetTimer(Some(window), SETTLE, 400, None) };
                    }
                }
            } else if w.0 == DBT_DEVNODES_CHANGED as usize {
                // A radio that went away or came back: registered again only when there is none or it no longer answers.
                let radio = STATE.with(|s| s.borrow().radio);
                let mut info = BLUETOOTH_RADIO_INFO { dwSize: size_of::<BLUETOOTH_RADIO_INFO>() as u32, ..Default::default() };
                // SAFETY: a query on the open radio.
                if radio.is_none_or(|r| unsafe { BluetoothGetRadioInfo(r, &mut info) } != 0) {
                    register(window);
                }
            } else if (w.0 == DBT_DEVICEQUERYREMOVE as usize || w.0 == DBT_DEVICEREMOVECOMPLETE as usize) && l.0 != 0 {
                // SAFETY: Windows passes a DEV_BROADCAST_HDR.
                let header = unsafe { &*(l.0 as *const DEV_BROADCAST_HDR) };
                if header.dbch_devicetype == DBT_DEVTYP_HANDLE {
                    unregister();
                }
            }
            return LRESULT(1);
        }
        // SAFETY: default handling for everything else.
        unsafe { DefWindowProcW(window, message, w, l) }
    }
}

/// The settled connection: a paired, connected Buds device, its battery, and whether notifications may show now.
fn report() {
    use windows::Win32::UI::Shell::{QUNS_ACCEPTS_NOTIFICATIONS, SHQueryUserNotificationState};
    let now = Instant::now();
    let pending = watch::STATE.with(|s| s.borrow().debounce.pending_address(now));
    let Some(address) = pending else { return };
    let Some(name) = crate::bluetooth::connected_paired_name(address) else {
        watch::STATE.with(|s| s.borrow_mut().debounce.clear_pending());
        return;
    };
    let dnd = crate::dnd::DndBackend::read_state(&mut crate::dnd::QuietHoursDndBackend::default());
    // SAFETY: a plain state query.
    let accepts = unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| s == QUNS_ACCEPTS_NOTIFICATIONS);
    let battery = is_buds_name(&name).then(|| crate::bluetooth::device_battery(&name)).flatten();
    let notice = watch::STATE.with(|s| s.borrow_mut().debounce.take_ready(now, &name, battery, &dnd, accepts));
    if let Some(notice) = notice {
        tracing::debug!("Buds connected");
        watch::STATE.with(|s| s.borrow_mut().ready.push(notice));
    }
}

impl BudsWatcher {
    /// Starts watching on this thread (its window and the notices live here); `None` without a window.
    pub fn start() -> Option<Self> {
        use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, RegisterClassW, WINDOW_EX_STYLE, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP};
        let class = windows::core::w!("OneTaskBarNativeBuds");
        // SAFETY: registers this module's class (once; a second time fails harmlessly) and makes its hidden window.
        let window = unsafe {
            let module = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok()?;
            let kind = WNDCLASSW { lpfnWndProc: Some(watch::procedure), hInstance: module.into(), lpszClassName: class, ..Default::default() };
            RegisterClassW(&kind);
            CreateWindowExW(WS_EX_TOOLWINDOW | WINDOW_EX_STYLE(0), class, windows::core::w!(""), WS_POPUP, 0, 0, 0, 0, None, None, Some(module.into()), None).ok()?
        };
        watch::register(window);
        Some(Self { window })
    }

    /// The Buds connections settled since the last look.
    pub fn take_connected(&self) -> Vec<BudsConnectionNotice> {
        watch::STATE.with(|s| std::mem::take(&mut s.borrow_mut().ready))
    }
}

impl Drop for BudsWatcher {
    fn drop(&mut self) {
        watch::unregister();
        // SAFETY: the watcher's own window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.window) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_english_and_korean_buds_models_and_debounces_400ms() {
        assert!(is_buds_name("갤럭시 버즈3 프로 (A1B2)"));
        assert_eq!(buds_model_name("Galaxy Buds3 Pro"), Some("Buds3Pro"));
        assert_eq!(buds_model_name("갤럭시 버즈2 프로"), Some("Buds2Pro"));
        assert!(!is_buds_name("Sony WH-1000XM5"));

        assert!(!validate_dev_broadcast_handle_len(12, 48));
        assert!(validate_dev_broadcast_handle_len(48, 48));

        let t0 = Instant::now();
        let mut debouncer = BudsConnectionDebouncer::default();
        debouncer.on_hci_event(0x1122_3344_5566, true, t0);

        let dnd_ok = DndState {
            available: true,
            enabled: false,
            automatic: false,
            active_profile: "Off".into(),
        };
        assert!(
            debouncer
                .take_ready(t0 + Duration::from_millis(200), "Galaxy Buds3 Pro", Some(85), &dnd_ok, true)
                .is_none()
        );
        let notice = debouncer
            .take_ready(t0 + Duration::from_millis(450), "Galaxy Buds3 Pro", Some(85), &dnd_ok, true)
            .expect("settled notice");
        assert_eq!(notice.model, Some("Buds3Pro"));
        assert!(notice.detail.contains("85%"));
    }
}
