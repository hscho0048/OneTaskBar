//! The Alt+Tab switcher (`native/src/launcher/Switcher.cpp`, C# WindowSwitcherManager / WindowSwitcherView): a glass
//! strip at the top of the front window's monitor with up to five cards in Z order (most recently used first), each
//! the app's icon, a live DWM thumbnail and, when chosen, the names. Releasing Alt (or a click on a card) brings the
//! chosen window forward; Escape, another key or a press outside closes it. The keys come from the keyboard hook;
//! the strip never takes the keyboard (Alt stays with the window that had it).
//!
//! While it shows: the shell hook reports closed windows (no polling for them), and Alt is looked at every 120 ms in
//! case the hook missed its release (an elevated window in front gets the keys past it).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use otb_core::{Color, Point, Rect};
use otb_dock::state::AppWindow;
use otb_storage::DataStore;
use otb_widgets::text::TextAlign;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmRegisterThumbnail, DwmUnregisterThumbnail};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_END, VK_HOME, VK_LEFT, VK_MENU, VK_UP};
use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GetCursorPos, GA_ROOT, IsWindow, SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_CANCELMODE, WM_LBUTTONUP, WM_MOUSEMOVE};
use windows::core::Result as WinResult;

use crate::panel::{Painter, PanelContent, Placing};

pub const RADIUS: f32 = 28.0;
const CARD_RADIUS: f32 = 21.0;
/// Alt is looked at this often while the strip shows.
const PULSE: Duration = Duration::from_millis(120);

struct Tile {
    thumbnail: isize,
    card: Rect,
    image: Rect,
    index: usize,
}

/// `Wrap`: an index stepped around the list.
fn wrap(index: i64, count: usize) -> usize {
    if count == 0 { 0 } else { index.rem_euclid(count as i64) as usize }
}

/// `SwitchLayout.Fit` in a work area of `room` x `tall` DIPs: (cards shown, strip width, card width, preview height,
/// strip height, gap above).
fn fit(count: usize, room: f32, tall: f32) -> (usize, f32, f32, f32, f32, f32) {
    let (room, tall) = (room.max(1.0), tall.max(1.0));
    let edge = 16.0f32.min(room / 8.0);
    let top = 28.0f32.min(tall / 12.0);
    let span = (room - edge * 2.0).max(1.0);
    let visible = count.clamp(1, 5).min(((span / 160.0).floor() as usize).max(1));
    let width = span.min(1000.0f32.min((visible as f32 * 160.0 + 32.0).max((room * 0.68).min(visible as f32 * 250.0 + 32.0))));
    let card = ((width - 32.0 - (visible - 1) as f32 * 10.0) / visible as f32).max(1.0);
    let preview = 20.0f32.max(128.0f32.min(((card - 16.0) * 0.70).min(tall - top * 2.0 - 100.0)));
    let height = (tall - top * 2.0).min(preview + 100.0).max(1.0);
    (visible, width, card, preview, height, top)
}

pub struct Switcher {
    window: isize,
    store: DataStore,
    /// App names by app id or program, from the catalog.
    names: HashMap<String, String>,
    items: Vec<AppWindow>,
    origin: isize,
    selected: usize,
    first: Option<usize>,
    visible: usize,
    size: (f32, f32),
    card_width: f32,
    preview_height: f32,
    top: f32,
    tiles: Vec<Tile>,
    icons: otb_dock::paint::DockIcons,
    pointer: POINT,
    pulse_at: Option<Instant>,
    hooked: bool,
    probing: bool,
    close: bool,
}

impl Switcher {
    pub fn new(store: DataStore) -> Self {
        Self {
            window: 0,
            store,
            names: HashMap::new(),
            items: Vec::new(),
            origin: 0,
            selected: 0,
            first: None,
            visible: 1,
            size: (1.0, 1.0),
            card_width: 1.0,
            preview_height: 20.0,
            top: 28.0,
            tiles: Vec::new(),
            icons: otb_dock::paint::DockIcons::with_capacity(16),
            pointer: POINT::default(),
            pulse_at: None,
            hooked: false,
            probing: false,
            close: false,
        }
    }

    /// Previews: shows over the open windows without keys or Alt.
    pub fn set_probing(&mut self, probing: bool) {
        self.probing = probing;
    }

    pub fn active(&self) -> bool {
        !self.items.is_empty()
    }

