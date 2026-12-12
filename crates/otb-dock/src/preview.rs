//! The dock's window previews (`native/src/dock/WindowPreview.cpp`): resting 280 ms on an app with windows shows a
//! glass popup beside its button with the app's name and a live DWM thumbnail of each window (client area, fitted
//! into its tile on #383D3A) under the window's title and a close key; one row, tiles 300 down to 100 wide, paged with
//! ‹ › only when even that does not fit. A click on a tile brings that window forward; the close key asks it to close.
//! Leaving the button and the popup closes it after 180 ms.
//!
//! Event-driven like the overflow panel: deadlines instead of timers, and the windows are re-checked when the dock's
//! row changes (shell events) instead of every 700 ms.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use otb_gfx::{Surface, WinComp};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE, DwmQueryThumbnailSourceSize,
    DwmRegisterThumbnail, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect, GetWindowTextW, IsWindow, PostMessageW, WM_CLOSE, WM_LBUTTONUP, WM_MOUSEMOVE};
use windows::core::Result as WinResult;

pub const HEIGHT: f32 = 255.0;
pub const RADIUS: f32 = 8.0;
const SHOW_DELAY: Duration = Duration::from_millis(280);
const HIDE_DELAY: Duration = Duration::from_millis(180);
/// After the close key, the window has this long to go before the tiles are rebuilt (`kRebuildTimer`).
const REBUILD_DELAY: Duration = Duration::from_millis(170);
const WM_MOUSELEAVE: u32 = 0x02A3;

/// A tile's parts in DIPs on the popup.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileRects {
    pub boxed: [f32; 4],
    pub image: [f32; 4],
    pub close: [f32; 4],
}

/// The popup's layout for `count` windows on a work area `available` DIPs wide (less its 24 margin), on `page`
/// (`WindowPreviews::Rebuild`).
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewLayout {
    pub page_size: usize,
    pub pages: usize,
    pub page: usize,
    pub tile_width: f32,
    pub width: f32,
    pub tiles: Vec<TileRects>,
    pub back: [f32; 4],
    pub next: [f32; 4],
}

impl PreviewLayout {
    pub fn compute(count: usize, work_width: f32, page: usize) -> Self {
        let available = work_width - 24.0 - 24.0;
        let fit = ((available / (150.0 + 8.0)).floor() as usize).max(1);
        let page_size = count.clamp(1, fit);
        let tile_width = (available / page_size as f32 - 8.0).clamp(100.0, 300.0);
        let pages = count.div_ceil(page_size).max(1);
        let page = page.min(pages - 1);
        let top = 9.0 + 22.0 + 7.0;
        let shown = (count - page * page_size).min(page_size);
        let tiles = (0..shown)
            .map(|i| {
                let x = 12.0 + i as f32 * (tile_width + 8.0) + 4.0;
                TileRects {
                    boxed: [x, top, x + tile_width, HEIGHT - 12.0],
                    image: [x + 4.0, top + 26.0 + 4.0, x + tile_width - 4.0, HEIGHT - 16.0],
                    close: [x + tile_width - 24.0, top + 1.0, x + tile_width, top + 25.0],
                }
            })
            .collect();
        // Several pages keep a full page's width, so the popup does not shrink under the pointer.
        let width = 24.0 + (if pages > 1 { page_size } else { shown }) as f32 * (tile_width + 8.0);
        Self {
            page_size,
            pages,
            page,
            tile_width,
            width,
            tiles,
            back: [width - 15.0 - 60.0, 9.0, width - 15.0 - 30.0, 35.0],
            next: [width - 15.0 - 30.0, 9.0, width - 15.0, 35.0],
        }
    }

    /// The tile under `(x, y)` and whether on its close key (`HitTile`).
    pub fn hit(&self, x: f32, y: f32) -> Option<(usize, bool)> {
        let inside = |r: &[f32; 4]| x >= r[0] && x < r[2] && y >= r[1] && y < r[3];
        self.tiles.iter().position(|t| inside(&t.boxed)).map(|i| (i, inside(&self.tiles[i].close)))
    }

    /// 2 on the back key, 3 on next (with more than one page), else 0.
    pub fn hit_key(&self, x: f32, y: f32) -> u8 {
        let inside = |r: &[f32; 4]| x >= r[0] && x < r[2] && y >= r[1] && y < r[3];
        match () {
            _ if self.pages > 1 && inside(&self.back) => 2,
            _ if self.pages > 1 && inside(&self.next) => 3,
            _ => 0,
        }
    }
}

