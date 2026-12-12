//! Quick settings (`native/src/launcher/QuickPanel.cpp`, the C# QuickWindow with QuickGridSurface, UI 9.5, non-Dex):
//! a 380 x 650 glass panel above the status pill. The clock (seconds) and date with the home and power keys; the
//! widget board (four columns, 60-high rows 10 apart; Wi-Fi, Bluetooth, the toggle group, the brightness and volume
//! sliders, single toggles and shortcuts, the media row); the battery, "배치 편집" and "알림" at the bottom. It opens
//! with the Appear motion and watches its sources only while open.
//!
//! Edit mode is in `quick/edit.rs`.
//!
//! With Samsung Settings installed its key, with the app's own icon, leads the header keys (`QuickGridState.SamsungIcon`).
//!
//! The group unfolds with its toggles coming in one after another (rising and fading in) when animations are on.
//!
//! ponytail: the two-row media card, the power-mode switch and power saving (its Windows page opens instead) and
//! automatic start come in the next slices.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use otb_core::{Color, Point, Rect};
use otb_storage::DataStore;
use otb_system::audio::{AudioCommand, AudioState};
use otb_system::{AudioService, BrightnessCommand, BrightnessService, WifiService, WifiState};
use otb_widgets::text::TextAlign;
use otb_winrt::media_session::{MediaCommand, MediaSessionService, MediaState};
use otb_winrt::service::Subscription;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL};
use windows::core::Result as WinResult;

use crate::panel::{Painter, PanelContent, Placing};

mod edit;
use crate::quick_model::{self, QuickLayout, QuickOrder};

const WIDTH: f32 = 380.0;
const HEIGHT: f32 = 650.0;
pub const RADIUS: f32 = 30.0;
const LEFT: f32 = 18.0;
const TOP: f32 = 19.0;
const RIGHT: f32 = 18.0;
const BOTTOM: f32 = 14.0;
const HEADER: f32 = 47.0;
const HEADER_GAP: f32 = 12.0;
const FOOTER: f32 = 31.0;
const FOOTER_GAP: f32 = 9.0;
const GAP: f32 = 10.0;
const CONTROL: f32 = 60.0;

const CLOCK: i32 = 1;
const POWER: i32 = 3;
const HOME: i32 = 4;
const SAMSUNG: i32 = 16;
const BATTERY: i32 = 5;
const EDIT: i32 = 6;
const NOTICES: i32 = 7;
const EXPAND: i32 = 8;
const MEDIA_ART: i32 = 9;
const MEDIA_PLAY: i32 = 10;
const MEDIA_OUTPUT: i32 = 11;
const MEDIA_SHUFFLE: i32 = 12;
const MEDIA_PREVIOUS: i32 = 13;
const MEDIA_NEXT: i32 = 14;
const MEDIA_SEEK: i32 = 15;
const MEDIA_IDS: crate::media_card::MediaIds =
    crate::media_card::MediaIds { output: MEDIA_OUTPUT, shuffle: MEDIA_SHUFFLE, previous: MEDIA_PREVIOUS, play: MEDIA_PLAY, next: MEDIA_NEXT, seek: MEDIA_SEEK };
const TILES: i32 = 100;
const CIRCLES: i32 = 200;
const TOGGLES: i32 = 300;

/// What quick settings asks of its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickRequest {
    /// The clock: the calendar beside the panel.
    Calendar,
    /// "알림 ›": the notification centre takes its place.
    Notices,
    /// The home key: One TaskBar's settings.
    Settings,
    /// A toggle changed this `settings.json` key; the owner applies it.
    Preference(String),
    /// A quick settings page takes the panel's place (the player's output key, the Wi-Fi tile's shortcut).
    Page(crate::detail::Page),
}

/// The live sources quick settings watches while open.
#[derive(Clone, Default)]
pub struct QuickServices {
    pub audio: Option<Arc<AudioService>>,
    pub wifi: Option<Arc<WifiService>>,
    pub brightness: Option<Arc<BrightnessService>>,
    pub media: Option<Arc<MediaSessionService>>,
    pub dnd: Option<Arc<otb_system::DndService>>,
    pub radios: Option<Arc<otb_winrt::radios::RadiosService>>,
}

type AudioSub = Subscription<AudioState, AudioCommand, otb_system::audio::AudioWorkerDriver<otb_system::Win32AudioBackend>>;
type WifiSub = Subscription<WifiState, otb_system::WifiCommand, otb_system::wifi::WifiWorkerDriver<otb_system::wifi::Win32WifiBackend>>;
type LightSub = Subscription<otb_system::BrightnessState, BrightnessCommand, otb_system::brightness::BrightnessWorkerDriver<otb_system::brightness::WmiBrightnessBackend>>;
type DndSub = Subscription<otb_system::DndState, otb_system::DndCommand, otb_system::dnd::DndWorkerDriver<otb_system::QuietHoursDndBackend>>;
type RadioSub = Subscription<otb_winrt::radios::RadioState, otb_winrt::radios::RadioCommand, otb_winrt::radios::RadioWorkerDriver<otb_winrt::radios::WinRtRadioBackend>>;
type MediaSub = Subscription<MediaState, MediaCommand, otb_winrt::media_session::MediaWorkerDriver<otb_winrt::media_session::WinRtMediaBackend>>;

#[derive(Default)]
struct Subs {
    audio: Option<AudioSub>,
    wifi: Option<WifiSub>,
    light: Option<LightSub>,
    media: Option<MediaSub>,
    dnd: Option<DndSub>,
    radios: Option<RadioSub>,
}

/// Glass95.FlatCard: the 9.5 tiles are flat glass (before 9.5 a faint white).
fn flat_card(look: otb_theme::ThemeStyle) -> Color {
    if look.glass95() { Color::from_rgba8(0x1C, 0x2B, 0x3B, 0x3A) } else { Color::from_rgba8(255, 255, 255, 0x18) }
}

/// Glass95.FlatInactive: an off toggle.
fn flat_inactive(look: otb_theme::ThemeStyle) -> Color {
    if look.glass95() { Color::from_rgba8(0x18, 0x26, 0x34, 0x47) } else { Color::from_rgba8(0, 0, 0, 0x2A) }
}

fn open(target: &str) {
    let target = windows::core::HSTRING::from(target);
    // SAFETY: opens a settings page, app or file with the shell.
    unsafe { windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), &target, None, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL) };
}

