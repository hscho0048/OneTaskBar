//! The quick settings pages (`native/src/launcher/DetailPanel.cpp`, C# DetailWindow, UI 9.5 non-Dex): a 380 x 540
//! glass panel where quick settings was, with a back key, the page's name (21 semibold) and the rescan key over a
//! scrolled list, and a status line under it.
//!
//! - Sound: the output in use as a card with its volume and mute, the other outputs to switch to (Windows' default
//!   for every role), "앱별 음량  ›".
//! - Wi-Fi: the radio key, then the networks (connected first, then by signal). A connected, open or saved network
//!   goes at once (the connected one disconnects); a new secured one asks its password in a card above the list.
//!   The password field is masked, never copied, typed into room made once and zeroed after the attempt and when
//!   the page leaves; the passphrase reaches Windows only in a zeroed-on-drop profile and is never logged.
//!
//! - Bluetooth: the radio key, then the registered devices and the new ones found by a short inquiry. A registered
//!   device connects (or, connected, disconnects) by switching its audio and input services; a new one pairs through
//!   Windows' own code dialog; a right click on a registered one opens Windows' Bluetooth page (where it can be
//!   removed).
//!
//! - Power: the battery card and whether it charges, the three Windows performance modes and the power plans,
//!   read again when Windows reports a change of power source, charge, plan or effective mode (every second only
//!   on a Windows without the mode notice).
//!
//! ponytail: the registered device's own menu (manage, remove with a question) comes with the panels' menu host;
//! the Samsung performance modes and the battery's charge rate in watts (with the Samsung key), the desktop draw
//! estimate, the per-app volumes, the instant hotspot row, the sound page's own wash and the media
//! row come in the next slices.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use otb_core::{Color, Point, Rect};
use otb_system::audio::{AudioCommand, AudioState};
use otb_system::bluetooth::{BluetoothPeer, PairOutcome};
use otb_system::wifi::{WifiAuthKind, WifiCommand, WifiConnectRequest, WifiState};
use otb_widgets::TextField;
use otb_widgets::text::TextAlign;
use otb_winrt::radios::{RadioCommand, RadioKind, RadioState};
use otb_winrt::service::Subscription;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL};
use windows::core::Result as WinResult;
use zeroize::Zeroizing;

use crate::QuickServices;
use crate::panel::{Painter, PanelContent, Placing, now_ms};

const WIDTH: f32 = 380.0;
const HEIGHT: f32 = 540.0;
pub const RADIUS: f32 = 30.0;
const MARGIN: f32 = 20.0;
const HEADER: f32 = 44.0;
const HEADER_GAP: f32 = 12.0;
/// How long a Wi-Fi scan is waited for (`ScanWifi`'s 4.5 s).
const SCAN_WAIT: Duration = Duration::from_millis(4500);
/// A WPA passphrase is at most 63 characters.
const PASSWORD_LIMIT: usize = 63;

const BACK: i32 = 1;
const RESCAN: i32 = 2;
const RADIO: i32 = 3;
const PASSWORD_BOX: i32 = 5;
const PASSWORD_CONNECT: i32 = 6;
const MUTE: i32 = 9;
const APP_VOLUMES: i32 = 11;
const ROWS: i32 = 100;
const OUTPUTS: i32 = 300;
const PEERS: i32 = 500;
const MODES: i32 = 700;
const PLANS: i32 = 800;

type AudioSub = Subscription<AudioState, AudioCommand, otb_system::audio::AudioWorkerDriver<otb_system::Win32AudioBackend>>;
type WifiSub = Subscription<WifiState, WifiCommand, otb_system::wifi::WifiWorkerDriver<otb_system::wifi::Win32WifiBackend>>;
type RadioSub = Subscription<RadioState, RadioCommand, otb_winrt::radios::RadioWorkerDriver<otb_winrt::radios::WinRtRadioBackend>>;

/// Which page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Sound,
    Wifi,
    Bluetooth,
    Power,
}

/// What the power page shows: the battery, the mode chosen (none without performance modes) and the plans.
#[derive(Debug, Clone, Default, PartialEq)]
struct PowerView {
    battery: (Option<i32>, bool),
    mode: Option<windows::core::GUID>,
    plans: Vec<otb_system::power_mode::PowerChoice>,
}

impl PowerView {
    fn read() -> Self {
        Self { battery: otb_widgets::battery_pill::system_battery_level(), mode: otb_system::power_mode::read_mode(), plans: otb_system::power_mode::plans() }
    }
}

/// The Bluetooth work the page runs on its own threads; previews and tests give their own.
#[derive(Clone, Copy)]
pub struct BluetoothOps {
    pub scan: fn(&AtomicBool) -> PeerScan,
    pub link: fn(u64, bool) -> String,
    pub pair: fn(u64, bool, HWND) -> PairOutcome,
}

impl Default for BluetoothOps {
    fn default() -> Self {
        Self { scan: otb_system::bluetooth::scan, link: otb_system::bluetooth::set_link, pair: otb_system::bluetooth::pair }
    }
}

/// A Bluetooth scan's answer: the devices and a notice.
type PeerScan = (Vec<BluetoothPeer>, String);

/// What the pages ask of their owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailRequest {
    /// The back key: quick settings comes back.
    Back,
}

/// A row of a page.
#[derive(Debug, Clone, PartialEq)]
enum Row {
    /// An output device (its index in the endpoints), the one in use drawn as a card.
    Output(usize),
    Action(i32, String),
    Text(String),
    /// A network (its index in the list).
    Network(usize),
    /// The password card for this network.
    Password(usize),
    /// A Bluetooth device (its index in the list).
    Peer(usize),
    /// The battery card.
    Battery,
    /// A Windows performance mode (its index in `power_mode::modes`).
    Choice(usize),
}