type Queue = Rc<RefCell<Vec<(u32, i32, i32)>>>;

/// A shown window: its source, live thumbnail and title.
pub(crate) struct Tile {
    pub(crate) source: HWND,
    thumbnail: isize,
    pub(crate) title: String,
}

/// The popup and its state; the dock steps it and [`crate::surfaces::DockSurfaces`] paints it.
pub struct WindowPreviews {
    pub(crate) surface: Surface,
    queue: Queue,
    /// What the pointer rests on now: app key, name, windows, button (pixels).
    key: String,
    pub(crate) name: String,
    sources: Vec<HWND>,
    anchor: RECT,
    shown_key: Option<String>,
    pub(crate) layout: PreviewLayout,
    pub(crate) tiles: Vec<Tile>,
    pub(crate) hover_tile: Option<usize>,
    pub(crate) hover_close: bool,
    pub(crate) hover_key: u8,
    over_popup: bool,
    show_at: Option<Instant>,
    hide_at: Option<Instant>,
    rebuild_at: Option<Instant>,
    /// Asks the dock to place and paint (it holds the caches).
    pub(crate) needs_build: bool,
    pub(crate) dirty: bool,
}

impl WindowPreviews {
    pub fn new(comp: &WinComp) -> WinResult<Self> {
        let mut surface = Surface::new(comp, "One TaskBar \u{b7} window previews", false, true)?;
        surface.set_dock_glass(false);
        let queue: Queue = Rc::default();
        let sink = Rc::clone(&queue);
        let hwnd = surface.hwnd();
        let mut tracking = false;
        surface.set_message_handler(Some(Box::new(move |msg, _w: WPARAM, l: LPARAM| {
            let (x, y) = ((l.0 & 0xFFFF) as i16 as i32, ((l.0 >> 16) & 0xFFFF) as i16 as i32);
            match msg {
                WM_MOUSEMOVE if !tracking => {
                    let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    // SAFETY: leave tracking for the popup's own window.
                    tracking = unsafe { TrackMouseEvent(&mut track) }.is_ok();
                }
                WM_MOUSELEAVE => tracking = false,
                WM_MOUSEMOVE | WM_LBUTTONUP => {}
                _ => return None,
            }
            sink.borrow_mut().push((msg, x, y));
            Some(LRESULT(0))
        })));
        Ok(Self {
            surface,
            queue,
            key: String::new(),
            name: String::new(),
            sources: Vec::new(),
            anchor: RECT::default(),
            shown_key: None,
            layout: PreviewLayout::compute(1, 1920.0, 0),
            tiles: Vec::new(),
            hover_tile: None,
            hover_close: false,
            hover_key: 0,
            over_popup: false,
            show_at: None,
            hide_at: None,
            rebuild_at: None,
            needs_build: false,
            dirty: false,
        })
    }

    pub fn visible(&self) -> bool {
        self.surface.visible()
    }

    /// The pointer rests on an app's button (`Enter`): its windows show after 280 ms; none closes the popup.
    pub fn enter(&mut self, key: &str, name: &str, windows: &[usize], button: RECT) {
        self.hide_at = None;
        self.show_at = None;
        if windows.is_empty() {
            self.close();
            return;
        }
        self.key = key.to_owned();
        self.name = name.to_owned();
        self.sources = windows.iter().map(|w| HWND(*w as *mut _)).collect();
        self.anchor = button;
        if self.visible() && self.shown_key.as_deref() == Some(key) {
            return;
        }
        self.show_at = Some(Instant::now() + SHOW_DELAY);
    }

    /// The pointer left the button or the popup (`Leave`).
    pub fn leave(&mut self) {
        self.show_at = None;
        if self.visible() && self.hide_at.is_none() {
            self.hide_at = Some(Instant::now() + HIDE_DELAY);
        }
    }

    pub fn close(&mut self) {
        self.show_at = None;
        self.hide_at = None;
        self.rebuild_at = None;
        self.release();
        self.tiles.clear();
        self.shown_key = None;
        self.surface.hide();
    }

    /// The app's windows as the dock now knows them; a window that went rebuilds the popup.
    pub fn windows_changed(&mut self, key: &str, windows: &[usize]) {
        if self.shown_key.as_deref() != Some(key) {
            return;
        }
        let now: Vec<HWND> = windows.iter().map(|w| HWND(*w as *mut _)).collect();
        if now != self.sources {
            self.sources = now;
            self.needs_build = true;
        }
    }

