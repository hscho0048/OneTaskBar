//! The pinned tray icons in the status pill (`native/src/dock/PinnedTrayView.cpp`, `ui/TrayArtwork.cpp`): one 24-DIP
//! cell per icon after the tray key, the last cell a "···" key when they do not all fit; one-colour icons are painted
//! in the pill's ink. Clicks go back to the [`PinnedTraySource`] (`invoke`), the "···" key to the owner.
//!
//! The source is followed only while the dock is shown (`subscribe` + `set_host_visible`, undone on hide).
// ponytail: no tooltip with the icon's name yet (`PinnedTrayView::Tip`); add with the dock's tooltip window.

use std::cell::RefCell;
use std::sync::Arc;

use otb_core::{Color, Rect};
use otb_gfx::DeviceGeneration;
use otb_system::{PinnedTrayItem, PinnedTraySource};
use otb_system::tray_pixels::TrayIconImage;
use otb_theme::DrawCtx;
use otb_widgets::text::{TextAlign, TextFormatCache, draw_text};
use windows::Win32::Graphics::Direct2D::Common::{D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT};
use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_PROPERTIES1, D2D1_INTERPOLATION_MODE_LINEAR, ID2D1Bitmap};
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::core::{Interface, Result as WinResult};

use crate::layout::HEIGHT;
use crate::paint::{rect, rounded};

const CELL: f32 = 24.0;

/// Whether an icon is one colour (drawn in the ink) rather than a picture (`tray_art::Neutral`).
pub fn neutral(image: &TrayIconImage) -> bool {
    let (mut colored, mut light, mut dark) = (0u32, 0u32, 0u32);
    for &pixel in &image.pixels {
        let alpha = pixel >> 24;
        if alpha < 96 {
            continue;
        }
        let (r, g, b) = ((pixel >> 16) & 255, (pixel >> 8) & 255, pixel & 255);
        let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
        colored += u32::from(hi - lo > 36);
        if colored >= 3 {
            return false;
        }
        // Light and dark parts (Discord's face with its eyes) keep their picture: one colour would fill the eyes in.
        if alpha >= 200 {
            let level = hi * 255 / alpha;
            light += u32::from(level >= 170);
            dark += u32::from(level <= 80);
        }
    }
    !(light >= 4 && dark >= 4)
}

/// The icon's premultiplied pixels, a one-colour icon repainted in `ink`.
pub fn tinted(image: &TrayIconImage, ink: Color) -> Vec<u32> {
    if !neutral(image) {
        return image.pixels.clone();
    }
    let channel = |c: f32, alpha: u32| ((c * alpha as f32) as u32).min(alpha);
    image.pixels.iter().map(|&p| {
        let alpha = p >> 24;
        (alpha << 24) | (channel(ink.r, alpha) << 16) | (channel(ink.g, alpha) << 8) | channel(ink.b, alpha)
    }).collect()
}

#[derive(Default)]
struct Art {
    bitmap: Option<ID2D1Bitmap>,
    /// The ink a one-colour icon was painted in (`None` for a picture), to repaint when the ink changes.
    ink: Option<(f32, f32, f32)>,
}

/// What a pointer event on the status pill did in the tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayPointer {
    /// Not the tray's: the pill handles it.
    Pass,
    /// The tray's hover or press changed: repaint, and let the pill clear its own hover.
    Repaint,
    /// Taken by the tray (press, click): the pill does nothing more.
    Taken,
    /// The "···" key was clicked.
    More,
}

#[derive(Default)]
pub struct TrayView {
    source: Option<Arc<PinnedTraySource>>,
    host: usize,
    items: Vec<PinnedTrayItem>,
    art: RefCell<(DeviceGeneration, Vec<Art>)>,
    slots: usize,
    start: f32,
    hover: Option<usize>,
    down: Option<usize>,
    held_key: Option<String>,
    /// Clicks are handed to the owner (`take_requests`) instead of invoked here: the taskbar is hidden and must be
    /// revealed first.
    defer: bool,
    requests: Vec<(String, bool)>,
    /// On a vertical dock the cells stack down the status column.
    vertical: bool,
    /// The cells' size across the pill: the dock's 44, the top bar's 26 (0 means the dock's).
    cross: f32,
}