pub struct Detail {
    page: Page,
    services: QuickServices,
    audio_sub: Option<AudioSub>,
    wifi_sub: Option<WifiSub>,
    radio_sub: Option<RadioSub>,
    audio: AudioState,
    wifi: WifiState,
    radio: RadioState,
    /// The network whose password is asked.
    asking: Option<usize>,
    field: Rc<RefCell<TextField>>,
    blink_at: Option<Instant>,
    /// While a scan is waited for: when it began (the rescan key turns) and when the wait ends.
    scan: Option<(Instant, Instant)>,
    /// The network a connection was asked for, until the list shows it connected or Windows says why not.
    joining: Option<String>,
    /// Networks whose last attempt failed: pressed again, they ask the password even with a profile.
    failed: Vec<String>,
    bluetooth: BluetoothOps,
    peers: Vec<BluetoothPeer>,
    /// The Bluetooth scan running: its cancel flag and its answer.
    peer_scan: Option<(Arc<AtomicBool>, Receiver<PeerScan>)>,
    /// A link or pairing running (one at a time): its status text, and whether it paired or removed.
    peer_action: Option<Receiver<(String, bool)>>,
    /// The list is read again then (1.8 s after a link, at once after a pairing).
    reload_at: Option<Instant>,
    /// A registered device's menu to show: the device and the screen point.
    peer_menu: Option<(usize, windows::Win32::Foundation::POINT)>,
    /// The device whose menu shows.
    menu_peer: Option<usize>,
    power: PowerView,
    /// The power page's next reading on a timer (only when the mode cannot be watched).
    power_at: Option<Instant>,
    /// Windows' power notices while the power page shows; each asks for a reading.
    power_watch: Option<otb_system::power_mode::PowerWatch>,
    power_stale: Arc<AtomicBool>,
    window: isize,
    scroll: f32,
    list_height: f32,
    view_height: f32,
    volume_rect: Rect,
    dragging: bool,
    status: String,
    requests: Vec<DetailRequest>,
    close: bool,
}

/// Asks the page's window to look at its queues (a stale window only makes the post fail).
fn wake_window(window: isize) {
    // SAFETY: posts a no-op message to the window handle.
    let _ = unsafe { PostMessageW(Some(HWND(window as *mut _)), WM_NULL, WPARAM(0), LPARAM(0)) };
}

/// The glyph for an output's name (`DetailPanel` Output rows): headphones for buds and headsets.
fn output_glyph(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    let phones = ["buds", "airpods", "earphone", "이어", "버즈", "headphone", "headset", "헤드"].iter().any(|w| lower.contains(w));
    if phones { "headphones" } else { "volume" }
}

/// "연결됨 · Wi-Fi 6 · 보안" under a network's name.
fn network_detail(network: &otb_system::wifi::WifiNetwork) -> String {
    let mut words = String::new();
    if network.connected {
        words.push_str(&otb_i18n::t("연결됨"));
        words.push_str(" · ");
    }
    words.push_str("Wi-Fi");
    if network.generation >= 4 {
        words.push_str(&format!(" {}", network.generation));
    }
    words.push_str(" · ");
    words.push_str(&otb_i18n::t(if network.secure { "보안" } else { "공개" }));
    words
}

impl Detail {
    pub fn new(services: QuickServices) -> Self {
        let mut field = TextField::new(PASSWORD_LIMIT);
        field.set_masked(true);
        Self {
            page: Page::Sound,
            services,
            audio_sub: None,
            wifi_sub: None,
            radio_sub: None,
            audio: AudioState::default(),
            wifi: WifiState::default(),
            radio: RadioState::default(),
            asking: None,
            field: Rc::new(RefCell::new(field)),
            blink_at: None,
            scan: None,
            joining: None,
            failed: Vec::new(),
            bluetooth: BluetoothOps::default(),
            peers: Vec::new(),
            peer_scan: None,
            peer_action: None,
            reload_at: None,
            peer_menu: None,
            menu_peer: None,
            power: PowerView::default(),
            power_at: None,
            power_watch: None,
            power_stale: Arc::new(AtomicBool::new(false)),
            window: 0,
            scroll: 0.0,
            list_height: 0.0,
            view_height: 0.0,
            volume_rect: Rect::from_ltrb(0.0, 0.0, 0.0, 0.0),
            dragging: false,
            status: String::new(),
            requests: Vec::new(),
            close: false,
        }
    }

    /// The page the next opening shows.
    pub fn set_page(&mut self, page: Page) {
        self.page = page;
    }

    pub fn take_requests(&mut self) -> Vec<DetailRequest> {
        std::mem::take(&mut self.requests)
    }

    /// Previews and tests: these outputs and networks in place of Windows' (nothing reaches Windows).
    pub fn probe(&mut self, audio: AudioState, wifi: WifiState, bluetooth: BluetoothOps) {
        self.services = QuickServices::default();
        (self.audio, self.wifi, self.bluetooth) = (audio, wifi, bluetooth);
        self.radio = RadioState { known: true, wifi_present: true, wifi_on: true, bluetooth_present: true, bluetooth_on: true };
    }

    /// Previews: a network pressed (`--wifi-ask` shows the password card).
    pub fn press_network(&mut self, index: usize) {
        self.select(index);
    }

    fn title(&self) -> String {
        match self.page {
            Page::Sound => otb_i18n::t("소리 및 출력"),
            Page::Wifi => "Wi-Fi".into(),
            Page::Bluetooth => otb_i18n::t("블루투스"),
            Page::Power => otb_i18n::t("배터리 및 전원"),
        }
    }

    fn send(&self, command: AudioCommand) {
        if let Some(service) = &self.services.audio {
            service.send(command);
        }
    }

    fn rescan(&mut self) {
        let now = Instant::now();
        if self.page == Page::Power {
            self.power = PowerView::read();
            return;
        }
        if self.page == Page::Bluetooth {
            // One scan at a time, the older one cancelled; the rows stay until the new list comes (`Rescan`).
            if let Some((cancel, _)) = self.peer_scan.take() {
                cancel.store(true, Ordering::Release);
            }
            self.scan = Some((now, now + Duration::from_secs(30)));
            self.status = otb_i18n::t("주변 블루투스 기기를 다시 검색하는 중…");
            let cancel = Arc::new(AtomicBool::new(false));
            let (tx, rx) = channel();
            let (flag, scan, window) = (Arc::clone(&cancel), self.bluetooth.scan, self.window);
            std::thread::spawn(move || {
                let _ = tx.send(scan(&flag));
                wake_window(window);
            });
            self.peer_scan = Some((cancel, rx));
            return;
        }
        self.scan = Some((now, now + SCAN_WAIT));
        self.status = otb_i18n::t("Wi-Fi 네트워크를 다시 검색하는 중…");
        if let Some(wifi) = &self.services.wifi {
            wifi.send(WifiCommand::RefreshScan);
        }
    }

    /// The line under a finished Wi-Fi scan (`kScanMessage`).
    fn wifi_hint(&self) -> String {
        if !self.wifi.notice.is_empty() {
            return self.wifi.notice.clone();
        }
        otb_i18n::t(if self.wifi.networks.is_empty() {
            "사용 가능한 네트워크가 없습니다. Wi-Fi 상태를 확인해 주세요."
        } else {
            "저장된 네트워크는 바로 연결합니다. 새 네트워크는 비밀번호를 입력해 연결할 수 있습니다."
        })
    }