/// The Samsung apps the shortcuts start, by a part of their AppsFolder id, else by name (`FindApps`).
fn find_apps(store: &DataStore) -> HashMap<&'static str, String> {
    const MARKERS: &[(&str, &str, Option<&str>, Option<&str>)] = &[
        ("samsung-settings", "SamsungSettings", Some("삼성 설정"), Some("Samsung Settings")),
        ("devices", "SamsungMyDevices", Some("주변 기기 연결"), None),
        ("buds", "SAMSUNGELECTRONICSCO.LTD.GalaxyBuds_", Some("Galaxy Buds"), Some("갤럭시 버즈")),
        ("ai-select", "SmartSelect_", None, None),
        ("quick-share", "SamsungQuickShare", None, None),
        ("second-screen", "SecondScreen", None, None),
        ("storage-share", "4438638898209", None, None),
        ("camera-share", "16297BCCB59BC", None, None),
    ];
    let apps: Vec<otb_storage::CatalogApp> = store.load_typed("apps.json").ok().flatten().unwrap_or_default();
    let mut found = HashMap::new();
    for (key, id, name, other) in MARKERS {
        let lower = id.to_lowercase();
        let by_id = apps.iter().find(|a| a.app_id.to_lowercase().contains(&lower));
        let by_name = || apps.iter().find(|a| Some(a.name.as_str()) == *name || Some(a.name.as_str()) == *other);
        if let Some(app) = by_id.or_else(by_name) {
            found.insert(*key, app.app_id.clone());
        }
    }
    found
}

pub struct Quick {
    store: DataStore,
    services: QuickServices,
    subs: Subs,
    window: isize,
    board: QuickLayout,
    order: QuickOrder,
    members: Vec<String>,
    settings: serde_json::Value,
    windows_dark: bool,
    awake: bool,
    installed: HashMap<&'static str, String>,
    /// The Samsung Settings key's icon.
    icons: otb_dock::paint::DockIcons,
    /// When the group last unfolded (its toggles come in), and whether the app's animations are on.
    unfold_at: Option<Instant>,
    motion: bool,
    audio: AudioState,
    wifi: WifiState,
    light: i32,
    media: MediaState,
    dnd: otb_system::DndState,
    radio: otb_winrt::radios::RadioState,
    expanded: bool,
    scroll: f32,
    group_scroll: f32,
    /// The board's scrolled view and its whole height, as last drawn.
    view: Rect,
    board_height: f32,
    /// The visible widgets as last drawn (the ids of tiles and circles index them).
    shown: Vec<otb_storage::QuickSlot>,
    sliders: [Rect; 2],
    vertical: [bool; 2],
    dragging: Option<usize>,
    group: Rect,
    requests: Vec<QuickRequest>,
    /// The power key's menu, to show (`PowerMenu`).
    menu: Option<windows::Win32::Foundation::POINT>,
    close: bool,
    /// "배치 편집": editing the board, its group's contents, the list of hidden items; the drag under way.
    editing: bool,
    contents: bool,
    picking: bool,
    drag: Option<edit::Drag>,
    /// Each widget's and group toggle's place as last drawn (panel DIPs), for the drags.
    frames: Vec<(String, Rect)>,
    member_rects: Vec<(String, Rect)>,
    step: f32,
    row_step: f32,
    pickable: Vec<String>,
    pick_rows: f32,
    pick_view: f32,
    pick_scroll: f32,
    pick_box: Rect,
    next_second: Option<Instant>,
    /// The 4 x 2 player (the shared media card) and when its wave wants the next frame.
    card: crate::media_card::MediaCard,
    wave_due: Option<Instant>,
    probe_media: bool,
}

impl Quick {
    pub fn new(store: DataStore, services: QuickServices) -> Self {
        Self {
            store,
            services,
            subs: Subs::default(),
            window: 0,
            board: QuickLayout::default(),
            order: QuickOrder::default(),
            members: Vec::new(),
            settings: serde_json::Value::Null,
            windows_dark: false,
            awake: false,
            installed: HashMap::new(),
            icons: otb_dock::paint::DockIcons::with_capacity(2),
            unfold_at: None,
            motion: true,
            audio: AudioState::default(),
            wifi: WifiState::default(),
            light: -1,
            media: MediaState::default(),
            dnd: otb_system::DndState::default(),
            radio: otb_winrt::radios::RadioState::default(),
            expanded: false,
            scroll: 0.0,
            group_scroll: 0.0,
            view: Rect::from_ltrb(0.0, 0.0, 0.0, 0.0),
            board_height: 0.0,
            shown: Vec::new(),
            sliders: [Rect::from_ltrb(0.0, 0.0, 0.0, 0.0); 2],
            vertical: [false; 2],
            dragging: None,
            group: Rect::from_ltrb(0.0, 0.0, 0.0, 0.0),
            requests: Vec::new(),
            menu: None,
            close: false,
            editing: false,
            contents: false,
            picking: false,
            drag: None,
            frames: Vec::new(),
            member_rects: Vec::new(),
            step: 0.0,
            row_step: 0.0,
            pickable: Vec::new(),
            pick_rows: 0.0,
            pick_view: 0.0,
            pick_scroll: 0.0,
            pick_box: Rect::from_ltrb(0.0, 0.0, 0.0, 0.0),
            next_second: None,
            card: crate::media_card::MediaCard::new(MEDIA_IDS),
            wave_due: None,
            probe_media: false,
        }
    }

    /// Previews (`ProbeEdit`): edit mode (1), the group's contents (2) or the list of hidden items (3); nothing is
    /// saved unless something is dragged or pressed.
    pub fn probe_edit(&mut self, stage: u8) {
        self.set_editing(true);
        if stage == 2 {
            self.set_contents(true);
        }
        self.picking = stage == 3;
    }

    /// Previews: a sample track in place of the system's session until the panel goes.
    /// Previews: the power key's menu at `at` (nothing is chosen).
    pub fn probe_power_menu(&mut self, at: windows::Win32::Foundation::POINT) {
        self.menu = Some(at);
    }

    pub fn probe_media(&mut self) {
        self.media = crate::media_card::sample();
        self.probe_media = true;
        self.wave_due = self.card.next_frame(&self.media, true);
    }

    /// Do-not-disturb as last read (available, on).
    pub fn dnd(&self) -> (bool, bool) {
        (self.dnd.available, self.dnd.enabled)
    }

    /// The radios as last read: (known, Wi-Fi on, Bluetooth on).
    pub fn radios(&self) -> (bool, bool, bool) {
        (self.radio.known, self.radio.wifi_on, self.radio.bluetooth_on)
    }

    /// What the panel asked of its owner since the last call.
    pub fn take_requests(&mut self) -> Vec<QuickRequest> {
        std::mem::take(&mut self.requests)
    }

    fn waker(&self) -> otb_winrt::Waker {
        let target = self.window;
        Arc::new(move || {
            // SAFETY: a stale window only makes the post fail.
            let _ = unsafe { PostMessageW(Some(HWND(target as *mut _)), WM_NULL, WPARAM(0), LPARAM(0)) };
        })
    }

    fn preference(&self, key: &str, standard: bool) -> bool {
        self.settings.get(key).and_then(serde_json::Value::as_bool).unwrap_or(standard)
    }