impl TrayView {
    fn cross(&self) -> f32 {
        if self.cross > 0.0 { self.cross } else { HEIGHT }
    }

    /// The cells' size across a band other than the dock's (the top bar's 26).
    pub fn set_cross(&mut self, cross: f32) {
        self.cross = cross;
    }

    pub fn set_source(&mut self, source: Option<Arc<PinnedTraySource>>) {
        self.detach();
        self.source = source;
        self.items.clear();
    }

    /// Follows the source for the status window `host` (dock shown).
    pub fn attach(&mut self, host: usize) {
        if let Some(source) = &self.source {
            source.subscribe(host);
            source.set_host_visible(true);
            self.host = host;
        }
        self.update();
    }

    /// Stops following (dock hidden).
    pub fn detach(&mut self) {
        if let Some(source) = &self.source
            && self.host != 0
        {
            source.unsubscribe(self.host);
            source.set_host_visible(false);
        }
        self.host = 0;
        self.cancel();
    }

    /// The taskbar was recreated (`TaskbarCreated`): read the tray anew.
    pub(crate) fn invalidate(&self) {
        if let Some(source) = &self.source {
            source.invalidate();
        }
    }

    /// Shows `items` without a source (previews and tests).
    #[doc(hidden)]
    pub fn show_items(&mut self, items: Vec<PinnedTrayItem>) {
        self.items = items;
        self.art.borrow_mut().1.clear();
    }

    /// Hands clicks to the owner (see [`TrayView::take_requests`]) rather than invoking them.
    pub fn set_defer(&mut self, defer: bool) {
        self.defer = defer;
    }

    /// Clicks waiting for the owner: `(key, context menu)`, oldest first.
    pub fn take_requests(&mut self) -> Vec<(String, bool)> {
        std::mem::take(&mut self.requests)
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }

    /// Takes the source's current items; keeps the pictures of unchanged ones. True when they changed.
    pub fn update(&mut self) -> bool {
        // Without a source the list is whatever was shown last (cleared with the source by `set_source`).
        let Some(source) = &self.source else {
            return false;
        };
        let next = source.items();
        if next == self.items {
            return false;
        }
        let mut art = self.art.borrow_mut();
        let mut kept: Vec<Art> = next.iter().map(|_| Art::default()).collect();
        for (i, item) in next.iter().enumerate() {
            if let Some(j) = self.items.iter().position(|old| old.key == item.key && old.image == item.image) {
                kept[i] = std::mem::take(&mut art.1[j]);
            }
        }
        art.1 = kept;
        drop(art);
        self.cancel();
        self.items = next;
        true
    }

    /// Fits the icons from `at` in `available` DIPs along the pill (down it when `vertical`); returns the length
    /// they take.
    pub fn layout(&mut self, at: f32, available: f32, vertical: bool) -> f32 {
        self.start = at;
        self.vertical = vertical;
        self.slots = self.items.len().min((available / CELL).max(0.0) as usize);
        self.slots as f32 * CELL
    }