    /// `DetailWindow.SelectBluetooth`: a registered device connects, or disconnects when connected; a new one pairs.
    fn select_peer(&mut self, index: usize) {
        if self.peer_action.is_some() {
            return;
        }
        let Some(peer) = self.peers.get(index).cloned() else { return };
        self.status = otb_i18n::t(match (peer.paired, peer.connected) {
            (false, _) => "페어링 중…",
            (true, true) => "연결 끊는 중…",
            (true, false) => "연결 중…",
        });
        let (tx, rx) = channel();
        let (ops, window) = (self.bluetooth, self.window);
        std::thread::spawn(move || {
            let done = if peer.paired {
                ((ops.link)(peer.address, !peer.connected), false)
            } else {
                let text = match (ops.pair)(peer.address, false, HWND(window as *mut _)) {
                    PairOutcome::Paired => "페어링했습니다",
                    PairOutcome::Unpaired => "등록을 해제했습니다",
                    PairOutcome::Canceled => "페어링을 취소했습니다",
                    PairOutcome::Failed => "페어링하지 못했습니다. 기기의 페어링 모드를 확인해 주세요.",
                };
                (otb_i18n::t(text), true)
            };
            let _ = tx.send(done);
            wake_window(window);
        });
        self.peer_action = Some(rx);
    }

    /// The answers of the Bluetooth threads.
    fn take_peers(&mut self) -> bool {
        let mut changed = false;
        if let Some((cancel, rx)) = &self.peer_scan
            && let Ok((peers, notice)) = rx.try_recv()
        {
            let cancelled = cancel.load(Ordering::Acquire);
            (self.peer_scan, self.scan) = (None, None);
            if !cancelled {
                self.peers = peers;
                self.status = if !notice.is_empty() {
                    notice
                } else {
                    otb_i18n::t(if self.peers.is_empty() {
                        "주변 기기를 찾지 못했습니다. 기기의 페어링 모드를 켜고 다시 검색해 주세요."
                    } else {
                        "새 기기를 눌러 페어링합니다. 등록된 기기는 메뉴에서 연결 관리 또는 제거를 선택할 수 있습니다."
                    })
                };
            }
            changed = true;
        }
        if let Some(rx) = &self.peer_action
            && let Ok((text, paired)) = rx.try_recv()
        {
            self.peer_action = None;
            self.status = text;
            self.reload_at = Some(Instant::now() + if paired { Duration::ZERO } else { Duration::from_millis(1800) });
            changed = true;
        }
        changed
    }

    /// The password card goes and the field is zeroed (`Connect`, `Load`).
    fn forget_password(&mut self) {
        let mut field = self.field.borrow_mut();
        otb_widgets::text_field_host::set_focus(&mut field, HWND(self.window as *mut _), false, now_ms());
        field.wipe(now_ms());
        self.asking = None;
        self.blink_at = None;
    }

    /// `DetailWindow.SelectNetwork`: a connected, open or saved network goes at once; a new secured one asks its
    /// password.
    fn select(&mut self, index: usize) {
        let Some(network) = self.wifi.networks.get(index) else { return };
        let retry = self.failed.contains(&network.name);
        if network.connected || !network.secure || (!network.profile_name.is_empty() && !retry) {
            self.connect(index);
            return;
        }
        self.asking = Some(index);
        let mut field = self.field.borrow_mut();
        field.wipe(now_ms());
        otb_widgets::text_field_host::set_focus(&mut field, HWND(self.window as *mut _), true, now_ms());
        self.blink_at = Some(Instant::now() + Duration::from_millis(u64::from(TextField::blink_milliseconds())));
    }

    /// Joins (or, connected, leaves) the network with the password typed, then zeroes it.
    fn connect(&mut self, index: usize) {
        let Some(network) = self.wifi.networks.get(index).cloned() else { return };
        let typed = self.asking == Some(index);
        let password = Zeroizing::new(if typed { self.field.borrow().committed().to_owned() } else { String::new() });
        self.forget_password();
        let command = if network.connected {
            self.status = otb_i18n::t("연결 해제 중…");
            WifiCommand::Disconnect
        } else {
            self.status = otb_i18n::t("연결 중…");
            self.joining = Some(network.name.clone());
            let auth = if network.secure { network.auth } else { WifiAuthKind::Open };
            WifiCommand::Connect(WifiConnectRequest {
                name: network.name,
                ssid: network.ssid,
                // A password typed makes the profile anew (over a failed one of the same name).
                profile_name: (!network.profile_name.is_empty() && !typed).then_some(network.profile_name),
                auth,
                password,
            })
        };
        if let Some(wifi) = &self.services.wifi {
            wifi.send(command);
        }
    }

    fn toggle_radio(&mut self) {
        let wifi = self.page == Page::Wifi;
        if !self.radio.known || !(if wifi { self.radio.wifi_present } else { self.radio.bluetooth_present }) {
            self.status = otb_i18n::t("Windows가 무선 장치 제어를 허용하지 않았습니다.");
            return;
        }
        let (kind, on) = if wifi { (RadioKind::Wifi, self.radio.wifi_on) } else { (RadioKind::Bluetooth, self.radio.bluetooth_on) };
        if let Some(radios) = &self.services.radios {
            radios.send(RadioCommand::SetEnabled { kind, enabled: !on });
        }
    }

    /// A new Wi-Fi reading: Windows' word on the last attempt, or the end of a connection or scan asked for.
    fn take_wifi(&mut self, next: WifiState) {
        if !next.notice.is_empty() && next.notice != self.wifi.notice {
            self.status = next.notice.clone();
            if let Some(name) = self.joining.take()
                && !self.failed.contains(&name)
            {
                self.failed.push(name);
            }
            (self.joining, self.scan) = (None, None);
        } else if let Some(name) = &self.joining
            && next.networks.iter().any(|n| n.connected && n.name == *name)
        {
            self.failed.retain(|n| n != name);
            self.status.clear();
            self.joining = None;
        } else if self.scan.is_some() && next.networks != self.wifi.networks {
            self.scan = None;
            self.wifi.networks.clone_from(&next.networks);
            self.status = self.wifi_hint();
        }
        // The card follows its network when the list moves.
        if let Some(name) = self.asking.and_then(|i| self.wifi.networks.get(i)).map(|n| n.name.clone()) {
            self.asking = next.networks.iter().position(|n| n.name == name);
            if self.asking.is_none() {
                self.forget_password();
            }
        }
        self.wifi = next;
    }