    /// `AppTheme.Dark`: `UITheme` 2 dark, 1 light, else Windows' apps mode.
    fn dark(&self) -> bool {
        let mode = self.settings.get("UITheme").and_then(serde_json::Value::as_i64).filter(|m| (0..=2).contains(m)).unwrap_or(0);
        mode == 2 || (mode != 1 && self.windows_dark)
    }

    fn handles(key: &str) -> bool {
        !matches!(key, "mute" | "efficiency" | "wifi" | "bluetooth" | "dnd") && quick_model::find(key).is_some()
    }

    fn on(&self, key: &str) -> bool {
        let Some(spec) = quick_model::find(key) else { return false };
        if let Some(preference) = spec.preference {
            return self.preference(preference, spec.standard);
        }
        match key {
            "theme" => self.dark(),
            "awake" => self.awake,
            "mute" => self.audio.muted,
            "wifi" => if self.radio.known { self.radio.wifi_on } else { self.wifi.connected },
            "bluetooth" => self.radio.known && self.radio.bluetooth_on,
            "dnd" => self.dnd.enabled,
            _ => false,
        }
    }

    fn available(&self, key: &str) -> bool {
        !matches!(key, "devices" | "buds" | "ai-select" | "quick-share" | "second-screen" | "storage-share" | "camera-share") || self.installed.contains_key(key)
    }

    /// The line under a wide tile's title.
    fn caption(&self, key: &str) -> String {
        let t = otb_i18n::t;
        let Some(spec) = quick_model::find(key) else { return String::new() };
        match key {
            "wifi" if self.wifi.connected => self.wifi.ssid.clone(),
            "wifi" => t(if (self.radio.known && self.radio.wifi_on) || (!self.radio.known && self.wifi.available) { "연결 안 됨" } else { "꺼짐" }),
            // ponytail: the connected devices' names come with the Bluetooth page.
            "bluetooth" if self.radio.known && self.radio.bluetooth_present => t(if self.radio.bluetooth_on { "연결 안 됨" } else { "꺼짐" }),
            "bluetooth" => t("연결 설정"),
            "second-screen" | "storage-share" | "camera-share" => t("연결 안 됨"),
            "dnd" | "efficiency" | "mute" => t(if self.on(key) { "켜짐" } else { "꺼짐" }),
            _ if spec.preference.is_some() || matches!(key, "theme" | "awake" | "startup") => t(if self.on(key) { "켜짐" } else { "꺼짐" }),
            _ => String::new(),
        }
    }

    /// A toggle: a switch changes in place; anything else is a shortcut.
    fn toggle(&mut self, key: &str) {
        let Some(spec) = quick_model::find(key) else { return };
        if let Some(preference) = spec.preference {
            let value = !self.on(key);
            if self.store.set_preference_bool(preference, value).is_ok() {
                // QuickSettingCatalog "solid-dock" also sets the background kind.
                if key == "solid-dock" {
                    let _ = self.store.set_preference_i32("DockBackgroundKind", i32::from(value));
                }
                if let Some(map) = self.settings.as_object_mut() {
                    map.insert(preference.into(), value.into());
                }
                self.requests.push(QuickRequest::Preference(preference.into()));
            }
            return;
        }
        match key {
            "theme" => {
                let mode = if self.dark() { 1 } else { 2 };
                if self.store.set_preference_i32("UITheme", mode).is_ok() {
                    if let Some(map) = self.settings.as_object_mut() {
                        map.insert("UITheme".into(), mode.into());
                    }
                    self.requests.push(QuickRequest::Preference("UITheme".into()));
                }
            }
            "awake" => {
                use windows::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
                // QuickActions.SetAwake: held by the UI thread; ends with the process.
                let flags = if self.awake { ES_CONTINUOUS } else { ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED };
                // SAFETY: plain execution-state request for this thread.
                if unsafe { SetThreadExecutionState(flags) }.0 != 0 {
                    self.awake = !self.awake;
                }
            }
            // The radio itself (`ToggleRadio`); without one Windows' page opens.
            "wifi" | "bluetooth" if self.radio.known && (if key == "wifi" { self.radio.wifi_present } else { self.radio.bluetooth_present }) => {
                use otb_winrt::radios::{RadioCommand, RadioKind};
                let kind = if key == "wifi" { RadioKind::Wifi } else { RadioKind::Bluetooth };
                if let Some(radios) = &self.services.radios {
                    radios.send(RadioCommand::SetEnabled { kind, enabled: !self.on(key) });
                }
            }
            // Windows' do-not-disturb; its page when it cannot be read here.
            "dnd" if self.dnd.available => {
                if let Some(dnd) = &self.services.dnd {
                    dnd.send(otb_system::DndCommand::Toggle);
                }
            }
            "mute" => {
                if let Some(audio) = &self.services.audio {
                    audio.send(AudioCommand::SetMuted(!self.audio.muted));
                }
            }
            _ => self.shortcut(key),
        }
    }

    fn shortcut(&mut self, key: &str) {
        if let Some(app) = self.installed.get(key) {
            open(&format!("shell:AppsFolder\\{app}"));
            self.close = true;
            return;
        }
        if key == "wifi" || key == "bluetooth" {
            let page = if key == "wifi" { crate::detail::Page::Wifi } else { crate::detail::Page::Bluetooth };
            self.requests.push(QuickRequest::Page(page));
            return;
        }
        let Some(target) = shortcut_target(key) else {
            tracing::debug!(key, "quick shortcut not native yet");
            return;
        };
        open(target);
        self.close = true;
    }

    fn group_rows(&self) -> i32 {
        ((self.members.len() as i32 + 3) / 4 + 1).clamp(2, 5)
    }

    fn slider_at(&mut self, which: usize, at: Point) {
        let r = self.sliders[which];
        let span = if self.vertical[which] { r.height() } else { r.width() };
        if span <= 0.0 {
            return;
        }
        // A tall slider fills from the bottom.
        let part = if self.vertical[which] { (r.bottom - at.y) / span } else { (at.x - r.left) / span };
        let value = (part.clamp(0.0, 1.0) * 100.0).round() as u8;
        if which == 0 {
            self.light = i32::from(value);
            if let Some(light) = &self.services.brightness {
                light.send(BrightnessCommand::SetLevel(value));
            }
        } else {
            self.audio.volume = value;
            if let Some(audio) = &self.services.audio {
                audio.send(AudioCommand::SetVolume(value));
                if self.audio.muted && value > 0 {
                    audio.send(AudioCommand::SetMuted(false));
                }
            }
        }
    }

    /// The app's animations (`Animations` and Windows' own): off, the group unfolds at once.
    pub fn set_motion(&mut self, on: bool) {
        self.motion = on;
    }

    /// Seconds since the group unfolded, while its toggles still come in.
    fn unfolding(&self) -> Option<f32> {
        let t = self.unfold_at?.elapsed().as_secs_f32();
        (t < 0.22 + 0.02 * self.members.len() as f32).then_some(t)
    }