    pub fn deadline(&self) -> Option<Instant> {
        [self.show_at, self.hide_at, self.rebuild_at].into_iter().flatten().min()
    }

    pub fn anchor(&self) -> RECT {
        self.anchor
    }

    /// Unregisters the thumbnails (they hold the source windows' surfaces).
    fn release(&mut self) {
        for tile in &mut self.tiles {
            if tile.thumbnail != 0 {
                // SAFETY: a thumbnail this popup registered.
                let _ = unsafe { DwmUnregisterThumbnail(tile.thumbnail) };
                tile.thumbnail = 0;
            }
        }
    }

    /// Lays the tiles out for `work_width` DIPs (the dock places the window afterwards).
    pub(crate) fn rebuild(&mut self, work_width: f32) -> bool {
        self.release();
        // SAFETY: plain window checks and title reads.
        self.sources.retain(|w| unsafe { IsWindow(Some(*w)) }.as_bool());
        if self.sources.is_empty() {
            self.close();
            return false;
        }
        self.shown_key = Some(self.key.clone());
        self.layout = PreviewLayout::compute(self.sources.len(), work_width, self.layout.page);
        let first = self.layout.page * self.layout.page_size;
        self.tiles = self.sources[first..first + self.layout.tiles.len()]
            .iter()
            .map(|source| {
                let mut text = [0u16; 512];
                // SAFETY: reads the title into a local buffer.
                let n = unsafe { GetWindowTextW(*source, &mut text) }.max(0) as usize;
                let title = String::from_utf16_lossy(&text[..n]);
                Tile { source: *source, thumbnail: 0, title: if title.is_empty() { self.name.clone() } else { title } }
            })
            .collect();
        self.hover_tile = None;
        self.hover_key = 0;
        true
    }