    /// The rows of the page now, with their height and the room before and after.
    fn rows(&self) -> Vec<(Row, f32, f32, f32)> {
        let mut rows = Vec::new();
        match self.page {
            Page::Sound => {
                let ends = &self.audio.endpoints;
                // Without Windows' policy interface only the output in use shows: a switch key would do nothing.
                let others = ends.iter().enumerate().filter(|(_, e)| !e.is_default && self.audio.can_switch);
                let order = ends.iter().enumerate().filter(|(_, e)| e.is_default).chain(others);
                for (i, e) in order {
                    rows.push((Row::Output(i), if e.is_default { 82.0 } else { 56.0 }, 2.0, if e.is_default { 2.0 } else { 2.7 }));
                }
                if ends.is_empty() {
                    rows.push((Row::Text(otb_i18n::t("사용 가능한 출력 장치가 없습니다")), 36.0, 0.0, 0.0));
                }
                rows.push((Row::Action(APP_VOLUMES, otb_i18n::t("앱별 음량  ›")), 41.0, 5.0, 5.0));
            }
            Page::Wifi => {
                let on = !self.radio.known || self.radio.wifi_on;
                rows.push((Row::Action(RADIO, otb_i18n::t(if on { "Wi-Fi 끄기" } else { "Wi-Fi 켜기" })), 41.0, 5.0, 5.0));
                if let Some(i) = self.asking {
                    // Label, the box and "연결" (`Lines`: 26 + label + 20 + box + action).
                    rows.push((Row::Password(i), 26.0 + 18.0 + 20.0 + 38.0 + 41.0, 5.0, 5.0));
                }
                for i in 0..self.wifi.networks.len() {
                    rows.push((Row::Network(i), 59.0, 4.0, 4.0));
                }
            }
            Page::Power => {
                let (level, connected) = self.power.battery;
                if level.is_some() {
                    rows.push((Row::Battery, 66.0, 5.0, 5.0));
                }
                let state = match level {
                    Some(_) if connected => "전원에 연결되어 있습니다",
                    Some(_) => "배터리를 사용하고 있습니다",
                    None => "배터리가 없는 PC · Windows 전원 관리를 사용합니다",
                };
                rows.push((Row::Text(otb_i18n::t(state)), 38.0, 0.0, 0.0));
                rows.push((Row::Text(otb_i18n::t("Windows 성능 모드")), 38.0, 0.0, 0.0));
                if self.power.mode.is_some() {
                    for i in 0..otb_system::power_mode::modes().len() {
                        rows.push((Row::Choice(i), 39.0, 3.0, 3.0));
                    }
                } else {
                    rows.push((Row::Text(otb_i18n::t("이 Windows 환경은 성능 모드 변경을 지원하지 않습니다.")), 38.0, 0.0, 0.0));
                }
                rows.push((Row::Text(otb_i18n::t("전원 관리 옵션")), 38.0, 0.0, 0.0));
                for (i, plan) in self.power.plans.iter().enumerate() {
                    let name = if plan.current { format!("✓  {}", plan.name) } else { plan.name.clone() };
                    rows.push((Row::Action(PLANS + i as i32, name), 41.0, 5.0, 5.0));
                }
            }
            Page::Bluetooth => {
                let on = self.radio.known && self.radio.bluetooth_on;
                rows.push((Row::Action(RADIO, otb_i18n::t(if on { "블루투스 끄기" } else { "블루투스 켜기" })), 41.0, 5.0, 5.0));
                for registered in [true, false] {
                    if !self.peers.iter().any(|p| p.paired == registered) {
                        continue;
                    }
                    rows.push((Row::Text(otb_i18n::t(if registered { "등록된 기기" } else { "새 기기" })), 36.0, 0.0, 0.0));
                    for (i, _) in self.peers.iter().enumerate().filter(|(_, p)| p.paired == registered) {
                        rows.push((Row::Peer(i), 59.0, 4.0, 4.0));
                    }
                }
            }
        }
        rows
    }

    fn volume_at(&mut self, x: f32) {
        let r = self.volume_rect;
        if r.width() <= 0.0 {
            return;
        }
        let value = (((x - r.left) / r.width()).clamp(0.0, 1.0) * 100.0).round() as u8;
        self.audio.volume = value;
        self.send(AudioCommand::SetVolume(value));
        if self.audio.muted && value > 0 {
            self.send(AudioCommand::SetMuted(false));
        }
    }

    fn draw_output(&self, p: &mut Painter<'_, '_>, i: usize, r: Rect, (ink, soft): (Color, Color), volume_rect: &mut Rect) -> WinResult<()> {
        let output = &self.audio.endpoints[i];
        let glyph = output_glyph(&output.name);
        let (text_left, text_right) = (r.left + 47.0, r.right - 12.0);
        let mark = Point::new(r.left + 26.0, (r.top + r.bottom) / 2.0);
        if !output.is_default {
            p.press(OUTPUTS + i as i32, r, |p| {
                p.named(glyph, mark, 23.0, soft, None)?;
                let mid = (r.top + r.bottom) / 2.0;
                p.paragraph(&output.name, 13.0, 400, TextAlign::Leading, Rect::from_ltrb(text_left, mid - 10.0, text_right, mid + 28.0), soft)
            })?;
            let divider = if p.look.day { otb_theme::wash_color(p.look, 0.2) } else { Color::from_rgba8(0x38, 0x3B, 0x40, 255) };
            return p.fill(Rect::from_ltrb(r.left + 47.0, r.bottom + 2.0, r.right - 8.0, r.bottom + 2.7), 0.0, divider);
        }
        // The output in use: a card with its name, its volume and the mute key.
        let (volume, muted) = (self.audio.volume, self.audio.muted);
        p.fill(r, 23.0, if p.look.day { otb_theme::wash_color(p.look, 0.12) } else { Color::from_rgba8(0x30, 0x32, 0x36, 255) })?;
        p.named(glyph, mark, 23.0, ink, None)?;
        let top = (r.top + r.bottom - (19.0 + 9.0 + 22.0)) / 2.0;
        p.label(&output.name, 13.0, 600, TextAlign::Leading, Rect::from_ltrb(text_left, top, text_right, top + 19.0), ink)?;
        *volume_rect = Rect::from_ltrb(text_left, top + 28.0, text_right - 34.0, top + 50.0);
        p.slider(*volume_rect, if muted { 0 } else { i32::from(volume) }, false)?;
        let key = Rect::from_ltrb(r.right - 32.0, r.bottom - 37.0, r.right - 2.0, r.bottom - 7.0);
        p.press(MUTE, key, |p| p.named(if muted { "mute" } else { "volume" }, Point::new(key.left + 15.0, key.top + 15.0), 17.0, ink, None))
    }