    fn draw_header(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let right = p.width - RIGHT;
        // SAFETY: reads the local time.
        let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let time = format!("{}:{:02}:{:02}", now.wHour, now.wMinute, now.wSecond);
        let date = otb_shell::i18n::format_date(&now, "M월 d일 dddd");
        let (left, top) = (LEFT + 4.0, TOP);
        // The time (23 semibold) over the date (11).
        let (time_h, date_h) = (30.0, 15.0);
        let block = top + (HEADER - time_h - date_h) / 2.0;
        let clock_w = p.text_width(&time, 23.0, 600).max(p.text_width(&date, 11.0, 400));
        let (ink, soft) = (p.ink(), p.muted());
        p.press(CLOCK, Rect::from_ltrb(left, top, left + clock_w, top + HEADER), |p| {
            p.label(&time, 23.0, 600, TextAlign::Leading, Rect::from_ltrb(left, block, right, block + time_h), ink)?;
            p.label(&date, 11.0, 400, TextAlign::Leading, Rect::from_ltrb(left, block + time_h, right, block + time_h + date_h), soft)
        })?;
        // The keys at the right (32, glyph 21).
        let tool = 32.0;
        let samsung = self.installed.get("samsung-settings").cloned();
        let keys: Vec<(i32, &str)> = samsung.iter().map(|_| (SAMSUNG, "settings")).chain([(HOME, "home"), (POWER, "power")]).collect();
        let mut x = right - 2.0 - tool * keys.len() as f32;
        for (id, glyph) in keys {
            let key = Rect::from_ltrb(x, top + (HEADER - tool) / 2.0, x + tool, top + (HEADER + tool) / 2.0);
            let middle = Point::new(key.left + tool / 2.0, key.top + tool / 2.0);
            let icon = match (&samsung, id) {
                (Some(app), SAMSUNG) => {
                    let source = format!("shell:AppsFolder\\{app}");
                    self.icons.bitmap_for(&p.dc, app, move || source, (24.0 * p.scale()).round() as u32)
                }
                _ => None,
            };
            p.press(id, key, |p| match &icon {
                Some(bitmap) => {
                    p.bitmap(bitmap, Rect::from_ltrb(middle.x - 12.0, middle.y - 12.0, middle.x + 12.0, middle.y + 12.0));
                    Ok(())
                }
                None => p.named(glyph, middle, 21.0, ink, None),
            })?;
            x += tool;
        }
        Ok(())
    }

    fn draw_footer(&self, p: &mut Painter<'_, '_>) -> WinResult<f32> {
        let right = p.width - RIGHT;
        let footer = p.height - BOTTOM - FOOTER;
        let ink = p.ink();
        let (level, connected) = otb_widgets::battery_pill::system_battery_level();
        if let Some(level) = level {
            let pill = Rect::from_ltrb(LEFT + 3.0, footer + 3.0, LEFT + 3.0 + 62.0, footer + 28.0);
            p.press(BATTERY, pill, |p| p.battery(pill, Some(level), connected))?;
        }
        let edit_text = otb_i18n::t(if self.editing { "완료" } else { "배치 편집" });
        let edit_w = p.text_width(&edit_text, 11.0, 400) + 20.0;
        let edit = Rect::from_ltrb((p.width - edit_w) / 2.0, footer, (p.width + edit_w) / 2.0, footer + FOOTER);
        p.press(EDIT, edit, |p| {
            p.card(edit, FOOTER / 2.0)?;
            p.label(&edit_text, 11.0, 400, TextAlign::Center, edit, ink)
        })?;
        let notice_text = format!("{}  ›", otb_i18n::t("알림"));
        let notice_w = p.text_width(&notice_text, 13.0, 400) + 8.0 + 1.3;
        let notices = Rect::from_ltrb(right - 3.0 - notice_w, footer, right - 3.0, footer + FOOTER);
        p.press(NOTICES, notices, |p| {
            p.card(notices, FOOTER / 2.0)?;
            p.label(&notice_text, 13.0, 400, TextAlign::Leading, Rect::from_ltrb(notices.left + 8.0, notices.top, notices.right + 4.0, notices.bottom), ink)
        })?;
        Ok(footer)
    }

    fn draw_board(&mut self, p: &mut Painter<'_, '_>, top: f32, bottom: f32) -> WinResult<()> {
        let inner = p.width - LEFT - RIGHT;
        let step = (inner + GAP) / 4.0;
        let row_step = CONTROL.min(step - GAP) + GAP;
        (self.step, self.row_step) = (step, row_step);
        let media_idle = (!self.media.active || self.media.title.is_empty()) && !self.editing;
        let presented = self.board.presented(media_idle, if self.expanded { self.group_rows() } else { 0 });
        self.shown = presented.items.into_iter().filter(|s| !s.hidden).collect();
        let rows = self.shown.iter().map(|s| s.y + s.rows).max().unwrap_or(0);
        self.board_height = (rows as f32 * row_step - GAP).max(0.0);
        self.view = Rect::from_ltrb(0.0, top, p.width, bottom);
        self.scroll = self.scroll.clamp(0.0, (self.board_height - self.view.height()).max(0.0));
        self.sliders = [Rect::from_ltrb(0.0, 0.0, 0.0, 0.0); 2];
        let shown = self.shown.clone();
        let scroll = self.scroll;
        self.frames.clear();
        self.member_rects.clear();
        // The widget being dragged is drawn last, over the others.
        let dragged = self.drag.as_ref().filter(|d| !d.member).map(|d| d.key.clone());
        let mut order: Vec<usize> = (0..shown.len()).collect();
        order.sort_by_key(|&i| Some(&shown[i].key) == dragged.as_ref());
        let most = (self.board_height - self.view.height()).max(0.0);
        p.scrolled(self.view, (scroll > 0.5, scroll < most - 0.5), |p| {
            for i in order {
                let slot = &shown[i];
                let w = if slot.columns == 1 { (step - GAP).min(row_step - GAP) } else { slot.columns as f32 * step - GAP };
                let left = LEFT + slot.x as f32 * step + if slot.columns == 1 { (step - GAP - w) / 2.0 } else { 0.0 };
                let y = top + slot.y as f32 * row_step - scroll;
                let rect = Rect::from_ltrb(left, y, left + w, y + slot.rows as f32 * row_step - GAP);
                if rect.bottom < top || rect.top > bottom {
                    continue;
                }
                self.frames.push((slot.key.clone(), rect));
                if !self.editing {
                    self.draw_widget(p, slot, i, rect)?;
                    continue;
                }
                // QuickWidgetFrame.Editing: the body dims to 72 % and takes no clicks; the group stays itself while
                // its contents are edited.
                if self.contents && slot.key == "toggles" {
                    self.draw_widget(p, slot, i, rect)?;
                } else {
                    p.inert = true;
                    let drawn = p.faded(0.72, |p| self.draw_widget(p, slot, i, rect));
                    p.inert = false;
                    drawn?;
                }
                self.draw_edit_frame(p, slot, i, rect)?;
            }
            Ok(())
        })
    }