    fn has_more(&self) -> bool {
        self.slots > 0 && self.slots < self.items.len()
    }

    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let (along, across) = if self.vertical { (y - self.start, x) } else { (x - self.start, y) };
        (along >= 0.0 && along < self.slots as f32 * CELL && (0.0..self.cross()).contains(&across)).then(|| (along / CELL) as usize)
    }

    /// Cell `index` on the pill (`PinnedTrayView::Cell`).
    fn cell(&self, index: usize) -> Rect {
        let at = self.start + index as f32 * CELL;
        let cross = self.cross();
        if self.vertical { Rect::from_ltrb(0.0, at, cross, at + CELL) } else { Rect::from_ltrb(at, 0.0, at + CELL, cross) }
    }

    fn cancel(&mut self) {
        self.hover = None;
        self.down = None;
        self.held_key = None;
    }

    /// Handles a pointer message at `(x, y)` DIPs on the status pill (`PinnedTrayView::Message`).
    pub(crate) fn pointer(&mut self, message: u32, x: f32, y: f32) -> TrayPointer {
        use windows::Win32::UI::WindowsAndMessaging::{WM_CANCELMODE, WM_CAPTURECHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP};
        const WM_MOUSELEAVE: u32 = 0x02A3;
        let at = self.hit(x, y);
        match message {
            WM_CANCELMODE | WM_CAPTURECHANGED => {
                if self.down.is_some() || self.hover.is_some() {
                    self.cancel();
                    return TrayPointer::Repaint;
                }
                TrayPointer::Pass
            }
            WM_MOUSEMOVE | WM_MOUSELEAVE => {
                let next = if message == WM_MOUSELEAVE { None } else { at };
                if next == self.hover {
                    return TrayPointer::Pass;
                }
                self.hover = next;
                TrayPointer::Repaint
            }
            WM_LBUTTONDOWN if at.is_some() => {
                self.down = at;
                self.held_key = at.filter(|i| !(self.has_more() && *i == self.slots - 1)).map(|i| self.items[i].key.clone());
                TrayPointer::Taken
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                let context = message == WM_RBUTTONUP;
                let held = self.held_key.take();
                let was = self.down.take();
                let Some(i) = at.filter(|i| context || was == Some(*i)) else {
                    return if was.is_some() { TrayPointer::Repaint } else { TrayPointer::Pass };
                };
                if self.has_more() && i == self.slots - 1 {
                    return TrayPointer::More;
                }
                // The click belongs to the icon that was pressed, even if the list changed under it.
                let key = &self.items[i].key;
                if context || held.as_deref() == Some(key.as_str()) {
                    if self.defer {
                        self.requests.push((key.clone(), context));
                    } else if let Some(source) = &self.source {
                        source.invoke(key, context);
                    }
                }
                TrayPointer::Taken
            }
            _ => TrayPointer::Pass,
        }
    }

    /// Paints the icons in `ink` (`PinnedTrayView::Draw`).
    pub(crate) fn draw(&self, dc: &mut DrawCtx<'_>, write: &IDWriteFactory, formats: &mut TextFormatCache, ink: Color) -> WinResult<()> {
        let mut art = self.art.borrow_mut();
        if art.0 != dc.generation || art.1.len() != self.items.len() {
            *art = (dc.generation, self.items.iter().map(|_| Art::default()).collect());
        }
        let hover = dc.paint_cache.brush(dc.ctx, dc.generation, Color { a: 0.12, ..ink })?;
        let key = (ink.r, ink.g, ink.b);
        for i in 0..self.slots {
            let cell = self.cell(i);
            let (cx, cy) = ((cell.left + cell.right) / 2.0, (cell.top + cell.bottom) / 2.0);
            if Some(i) == self.hover || Some(i) == self.down {
                // SAFETY: fill on the live context.
                unsafe { dc.ctx.FillRoundedRectangle(&rounded(rect(cx - 11.0, cy - 10.0, cx + 11.0, cy + 10.0), 7.0), &hover) };
            }
            if self.has_more() && i == self.slots - 1 {
                let format = formats.message(write, 15.0, 700, TextAlign::Center, false)?;
                draw_text(dc.ctx, dc.paint_cache, dc.generation, "\u{b7}\u{b7}\u{b7}", &format, cell, ink)?;
                continue;
            }
            let image = &self.items[i].image;
            let slot = &mut art.1[i];
            if slot.ink.is_some_and(|k| k != key) {
                slot.bitmap = None;
            }
            if slot.bitmap.is_none() && image.width > 0 && image.height > 0 {
                let pixels = tinted(image, ink);
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    ..Default::default()
                };
                // SAFETY: `pixels` holds width*height premultiplied BGRA pixels, stride width*4.
                slot.bitmap = unsafe {
                    dc.ctx.CreateBitmap(D2D_SIZE_U { width: image.width as u32, height: image.height as u32 }, Some(pixels.as_ptr().cast()), image.width as u32 * 4, &props)
                }
                .ok()
                .and_then(|b| b.cast::<ID2D1Bitmap>().ok());
                slot.ink = neutral(image).then_some(key);
            }
            if let Some(bitmap) = &slot.bitmap {
                // 16 in a band of 26 or less, 18 on the dock (`PinnedTrayView::Draw`).
                let factor = if self.cross() <= 26.0 { 16.0 } else { 18.0 } / image.width.max(image.height) as f32;
                let (w, h) = (image.width as f32 * factor, image.height as f32 * factor);
                let opacity = if Some(i) == self.down { 0.6 } else { 1.0 };
                // SAFETY: draw on the live context.
                unsafe { dc.ctx.DrawBitmap(bitmap, Some(&rect(cx - w / 2.0, cy - h / 2.0, cx + w / 2.0, cy + h / 2.0)), opacity, D2D1_INTERPOLATION_MODE_LINEAR, None, None) };
            } else {
                let format = formats.message(write, 14.0, 400, TextAlign::Center, false)?;
                draw_text(dc.ctx, dc.paint_cache, dc.generation, "\u{2022}", &format, cell, ink)?;
            }
        }
        Ok(())
    }
}

