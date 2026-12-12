//! The full-screen media sheet (`FullscreenMedia.cpp`, C# FullscreenMedia) over one monitor. Open: the wallpaper under
//! the cover's tone, the clock and the playing track's large cover with its player. Folded (a press on the cover):
//! the wallpaper as it is, a larger clock, the board of tiles and actions (`FullscreenTiles`), the two app corners
//! (`FullscreenCorners`) and a pill with the small cover, play and next. A close key, a separate lock key; Space plays
//! or pauses, the arrows step tracks, Escape closes. The clock is drawn again on the minute only (C++ repainted the
//! whole screen every 500 ms); nothing large is kept while it is hidden.
//!
//! ponytail: no Fluid rising sheet or beads; the board is edited from a tile's right-click menu (sizes, earlier,
//! later, remove, add) rather than C++'s long-press edit strip. A corner without an app, or a right click on one, opens
//! the app list over the sheet (`FullscreenCorners::Pick`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use otb_core::{Color, Point, Rect};
use otb_desktop::scheme::TileScheme;
use otb_desktop::tiles::{GAP, WidgetTile, span};
use otb_widgets::glass_menu::GlassMenuItem;
use otb_widgets::text::TextAlign;
use otb_winrt::{MediaCommand, MediaSessionService, MediaState};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LEFT, VK_RIGHT, VK_SPACE};
use windows::Win32::UI::WindowsAndMessaging::{WM_LBUTTONUP, WM_MOUSEMOVE};
use windows::core::Result as WinResult;

use crate::media_card::{MediaAction, MediaCard, MediaIds};
use crate::panel::{Painter, PanelContent, Placing};

const PILL_WIDTH: f32 = 380.0;
const PILL_HEIGHT: f32 = 84.0;
const PILL_ART: f32 = 44.0;
/// The live activity's player in its own units: 400 wide, the large cover 288 and 178 under it (130 without one).
const PLAYER_WIDTH: f32 = 400.0;
const PLAYER_COVER: f32 = 288.0;
const PLAYER_EXTRA: f32 = 178.0;
const PLAYER_PLAIN: f32 = 130.0;
const PLAYER_ROUND: f32 = 22.0;
const PLAYER_ZOOM: f32 = 1.8;

const CLOSE: i32 = 1;
const LOCK: i32 = 2;
const COVER: i32 = 3;
const PILL_PLAY: i32 = 4;
const PILL_NEXT: i32 = 5;
const CORNER_LEFT: i32 = 6;
const CORNER_RIGHT: i32 = 7;
/// The corner's app list: the sheet under it, the sheet itself, its close key, "바로가기 비우기", its rows.
const PICK_BACKDROP: i32 = 8;
const PICK_SHEET: i32 = 9;
const PICK_CLOSE: i32 = 10;
const PICK_CLEAR: i32 = 11;
const PICK_ROWS: i32 = 5000;
const MEDIA_IDS: MediaIds = MediaIds { output: 20, shuffle: 21, previous: 22, play: 23, next: 24, seek: 25 };
/// The board's entries.
const ENTRY: i32 = 1000;
/// The board menu: sizes 1.., earlier, later, remove, add 100.. (a family's size) and 300.. (an action).
const MENU_EARLIER: i32 = 50;
const MENU_LATER: i32 = 51;
const MENU_REMOVE: i32 = 52;
const MENU_ADD: i32 = 100;
const MENU_ADD_ACTION: i32 = 300;

fn white(alpha: f32) -> Color {
    Color::new(1.0, 1.0, 1.0, alpha)
}

fn mix(a: Rect, b: Rect, k: f32) -> Rect {
    Rect::from_ltrb(a.left + (b.left - a.left) * k, a.top + (b.top - a.top) * k, a.right + (b.right - a.right) * k, a.bottom + (b.bottom - a.bottom) * k)
}