    fn draw_widget(&mut self, p: &mut Painter<'_, '_>, slot: &otb_storage::QuickSlot, index: usize, rect: Rect) -> WinResult<()> {
        if quick_model::slider(&slot.key) {
            return self.draw_slider(p, slot, rect);
        }
        // QuickWidgetFrame: flat card, round ends for one row or one column, else at most 32.
        let corner = if slot.columns == 1 || slot.rows == 1 { rect.width().min(rect.height()) / 2.0 } else { 32.0f32.min(rect.width().min(rect.height()) / 2.0) };
        p.fill(rect, corner, flat_card(p.look))?;
        match slot.key.as_str() {
            "toggles" => self.draw_toggles(p, slot, rect),
            // While something plays and the widget is two rows: the media card.
            "media" if self.media.active && rect.height() > 90.0 => {
                let device = self.audio.device_name.clone();
                self.card.draw(p, rect, corner, &self.media, &device)
            }
            "media" => self.draw_media(p, rect),
            _ => self.draw_tile(p, slot, index, rect),
        }
    }

    fn draw_tile(&self, p: &mut Painter<'_, '_>, slot: &otb_storage::QuickSlot, index: usize, rect: Rect) -> WinResult<()> {
        let Some(spec) = quick_model::find(&slot.key) else { return Ok(()) };
        let (w, h) = (rect.width(), rect.height());
        let solo = slot.columns == 1 && slot.rows == 1;
        let tall = slot.rows > 1;
        // A solo tile is all toggle (min(w, h) - 2, glyph 25); a wide one has a 42 toggle 7 in from the left (glyph
        // 22) and the words 18 after it.
        let size = if solo { 28.0f32.max(w.min(h) - 2.0) } else { 42.0f32.min(28.0f32.max((w - 12.0).min(h - 10.0))) };
        let cx = if solo { (rect.left + rect.right) / 2.0 } else { rect.left + if tall { 5.0 } else { 7.0 } + size / 2.0 };
        let cy = if tall { rect.top + 7.0 + size / 2.0 } else { (rect.top + rect.bottom) / 2.0 };
        let on = self.on(&slot.key);
        let available = !Self::handles(&slot.key) || self.available(&slot.key);
        let title = otb_i18n::t(spec.title);
        let caption = self.caption(&slot.key);
        let (ink, soft, on_face, on_ink) = (p.ink(), p.muted(), otb_theme::on_face_color(p.look, 1.0), otb_theme::on_ink_color(p.look, 1.0));
        let inactive = flat_inactive(p.look);
        let glyph = if slot.key == "mute" && self.audio.muted { "mute" } else { spec.icon };
        let bars = match self.wifi.signal {
            75.. => 3,
            40..=74 => 2,
            1..=39 => 1,
            _ => 0,
        };
        let wifi = (slot.key == "wifi").then_some(otb_theme::WifiMark { bars, generation: 0, traffic: -1 });
        p.faded(if available { 1.0 } else { 0.45 }, |p| {
            if !solo {
                p.press(TILES + index as i32, rect, |p| {
                    let (words_left, words_right) = (rect.left + size + 18.0, rect.right - 8.0);
                    let (name_h, caption_h) = (18.0, if caption.is_empty() { 0.0 } else { 15.0 });
                    let top = (rect.top + rect.bottom - name_h - caption_h) / 2.0;
                    p.label(&title, 13.0, 600, TextAlign::Leading, Rect::from_ltrb(words_left, top, words_right, top + name_h), ink)?;
                    if !caption.is_empty() {
                        p.label(&caption, 10.5, 400, TextAlign::Leading, Rect::from_ltrb(words_left, top + name_h, words_right, top + name_h + caption_h), soft)?;
                    }
                    Ok(())
                })?;
            }
            let circle = Rect::from_ltrb(cx - size / 2.0, cy - size / 2.0, cx + size / 2.0, cy + size / 2.0);
            p.press(if solo { TILES } else { CIRCLES } + index as i32, circle, |p| {
                p.circle(Point::new(cx, cy), size / 2.0, if on { on_face } else { inactive })?;
                p.named(glyph, Point::new(cx, cy), if solo { 25.0 } else { 22.0 }, if on { on_ink } else { ink }, wifi)
            })
        })
    }