    /// Registers each tile's live thumbnail and fits it into the tile (client area only).
    pub(crate) fn update_thumbnails(&mut self) {
        let scale = self.surface.scale();
        let host = self.surface.hwnd();
        for (tile, rects) in self.tiles.iter_mut().zip(&self.layout.tiles) {
            if tile.thumbnail == 0 {
                // SAFETY: registers a DWM thumbnail of `source` on this popup; released in `release`.
                tile.thumbnail = unsafe { DwmRegisterThumbnail(host, tile.source) }.unwrap_or(0);
            }
            if tile.thumbnail == 0 {
                continue;
            }
            // SAFETY: queries the thumbnail registered above.
            let Ok(size) = (unsafe { DwmQueryThumbnailSourceSize(tile.thumbnail) }) else { continue };
            if size.cx <= 0 || size.cy <= 0 {
                continue;
            }
            // 3 inside the well: the square thumbnail (a DWM layer, no clip) stays within the well's radius-8
            // curve, which lies at most 8·(1−1/√2) ≈ 2.4 in from the corner.
            let [l, t, r, b] = rects.image;
            let (l, t, r, b) = (l + 3.0, t + 3.0, r - 3.0, b - 3.0);
            let (w, h) = (r - l, b - t);
            let k = (w / size.cx as f32).min(h / size.cy as f32);
            let (fw, fh) = (size.cx as f32 * k, size.cy as f32 * k);
            let px = |v: f32| (v * scale).round() as i32;
            let properties = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: RECT { left: px(l + (w - fw) / 2.0), top: px(t + (h - fh) / 2.0), right: px(l + (w + fw) / 2.0), bottom: px(t + (h + fh) / 2.0) },
                opacity: 255,
                fVisible: true.into(),
                fSourceClientAreaOnly: true.into(),
                ..Default::default()
            };
            // SAFETY: updates the thumbnail registered above.
            let _ = unsafe { DwmUpdateThumbnailProperties(tile.thumbnail, &properties) };
        }
    }

    /// Handles its pointer messages and deadlines; `true` when the dock must (re)build and paint it.
    pub(crate) fn frame(&mut self) -> bool {
        let events = std::mem::take(&mut *self.queue.borrow_mut());
        let scale = self.surface.scale();
        for (message, x, y) in events {
            let (x, y) = (x as f32 / scale, y as f32 / scale);
            match message {
                WM_MOUSEMOVE => {
                    self.over_popup = true;
                    self.hide_at = None;
                    let (tile, close) = self.layout.hit(x, y).map_or((None, false), |(i, c)| (Some(i), c));
                    let key = self.layout.hit_key(x, y);
                    if (tile, close, key) != (self.hover_tile, self.hover_close, self.hover_key) {
                        (self.hover_tile, self.hover_close, self.hover_key) = (tile, close, key);
                        self.dirty = true;
                    }
                }
                WM_MOUSELEAVE => {
                    self.over_popup = false;
                    (self.hover_tile, self.hover_key) = (None, 0);
                    self.dirty = true;
                    self.leave();
                }
                WM_LBUTTONUP => match self.layout.hit(x, y) {
                    Some((i, true)) => {
                        // The window is asked to close; the popup rebuilds once it had time to go.
                        // ponytail: a plain WM_CLOSE; C++ asks the admin helper for an elevated window.
                        // SAFETY: posts to a window that was alive a moment ago; a stale handle only fails.
                        let _ = unsafe { PostMessageW(Some(self.tiles[i].source), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                        self.rebuild_at = Some(Instant::now() + REBUILD_DELAY);
                    }
                    Some((i, false)) => {
                        let source = self.tiles[i].source;
                        self.close();
                        crate::actions::activate_window(source);
                    }
                    None if self.hover_key == 2 && self.layout.page > 0 => {
                        self.layout.page -= 1;
                        self.needs_build = true;
                    }
                    None if self.hover_key == 3 && self.layout.page + 1 < self.layout.pages => {
                        self.layout.page += 1;
                        self.needs_build = true;
                    }
                    None => {}
                },
                _ => {}
            }
        }
        let now = Instant::now();
        if self.show_at.is_some_and(|at| now >= at) {
            self.show_at = None;
            self.layout.page = 0;
            self.needs_build = true;
        }
        if self.hide_at.is_some_and(|at| now >= at) {
            self.hide_at = None;
            if !self.over_popup && !self.pointer_on_anchor() {
                self.close();
            }
        }
        if self.rebuild_at.is_some_and(|at| now >= at) {
            self.rebuild_at = None;
            self.needs_build = true;
        }
        std::mem::take(&mut self.needs_build)
    }

    fn pointer_on_anchor(&self) -> bool {
        let mut at = POINT::default();
        let mut window = RECT::default();
        // SAFETY: plain cursor and window reads.
        let ok = unsafe { GetCursorPos(&mut at).is_ok() && GetWindowRect(self.surface.hwnd(), &mut window).is_ok() };
        let inside = |r: &RECT| at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom;
        ok && (inside(&self.anchor) || (self.visible() && inside(&window)))
    }
}

impl Drop for WindowPreviews {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_shrink_to_one_row_and_page_only_when_even_that_does_not_fit() {
        let two = PreviewLayout::compute(2, 1920.0, 0);
        assert_eq!((two.page_size, two.pages, two.tile_width), (2, 1, 300.0));
        assert_eq!(two.width, 24.0 + 2.0 * 308.0);
        assert_eq!(two.tiles[1].boxed, [12.0 + 308.0 + 4.0, 38.0, 12.0 + 308.0 + 4.0 + 300.0, 243.0]);
        assert_eq!(two.tiles[0].close, [16.0 + 276.0, 39.0, 316.0, 63.0]);
        // Eight on 1366: 1318 / 158 = 8 fit, each 1318/8 - 8 wide.
        let eight = PreviewLayout::compute(8, 1366.0, 0);
        assert_eq!((eight.pages, eight.tile_width), (1, 1318.0 / 8.0 - 8.0));
        // Twenty on 1366: pages of 8, the last one 4, the width that of a full page.
        let last = PreviewLayout::compute(20, 1366.0, 9);
        assert_eq!((last.page_size, last.pages, last.page, last.tiles.len()), (8, 3, 2, 4));
        assert_eq!(last.width, 24.0 + 8.0 * (last.tile_width + 8.0));
        assert_eq!(last.hit_key(last.next[0] + 1.0, 20.0), 3);
        assert_eq!(two.hit_key(two.next[0] + 1.0, 20.0), 0, "one page has no keys");
        assert_eq!(two.hit(20.0, 100.0), Some((0, false)));
        assert_eq!(two.hit(310.0, 45.0), Some((0, true)));
        assert_eq!(two.hit(5.0, 100.0), None);
    }
}