impl Drop for TrayView {
    fn drop(&mut self) {
        self.detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(pixels: Vec<u32>) -> TrayIconImage {
        TrayIconImage { width: pixels.len() as i32, height: 1, pixels }
    }

    #[test]
    fn one_colour_icons_take_the_ink_and_pictures_keep_their_colours() {
        let white = 0xFFFF_FFFF;
        let mono = image(vec![white; 8]);
        assert!(neutral(&mono));
        let dark_ink = tinted(&mono, Color::new(0.0, 0.0, 0.0, 1.0));
        assert!(dark_ink.iter().all(|p| *p == 0xFF00_0000));
        let colourful = image(vec![0xFFFF_0000, 0xFF00_FF00, 0xFF00_00FF, 0xFFFF_0000]);
        assert!(!neutral(&colourful));
        assert_eq!(tinted(&colourful, Color::WHITE), colourful.pixels);
        // Light and dark parts (a face with eyes) stay a picture.
        let face = image([vec![white; 4], vec![0xFF10_1010; 4]].concat());
        assert!(!neutral(&face));
    }

    #[test]
    fn layout_fits_cells_and_hits_them() {
        let mut view = TrayView::default();
        view.items = (0..5).map(|i| PinnedTrayItem { key: format!("k{i}"), name: String::new(), image: TrayIconImage::default() }).collect();
        assert_eq!(view.layout(39.0, 72.0, false), 72.0, "three cells fit");
        assert!(view.has_more());
        assert_eq!(view.hit(39.0 + 25.0, 20.0), Some(1));
        assert_eq!(view.hit(30.0, 20.0), None);
        assert_eq!(view.hit(39.0 + 72.0, 20.0), None);
        // The last fitting cell is the "···" key: a click there is the owner's.
        assert_eq!(view.pointer(windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONDOWN, 39.0 + 60.0, 20.0), TrayPointer::Taken);
        assert_eq!(view.pointer(windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONUP, 39.0 + 60.0, 20.0), TrayPointer::More);
        // With the taskbar down, a click on an icon is handed to the owner instead of invoked.
        use windows::Win32::UI::WindowsAndMessaging::{WM_LBUTTONDOWN, WM_LBUTTONUP, WM_RBUTTONUP};
        view.set_defer(true);
        assert_eq!(view.pointer(WM_LBUTTONDOWN, 39.0 + 5.0, 20.0), TrayPointer::Taken);
        assert_eq!(view.pointer(WM_LBUTTONUP, 39.0 + 5.0, 20.0), TrayPointer::Taken);
        assert_eq!(view.pointer(WM_RBUTTONUP, 39.0 + 30.0, 20.0), TrayPointer::Taken);
        assert_eq!(view.take_requests(), [("k0".to_owned(), false), ("k1".to_owned(), true)]);
        assert!(view.take_requests().is_empty());
        // Down the side status column of a vertical dock (`PinnedTrayView::Cell`).
        assert_eq!(view.layout(24.0, 72.0, true), 72.0);
        assert_eq!((view.hit(20.0, 24.0 + 25.0), view.hit(24.0 + 25.0, 20.0), view.hit(50.0, 30.0)), (Some(1), None, None));
        assert_eq!(view.cell(1), Rect::from_ltrb(0.0, 48.0, 44.0, 72.0));
    }
}