    fn draw_toggles(&mut self, p: &mut Painter<'_, '_>, slot: &otb_storage::QuickSlot, rect: Rect) -> WinResult<()> {
        // Folded: the slot's rows of the slot's columns (one row never wider than the members); expanded: four columns
        // of 86-high rows with the names. 48 circles with a 24 glyph; the 27 x 2.5 bar at the bottom unfolds it.
        self.group = rect;
        let tall = self.expanded;
        let count = self.members.len() as i32;
        let across = if tall { 4 } else if slot.rows == 1 { slot.columns.min(count).max(1) } else { slot.columns };
        let visible = if tall { count } else { count.min(slot.columns * slot.rows) };
        let padding = if tall { 10.0 } else { 3.0 };
        let cell = (rect.width() - padding * 2.0) / across as f32;
        let inset = if tall { 12.0 } else if slot.rows == 1 { 0.0 } else { 7.0 };
        let row_h = if tall { 86.0 } else { (rect.height() - inset * 2.0) / slot.rows as f32 };
        let size = ((p.width - LEFT - RIGHT - 30.0) / 4.0 - 8.0).clamp(28.0, 48.0);
        let (ink, soft, on_face, on_ink, inactive) = (p.ink(), p.muted(), otb_theme::on_face_color(p.look, 1.0), otb_theme::on_ink_color(p.look, 1.0), flat_inactive(p.look));
        let members = self.members.clone();
        let group_scroll = self.group_scroll;
        let unfold = self.unfolding().filter(|_| tall);
        let clip = Rect::from_ltrb(rect.left, rect.top + if tall { 4.0 } else { 0.0 }, rect.right, rect.bottom - if self.contents { 28.0 } else if tall { 18.0 } else { 0.0 });
        p.clipped(clip, |p| {
            for (i, key) in members.iter().enumerate().take(visible.max(0) as usize) {
                let Some(spec) = quick_model::find(key) else { continue };
                let cx = rect.left + padding + cell * ((i as i32 % across) as f32 + 0.5);
                let top = rect.top + inset + row_h * (i as i32 / across) as f32 - if tall { group_scroll } else { 0.0 };
                let cy = top + if tall { size / 2.0 } else { row_h / 2.0 };
                if tall && (cy + size / 2.0 < clip.top || cy - size / 2.0 > clip.bottom) {
                    continue;
                }
                let on = self.on(key);
                let glyph = if key == "mute" && self.audio.muted { "mute" } else { spec.icon };
                // The toggle dragged in the group follows the pointer.
                let (cx, cy) = match &self.drag {
                    Some(d) if d.member && d.moved && d.key == *key => (d.at.x, d.at.y),
                    _ => (cx, cy),
                };
                let circle = Rect::from_ltrb(cx - size / 2.0, cy - size / 2.0, cx + size / 2.0, cy + size / 2.0);
                let body = |p: &mut Painter<'_, '_>| {
                    p.circle(Point::new(cx, cy), size / 2.0, if on { on_face } else { inactive })?;
                    p.named(glyph, Point::new(cx, cy), size * 0.5, if on { on_ink } else { ink }, None)
                };
                // Unfolding: each toggle a little after the one before, rising 10 DIPs and fading in.
                let k = unfold.map_or(1.0, |t| {
                    let t = ((t - 0.02 * i as f32) / 0.22).clamp(0.0, 1.0);
                    1.0 - (1.0 - t).powi(3)
                });
                p.moved(0.0, 10.0 * (1.0 - k), k, |p| {
                    if self.contents {
                        self.member_rects.push((key.clone(), Rect::from_ltrb(cx - cell / 2.0, cy - size / 2.0, cx + cell / 2.0, cy + size / 2.0 + if tall { 22.0 } else { 0.0 })));
                        body(p)?;
                    } else {
                        p.press(TOGGLES + i as i32, circle, body)?;
                    }
                    if tall {
                        let name = otb_i18n::t(spec.title);
                        p.label(&name, 11.0, 400, TextAlign::Center, Rect::from_ltrb(cx - cell / 2.0, cy + size / 2.0 + 6.0, cx + cell / 2.0, cy + size / 2.0 + 22.0), soft)?;
                    }
                    Ok(())
                })?;
            }
            Ok(())
        })?;
        let mid = (rect.left + rect.right) / 2.0;
        if members.is_empty() {
            let hint = otb_i18n::t("단독 토글에서 ‘그룹에 넣기’를 선택하세요");
            p.label(&hint, 11.0, 400, TextAlign::Center, rect, soft)?;
        }
        if self.contents {
            // While the contents are edited the bar is a word that goes back.
            let back = Rect::from_ltrb(mid - 80.0, rect.bottom - 24.0, mid + 80.0, rect.bottom - 1.0);
            let word = otb_i18n::t("크기 조절로 돌아가기");
            return p.press(EXPAND, back, |p| p.label(&word, 11.0, 400, TextAlign::Center, back, ink));
        }
        let handle = Rect::from_ltrb(mid - 26.0, rect.bottom - 13.0, mid + 26.0, rect.bottom);
        let bar = otb_theme::wash_color(p.look, 0x88 as f32 / 255.0);
        p.press(EXPAND, handle, |p| {
            let y = (handle.top + handle.bottom) / 2.0;
            p.fill(Rect::from_ltrb(mid - 13.5, y - 1.25, mid + 13.5, y + 1.25), 1.25, bar)
        })
    }

    fn draw_slider(&mut self, p: &mut Painter<'_, '_>, slot: &otb_storage::QuickSlot, rect: Rect) -> WinResult<()> {
        let volume = slot.key == "volume";
        let which = usize::from(volume);
        let value = if volume { if self.audio.muted { 0 } else { i32::from(self.audio.volume) } } else { self.light.max(0) };
        // A slider resized to one column and more rows stands upright.
        let vertical = slot.rows > 1;
        self.vertical[which] = vertical;
        self.sliders[which] = rect;
        p.slider(rect, value, vertical)?;
        let glyph = if volume {
            if self.audio.muted || self.audio.volume == 0 {
                "mute"
            } else if self.audio.volume <= 33 {
                "volume-low"
            } else {
                "volume"
            }
        } else {
            "brightness"
        };
        let (w, h) = (rect.width(), rect.height());
        let cross = if vertical { w } else { h };
        let centre = if vertical { Point::new(rect.left + w / 2.0, rect.bottom - w * 0.5) } else { Point::new(rect.left + h * 0.5, rect.top + h / 2.0) };
        let icon = cross * 0.44 + 2.0;
        // White on the empty track, the fill's ink where the fill covers it.
        let empty = if p.look.glass95() && p.look.day { p.ink() } else { Color::WHITE };
        p.named(glyph, centre, icon, empty, None)?;
        let fill = (if vertical { h } else { w }) * value.clamp(0, 100) as f32 / 100.0;
        if fill > 0.0 {
            let filled = if vertical { Rect::from_ltrb(rect.left, rect.bottom - fill, rect.right, rect.bottom) } else { Rect::from_ltrb(rect.left, rect.top, rect.left + fill, rect.bottom) };
            let ink = otb_theme::on_ink_color(p.look, 1.0);
            p.clipped(filled, |p| p.named(glyph, centre, icon, ink, None))?;
        }
        Ok(())
    }

    fn draw_media(&self, p: &mut Painter<'_, '_>, rect: Rect) -> WinResult<()> {
        // The one-row media widget: a 36 cover place in a 46 column, the title at 12, play/pause (35) while something
        // plays, and the output key (28). ponytail: the cover picture and the two-row card come with the media slice.
        let ink = p.ink();
        let cy = (rect.top + rect.bottom) / 2.0;
        let (left, right) = (rect.left + 10.0, rect.right - 8.0);
        let art = Rect::from_ltrb(left + 5.0, cy - 18.0, left + 41.0, cy + 18.0);
        p.press(MEDIA_ART, art, |p| p.named("volume", Point::new((art.left + art.right) / 2.0, cy), 22.0, ink, None))?;
        let active = self.media.active && !self.media.title.is_empty();
        let output_left = right - 28.0;
        let play_left = if active { output_left - 35.0 } else { output_left };
        let title = if !active {
            otb_i18n::t("재생 중인 미디어 없음")
        } else if self.media.artist.is_empty() {
            self.media.title.clone()
        } else {
            format!("{} · {}", self.media.title, self.media.artist)
        };
        p.label(&title, 12.0, 400, TextAlign::Leading, Rect::from_ltrb(left + 46.0, rect.top, play_left - 4.0, rect.bottom), ink)?;
        if active {
            let play = Rect::from_ltrb(play_left, cy - 16.0, play_left + 35.0, cy + 16.0);
            let glyph = if self.media.playing { "pause" } else { "play" };
            p.press(MEDIA_PLAY, play, |p| p.named(glyph, Point::new(play_left + 17.5, cy), 22.0, ink, None))?;
        }
        let output = Rect::from_ltrb(output_left - 2.0, cy - 16.0, output_left + 30.0, cy + 16.0);
        p.press(MEDIA_OUTPUT, output, |p| p.named("audio-output", Point::new(output_left + 14.0, cy), 21.0, ink, None))
    }
}

/// `QuickWindow.BuildPowerMenu`'s choices.
const MENU_LOCK: i32 = 1;
const MENU_SLEEP: i32 = 2;
const MENU_SHUT_DOWN: i32 = 3;
const MENU_RESTART: i32 = 4;
const MENU_POWER_PAGE: i32 = 5;