    /// The monitor the strip goes on (the front window's).
    pub fn monitor(&self) -> windows::Win32::Graphics::Gdi::HMONITOR {
        use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromWindow};
        // SAFETY: plain monitor query.
        unsafe { MonitorFromWindow(HWND(self.origin as *mut _), MONITOR_DEFAULTTOPRIMARY) }
    }

    /// A new session (`Open`): the windows, the one after the front window chosen (the first when the front window is
    /// not listed), and the strip's size on that window's monitor. False when there is no window to switch to.
    pub fn begin(&mut self, reverse: bool, foreground: HWND) -> bool {
        self.items = otb_dock::app_windows::list_app_windows(false);
        self.items.truncate(256);
        if self.items.is_empty() {
            return false;
        }
        self.origin = foreground.0 as isize;
        // SAFETY: plain window query.
        let root = if foreground.is_invalid() { 0 } else { unsafe { GetAncestor(foreground, GA_ROOT) }.0 as isize };
        let step: i64 = if reverse { -1 } else { 1 };
        let current = self.items.iter().position(|w| w.handle as isize == self.origin || w.handle as isize == root);
        self.selected = wrap(current.map_or(if step > 0 { step - 1 } else { step }, |c| c as i64 + step), self.items.len());
        let apps = self.store.load_value("apps.json").ok().flatten().map(|v| v.to_string()).unwrap_or_default();
        let catalog = otb_search::catalog::Catalog::from_apps_json(&apps).unwrap_or_default();
        self.names = catalog.apps().iter().map(|a| (a.app_id.to_lowercase(), a.name.clone())).collect();
        // SAFETY: plain cursor read.
        let _ = unsafe { GetCursorPos(&mut self.pointer) };
        self.layout();
        self.first = None;
        self.close = false;
        true
    }

    /// The strip's measures for the front window's monitor's work area.
    fn layout(&mut self) {
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
        use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
        let monitor = self.monitor();
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let (mut dpi, mut unused) = (96u32, 96u32);
        // SAFETY: plain monitor queries.
        unsafe {
            let _ = GetMonitorInfoW(monitor, &mut info);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut unused);
        }
        let scale = dpi as f32 / 96.0;
        let work = info.rcWork;
        let (visible, width, card, preview, height, top) = fit(self.items.len(), (work.right - work.left) as f32 / scale, (work.bottom - work.top) as f32 / scale);
        (self.visible, self.size, self.card_width, self.preview_height, self.top) = (visible, (width, height), card, preview, top);
    }

    /// Alt+Tab again (Shift for back).
    pub fn cycle(&mut self, reverse: bool) {
        let step = if reverse { -1 } else { 1 };
        self.choose(wrap(self.selected as i64 + step, self.items.len()));
    }

    /// The arrows, Home and End.
    pub fn navigate(&mut self, vk: u16) {
        let count = self.items.len();
        let next = match vk {
            v if v == VK_HOME.0 => 0,
            v if v == VK_END.0 => count.saturating_sub(1),
            v if v == VK_LEFT.0 || v == VK_UP.0 => wrap(self.selected as i64 - 1, count),
            _ => wrap(self.selected as i64 + 1, count),
        };
        self.choose(next);
    }

    fn choose(&mut self, index: usize) {
        if index < self.items.len() {
            self.selected = index;
        }
    }

    /// Ends the session: the chosen window comes forward when `commit`; the hook stops taking keys.
    pub fn finish(&mut self, commit: bool) {
        if self.items.is_empty() {
            return;
        }
        let chosen = commit.then(|| self.items.get(self.selected).map(|w| w.handle)).flatten();
        self.release_tiles();
        self.items.clear();
        self.close = true;
        if !self.probing {
            let origin = HWND(self.origin as *mut _);
            // SAFETY: plain window calls; a hung window is given up after 100 ms.
            unsafe {
                // `WindowActivation.CancelMenu`: an Alt release can leave the front window with its menu bar held.
                if IsWindow(Some(origin)).as_bool() {
                    let mut answer = 0usize;
                    SendMessageTimeoutW(origin, WM_CANCELMODE, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 100, Some(&mut answer));
                }
            }
            if let Some(handle) = chosen {
                otb_dock::actions::activate_window(HWND(handle as *mut _));
            }
        }
        otb_shell::start_key_hook::with_state(|s| s.switch_ended());
    }

    fn release_tiles(&mut self) {
        for tile in self.tiles.drain(..) {
            if tile.thumbnail != 0 {
                // SAFETY: a thumbnail registered by this strip.
                let _ = unsafe { DwmUnregisterThumbnail(tile.thumbnail) };
            }
        }
        self.first = None;
    }

    /// The cards around the chosen window; their thumbnails are registered again only when the page moves.
    fn page(&mut self, scale: f32) {
        let count = self.items.len();
        let start = self.selected.saturating_sub(self.visible / 2).min(count.saturating_sub(self.visible));
        if self.first == Some(start) && !self.tiles.is_empty() {
            return;
        }
        self.release_tiles();
        self.first = Some(start);
        let host = HWND(self.window as *mut _);
        for i in start..count.min(start + self.visible) {
            let x = 16.0 + (i - start) as f32 * (self.card_width + 10.0);
            let card = Rect::from_ltrb(x, 12.0, x + self.card_width, 12.0 + self.preview_height + 76.0);
            let image = Rect::from_ltrb(x + 8.0, 48.0, x + self.card_width - 8.0, 48.0 + self.preview_height);
            // SAFETY: a thumbnail of a live window into this strip's window; unregistered in `release_tiles`.
            let thumbnail = unsafe { DwmRegisterThumbnail(host, HWND(self.items[i].handle as *mut _)) }.unwrap_or(0);
            if thumbnail != 0 {
                crate::overview::place_thumbnail(thumbnail, image, scale);
            }
            self.tiles.push(Tile { thumbnail, card, image, index: i });
        }
    }

    fn name_of(&self, window: &AppWindow) -> String {
        [&window.app_id, &window.executable].iter().filter(|k| !k.is_empty()).find_map(|k| self.names.get(&k.to_lowercase()).cloned()).unwrap_or_else(|| window.title.clone())
    }

    fn icon(&mut self, p: &mut Painter<'_, '_>, window: &AppWindow, rect: Rect) {
        let source = if window.app_id.is_empty() { window.executable.clone() } else { format!("shell:AppsFolder\\{}", window.app_id) };
        let key = if window.app_id.is_empty() { window.executable.to_lowercase() } else { window.app_id.to_lowercase() };
        let pixels = (rect.width() * p.scale()).round() as u32;
        if let Some(bitmap) = self.icons.bitmap_for(&p.dc, &key, || source, pixels) {
            p.bitmap(&bitmap, rect);
        }
    }

    fn tile_at(&self, at: Point) -> Option<usize> {
        self.tiles.iter().find(|t| at.x >= t.card.left && at.x < t.card.right && at.y >= t.card.top && at.y < t.card.bottom).map(|t| t.index)
    }
}