fn smooth(from: f32, to: f32, value: f32) -> f32 {
    let t = ((value - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// What the sheet asks of the owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FullscreenRequest {
    /// The player's output key: the sound page.
    Sound,
    /// The search tile.
    Search,
}

/// The services the sheet reads and drives.
#[derive(Clone, Default)]
pub struct FullscreenServices {
    pub media: Option<Arc<MediaSessionService>>,
    pub audio: Option<Arc<otb_system::AudioService>>,
    pub dnd: Option<Arc<otb_system::DndService>>,
}

type MediaSub = otb_winrt::Subscription<MediaState, MediaCommand, otb_winrt::media_session::MediaWorkerDriver<otb_winrt::WinRtMediaBackend>>;
type AudioSub = otb_winrt::Subscription<otb_system::AudioState, otb_system::AudioCommand, otb_system::audio::AudioWorkerDriver<otb_system::Win32AudioBackend>>;

/// One thing on the board.
struct Entry {
    token: String,
    /// A quick action (its key) rather than a widget tile.
    action: bool,
    tile: WidgetTile,
    /// Where it was drawn (panel DIPs), the scale, and its keys in the tile's own units.
    rect: Rect,
    fit: f32,
    spots: Vec<otb_desktop::tile_paint::Spot>,
}

pub struct Fullscreen {
    services: FullscreenServices,
    media_sub: Option<MediaSub>,
    audio_sub: Option<AudioSub>,
    media: MediaState,
    audio: otb_system::AudioState,
    window: isize,
    /// The monitor's picture (half detail) and its bitmap on the current device.
    wallpaper: Option<otb_desktop::wallpaper::Wallpaper>,
    backdrop: Option<ID2D1Bitmap>,
    card: MediaCard,
    /// 1 open (large cover), 0 folded; a critically damped spring between them.
    open: f64,
    speed: f64,
    target: f64,
    clock_scale: f32,
    saved: otb_desktop::fullscreen_board::Saved,
    entries: Vec<Entry>,
    corners: [String; 2],
    /// The corner whose app is being picked.
    picking: Option<usize>,
    apps: crate::app_picker::AppList,
    icons: otb_dock::paint::DockIcons,
    pointer: Point,
    menu: Option<(Vec<GlassMenuItem>, POINT, usize)>,
    requests: Vec<FullscreenRequest>,
    close: bool,
    probe: bool,
    minute: Option<Instant>,
    wave: Option<Instant>,
}

impl Fullscreen {
    pub fn new(services: FullscreenServices) -> Self {
        Self {
            services,
            media_sub: None,
            audio_sub: None,
            media: MediaState::default(),
            audio: otb_system::AudioState::default(),
            window: 0,
            wallpaper: None,
            backdrop: None,
            card: MediaCard::new(MEDIA_IDS),
            open: 1.0,
            speed: 0.0,
            target: 1.0,
            clock_scale: 1.0,
            saved: otb_desktop::fullscreen_board::saved(&serde_json::Value::Null),
            entries: Vec::new(),
            corners: Default::default(),
            picking: None,
            apps: crate::app_picker::AppList::default(),
            icons: otb_dock::paint::DockIcons::with_capacity(8),
            pointer: Point::new(0.0, 0.0),
            menu: None,
            requests: Vec::new(),
            close: false,
            probe: false,
            minute: None,
            wave: None,
        }
    }

    /// Before opening on `monitor`: its picture.
    pub fn prepare(&mut self, monitor: windows::Win32::Graphics::Gdi::HMONITOR) {
        let mut info = windows::Win32::Graphics::Gdi::MONITORINFO { cbSize: size_of::<windows::Win32::Graphics::Gdi::MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: plain monitor query.
        if unsafe { windows::Win32::Graphics::Gdi::GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            self.wallpaper = Some(otb_desktop::wallpaper::read(info.rcMonitor));
        }
        self.backdrop = None;
    }

    /// Checks: the sample track instead of the playing one, open or `folded`.
    pub fn probe(&mut self, folded: bool) {
        self.probe = true;
        self.media = crate::media_card::sample();
        (self.open, self.target, self.speed) = if folded { (0.0, 0.0, 0.0) } else { (1.0, 1.0, 0.0) };
    }

    pub fn take_requests(&mut self) -> Vec<FullscreenRequest> {
        std::mem::take(&mut self.requests)
    }

    fn read_board(&mut self) {
        let store = otb_storage::DataStore::from_env();
        let settings = store.load_value("settings.json").ok().flatten().unwrap_or_default();
        self.clock_scale = (settings.get("FullscreenClockPercent").and_then(|v| v.as_f64()).unwrap_or(100.0).clamp(50.0, 200.0) / 100.0) as f32;
        self.corners = ["FullscreenAppLeft", "FullscreenAppRight"].map(|k| settings.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_owned());
        self.saved = otb_desktop::fullscreen_board::saved(&settings);
        let weather = otb_system::weather::Weather::configured();
        self.entries = self
            .saved
            .tiles
            .iter()
            .filter_map(|token| {
                let (family, columns, rows) = otb_desktop::fullscreen_board::parse(token)?;
                if !weather && (family == "weather" || family == "rain") {
                    return None;
                }
                let tile = WidgetTile::new(family, columns, rows);
                tile.known().then(|| Entry { token: token.clone(), action: false, tile, rect: Rect::from_ltrb(0.0, 0.0, 0.0, 0.0), fit: 1.0, spots: Vec::new() })
            })
            .chain(self.saved.actions.iter().filter(|k| crate::quick_model::find(k).is_some()).map(|key| Entry {
                token: key.clone(),
                action: true,
                tile: WidgetTile::new("", 1, 1),
                rect: Rect::from_ltrb(0.0, 0.0, 0.0, 0.0),
                fit: 1.0,
                spots: Vec::new(),
            }))
            .collect();
    }

    fn command(&self, command: MediaCommand) {
        if let Some(media) = &self.services.media {
            media.send(command);
        }
    }

    /// Folds or opens with the spring (at once without animations).
    fn aim(&mut self, folded: bool) {
        self.target = if folded { 0.0 } else { 1.0 };
        if !folded {
            self.card.reset();
        }
    }

    /// A quick action on the board (`invokeAction`).
    fn act(&mut self, key: &str) {
        match key {
            "mute" => {
                if let Some(audio) = &self.services.audio {
                    audio.send(otb_system::AudioCommand::SetMuted(!self.audio.muted));
                }
            }
            "dnd" => {
                if let Some(dnd) = &self.services.dnd {
                    dnd.send(otb_system::DndCommand::Toggle);
                }
            }
            other => match crate::quick::shortcut_target(other) {
                Some(target) => {
                    otb_desktop::catalog::launch(target);
                }
                None => tracing::debug!(key = other, "full-screen action not native yet"),
            },
        }
    }

    /// The app a corner opens: its key (an app id from apps.json, or a path) as a launch target and an icon source.
    fn corner_app(key: &str) -> Option<(String, String)> {
        if key.is_empty() {
            return None;
        }
        if key.contains('\\') {
            return Some((key.to_owned(), key.to_owned()));
        }
        Some((format!("app:{key}"), format!("shell:AppsFolder\\{key}")))
    }

    fn draw_board(&mut self, p: &mut Painter<'_, '_>, width: f32, top: f32, room: f32, opacity: f32, scheme: &TileScheme) -> WinResult<()> {
        if !self.saved.enabled || opacity <= 0.001 {
            return Ok(());
        }
        let fit = ((room) / span(2)).min(1.0);
        if fit < 0.6 {
            return Ok(());
        }
        let sizes: Vec<(u32, u32)> = self.entries.iter().map(|e| (e.tile.columns, e.tile.rows)).collect();
        let stride = otb_desktop::tiles::CELL + GAP;
        let limit = (((width - 96.0) / fit + GAP) / stride).max(0.0) as u32;
        let cells = otb_desktop::fullscreen_board::place(&sizes, limit);
        let occupied = cells.iter().zip(&sizes).filter_map(|(c, s)| c.map(|(col, _)| col + s.0)).max().unwrap_or(0);
        if occupied == 0 {
            return Ok(());
        }
        let left = (width - span(occupied) * fit) / 2.0;
        // SAFETY: a plain clock read.
        let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let media = self.media.clone();
        p.faded(opacity, |p| {
            for (i, cell) in cells.iter().enumerate() {
                let Some((column, row)) = *cell else { continue };
                let entry = &mut self.entries[i];
                let x = left + column as f32 * stride * fit;
                let y = top + row * stride * fit;
                let rect = Rect::from_ltrb(x, y, x + span(entry.tile.columns) * fit, y + span(entry.tile.rows) * fit);
                (entry.rect, entry.fit) = (rect, fit);
                let radius = if entry.action || entry.tile.pill() { 44.0 } else { 28.0 } * fit;
                let id = ENTRY + i as i32;
                p.press(id, rect, |p| {
                    p.fill(rect, radius, scheme.surface)?;
                    if entry.action {
                        let icon = crate::quick_model::find(&entry.token).map_or("apps", |s| s.icon);
                        return p.named(icon, Point::new(rect.left + 44.0 * fit, rect.top + 44.0 * fit), 28.0 * fit, scheme.ink, None);
                    }
                    if matches!(entry.tile.family.as_str(), "gauges" | "power-list") {
                        entry.tile.levels = otb_desktop::widgets::pc_level().into_iter().collect();
                    }
                    if entry.tile.family == "player" {
                        entry.tile.media = media.active.then(|| otb_desktop::tiles_action::MediaView {
                            title: media.title.clone(),
                            artist: media.artist.clone(),
                            playing: media.playing,
                            app_id: media.app_id.clone(),
                            cover: None,
                        });
                    }
                    let (dc, write, formats, glyphs) = p.parts();
                    entry.spots.clear();
                    let mut tp = otb_desktop::tile_paint::TilePainter { dc, write, formats, glyphs, spots: &mut entry.spots };
                    // Clipped to its card (the plan's missing G2 clip): no fill pokes out of a corner.
                    tp.shaped(rect, radius, |tp| tp.placed(rect.left, rect.top, fit, |tp| entry.tile.draw(tp, scheme, &now)))
                })?;
            }
            Ok(())
        })
    }

    fn draw_corners(&mut self, p: &mut Painter<'_, '_>, width: f32, height: f32, scheme: &TileScheme) -> WinResult<()> {
        if width < 380.0 + 2.0 * (56.0 + 66.0 + 16.0) {
            return Ok(());
        }
        for (i, id) in [CORNER_LEFT, CORNER_RIGHT].into_iter().enumerate() {
            let x = if i == 0 { 56.0 } else { width - 122.0 };
            let y = height - 24.0 - 42.0 - 33.0;
            let rect = Rect::from_ltrb(x, y, x + 66.0, y + 66.0);
            let app = Self::corner_app(&self.corners[i]);
            let pixels = (38.0 * p.scale()).round() as u32;
            let icon = app.as_ref().and_then(|(_, source)| {
                let source = source.clone();
                self.icons.bitmap_for(&p.dc, &self.corners[i], move || source, pixels)
            });
            p.press(id, rect, |p| {
                p.circle(Point::new(x + 33.0, y + 33.0), 33.0, scheme.surface)?;
                match &icon {
                    Some(bitmap) => {
                        p.bitmap(bitmap, Rect::from_ltrb(x + 14.0, y + 14.0, x + 52.0, y + 52.0));
                        Ok(())
                    }
                    None => p.label("+", 28.0, 400, TextAlign::Center, rect, scheme.ink),
                }
            })?;
        }
        Ok(())
    }

    fn pick(&mut self, corner: usize) {
        self.picking = Some(corner);
        self.apps.open();
    }

    fn stop_picking(&mut self) {
        if self.picking.take().is_some() {
            self.apps.close();
        }
    }

    /// Saves `key` (empty: none) for the corner being picked (`FullscreenCorners::Choose`).
    fn choose(&mut self, key: String) {
        let Some(corner) = self.picking else { return };
        let name = if corner == 0 { "FullscreenAppLeft" } else { "FullscreenAppRight" };
        let saved = otb_storage::DataStore::from_env().edit_settings_map(|m| {
            m.insert(name.into(), serde_json::Value::String(key.clone()));
        });
        if saved.is_ok() {
            self.corners[corner] = key;
        }
        self.stop_picking();
    }

    /// The list over the sheet: 380 × 520 at most, in the middle.
    fn draw_picker(&mut self, p: &mut Painter<'_, '_>, width: f32, height: f32) -> WinResult<()> {
        let Some(corner) = self.picking else { return Ok(()) };
        p.spot(PICK_BACKDROP, Rect::from_ltrb(0.0, 0.0, width, height));
        let (wide, tall) = (380.0f32.min(width - 24.0), 520.0f32.min(height - 120.0));
        let (x, y) = ((width - wide) / 2.0, (height - tall) / 2.0);
        let sheet = Rect::from_ltrb(x, y, x + wide, y + tall);
        p.fill(sheet, 28.0, Color::new(0.137, 0.165, 0.192, 0.97))?;
        p.spot(PICK_SHEET, sheet);
        let (ink, soft) = (white(1.0), white(0.65));
        p.label(&otb_i18n::t(if corner == 0 { "왼쪽 바로가기" } else { "오른쪽 바로가기" }), 16.0, 600, TextAlign::Leading, Rect::from_ltrb(x + 18.0, y + 12.0, x + wide - 50.0, y + 48.0), ink)?;
        let close = Rect::from_ltrb(x + wide - 48.0, y + 12.0, x + wide - 12.0, y + 48.0);
        p.press(PICK_CLOSE, close, |p| p.named("close", Point::new(x + wide - 30.0, y + 30.0), 16.0, ink, None))?;
        let clear = Rect::from_ltrb(x + 16.0, y + tall - 52.0, x + wide - 16.0, y + tall - 12.0);
        p.press(PICK_CLEAR, clear, |p| p.label(&otb_i18n::t("바로가기 비우기"), 13.0, 400, TextAlign::Leading, clear, ink))?;
        self.apps.draw(p, Rect::from_ltrb(x + 16.0, y + 56.0, x + wide - 16.0, y + tall - 62.0), PICK_ROWS, ink, soft, white(0.16))
    }

    /// The board menu of entry `index` (its sizes, earlier / later, remove, and everything that can be added).
    fn board_menu(&mut self, index: usize) {
        let Some(entry) = self.entries.get(index) else { return };
        let mut menu = Vec::new();
        if !entry.action
            && let Some(family) = otb_desktop::fullscreen_board::family(&entry.tile.family)
        {
            let own = format!("{}x{}", entry.tile.columns, entry.tile.rows);
            let mut sizes = GlassMenuItem::action(40, otb_i18n::t("크기"));
            sizes.children = family
                .spans
                .iter()
                .enumerate()
                .map(|(i, s)| GlassMenuItem { glyph: (*s == own).then_some("next"), ..GlassMenuItem::action(1 + i as i32, s.replacen('x', "×", 1)) })
                .collect();
            menu.push(sizes);
            menu.push(GlassMenuItem::action(MENU_EARLIER, otb_i18n::t("앞으로")));
            menu.push(GlassMenuItem::action(MENU_LATER, otb_i18n::t("뒤로")));
        }
        menu.push(GlassMenuItem::action(MENU_REMOVE, otb_i18n::t("제거")));
        menu.push(GlassMenuItem::separator());
        let mut add = GlassMenuItem::action(41, otb_i18n::t("위젯 추가"));
        let mut id = MENU_ADD;
        for family in &otb_desktop::fullscreen_board::FAMILIES {
            for s in family.spans {
                add.children.push(GlassMenuItem::action(id, format!("{} {}", otb_i18n::t(family.title), s.replacen('x', "×", 1))));
                id += 1;
            }
        }
        menu.push(add);
        let mut actions = GlassMenuItem::action(42, otb_i18n::t("바로가기 추가"));
        actions.children = crate::quick_model::SPECS.iter().enumerate().map(|(i, s)| GlassMenuItem::action(MENU_ADD_ACTION + i as i32, otb_i18n::t(s.title))).collect();
        menu.push(actions);
        let mut at = POINT::default();
        // SAFETY: a plain pointer read.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at) };
        self.menu = Some((menu, at, index));
    }

    /// The tokens on the board now, in order (the tiles only).
    fn shown_tiles(&self) -> Vec<String> {
        self.entries.iter().filter(|e| !e.action).map(|e| e.token.clone()).collect()
    }
}

impl PanelContent for Fullscreen {
    fn bind(&mut self, window: HWND) {
        self.window = window.0 as isize;
        self.icons.set_wake(window);
        self.apps.bind(window);
    }

    fn text_field(&self) -> Option<std::rc::Rc<std::cell::RefCell<otb_widgets::TextField>>> {
        Some(self.apps.field())
    }

    fn text_changed(&mut self) {
        self.apps.changed();
    }

    fn wheel(&mut self, delta: i16, _at: Point) -> bool {
        if self.picking.is_none() {
            return false;
        }
        self.apps.wheel(delta);
        true
    }

    fn back(&mut self) -> bool {
        let picking = self.picking.is_some();
        self.stop_picking();
        picking
    }

    fn load(&mut self) {
        let target = self.window;
        let wake: otb_winrt::Waker = Arc::new(move || {
            // SAFETY: a stale window only makes the post fail.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(HWND(target as *mut _)), windows::Win32::UI::WindowsAndMessaging::WM_NULL, Default::default(), Default::default()) };
        });
        if !self.probe {
            self.media_sub = self.services.media.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&wake)));
            self.media = self.services.media.as_ref().map(|s| s.snapshot()).unwrap_or_default();
        }
        self.audio_sub = self.services.audio.as_ref().map(|s| s.subscribe_with_wake(wake));
        self.read_board();
        self.card.reset();
        self.close = false;
        self.minute = None;
    }

    fn left(&mut self) {
        // The pictures are large: nothing is kept while the sheet is away.
        (self.media_sub, self.audio_sub) = (None, None);
        self.wallpaper = None;
        self.backdrop = None;
        self.entries.clear();
        self.menu = None;
        self.card.release();
        (self.minute, self.wave) = (None, None);
        self.stop_picking();
    }

    fn released(&mut self) {
        self.card.release();
        self.apps.release();
        self.icons = otb_dock::paint::DockIcons::with_capacity(8);
        self.icons.set_wake(HWND(self.window as *mut _));
    }

    fn poll(&mut self) -> bool {
        let mut changed = self.icons.take_arrived() | self.apps.poll();
        if let Some(s) = self.media_sub.as_ref().and_then(|s| s.receiver().try_iter().last())
            && !self.probe
        {
            changed |= s != self.media;
            self.media = s;
        }
        if let Some(s) = self.audio_sub.as_ref().and_then(|s| s.receiver().try_iter().last()) {
            changed |= s != self.audio;
            self.audio = s;
        }
        changed
    }

    fn covers_monitor(&self) -> bool {
        true
    }

    fn preferred(&self) -> (f32, f32) {
        (f32::MAX, f32::MAX)
    }

    fn position(&self, _size: (f32, f32), _at: &Placing) -> Point {
        Point::new(0.0, 0.0)
    }

    fn due(&self) -> Option<Instant> {
        [self.minute, self.wave, self.apps.due()].into_iter().flatten().min()
    }

    fn time_changed(&mut self) -> bool {
        self.apps.tick();
        true
    }

    fn step(&mut self, seconds: f64) -> bool {
        // A critically damped spring (C# SpringValue, omega 32): turning round mid-way keeps the speed.
        const OMEGA: f64 = 32.0;
        let mut left = seconds.min(0.1);
        while left > 0.0 {
            let step = left.min(0.004);
            self.speed += (OMEGA * OMEGA * (self.target - self.open) - 2.0 * OMEGA * self.speed) * step;
            self.open += self.speed * step;
            left -= step;
        }
        let rest = (self.target - self.open).abs() < 0.001 && self.speed.abs() < 0.02;
        if rest {
            (self.open, self.speed) = (self.target, 0.0);
        }
        !rest
    }

    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let (width, height) = (p.width, p.height);
        let k = self.open.clamp(0.0, 1.0) as f32;
        let all = Rect::from_ltrb(0.0, 0.0, width, height);
        p.fill(all, 0.0, Color::new(0.0, 0.0, 0.0, 1.0))?;
        if self.backdrop.is_none()
            && let Some(w) = &self.wallpaper
        {
            self.backdrop = otb_desktop::host::bitmap_on(p.dc.ctx, &w.pixels, w.width, w.height).ok();
        }
        if let Some(backdrop) = &self.backdrop {
            p.bitmap(backdrop, all);
        }
        // Open, the cover's tone washes over the wallpaper and a shade darkens it; folded it shows as it is.
        let cover = self.card.cover_bitmap(p.dc.ctx, &self.media);
        let [r, g, b] = self.card.glass();
        let tone = Color::new(f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0, 0.86 * k);
        p.fill(all, 0.0, tone)?;
        p.fill(all, 0.0, Color::new(0.0, 0.0, 0.0, 0.28 * k))?;
        let average = self.wallpaper.as_ref().map_or((0, 0, 0), |w| w.average);
        let light_wall = f32::from(average.0) * 0.299 + f32::from(average.1) * 0.587 + f32::from(average.2) * 0.114 > 150.0;
        let ink = if k < 0.5 && light_wall { otb_desktop::catalog::rgb(0x10151C, 1.0) } else { white(1.0) };
        let scheme = TileScheme::tinted(average);

        // SAFETY: a plain clock read.
        let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        // The clock changes with the minute: drawn again then, not every half second.
        self.minute = Some(Instant::now() + Duration::from_millis(u64::from((60 - u32::from(now.wSecond)) * 1000 - u32::from(now.wMilliseconds) + 20)));
        let hour = if now.wHour.is_multiple_of(12) { 12 } else { now.wHour % 12 };
        let time = format!("{hour}:{:02}", now.wMinute);
        let date = otb_shell::i18n::format_date(&now, "M월 d일 dddd");
        let folded_top = (height * 0.12).max(42.0);
        let size = (64.0 - 32.0 * k) * self.clock_scale;
        let line = folded_top + 28.0 + (18.0 - folded_top - 28.0) * k;
        let day = folded_top + (18.0 + 32.0 * self.clock_scale * 1.15 + 6.0 - folded_top) * k;
        p.label(&time, size, 600, TextAlign::Center, Rect::from_ltrb(0.0, line, width, line + size * 1.3), ink)?;
        p.label(&date, 16.0, 400, TextAlign::Center, Rect::from_ltrb(0.0, day, width, day + 22.0), ink)?;

        // The player, enlarged, between the date and the bottom edge; folded, the small cover's pill.
        let top = 82.0f32.max(18.0 + 32.0 * self.clock_scale * 1.15 + 32.0);
        let poster = cover.is_some();
        let tall = if poster { PLAYER_COVER + PLAYER_EXTRA } else { PLAYER_PLAIN };
        let zoom = PLAYER_ZOOM.min((width - 48.0) / PLAYER_WIDTH).min((height - top - 24.0) / tall).max(0.5);
        let big_top = top + (height - 24.0 - top - tall * zoom).max(0.0) / 2.0;
        let big = Rect::from_ltrb((width - PLAYER_WIDTH * zoom) / 2.0, big_top, (width + PLAYER_WIDTH * zoom) / 2.0, big_top + tall * zoom);
        let pill_wide = PILL_WIDTH.min(width - 48.0);
        let pill = Rect::from_ltrb((width - pill_wide) / 2.0, height - PILL_HEIGHT - 24.0, (width + pill_wide) / 2.0, height - 24.0);
        let clock_bottom = folded_top + 28.0 + 64.0 * self.clock_scale * 1.3;
        self.draw_board(p, width, clock_bottom + 6.0, pill.top - clock_bottom - 20.0, 1.0 - k, &scheme)?;
        let card = mix(pill, big, k);
        let card_round = PILL_HEIGHT / 2.0 + (PLAYER_ROUND * zoom - PILL_HEIGHT / 2.0) * k;
        if k < 1.0 {
            p.fill(card, card_round, Color::new(0.08, 0.09, 0.11, 0.62 * (1.0 - k)))?;
        }
        if !self.media.active {
            p.label(&otb_i18n::t("재생 중인 미디어가 없습니다"), 16.0, 400, TextAlign::Center, pill, white(1.0))?;
        } else {
            if k < 1.0 {
                // The pill: the small cover, title and artist, then play and next.
                let alpha = 1.0 - k;
                let art = Rect::from_ltrb(pill.left + 18.0, pill.top + 20.0, pill.left + 18.0 + PILL_ART, pill.top + 20.0 + PILL_ART);
                p.faded(alpha, |p| {
                    p.press(COVER, art, |p| match &cover {
                        Some(bitmap) => p.cover(bitmap, art, PILL_ART / 2.0),
                        None => p.circle(Point::new(art.left + PILL_ART / 2.0, art.top + PILL_ART / 2.0), PILL_ART / 2.0, otb_desktop::catalog::rgb(0x3A3F4A, 1.0)),
                    })?;
                    let (x, right) = (pill.left + 74.0, pill.right - 96.0);
                    p.label(&self.media.title, 15.0, 600, TextAlign::Leading, Rect::from_ltrb(x, pill.top + 21.0, right, pill.top + 43.0), white(1.0))?;
                    p.label(&self.media.artist, 12.0, 400, TextAlign::Leading, Rect::from_ltrb(x, pill.top + 44.0, right, pill.top + 62.0), white(0.7))?;
                    let middle = (pill.top + pill.bottom) / 2.0;
                    let play = Point::new(pill.right - 74.0, middle);
                    let next = Point::new(pill.right - 34.0, middle);
                    let reach = |c: Point| Rect::from_ltrb(c.x - 20.0, c.y - 20.0, c.x + 20.0, c.y + 20.0);
                    let playing = if self.media.playing { "pause" } else { "play" };
                    p.press(PILL_PLAY, reach(play), |p| p.named(playing, play, 24.0, white(if self.media.can_play { 1.0 } else { 0.35 }), None))?;
                    p.press(PILL_NEXT, reach(next), |p| p.named("next", next, 22.0, white(if self.media.can_next { 1.0 } else { 0.35 }), None))
                })?;
            }
            // The player itself: the large cover over the live activity's card, in its own units.
            let shown = if k >= 1.0 { 1.0 } else { smooth(0.72, 1.0, k) };
            if shown > 0.0 {
                let device = self.audio.device_name.clone();
                let media = self.media.clone();
                p.zoomed(big.left, big.top, zoom, shown, |p| {
                    let inset = (PLAYER_WIDTH - PLAYER_COVER) / 2.0;
                    let under = if let Some(bitmap) = &cover {
                        let hung = Rect::from_ltrb(inset, 12.0, inset + PLAYER_COVER, 12.0 + PLAYER_COVER);
                        p.press(COVER, hung, |p| p.cover(bitmap, hung, 20.0))?;
                        12.0 + PLAYER_COVER + 8.0
                    } else {
                        0.0
                    };
                    self.card.draw(p, Rect::from_ltrb(0.0, under, PLAYER_WIDTH, tall), PLAYER_ROUND, &media, &device)
                })?;
                self.wave = self.card.next_frame(&self.media, true);
            }
        }
        let (close, lock) = (Point::new(width - 33.0, 37.0), Point::new(width - 83.0, 37.0));
        let around = |c: Point| Rect::from_ltrb(c.x - 21.0, c.y - 21.0, c.x + 21.0, c.y + 21.0);
        p.press(CLOSE, around(close), |p| p.named("close", close, 20.0, ink, None))?;
        p.press(LOCK, around(lock), |p| p.named("lock", lock, 20.0, ink, None))?;
        if k < 0.001 {
            self.draw_corners(p, width, height, &scheme)?;
            self.draw_picker(p, width, height)?;
        }
        Ok(())
    }

    fn pointer(&mut self, message: u32, at: Point) -> bool {
        if message == WM_LBUTTONUP || message == WM_MOUSEMOVE {
            self.pointer = at;
        }
        if self.open >= 0.9
            && let Some(action) = self.card.pointer(message, at, &self.media)
        {
            if let Some(MediaAction::Command(command)) = action {
                self.command(command);
            }
            return true;
        }
        false
    }

    fn key(&mut self, vk: u16) -> bool {
        match vk {
            v if v == VK_SPACE.0 => self.command(MediaCommand::PlayPause),
            v if v == VK_LEFT.0 => self.command(MediaCommand::Previous),
            v if v == VK_RIGHT.0 => self.command(MediaCommand::Next),
            _ => return false,
        }
        true
    }

    fn pressed(&mut self, id: i32) {
        if self.picking.is_some() {
            match id {
                PICK_CLOSE | PICK_BACKDROP => self.stop_picking(),
                PICK_CLEAR => self.choose(String::new()),
                PICK_SHEET => {}
                row => {
                    if let Some(app) = self.apps.chosen(PICK_ROWS, row) {
                        self.choose(app);
                    }
                }
            }
            return;
        }
        match id {
            CLOSE => self.close = true,
            LOCK => crate::system_actions::run(crate::system_actions::PowerAction::Lock),
            COVER => self.aim(self.target > 0.5),
            PILL_PLAY => self.command(MediaCommand::PlayPause),
            PILL_NEXT => self.command(MediaCommand::Next),
            CORNER_LEFT | CORNER_RIGHT => {
                let corner = usize::from(id == CORNER_RIGHT);
                match Self::corner_app(&self.corners[corner]) {
                    Some((open, _)) => {
                        otb_desktop::catalog::launch(&open);
                    }
                    None => self.pick(corner),
                }
            }
            e if e >= ENTRY => {
                let index = (e - ENTRY) as usize;
                let Some(entry) = self.entries.get_mut(index) else { return };
                if entry.action {
                    let key = entry.token.clone();
                    self.act(&key);
                    return;
                }
                // A tile's own key, in its units.
                let (x, y) = ((self.pointer.x - entry.rect.left) / entry.fit, (self.pointer.y - entry.rect.top) / entry.fit);
                let hit = entry.spots.iter().find(|s| x >= s.rect.left && x < s.rect.right && y >= s.rect.top && y < s.rect.bottom).map(|s| s.id);
                match hit {
                    Some(id) if (20..23).contains(&id) => self.command([MediaCommand::Previous, MediaCommand::PlayPause, MediaCommand::Next][(id - 20) as usize]),
                    Some(30) => self.requests.push(FullscreenRequest::Search),
                    Some(id) => {
                        entry.tile.press(id);
                    }
                    None => {}
                }
            }
            other => {
                if other == MEDIA_IDS.output {
                    self.requests.push(FullscreenRequest::Sound);
                } else if let Some(MediaAction::Command(command)) = self.card.pressed(other, &self.media) {
                    self.command(command);
                } else if other == MEDIA_IDS.play {
                    self.command(MediaCommand::PlayPause);
                }
            }
        }
    }

    fn context(&mut self, id: i32) {
        if (id == CORNER_LEFT || id == CORNER_RIGHT) && self.picking.is_none() {
            self.pick(usize::from(id == CORNER_RIGHT));
            return;
        }
        if id >= ENTRY && otb_storage::DataStore::from_env().writable() {
            self.board_menu((id - ENTRY) as usize);
        }
    }

    fn take_menu(&mut self) -> Option<(Vec<GlassMenuItem>, POINT)> {
        self.menu.as_ref().map(|(items, at, _)| (items.clone(), *at))
    }

    fn menu_chosen(&mut self, choice: i32) {
        let Some((_, _, index)) = self.menu.take() else { return };
        let Some(entry) = self.entries.get(index) else { return };
        let (token, action) = (entry.token.clone(), entry.action);
        let shown = self.shown_tiles();
        let position = shown.iter().position(|t| *t == token);
        let mut tiles = self.saved.tiles.clone();
        let mut actions = self.saved.actions.clone();
        let saved = match choice {
            1..40 => {
                let span = otb_desktop::fullscreen_board::family(&entry.tile.family).and_then(|f| f.spans.get((choice - 1) as usize)).copied();
                match (span, tiles.iter().position(|t| *t == token)) {
                    (Some(span), Some(at)) => {
                        tiles[at] = format!("{}:{span}", entry.tile.family);
                        otb_desktop::fullscreen_board::save(&tiles, false)
                    }
                    _ => false,
                }
            }
            MENU_EARLIER | MENU_LATER => {
                let to = position.and_then(|from| if choice == MENU_EARLIER { from.checked_sub(1) } else { Some(from + 1) });
                match (position, to).0.zip(to).and_then(|(from, to)| otb_desktop::fullscreen_board::moved(&tiles, &shown, from, to)) {
                    Some(next) => otb_desktop::fullscreen_board::save(&next, false),
                    None => false,
                }
            }
            MENU_REMOVE => {
                let list = if action { &mut actions } else { &mut tiles };
                if let Some(at) = list.iter().position(|t| *t == token) {
                    list.remove(at);
                }
                otb_desktop::fullscreen_board::save(if action { &actions } else { &tiles }, action)
            }
            c if (MENU_ADD..MENU_ADD_ACTION).contains(&c) => {
                let choice = otb_desktop::fullscreen_board::FAMILIES.iter().flat_map(|f| f.spans.iter().map(move |s| format!("{}:{s}", f.key))).nth((c - MENU_ADD) as usize);
                match choice {
                    Some(token) => {
                        tiles.push(token);
                        otb_desktop::fullscreen_board::save(&tiles, false)
                    }
                    None => false,
                }
            }
            c if c >= MENU_ADD_ACTION => match crate::quick_model::SPECS.get((c - MENU_ADD_ACTION) as usize) {
                Some(spec) => {
                    actions.push(spec.key.to_owned());
                    otb_desktop::fullscreen_board::save(&actions, true)
                }
                None => false,
            },
            _ => false,
        };
        if saved {
            self.read_board();
        }
    }

    fn wants_close(&mut self) -> bool {
        std::mem::take(&mut self.close)
    }
}