impl PanelContent for Quick {
    /// The power menu: shut down, restart, sleep, lock, then the power page.
    fn take_menu(&mut self) -> Option<(Vec<otb_widgets::glass_menu::GlassMenuItem>, windows::Win32::Foundation::POINT)> {
        use otb_widgets::glass_menu::GlassMenuItem;
        let at = self.menu.take()?;
        let item = |id, text: &str, glyph| GlassMenuItem { glyph: Some(glyph), ..GlassMenuItem::action(id, otb_i18n::t(text)) };
        let items = vec![
            item(MENU_SHUT_DOWN, "전원 끄기", "power"),
            item(MENU_RESTART, "다시 시작", "rotation"),
            item(MENU_SLEEP, "절전", "moon"),
            item(MENU_LOCK, "잠금", "lock"),
            GlassMenuItem::separator(),
            item(MENU_POWER_PAGE, "배터리 및 전원", "battery"),
        ];
        Some((items, at))
    }

    fn menu_chosen(&mut self, id: i32) {
        match id {
            0 => return,
            MENU_POWER_PAGE => {
                self.requests.push(QuickRequest::Page(crate::detail::Page::Power));
                return;
            }
            _ => {}
        }
        self.close = true;
        use crate::system_actions::{PowerAction, run};
        match id {
            MENU_LOCK => run(PowerAction::Lock),
            MENU_SLEEP => run(PowerAction::Sleep),
            MENU_SHUT_DOWN => run(PowerAction::ShutDown),
            MENU_RESTART => run(PowerAction::Restart),
            _ => {}
        }
    }

    fn bind(&mut self, window: HWND) {
        self.window = window.0 as isize;
        self.icons.set_wake(window);
    }

    fn load(&mut self) {
        self.board = QuickLayout::load(&self.store);
        self.order = QuickOrder::load(&self.store);
        self.members = self.order.members().into_iter().map(str::to_owned).collect();
        self.settings = self.store.load_typed("settings.json").ok().flatten().unwrap_or(serde_json::Value::Object(Default::default()));
        self.windows_dark = otb_theme::WindowsLook::read().apps_dark;
        self.installed = find_apps(&self.store);
        (self.expanded, self.scroll, self.group_scroll, self.dragging, self.close) = (false, 0.0, 0.0, None, false);
        (self.editing, self.contents, self.picking, self.drag) = (false, false, false, None);
        // The sources, while open only; their first states come with the subscriptions.
        let wake = self.waker();
        self.subs.audio = self.services.audio.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&wake)));
        self.subs.wifi = self.services.wifi.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&wake)));
        self.subs.light = self.services.brightness.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&wake)));
        self.subs.media = self.services.media.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&wake)));
        self.subs.dnd = self.services.dnd.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&wake)));
        self.subs.radios = self.services.radios.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&wake)));
        self.card.reset();
        self.poll();
        self.next_second = Some(next_second());
        self.wave_due = self.card.next_frame(&self.media, true);
    }

    fn left(&mut self) {
        self.wave_due = None;
        self.card.reset();
        self.end_drag(true);
        self.picking = false;
        self.subs = Subs::default();
        self.next_second = None;
        self.dragging = None;
    }

    fn released(&mut self) {
        self.card.release();
        self.icons = otb_dock::paint::DockIcons::with_capacity(2);
        self.icons.set_wake(HWND(self.window as *mut _));
    }

    fn poll(&mut self) -> bool {
        let mut changed = self.icons.take_arrived();
        if let Some(s) = self.subs.audio.as_ref().and_then(|s| s.receiver().try_iter().last())
            && self.dragging != Some(1)
        {
            changed |= s != self.audio;
            self.audio = s;
        }
        if let Some(s) = self.subs.wifi.as_ref().and_then(|s| s.receiver().try_iter().last()) {
            changed |= s != self.wifi;
            self.wifi = s;
        }
        if let Some(s) = self.subs.light.as_ref().and_then(|s| s.receiver().try_iter().last())
            && self.dragging != Some(0)
        {
            let level = if s.available { i32::from(s.level) } else { -1 };
            changed |= level != self.light;
            self.light = level;
        }
        if let Some(s) = self.subs.radios.as_ref().and_then(|s| s.receiver().try_iter().last()) {
            changed |= s != self.radio;
            self.radio = s;
        }
        if let Some(s) = self.subs.dnd.as_ref().and_then(|s| s.receiver().try_iter().last()) {
            changed |= s != self.dnd;
            self.dnd = s;
        }
        if let Some(s) = self.subs.media.as_ref().and_then(|s| s.receiver().try_iter().last())
            && !self.probe_media
        {
            changed |= s != self.media;
            self.media = s;
        }
        if changed {
            self.wave_due = self.card.next_frame(&self.media, true);
        }
        changed
    }

    fn preferred(&self) -> (f32, f32) {
        // 380 wide, min(650, max(320, screen - 100)) high: clamped to the screen by the placement.
        (WIDTH, HEIGHT)
    }

    /// `DockGeometry.Popup` (bottom edge): 12 from the right, the dock band and 8 above the bottom.
    fn position(&self, (w, h): (f32, f32), at: &Placing) -> Point {
        let (sw, sh) = at.screen;
        let x = sw - w - 12.0;
        let y = sh - h - if at.vertical { 0.0 } else { at.band } - 8.0;
        Point::new(x.min(sw - w - 12.0).max(12.0), y.min(sh - h - 12.0).max(12.0))
    }

    /// The group's toggles coming in.
    fn step(&mut self, _seconds: f64) -> bool {
        if self.unfolding().is_none() {
            self.unfold_at = None;
        }
        self.unfold_at.is_some()
    }

    fn due(&self) -> Option<Instant> {
        [self.next_second, self.wave_due].into_iter().flatten().min()
    }

    /// The clock's seconds and the media card's wave.
    fn time_changed(&mut self) -> bool {
        let now = Instant::now();
        if self.next_second.is_some_and(|at| now >= at) {
            self.next_second = Some(next_second());
        }
        self.wave_due = self.card.next_frame(&self.media, self.next_second.is_some());
        true
    }

    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        self.draw_header(p)?;
        let footer = self.draw_footer(p)?;
        let mut top = TOP + HEADER + HEADER_GAP;
        if self.editing {
            self.draw_edit_hint(p, top)?;
            top += edit::HINT_HEIGHT;
        }
        self.draw_board(p, top, footer - FOOTER_GAP)?;
        if self.picking {
            self.draw_picker(p, footer - FOOTER_GAP)?;
        }
        Ok(())
    }

    fn pointer(&mut self, message: u32, at: Point) -> bool {
        if !self.editing
            && let Some(action) = self.card.pointer(message, at, &self.media)
        {
            if let Some(crate::media_card::MediaAction::Command(command)) = action
                && let Some(media) = &self.services.media
            {
                media.send(command);
            }
            return true;
        }
        if (self.editing || self.picking) && self.edit_pointer(message, at) {
            return true;
        }
        if self.editing && message == WM_LBUTTONDOWN {
            // The sliders take no drags while the board is edited.
            return false;
        }
        let inside = |r: &Rect| r.width() > 0.0 && at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom;
        match message {
            WM_LBUTTONDOWN => {
                let Some(which) = (0..2).find(|&i| inside(&self.sliders[i])) else { return false };
                if which == 0 && self.light < 0 {
                    // No software brightness on this display.
                    return true;
                }
                self.dragging = Some(which);
                self.slider_at(which, at);
                true
            }
            WM_MOUSEMOVE => {
                let Some(which) = self.dragging else { return false };
                self.slider_at(which, at);
                true
            }
            WM_LBUTTONUP => {
                let Some(which) = self.dragging.take() else { return false };
                self.slider_at(which, at);
                true
            }
            _ => self.dragging.take().is_some(),
        }
    }

    fn wheel(&mut self, delta: i16, at: Point) -> bool {
        let inside = |r: &Rect| at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom;
        let step = f32::from(delta) / 120.0 * 48.0;
        if self.picking {
            self.pick_scroll = (self.pick_scroll - step).clamp(0.0, (self.pick_rows - self.pick_view).max(0.0));
            return true;
        }
        // QuickSliderScroll: the wheel over a slider changes it.
        if self.preference("QuickSliderScroll", false)
            && let Some(which) = (0..2).find(|&i| inside(&self.sliders[i]))
        {
            if which == 0 && self.light < 0 {
                return false;
            }
            let value = (if which == 0 { self.light } else { i32::from(self.audio.volume) } + if delta > 0 { 2 } else { -2 }).clamp(0, 100) as u8;
            if which == 0 {
                self.light = i32::from(value);
                if let Some(light) = &self.services.brightness {
                    light.send(BrightnessCommand::SetLevel(value));
                }
            } else if let Some(audio) = &self.services.audio {
                self.audio.volume = value;
                audio.send(AudioCommand::SetVolume(value));
            }
            return true;
        }
        // The expanded group scrolls its own rows before the board does.
        if self.expanded && inside(&self.group) {
            let overflow = ((self.members.len() as f32 + 3.0) / 4.0).floor() * 86.0 + 34.0 - self.group.height();
            let next = (self.group_scroll - step).clamp(0.0, overflow.max(0.0));
            if next != self.group_scroll {
                self.group_scroll = next;
                return true;
            }
        }
        let next = (self.scroll - step).clamp(0.0, (self.board_height - self.view.height()).max(0.0));
        let moved = next != self.scroll;
        self.scroll = next;
        moved
    }

    fn pressed(&mut self, id: i32) {
        if self.edit_pressed(id) {
            return;
        }
        match id {
            TOGGLES..edit::REMOVE => {
                if let Some(key) = self.members.get((id - TOGGLES) as usize).cloned() {
                    self.toggle(&key);
                }
            }
            TILES..TOGGLES => {
                let circle = id >= CIRCLES;
                let index = (if circle { id - CIRCLES } else { id - TILES }) as usize;
                let Some(slot) = self.shown.get(index).cloned() else { return };
                let solo = slot.columns == 1 && slot.rows == 1;
                if circle || solo {
                    self.toggle(&slot.key);
                } else {
                    self.shortcut(&slot.key);
                }
            }
            EXPAND if self.contents => self.set_contents(false),
            EXPAND => {
                self.expanded = !self.expanded;
                self.group_scroll = 0.0;
                self.unfold_at = (self.expanded && self.motion).then(Instant::now);
            }
            EDIT => self.set_editing(!self.editing),
            CLOCK => self.requests.push(QuickRequest::Calendar),
            NOTICES => self.requests.push(QuickRequest::Notices),
            POWER => {
                let mut at = windows::Win32::Foundation::POINT::default();
                // SAFETY: plain cursor read.
                let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at) };
                self.menu = Some(at);
            }
            HOME => {
                self.requests.push(QuickRequest::Settings);
                self.close = true;
            }
            SAMSUNG => {
                if let Some(app) = self.installed.get("samsung-settings") {
                    otb_dock::actions::launch(format!("shell:AppsFolder\\{app}"), false);
                    self.close = true;
                }
            }
            BATTERY => self.requests.push(QuickRequest::Page(crate::detail::Page::Power)),
            MEDIA_SHUFFLE | MEDIA_PREVIOUS | MEDIA_NEXT => {
                if let Some(crate::media_card::MediaAction::Command(command)) = self.card.pressed(id, &self.media)
                    && let Some(media) = &self.services.media
                {
                    media.send(command);
                }
            }
            MEDIA_PLAY => {
                if let Some(media) = &self.services.media {
                    media.send(MediaCommand::PlayPause);
                }
            }
            MEDIA_OUTPUT => self.requests.push(QuickRequest::Page(crate::detail::Page::Sound)),
            MEDIA_ART => tracing::debug!(id, "quick key not native yet"),
            _ => {}
        }
    }

    fn back(&mut self) -> bool {
        self.edit_back()
    }

    fn wants_close(&mut self) -> bool {
        std::mem::take(&mut self.close)
    }
}