impl PanelContent for Switcher {
    fn bind(&mut self, window: HWND) {
        self.window = window.0 as isize;
        self.icons.set_wake(window);
    }

    /// The strip leaves the keyboard with the window that has it (Alt is held there).
    fn activates(&self) -> bool {
        false
    }

    fn load(&mut self) {
        // SAFETY: the strip's own window; undone in `left`.
        self.hooked = unsafe { windows::Win32::UI::WindowsAndMessaging::RegisterShellHookWindow(HWND(self.window as *mut _)) }.as_bool();
        self.pulse_at = (!self.probing).then(|| Instant::now() + PULSE);
    }

    fn left(&mut self) {
        self.release_tiles();
        self.pulse_at = None;
        if std::mem::take(&mut self.hooked) {
            // SAFETY: undoes the registration made in `load`.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DeregisterShellHookWindow(HWND(self.window as *mut _)) };
        }
        if !self.items.is_empty() {
            // Closed from outside (a press elsewhere): the session ends without a switch.
            self.finish(false);
        }
    }

    fn released(&mut self) {
        self.icons = otb_dock::paint::DockIcons::with_capacity(16);
        self.names.clear();
    }

    fn preferred(&self) -> (f32, f32) {
        self.size
    }

    /// Centred at the top of the work area (`SwitchLayout.Fit`).
    fn position(&self, (w, _h): (f32, f32), at: &Placing) -> Point {
        Point::new(((at.work.left + at.work.right - w) / 2.0).max(0.0), (at.work.top - 8.0 + self.top).max(0.0))
    }

    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let scale = p.scale();
        self.page(scale);
        let ink = p.ink();
        let tiles: Vec<(Rect, Rect, usize, bool)> = self.tiles.iter().map(|t| (t.card, t.image, t.index, t.thumbnail != 0)).collect();
        for (card, image, index, live) in tiles {
            let Some(item) = self.items.get(index).cloned() else { continue };
            let chosen = index == self.selected;
            if chosen {
                p.fill(card, CARD_RADIUS, Color::from_rgba8(0x59, 0x62, 0x5F, 0x8A))?;
            }
            p.fill(image, 9.0, Color::from_rgba8(0x47, 0x4F, 0x4F, 0x32))?;
            let middle = (card.left + card.right) / 2.0;
            self.icon(p, &item, Rect::from_ltrb(middle - 13.0, card.top + 8.0, middle + 13.0, card.top + 34.0));
            // Without a thumbnail the icon stands in the preview.
            if !live {
                let cy = (image.top + image.bottom) / 2.0;
                self.icon(p, &item, Rect::from_ltrb(middle - 19.0, cy - 19.0, middle + 19.0, cy + 19.0));
            }
            if chosen {
                let top = image.bottom + 5.0;
                p.label(&self.name_of(&item), 12.0, 600, TextAlign::Center, Rect::from_ltrb(card.left + 10.0, top, card.right - 10.0, top + 16.0), ink)?;
                p.label(&item.title, 9.0, 400, TextAlign::Center, Rect::from_ltrb(card.left + 10.0, top + 16.0, card.right - 10.0, top + 29.0), Color::from_rgba8(0xED, 0xF0, 0xEF, 0xE8))?;
            }
        }
        Ok(())
    }

    /// Hovering chooses only once the pointer has really moved (a strip opening under it keeps the key choice); a
    /// click on a card switches to it.
    fn pointer(&mut self, message: u32, at: Point) -> bool {
        match message {
            WM_MOUSEMOVE => {
                let mut now = POINT::default();
                // SAFETY: plain cursor read.
                let _ = unsafe { GetCursorPos(&mut now) };
                if now.x == self.pointer.x && now.y == self.pointer.y {
                    return false;
                }
                self.pointer = now;
                match self.tile_at(at) {
                    Some(tile) if tile != self.selected => {
                        self.choose(tile);
                        true
                    }
                    _ => false,
                }
            }
            WM_LBUTTONUP => {
                if let Some(tile) = self.tile_at(at) {
                    self.selected = tile;
                    self.finish(true);
                }
                true
            }
            _ => false,
        }
    }

    fn wheel(&mut self, delta: i16, _at: Point) -> bool {
        self.navigate(if delta > 0 { VK_LEFT.0 } else { windows::Win32::UI::Input::KeyboardAndMouse::VK_RIGHT.0 });
        true
    }

    fn back(&mut self) -> bool {
        self.finish(false);
        false
    }

    /// The cards are not buttons: a press is read in `pointer`.
    fn pressed(&mut self, _id: i32) {}

    fn wants_close(&mut self) -> bool {
        std::mem::take(&mut self.close)
    }

    fn due(&self) -> Option<Instant> {
        self.pulse_at
    }

    /// Alt let go without the hook seeing it: the switch is made.
    fn time_changed(&mut self) -> bool {
        if self.pulse_at.is_none() || self.items.is_empty() {
            return false;
        }
        // SAFETY: plain key-state read.
        if unsafe { GetAsyncKeyState(i32::from(VK_MENU.0)) } as u16 & 0x8000 == 0 {
            self.pulse_at = None;
            self.finish(true);
            return true;
        }
        self.pulse_at = Some(Instant::now() + PULSE);
        false
    }

    fn extra_message(&self) -> u32 {
        crate::overview::shell_message()
    }

    /// A closed window leaves the strip; the chosen one stays chosen while it lives.
    fn extra(&mut self, w: usize, l: isize) -> bool {
        if w & 0x7FFF != 2 || !self.items.iter().any(|item| item.handle as isize == l) {
            return false;
        }
        let chosen = self.items.get(self.selected).map(|item| item.handle);
        // SAFETY: plain window queries.
        self.items.retain(|item| item.handle as isize != l && unsafe { IsWindow(Some(HWND(item.handle as *mut _))) }.as_bool());
        if self.items.is_empty() {
            self.finish(false);
            return true;
        }
        self.selected = chosen.and_then(|h| self.items.iter().position(|item| item.handle == h)).unwrap_or(self.selected.min(self.items.len() - 1));
        self.release_tiles();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strip_fits_its_monitor() {
        let (visible, width, card, preview, height, top) = fit(9, 1440.0, 900.0);
        assert_eq!(visible, 5);
        assert!((5.0 * 160.0 + 32.0..=1000.0).contains(&width));
        assert!((card * 5.0 + 40.0 + 32.0 - width).abs() < 0.01);
        assert!(preview <= 128.0 && height <= 900.0 - top * 2.0);
        let (visible, ..) = fit(2, 1440.0, 900.0);
        assert_eq!(visible, 2);
        let (visible, ..) = fit(9, 400.0, 900.0);
        assert_eq!(visible, 2, "a narrow monitor shows fewer");
    }

    #[test]
    fn steps_wrap_around() {
        assert_eq!(wrap(-1, 4), 3);
        assert_eq!(wrap(4, 4), 0);
        assert_eq!(wrap(5, 0), 0);
    }
}