    /// `WifiNetworkView`: a 39 badge (white while connected) with the Wi-Fi glyph, the name over its detail.
    fn draw_network(&self, p: &mut Painter<'_, '_>, i: usize, r: Rect, (ink, soft): (Color, Color)) -> WinResult<()> {
        let network = &self.wifi.networks[i];
        let (on_face, on_ink) = (otb_theme::on_face_color(p.look, 1.0), otb_theme::on_ink_color(p.look, 1.0));
        p.press(ROWS + i as i32, r, |p| {
            p.film(r, 18.0)?;
            let (mid, bx) = ((r.top + r.bottom) / 2.0, r.left + 12.0 + 19.5);
            if network.connected {
                p.circle(Point::new(bx, mid), 19.5, on_face)?;
            }
            let bars = match network.signal {
                75.. => 3,
                40.. => 2,
                1.. => 1,
                _ => 0,
            };
            let mark = otb_theme::WifiMark { bars, generation: i32::from(network.generation), ..Default::default() };
            p.named("wifi", Point::new(bx, mid), 29.0, if network.connected { on_ink } else { ink }, Some(mark))?;
            let left = r.left + 12.0 + 49.0;
            let top = mid - (20.0 + 3.0 + 15.0) / 2.0;
            p.label(&network.name, 14.0, if network.connected { 600 } else { 400 }, TextAlign::Leading, Rect::from_ltrb(left, top, r.right - 14.0, top + 20.0), ink)?;
            p.label(&network_detail(network), 11.0, 400, TextAlign::Leading, Rect::from_ltrb(left, top + 23.0, r.right - 14.0, top + 38.0), soft)
        })
    }

    /// `BluetoothDeviceView`: the device's glyph (27) on a 39 badge, white while connected; the name over its state.
    fn draw_peer(&self, p: &mut Painter<'_, '_>, i: usize, r: Rect, (ink, soft): (Color, Color)) -> WinResult<()> {
        let peer = &self.peers[i];
        let (on_face, on_ink) = (otb_theme::on_face_color(p.look, 1.0), otb_theme::on_ink_color(p.look, 1.0));
        p.press(PEERS + i as i32, r, |p| {
            p.film(r, 18.0)?;
            let (mid, bx) = ((r.top + r.bottom) / 2.0, r.left + 12.0 + 19.5);
            if peer.connected {
                p.circle(Point::new(bx, mid), 19.5, on_face)?;
            }
            p.named(peer.icon, Point::new(bx, mid), 27.0, if peer.connected { on_ink } else { ink }, None)?;
            let left = r.left + 12.0 + 49.0;
            let top = mid - (20.0 + 3.0 + 15.0) / 2.0;
            p.label(&peer.name, 14.0, if peer.connected { 600 } else { 400 }, TextAlign::Leading, Rect::from_ltrb(left, top, r.right - 14.0, top + 20.0), ink)?;
            p.label(&peer.state(), 11.0, 400, TextAlign::Leading, Rect::from_ltrb(left, top + 23.0, r.right - 14.0, top + 38.0), soft)
        })
    }

    /// `DetailWindow.Card` with the name, the password box (white, a grey or blue edge, dark text) and "연결".
    fn draw_password(&self, p: &mut Painter<'_, '_>, i: usize, r: Rect, ink: Color) -> WinResult<()> {
        p.film(r, 22.0)?;
        let (x0, x1) = (r.left + 13.0, r.right - 13.0);
        let mut y = r.top + 13.0;
        let label = otb_i18n::t(&format!("{} 비밀번호", self.wifi.networks[i].name));
        p.label(&label, 13.0, 400, TextAlign::Leading, Rect::from_ltrb(x0, y, x1, y + 18.0), ink)?;
        y += 28.0;
        let field = Rect::from_ltrb(x0, y, x1, y + 38.0);
        p.spot(PASSWORD_BOX, field);
        let edge = if self.field.borrow().focused() { Color::from_rgba8(0x00, 0x78, 0xD4, 255) } else { Color::from_rgba8(0xAB, 0xAD, 0xB3, 255) };
        p.fill(field, 0.0, edge)?;
        p.fill(Rect::from_ltrb(field.left + 1.0, field.top + 1.0, field.right - 1.0, field.bottom - 1.0), 0.0, Color::from_rgba8(255, 255, 255, 255))?;
        p.text_field(
            &mut self.field.borrow_mut(),
            Rect::from_ltrb(field.left + 9.0, field.top + 1.0, field.right - 9.0, field.bottom - 1.0),
            15.0,
            Color::from_rgba8(0, 0, 0, 255),
            "",
            Color::from_rgba8(120, 120, 120, 255),
        )?;
        y += 48.0;
        let connect = Rect::from_ltrb(x0, y, x1, r.bottom - 13.0);
        p.press(PASSWORD_CONNECT, connect, |p| {
            p.card(connect, connect.height() / 2.0)?;
            p.label(&otb_i18n::t("연결"), 13.0, 400, TextAlign::Center, connect, ink)
        })
    }
}

impl PanelContent for Detail {
    fn bind(&mut self, window: HWND) {
        self.window = window.0 as isize;
    }

    fn text_field(&self) -> Option<Rc<RefCell<TextField>>> {
        Some(Rc::clone(&self.field))
    }