/// The next whole second of the clock (10 ms after it turns).
fn next_second() -> Instant {
    // SAFETY: reads the local time.
    let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    Instant::now() + Duration::from_millis(1010 - u64::from(now.wMilliseconds))
}

/// What a shortcut key opens (a settings page, a tool, an app), `None` for keys that are not shortcuts.
pub fn shortcut_target(key: &str) -> Option<&'static str> {
    Some(match key {
        "windows" => "ms-settings:",
        "capture" => "ms-screenclip:",
        "manager" => "taskmgr.exe",
        "night-light" => "ms-settings:nightlight",
        "dnd" => "ms-settings:notifications",
        "efficiency" => "ms-settings:powersleep",
        "startup" => "ms-settings:startupapps",
        "timer" | "stopwatch" => "ms-clock:",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_read_their_settings_and_captions_follow() {
        let mut q = Quick::new(DataStore::from_env(), QuickServices::default());
        q.settings = serde_json::json!({ "Hover": false, "UITheme": 2 });
        assert!(!q.on("hover"), "a saved switch");
        assert!(q.on("seconds"), "its default when unsaved");
        assert!(q.on("theme"), "UITheme 2 is dark");
        assert_eq!(q.caption("hover"), otb_i18n::t("꺼짐"));
        assert!(!q.available("buds") && q.available("windows"), "Samsung apps need to be installed");
        assert!(Quick::handles("theme") && !Quick::handles("wifi"));
        q.members = (0..9).map(|i| i.to_string()).collect();
        assert_eq!(q.group_rows(), 4);
        // The board's view: a slider follows the pointer along it.
        q.sliders[1] = Rect::from_ltrb(0.0, 0.0, 200.0, 60.0);
        q.slider_at(1, Point::new(50.0, 10.0));
        assert_eq!(q.audio.volume, 25);
    }
}