    fn load(&mut self) {
        (self.scroll, self.dragging, self.close, self.joining, self.scan) = (0.0, false, false, None, None);
        self.status.clear();
        self.forget_password();
        let target = self.window;
        let wake: otb_winrt::Waker = Arc::new(move || {
            // SAFETY: a stale window only makes the post fail.
            let _ = unsafe { PostMessageW(Some(HWND(target as *mut _)), WM_NULL, WPARAM(0), LPARAM(0)) };
        });
        match self.page {
            Page::Sound => self.audio_sub = self.services.audio.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&wake))),
            Page::Wifi => {
                self.wifi_sub = self.services.wifi.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&wake)));
                self.radio_sub = self.services.radios.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&wake)));
                self.rescan();
            }
            Page::Bluetooth => {
                self.radio_sub = self.services.radios.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&wake)));
                self.rescan();
            }
            Page::Power => {
                self.power = PowerView::read();
                let (stale, window) = (Arc::clone(&self.power_stale), self.window);
                let watch = otb_system::power_mode::watch(move || {
                    stale.store(true, Ordering::Release);
                    wake_window(window);
                });
                self.power_at = (!watch.watches_mode()).then(|| Instant::now() + Duration::from_secs(1));
                self.power_watch = Some(watch);
                self.status = otb_i18n::t("Windows의 실제 전원 관리 옵션을 표시합니다.");
            }
        }
        self.poll();
    }

    fn left(&mut self) {
        (self.audio_sub, self.wifi_sub, self.radio_sub) = (None, None, None);
        self.dragging = false;
        (self.scan, self.reload_at, self.power_at, self.power_watch) = (None, None, None, None);
        if let Some((cancel, _)) = self.peer_scan.take() {
            cancel.store(true, Ordering::Release);
        }
        self.forget_password();
    }

    fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(s) = self.audio_sub.as_ref().and_then(|s| s.receiver().try_iter().last())
            && !self.dragging
        {
            changed |= s != self.audio;
            self.audio = s;
        }
        if let Some(s) = self.wifi_sub.as_ref().and_then(|s| s.receiver().try_iter().last()) {
            changed |= s != self.wifi;
            self.take_wifi(s);
        }
        if let Some(s) = self.radio_sub.as_ref().and_then(|s| s.receiver().try_iter().last()) {
            changed |= s != self.radio;
            self.radio = s;
        }
        if self.power_stale.swap(false, Ordering::AcqRel) && self.power_watch.is_some() {
            let next = PowerView::read();
            changed |= next != self.power;
            self.power = next;
        }
        changed | self.take_peers()
    }

    fn preferred(&self) -> (f32, f32) {
        (WIDTH, HEIGHT)
    }

    /// Where quick settings is (`DockGeometry.Popup`).
    fn position(&self, (w, h): (f32, f32), at: &Placing) -> Point {
        let (sw, sh) = at.screen;
        let y = sh - h - if at.vertical { 0.0 } else { at.band } - 8.0;
        Point::new((sw - w - 12.0).max(12.0), y.min(sh - h - 12.0).max(12.0))
    }

    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let (ink, soft) = (p.ink(), p.muted());
        let (left, right) = (MARGIN, p.width - MARGIN);
        let cy = MARGIN + HEADER / 2.0;
        let back = Rect::from_ltrb(left, cy - 17.0, left + 34.0, cy + 17.0);
        p.press(BACK, back, |p| p.named("back", Point::new(left + 17.0, cy), 18.0, ink, None))?;
        p.label(&self.title(), 21.0, 600, TextAlign::Leading, Rect::from_ltrb(left + 40.0, MARGIN, right - 30.0, MARGIN + HEADER), ink)?;
        if self.page != Page::Sound {
            // The rescan key: an open arc with its arrowhead, turning while a scan is waited for.
            let at = Point::new(right - 17.0, cy);
            let angle = self.scan.map_or(0.0, |(start, _)| (start.elapsed().as_millis() % 850) as f32 / 850.0 * 360.0);
            p.press(RESCAN, Rect::from_ltrb(right - 34.0, cy - 17.0, right, cy + 17.0), |p| p.turned(angle, at, |p| p.glyph("M6 6A8 8 0 1 1 4 15M6 2L6 7L11 7", at, 20.0, ink)))?;
        }
        let status_h = if self.status.is_empty() { 0.0 } else { p.text_height(&self.status, 12.0, 400, right - left - 10.0) };
        let status_top = p.height - MARGIN - status_h;
        if !self.status.is_empty() {
            p.paragraph(&self.status, 12.0, 400, TextAlign::Leading, Rect::from_ltrb(left + 5.0, status_top, right - 5.0, p.height - MARGIN), soft)?;
        }
        let list_top = MARGIN + HEADER + HEADER_GAP;
        let list_bottom = status_top - if self.status.is_empty() { 0.0 } else { 10.0 };
        let rows = self.rows();
        self.list_height = rows.iter().map(|(_, h, b, a)| h + b + a).sum();
        self.view_height = list_bottom - list_top;
        self.scroll = self.scroll.clamp(0.0, (self.list_height - self.view_height).max(0.0));
        let scroll = self.scroll;
        let mut volume_rect = Rect::from_ltrb(0.0, 0.0, 0.0, 0.0);
        let this = &*self;
        let most = (self.list_height - self.view_height).max(0.0);
        p.scrolled(Rect::from_ltrb(0.0, list_top, p.width, list_bottom), (scroll > 0.5, scroll < most - 0.5), |p| {
            let mut y = list_top - scroll;
            for (row, h, before, after) in rows {
                y += before;
                let r = Rect::from_ltrb(left, y, right, y + h);
                y += h + after;
                if r.bottom < list_top || r.top > list_bottom {
                    continue;
                }
                match row {
                    Row::Output(i) => this.draw_output(p, i, r, (ink, soft), &mut volume_rect)?,
                    Row::Network(i) => this.draw_network(p, i, r, (ink, soft))?,
                    Row::Password(i) => this.draw_password(p, i, r, ink)?,
                    Row::Peer(i) => this.draw_peer(p, i, r, (ink, soft))?,
                    // `DetailWindow.Card(BatteryPill 140 x 40)`: radius 22, padding 13.
                    Row::Battery => {
                        p.film(r, 22.0)?;
                        let mid = (r.left + r.right) / 2.0;
                        p.battery(Rect::from_ltrb(mid - 70.0, r.top + 13.0, mid + 70.0, r.top + 53.0), this.power.battery.0, this.power.battery.1)?;
                    }
                    // A Windows performance mode: white with "✓" and dark words when chosen, else the film.
                    Row::Choice(i) => {
                        let (id, name) = otb_system::power_mode::modes()[i];
                        let chosen = this.power.mode == Some(id);
                        let (on_face, on_ink) = (otb_theme::on_face_color(p.look, 1.0), otb_theme::on_ink_color(p.look, 1.0));
                        p.press(MODES + i as i32, r, |p| {
                            if chosen {
                                p.fill(r, r.height() / 2.0, on_face)?;
                            } else {
                                p.film(r, r.height() / 2.0)?;
                            }
                            let text = if chosen { format!("✓  {}", otb_i18n::t(name)) } else { otb_i18n::t(name) };
                            p.label(&text, 13.0, 400, TextAlign::Leading, Rect::from_ltrb(r.left + 13.0, r.top, r.right - 13.0, r.bottom), if chosen { on_ink } else { ink })
                        })?;
                    }
                    Row::Action(id, text) => p.press(id, r, |p| {
                        p.card(r, r.height() / 2.0)?;
                        p.label(&text, 13.0, 400, TextAlign::Center, r, ink)
                    })?,
                    Row::Text(text) => p.paragraph(&text, 13.0, 400, TextAlign::Leading, Rect::from_ltrb(r.left + 5.0, r.top + 10.0, r.right - 5.0, r.bottom), soft)?,
                }
            }
            Ok(())
        })?;
        self.volume_rect = volume_rect;
        if self.volume_rect.width() > 0.0 {
            p.spot(0, self.volume_rect);
        }
        Ok(())
    }

    /// The volume bar is dragged (a press on it sets it at once).
    fn pointer(&mut self, message: u32, at: Point) -> bool {
        let r = self.volume_rect;
        let on = r.width() > 0.0 && at.x >= r.left && at.x < r.right && at.y >= r.top - 4.0 && at.y < r.bottom + 4.0;
        match message {
            WM_LBUTTONDOWN if on => {
                self.dragging = true;
                self.volume_at(at.x);
                true
            }
            WM_MOUSEMOVE if self.dragging => {
                self.volume_at(at.x);
                true
            }
            WM_LBUTTONUP if self.dragging => {
                self.volume_at(at.x);
                self.dragging = false;
                true
            }
            _ => false,
        }
    }

    fn wheel(&mut self, delta: i16, _at: Point) -> bool {
        let next = (self.scroll - f32::from(delta) / 120.0 * 48.0).clamp(0.0, (self.list_height - self.view_height).max(0.0));
        let moved = next != self.scroll;
        self.scroll = next;
        moved
    }

    /// Enter in the password box connects.
    fn key(&mut self, vk: u16) -> bool {
        match self.asking {
            Some(i) if vk == VK_RETURN.0 => {
                self.connect(i);
                true
            }
            _ => false,
        }
    }

    /// Escape closes the password card first, then goes back to quick settings.
    fn back(&mut self) -> bool {
        if self.asking.is_some() {
            self.forget_password();
            return true;
        }
        self.requests.push(DetailRequest::Back);
        self.close = true;
        true
    }

    fn pressed(&mut self, id: i32) {
        match id {
            BACK => {
                self.requests.push(DetailRequest::Back);
                self.close = true;
            }
            RESCAN => self.rescan(),
            RADIO => self.toggle_radio(),
            PASSWORD_BOX => {
                otb_widgets::text_field_host::set_focus(&mut self.field.borrow_mut(), HWND(self.window as *mut _), true, now_ms());
                self.blink_at = Some(Instant::now() + Duration::from_millis(u64::from(TextField::blink_milliseconds())));
            }
            PASSWORD_CONNECT => {
                if let Some(i) = self.asking {
                    self.connect(i);
                }
            }
            MUTE => self.send(AudioCommand::SetMuted(!self.audio.muted)),
            // ponytail: the per-app volume list comes next; Windows' own page meanwhile.
            APP_VOLUMES => {
                let target = windows::core::w!("ms-settings:apps-volume");
                // SAFETY: opens the settings page with the shell.
                unsafe { windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), target, None, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL) };
                self.close = true;
            }
            OUTPUTS..PEERS => {
                if let Some(output) = self.audio.endpoints.get((id - OUTPUTS) as usize) {
                    self.status = otb_i18n::t("출력 장치를 전환하는 중…");
                    self.send(AudioCommand::SetDefaultEndpoint(output.id.clone()));
                }
            }
            PLANS.. => {
                if let Some(plan) = self.power.plans.get((id - PLANS) as usize)
                    && !otb_system::power_mode::set_plan(plan.id)
                {
                    self.status = otb_i18n::t("전원 관리 옵션을 바꾸지 못했습니다.");
                }
                self.power = PowerView::read();
            }
            MODES..PLANS => {
                if let Some((mode, _)) = otb_system::power_mode::modes().get((id - MODES) as usize) {
                    self.status = otb_i18n::t(if otb_system::power_mode::set_mode(*mode) {
                        "Windows 성능 모드를 적용했습니다."
                    } else {
                        "성능 모드를 변경하지 못했습니다: Windows가 선택한 모드를 적용하지 못했습니다. 현재 전원 관리 옵션을 확인해 주세요."
                    });
                }
                self.power = PowerView::read();
            }
            PEERS..MODES => self.select_peer((id - PEERS) as usize),
            ROWS.. => self.select((id - ROWS) as usize),
            _ => {}
        }
    }

    /// A right click on a registered device: its menu (`SelectPeer` with the menu).
    fn context(&mut self, id: i32) {
        let index = (id - PEERS) as usize;
        if (PEERS..MODES).contains(&id) && self.peer_action.is_none() && self.peers.get(index).is_some_and(|p| p.paired) {
            let mut at = windows::Win32::Foundation::POINT::default();
            // SAFETY: plain cursor read.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at) };
            self.peer_menu = Some((index, at));
        }
    }

    /// "Windows에서 연결 관리" and "등록된 기기 제거…".
    fn take_menu(&mut self) -> Option<(Vec<otb_widgets::glass_menu::GlassMenuItem>, windows::Win32::Foundation::POINT)> {
        use otb_widgets::glass_menu::GlassMenuItem;
        let (index, at) = self.peer_menu.take()?;
        self.menu_peer = Some(index);
        Some((vec![GlassMenuItem::action(1, otb_i18n::t("Windows에서 연결 관리")), GlassMenuItem::action(2, otb_i18n::t("등록된 기기 제거…"))], at))
    }

    /// Windows' page, or the removal after Windows' own question.
    fn menu_chosen(&mut self, id: i32) {
        let Some(peer) = self.menu_peer.take().and_then(|i| self.peers.get(i).cloned()) else { return };
        match id {
            1 => {
                // SAFETY: opens the settings page with the shell.
                unsafe { windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), windows::core::w!("ms-settings:bluetooth"), None, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL) };
                self.close = true;
            }
            2 => {
                use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONQUESTION, MB_YESNO, MessageBoxW};
                let question = windows::core::HSTRING::from(otb_i18n::t(&format!("{} 기기의 등록을 해제할까요? 다시 사용하려면 페어링해야 합니다.", peer.name)));
                // SAFETY: a modal question owned by the page's window.
                let answer = unsafe { MessageBoxW(Some(HWND(self.window as *mut _)), &question, &windows::core::HSTRING::from(otb_i18n::t("기기 제거")), MB_YESNO | MB_ICONQUESTION) };
                if answer != IDYES || self.peer_action.is_some() {
                    return;
                }
                let (tx, rx) = channel();
                let (ops, window) = (self.bluetooth, self.window);
                std::thread::spawn(move || {
                    let text = match (ops.pair)(peer.address, true, HWND(window as *mut _)) {
                        PairOutcome::Unpaired => "등록을 해제했습니다",
                        _ => "기기를 제거하지 못했습니다.",
                    };
                    let _ = tx.send((otb_i18n::t(text), true));
                    wake_window(window);
                });
                self.peer_action = Some(rx);
            }
            _ => {}
        }
    }

    fn wants_close(&mut self) -> bool {
        std::mem::take(&mut self.close)
    }

    /// The caret's blink and the turning rescan key.
    fn due(&self) -> Option<Instant> {
        let frame = self.scan.map(|_| Instant::now() + Duration::from_millis(33));
        [self.blink_at, frame, self.reload_at, self.power_at].into_iter().flatten().min()
    }

    fn time_changed(&mut self) -> bool {
        let now = Instant::now();
        if self.blink_at.is_some_and(|t| now >= t) {
            self.blink_at = Some(now + Duration::from_millis(u64::from(TextField::blink_milliseconds())));
        }
        if self.page == Page::Wifi && self.scan.is_some_and(|(_, until)| now >= until) {
            // Windows kept its last list: it shows with the line a finished scan gives.
            self.scan = None;
            self.status = self.wifi_hint();
        }
        if self.power_at.is_some_and(|t| now >= t) {
            self.power = PowerView::read();
            self.power_at = Some(now + Duration::from_secs(1));
        }
        if self.reload_at.is_some_and(|t| now >= t) {
            self.reload_at = None;
            self.rescan();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use otb_system::audio::AudioEndpointInfo;
    use otb_system::wifi::WifiNetwork;

    fn sample() -> Detail {
        let mut d = Detail::new(QuickServices::default());
        let net = |name: &str, secure, profile: &str, connected| WifiNetwork { name: name.into(), ssid: name.as_bytes().to_vec(), profile_name: profile.into(), secure, connected, signal: 80, ..Default::default() };
        d.probe(
            AudioState {
                available: true,
                volume: 40,
                can_switch: true,
                endpoints: vec![
                    AudioEndpointInfo { id: "a".into(), name: "Speakers".into(), is_default: false },
                    AudioEndpointInfo { id: "b".into(), name: "Galaxy Buds2 Pro".into(), is_default: true },
                ],
                ..Default::default()
            },
            WifiState { available: true, networks: vec![net("Office", true, "Office", true), net("Cafe", false, "", false), net("Home&5G", true, "", false)], ..Default::default() },
            BluetoothOps { scan: fake_scan, link: fake_link, pair: fake_pair },
        );
        d
    }

    fn fake_scan(_: &AtomicBool) -> (Vec<BluetoothPeer>, String) {
        let peer = |name: &str, address, paired, connected, icon| BluetoothPeer { name: name.into(), address, paired, connected, icon };
        (vec![peer("Galaxy Buds2 Pro", 1, true, true, "earbuds"), peer("Keyboard K380", 2, true, false, "keyboard"), peer("JBL Flip 6", 3, false, false, "volume")], String::new())
    }

    fn fake_link(_: u64, connect: bool) -> String {
        if connect { "연결했습니다".into() } else { "연결을 끊었습니다".into() }
    }

    fn fake_pair(_: u64, _: bool, _: HWND) -> PairOutcome {
        PairOutcome::Paired
    }

    /// Waits for the page's threads (fakes answer at once).
    fn settle(d: &mut Detail) {
        for _ in 0..200 {
            d.take_peers();
            if d.peer_scan.is_none() && d.peer_action.is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the Bluetooth work did not answer");
    }

    #[test]
    fn bluetooth_lists_registered_then_new_and_links_or_pairs_one_at_a_time() {
        let mut d = sample();
        d.page = Page::Bluetooth;
        d.rescan();
        settle(&mut d);
        let kinds: Vec<_> = d.rows().into_iter().map(|r| r.0).collect();
        assert_eq!(kinds[1], Row::Text("등록된 기기".into()));
        assert_eq!(&kinds[2..4], &[Row::Peer(0), Row::Peer(1)]);
        assert_eq!(kinds[4], Row::Text("새 기기".into()));
        assert_eq!(kinds[5], Row::Peer(2));
        d.select_peer(0);
        d.select_peer(1);
        assert_eq!(d.status, "연결 끊는 중…", "one action at a time");
        settle(&mut d);
        assert_eq!(d.status, "연결을 끊었습니다");
        assert!(d.reload_at.is_some_and(|t| t > Instant::now()), "the list is read again 1.8 s later");
        d.select_peer(2);
        assert_eq!(d.status, "페어링 중…");
        settle(&mut d);
        assert_eq!(d.status, "페어링했습니다");
    }

    #[test]
    fn composed_lines_translate_by_their_pieces() {
        use otb_i18n::{Language, translate};
        assert_eq!(translate(Language::English, "Home&5G 비밀번호"), "Home&5G Password");
        assert_eq!(translate(Language::English, "페어링했습니다"), "Paired");
        assert!(!translate(Language::English, "저장하지 않았습니다. 비밀번호를 다시 입력해 주세요.").chars().any(|c| ('가'..='힣').contains(&c)));
    }

    #[test]
    fn the_output_in_use_comes_first_and_others_switch() {
        let mut d = sample();
        let rows = d.rows();
        assert_eq!(rows[0].0, Row::Output(1), "the one in use first");
        assert_eq!(rows[0].1, 82.0);
        assert_eq!(rows.len(), 3);
        d.audio.can_switch = false;
        assert_eq!(d.rows().len(), 2, "no switch keys without the policy interface");
        assert_eq!(output_glyph("Galaxy Buds2 Pro"), "headphones");
        d.volume_rect = Rect::from_ltrb(100.0, 0.0, 300.0, 22.0);
        d.volume_at(150.0);
        assert_eq!(d.audio.volume, 25);
        assert!(d.back() && d.take_requests() == vec![DetailRequest::Back]);
    }

    #[test]
    fn a_new_secured_network_asks_its_password_and_the_attempt_wipes_it() {
        let mut d = sample();
        d.page = Page::Wifi;
        d.select(1);
        assert_eq!(d.asking, None, "an open network goes at once");
        assert_eq!(d.joining.as_deref(), Some("Cafe"));
        d.select(2);
        assert_eq!(d.asking, Some(2));
        assert_eq!(d.rows()[1].0, Row::Password(2), "the card stands above the list");
        d.field.borrow_mut().insert("p&<>\"'w", 0);
        assert!(d.key(VK_RETURN.0));
        assert_eq!(d.asking, None);
        assert!(d.field.borrow().committed().is_empty(), "the password is gone after the attempt");
        d.select(2);
        d.field.borrow_mut().insert("secret", 0);
        assert!(d.back(), "Escape closes the card first");
        assert!(d.field.borrow().committed().is_empty() && d.take_requests().is_empty());
        assert_eq!(network_detail(&d.wifi.networks[0]), "연결됨 · Wi-Fi · 보안");
    }

    #[test]
    fn windows_word_on_a_failed_attempt_shows_and_a_join_clears_the_line() {
        let mut d = sample();
        d.page = Page::Wifi;
        d.select(1);
        let mut next = d.wifi.clone();
        next.networks[1].connected = true;
        d.take_wifi(next);
        assert!(d.status.is_empty() && d.joining.is_none());
        let mut refused = d.wifi.clone();
        refused.notice = "네트워크 보안 키가 올바르지 않습니다.".into();
        refused.networks[0].connected = false;
        d.wifi.networks[0].connected = false;
        d.select(0);
        assert_eq!(d.asking, None, "a saved network joins at once");
        d.take_wifi(refused);
        assert_eq!(d.status, "네트워크 보안 키가 올바르지 않습니다.");
        d.select(0);
        assert_eq!(d.asking, Some(0), "a saved network whose attempt failed asks its password again");
        d.field.borrow_mut().insert("right", 0);
        d.key(VK_RETURN.0);
        let mut joined = d.wifi.clone();
        joined.networks[0].connected = true;
        d.take_wifi(joined);
        assert!(d.failed.is_empty(), "joined: the profile is trusted again");
    }
}
