//! What sits on the dock's glass plates at rest: the start glyph and the apps row (search and desktops keys, app
//! icons with their running dots, the pinned/unpinned divider, the "more" dots) — `Dock::DrawStart/DrawApps`
//! (`native/src/dock/Dock.cpp:583-820`). Hover/press motion, drag slides, badges, progress and attention glow come
//! with the input slice.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Instant;

use otb_core::{Color, Point, Rect};
use otb_gfx::DeviceGeneration;
use otb_shell::{DecodedIcon, IconCache, IconKey, ShellIconDecoder};
use parking_lot::Mutex;
use otb_theme::{CornerShape, DrawCtx, GlyphPathCache};
use otb_widgets::text::TextFormatCache;
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_PROPERTIES1, D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_SOLID, D2D1_ELLIPSE, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
    D2D1_LINE_JOIN_ROUND, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES1, D2D1_STROKE_TRANSFORM_TYPE_NORMAL, ID2D1Bitmap,
    ID2D1Brush, ID2D1DeviceContext, ID2D1StrokeStyle,
};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_NULL};
use windows::core::{Interface, Result as WinResult};
use windows_numerics::Matrix3x2;

use crate::layout::{APP_PITCH, DockLayout, HEIGHT, SEARCH_WIDTH, SEARCH_X, START_SIZE};
use crate::input::{DockMotion, press_key};
use crate::layout::ItemHit;
use crate::state::DockItem;
use otb_gfx::DockPress;

const ICON: f32 = 30.0;
const HOVER_SCALE: f32 = 1.08;
const DIVIDER_GAP: f32 = 6.0;

/// The ink of one piece: white, or `Paint.OnLight` rgb(25,34,30) over a light backdrop (`Dock.cpp:91-95`).
pub fn ink(dark: bool, alpha: f32) -> Color {
    if dark { Color::new(25.0 / 255.0, 34.0 / 255.0, 30.0 / 255.0, alpha) } else { Color::new(1.0, 1.0, 1.0, alpha) }
}

/// The start piece's glyph: the 3x3 dots, or the Windows logo in a given colour (system start blue, or the custom
/// `StartIconWindows` in the dock's opposite ink).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StartGlyph {
    Apps,
    Windows(Color),
}

/// Everything the pieces show that does not come from the layout.
pub struct DockScene<'a> {
    pub items: &'a [DockItem],
    /// The foreground window (raw HWND), for the wide running dot.
    pub foreground: usize,
    pub running_dots: bool,
    pub start: StartGlyph,
    /// Dark ink per piece (start, apps, status) over a light backdrop (`DockAdaptiveInk`).
    pub dark_ink: [bool; 3],
    pub status: &'a crate::status::StatusScene,
    /// Hover and press motion of every button.
    pub motion: &'a DockMotion,
    /// The pinned tray icons in the status pill.
    pub tray: Option<&'a crate::tray_view::TrayView>,
    /// An app being dragged: the others slide to make room, it is dimmed to 28 %.
    pub drag: Option<DragView<'a>>,
}

/// The apps row during a drag (`Dock::DrawApps` with `dragKey`).
#[derive(Clone, Copy)]
pub struct DragView<'a> {
    pub key: &'a str,
    /// Each sliding app's offset from its own place.
    pub slides: &'a HashMap<String, otb_gfx::Tween>,
    /// Pinned apps in the previewed row, for the divider.
    pub pinned: usize,
}

/// A button's motion as numbers: cell scale, fade, icon scale, lift (`Dock::DrawApps`); at rest (1, 1, 1, 0).
fn motion_of(press: Option<&DockPress>) -> (f32, f32, f32, f32) {
    press.map_or((1.0, 1.0, 1.0, 0.0), |p| (p.cell.scale.value, p.cell.opacity.value, p.scale(), p.lift))
}

/// Runs `draw` with `local` applied before the current transform.
fn with_transform<R>(ctx: &ID2D1DeviceContext, local: Matrix3x2, draw: impl FnOnce() -> R) -> R {
    // SAFETY: valid context; the previous transform is restored right after.
    unsafe {
        let mut before = Matrix3x2::identity();
        ctx.GetTransform(&mut before);
        ctx.SetTransform(&(local * before));
        let out = draw();
        ctx.SetTransform(&before);
        out
    }
}

/// Decoded pixels handed from the worker: `None` marks a source that failed this time.
type Arrivals = Arc<Mutex<HashMap<IconKey, Option<Arc<DecodedIcon>>>>>;

/// App icon pictures for the apps row and its other per-device paint state. Shell decoding (hundreds of ms for a
/// `shell:AppsFolder` app) runs on an STA worker, as the C++ prefetch did; a miss draws the placeholder and
/// [`DockIcons::take_arrived`] says when to paint again.
pub struct DockIcons {
    /// By the item's key: the decoded size and its device bitmap (looked up by `&str`, no per-frame allocation).
    /// Each with when it was last drawn (a use count): past `capacity` the least recently used goes (LRU).
    /// And the icon theme's generation it was made under (the squircle option or the editor's rules changed since).
    bitmaps: HashMap<String, (u32, ID2D1Bitmap, u64, u32)>,
    capacity: usize,
    uses: u64,
    generation: DeviceGeneration,
    stroke: Option<ID2D1StrokeStyle>,
    pub(crate) glyphs: GlyphPathCache,
    pub(crate) formats: Option<TextFormatCache>,
    pub(crate) clock: Option<crate::status::ClockLayout>,
    /// The Dex finder label in the UI language (`draw::Label` translates); remade only when the language changes.
    finder: Option<(otb_i18n::Language, String)>,
    pending: HashSet<IconKey>,
    /// Sources that failed, and when; not asked again before `FAILED_ICON_RETRY_TTL`.
    failed: HashMap<String, Instant>,
    arrivals: Arrivals,
    arrived: Arc<AtomicBool>,
    /// The window posted `WM_NULL` when a picture arrives, so a loop asleep in its message wait wakes to paint it.
    wake: Arc<AtomicIsize>,
    requests: Option<mpsc::Sender<IconKey>>,
    worker: Option<JoinHandle<()>>,
}

impl Default for DockIcons {
    /// No worker yet: it starts with the first picture asked for (a painter of glyphs alone never needs one).
    fn default() -> Self {
        Self {
            bitmaps: HashMap::new(),
            capacity: 96,
            uses: 0,
            generation: DeviceGeneration::default(),
            stroke: None,
            glyphs: GlyphPathCache::new(24),
            formats: None,
            clock: None,
            finder: None,
            pending: HashSet::new(),
            failed: HashMap::new(),
            arrivals: Arc::default(),
            arrived: Arc::new(AtomicBool::new(false)),
            wake: Arc::new(AtomicIsize::new(0)),
            requests: None,
            worker: None,
        }
    }
}

impl DockIcons {
    /// The decoding worker, started on first use.
    fn requests(&mut self) -> Option<&mpsc::Sender<IconKey>> {
        if self.worker.is_none() {
            let (requests, queue) = mpsc::channel::<IconKey>();
            let (out, flag, waker) = (Arc::clone(&self.arrivals), Arc::clone(&self.arrived), Arc::clone(&self.wake));
        let worker = std::thread::Builder::new()
            .name("otb-dock-icons".into())
            .spawn(move || {
                let _com = otb_gfx::ComApartment::sta();
                let mut decoded = IconCache::with_capacity(96, otb_shell::FAILED_ICON_RETRY_TTL);
                // Ends when `DockIcons` drops its sender.
                while let Ok(key) = queue.recv() {
                    let icon = decoded.get_or_load(key.clone(), Instant::now(), &ShellIconDecoder);
                    // Only a new picture changes the row; a failure keeps the placeholder already drawn.
                    let found = icon.is_some();
                    out.lock().insert(key, icon);
                    if found {
                        flag.store(true, Ordering::Release);
                        let window = waker.load(Ordering::Acquire);
                        if window != 0 {
                            // SAFETY: a stale window only makes the post fail.
                            let _ = unsafe { PostMessageW(Some(HWND(window as *mut _)), WM_NULL, WPARAM(0), LPARAM(0)) };
                        }
                    }
                }
            })
            .ok();
            self.requests = worker.is_some().then_some(requests);
            self.worker = worker;
        }
        self.requests.as_ref()
    }
}

impl Drop for DockIcons {
    fn drop(&mut self) {
        self.requests = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl DockIcons {
    /// The window to wake (`WM_NULL`) when a picture arrives.
    pub fn set_wake(&self, window: HWND) {
        self.wake.store(window.0 as isize, Ordering::Release);
    }

    /// Drops what is kept for `key` (its picture source changed), so the next paint asks again.
    pub fn forget(&mut self, key: &str) {
        self.bitmaps.remove(key);
        self.failed.remove(key);
    }

    /// True once since the worker finished a picture the last paint was missing (the owner then repaints the apps).
    pub fn take_arrived(&self) -> bool {
        self.arrived.swap(false, Ordering::AcqRel)
    }

    pub(crate) fn bind(&mut self, generation: DeviceGeneration) {
        if self.generation != generation {
            self.bitmaps.clear();
            self.stroke = None;
            self.generation = generation;
        }
    }

    pub(crate) fn stroke(&mut self, dc: &DrawCtx<'_>) -> WinResult<ID2D1StrokeStyle> {
        if let Some(stroke) = &self.stroke {
            return Ok(stroke.clone());
        }
        let stroke = round_stroke(dc)?;
        self.stroke = Some(stroke.clone());
        Ok(stroke)
    }

    pub(crate) fn bitmap(&mut self, dc: &DrawCtx<'_>, item: &DockItem, pixels: u32) -> Option<ID2D1Bitmap> {
        let source = || icon_path(item);
        self.bitmap_for(dc, &item.key, source, pixels)
    }

    /// Icons for a panel with many apps (Start, all apps): kept up to `capacity`, the least recently drawn going
    /// first.
    pub fn with_capacity(capacity: usize) -> Self {
        let mut icons = Self::default();
        icons.capacity = capacity.max(8);
        icons
    }

    /// The picture of `source` (a file, a `shell:AppsFolder` entry), kept under `key`, at `pixels`; `None`
    /// until the worker has it (it wakes the window then) or when it failed (asked again after a while).
    pub fn bitmap_for(&mut self, dc: &DrawCtx<'_>, key: &str, source: impl FnOnce() -> String, pixels: u32) -> Option<ID2D1Bitmap> {
        self.uses += 1;
        let uses = self.uses;
        let theme = otb_shell::icon_theme::generation();
        if let Some((size, found, used, made)) = self.bitmaps.get_mut(key)
            && *size == pixels
            && *made == theme
        {
            *used = uses;
            return Some(found.clone());
        }
        if let Some(at) = self.failed.get(key) {
            if at.elapsed() < otb_shell::FAILED_ICON_RETRY_TTL {
                return None;
            }
            self.failed.remove(key);
        }
        let item_key = key;
        let source = source();
        let key = IconKey { theme: otb_shell::icon_theme::theme_key(&source), source, requested_pixels: pixels, badged: false };
        let arrived = self.arrivals.lock().remove(&key);
        let icon = match arrived {
            Some(Some(icon)) => icon,
            Some(None) => {
                self.pending.remove(&key);
                self.failed.insert(item_key.to_owned(), Instant::now());
                return None;
            }
            None => {
                if self.pending.insert(key.clone())
                    && let Some(requests) = self.requests()
                {
                    let _ = requests.send(key);
                }
                return None;
            }
        };
        self.pending.remove(&key);
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        // SAFETY: the pixel buffer holds width*height premultiplied BGRA pixels with a stride of width*4.
        let bitmap = unsafe {
            dc.ctx.CreateBitmap(
                D2D_SIZE_U { width: icon.width, height: icon.height },
                Some(icon.bgra.as_ptr().cast()),
                icon.width * 4,
                &props,
            )
        }
        .ok()?
        .cast::<ID2D1Bitmap>()
        .ok()?;
        // Full: the least recently drawn goes (the worker's own LRU keeps its pixels, so it comes back in one
        // CreateBitmap).
        if self.bitmaps.len() >= self.capacity
            && let Some(oldest) = self.bitmaps.iter().min_by_key(|(_, v)| v.2).map(|(k, _)| k.clone())
        {
            self.bitmaps.remove(&oldest);
        }
        self.bitmaps.insert(item_key.to_owned(), (pixels, bitmap.clone(), uses, theme));
        Some(bitmap)
    }
}

/// Where the dock asks the shell for a pin's picture: the same file a click starts (`DockIconSource`).
fn icon_path(item: &DockItem) -> String {
    crate::actions::launch_file(item)
}

fn round_stroke(dc: &DrawCtx<'_>) -> WinResult<ID2D1StrokeStyle> {
    let props = D2D1_STROKE_STYLE_PROPERTIES1 {
        transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
        startCap: D2D1_CAP_STYLE_ROUND,
        endCap: D2D1_CAP_STYLE_ROUND,
        dashCap: D2D1_CAP_STYLE_ROUND,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        miterLimit: 10.0,
        dashStyle: D2D1_DASH_STYLE_SOLID,
        dashOffset: 0.0,
    };
    // SAFETY: plain stroke-style creation on the live factory.
    unsafe { dc.factory.CreateStrokeStyle(&props, None)? }.cast()
}

pub(crate) fn rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F { left, top, right, bottom }
}

pub(crate) fn rounded(r: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }
}

pub(crate) fn ellipse(x: f32, y: f32, r: f32) -> D2D1_ELLIPSE {
    D2D1_ELLIPSE { point: windows_numerics::Vector2 { X: x, Y: y }, radiusX: r, radiusY: r }
}

/// Runs `draw` in the 24-unit glyph space scaled to `size` and centred on `center` (`glyphs::Draw`).
pub(crate) fn in_glyph_space<R>(ctx: &ID2D1DeviceContext, center: Point, size: f32, draw: impl FnOnce() -> R) -> R {
    let k = size / 24.0;
    let to_glyph = Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: center.x - size / 2.0, M32: center.y - size / 2.0 };
    // SAFETY: valid context; the previous transform is restored right after.
    unsafe {
        let mut before = Matrix3x2::identity();
        ctx.GetTransform(&mut before);
        ctx.SetTransform(&(to_glyph * before));
        let out = draw();
        ctx.SetTransform(&before);
        out
    }
}

/// The start piece's glyph at 23 DIPs in its middle (`Dock::DrawStart`).
pub fn draw_start(dc: &mut DrawCtx<'_>, scene: &DockScene<'_>) -> WinResult<()> {
    let glyph = scene.start;
    // The whole button grows to 1.09 under the pointer; the glyph has its own press (the glass does not scale).
    let (size, lift, fade) = scene.motion.start_glyph();
    let colour = match glyph {
        StartGlyph::Apps => ink(scene.dark_ink[0], fade),
        StartGlyph::Windows(c) => Color { a: c.a * fade, ..c },
    };
    let brush: ID2D1Brush = dc.paint_cache.brush(dc.ctx, dc.generation, colour)?.cast()?;
    let ctx = dc.ctx;
    in_glyph_space(dc.ctx, Point::new(START_SIZE / 2.0, START_SIZE / 2.0 + lift), 23.0 * size, || {
        // SAFETY: fills on the live context inside `Surface::draw`.
        unsafe {
            match glyph {
                StartGlyph::Apps => {
                    for i in 0..9 {
                        ctx.FillEllipse(&ellipse(5.0 + (i % 3) as f32 * 7.0, 5.0 + (i / 3) as f32 * 7.0, 1.5), &brush);
                    }
                }
                StartGlyph::Windows(_) => {
                    for (x, y) in [(2.0, 2.0), (13.0, 2.0), (2.0, 13.0), (13.0, 13.0)] {
                        ctx.FillRoundedRectangle(&rounded(rect(x, y, x + 9.0, y + 9.0), 0.5), &brush);
                    }
                }
            }
        }
    });
    Ok(())
}

/// A point on the apps pill by (along, across) the row: on a vertical dock the row runs down and the across axis is
/// mirrored (`Dock::AppPoint`); icons themselves stay upright.
fn at(layout: &DockLayout, along: f32, across: f32) -> Point {
    if layout.vertical { Point::new(HEIGHT - across, along) } else { Point::new(along, across) }
}

/// A rectangle given along/across the row, on the pill (`Dock::AppRect`).
fn span(layout: &DockLayout, r: D2D_RECT_F) -> D2D_RECT_F {
    if layout.vertical { rect(HEIGHT - r.bottom, r.left, HEIGHT - r.top, r.right) } else { r }
}

/// Behind the Dex apps (`Dock::DrawDexBar`): the bar's tint and top edge, the finder pill and the four keys.
fn draw_dex_bar(dc: &mut DrawCtx<'_>, write: &IDWriteFactory, layout: &DockLayout, scene: &DockScene<'_>, icons: &mut DockIcons, left: f32) -> WinResult<()> {
    use crate::layout::{DEX_BAR, DEX_GRID_LEFT, DEX_KEY, DEX_NAV_KEY, DEX_PILL_HEIGHT, DEX_PILL_WIDTH, DEX_START_LEFT};
    let ctx = dc.ctx;
    let width = layout.apps_width;
    let tint = dc.paint_cache.brush(ctx, dc.generation, Color::from_rgba8(0x14, 0x18, 0x1E, 0x44))?;
    let edge = dc.paint_cache.brush(ctx, dc.generation, Color::from_rgba8(0xFF, 0xFF, 0xFF, 0x20))?;
    // SAFETY: fills on the live context.
    unsafe {
        ctx.FillRectangle(&rect(0.0, 0.0, width, DEX_BAR), &tint);
        ctx.FillRectangle(&rect(0.0, 0.0, width, 1.0), &edge);
    }
    let dark = scene.dark_ink[1];
    let key_motion = |hit: ItemHit| motion_of(press_key(hit, scene.items).and_then(|k| scene.motion.press(k)));
    let stroke = icons.stroke(dc)?;
    // The finder pill keeps its own colours on any wallpaper and grows as a whole when pressed.
    let (cell, _, grow, _) = key_motion(ItemHit::Search);
    let k = cell * grow;
    let (cx, cy) = (left + DEX_PILL_WIDTH / 2.0, DEX_BAR / 2.0);
    let about = Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: cx * (1.0 - k), M32: cy * (1.0 - k) };
    let pill = rect(left, (DEX_BAR - DEX_PILL_HEIGHT) / 2.0, left + DEX_PILL_WIDTH, (DEX_BAR + DEX_PILL_HEIGHT) / 2.0);
    let white = dc.paint_cache.brush(ctx, dc.generation, Color::from_rgba8(0xFF, 0xFF, 0xFF, 0x59))?;
    let blue: ID2D1Brush = dc.paint_cache.brush(ctx, dc.generation, Color::from_rgba8(0x2F, 0x7F, 0xE0, 0xFF))?.cast()?;
    let label = icons.formats.get_or_insert_with(|| TextFormatCache::new(write)).message(write, 12.0, 400, otb_widgets::text::TextAlign::Leading, false)?;
    let language = otb_i18n::current_language();
    if icons.finder.as_ref().is_none_or(|(l, _)| *l != language) {
        icons.finder = Some((language, otb_i18n::t("파인더")));
    }
    let finder = icons.finder.as_ref().map_or("", |(_, text)| text.as_str());
    with_transform(ctx, about, || -> WinResult<()> {
        // SAFETY: fill on the live context.
        unsafe { ctx.FillRoundedRectangle(&rounded(pill, DEX_PILL_HEIGHT / 2.0), &white) };
        in_glyph_space(ctx, Point::new(left + 18.5, cy), 15.0, || {
            // SAFETY: strokes on the live context (the C++ "search" glyph).
            unsafe {
                ctx.DrawEllipse(&ellipse(10.0, 10.0, 6.5), &blue, 1.8, Some(&stroke));
                ctx.DrawLine(windows_numerics::Vector2 { X: 15.0, Y: 15.0 }, windows_numerics::Vector2 { X: 22.0, Y: 22.0 }, &blue, 1.8, Some(&stroke));
            }
        });
        let text = Rect::from_ltrb(left + 33.0, pill.top, pill.right - 8.0, pill.bottom);
        otb_widgets::text::draw_text(ctx, dc.paint_cache, dc.generation, finder, &label, text, Color::from_rgba8(0x4E, 0x5A, 0x66, 0xFF))
    })?;
    // The keys scale and fade with the dock's button motion.
    let show = layout.dex_show_x();
    let keys = [
        (ItemHit::DexStart, left + DEX_START_LEFT + DEX_KEY / 2.0, 19.0),
        (ItemHit::DexApps, left + DEX_GRID_LEFT + DEX_KEY / 2.0, 23.0),
        (ItemHit::Desktops, show - DEX_NAV_KEY / 2.0, 20.0),
        (ItemHit::ShowDesktop, show + DEX_NAV_KEY / 2.0, 20.0),
    ];
    for (hit, x, size) in keys {
        let (cell, fade, grow, lift) = key_motion(hit);
        let brush: ID2D1Brush = dc.paint_cache.brush(ctx, dc.generation, ink(dark, fade))?.cast()?;
        in_glyph_space(ctx, Point::new(x, cy + lift * cell), size * cell * grow, || {
            // SAFETY: draws on the live context (the C++ glyphs windows-start, apps, dock-desktops, dex-desktop).
            unsafe {
                match hit {
                    ItemHit::DexStart => {
                        for (x, y) in [(2.0, 2.0), (13.0, 2.0), (2.0, 13.0), (13.0, 13.0)] {
                            ctx.FillRoundedRectangle(&rounded(rect(x, y, x + 9.0, y + 9.0), 0.5), &brush);
                        }
                    }
                    ItemHit::DexApps => {
                        for i in 0..9 {
                            ctx.FillEllipse(&ellipse(5.0 + (i % 3) as f32 * 7.0, 5.0 + (i / 3) as f32 * 7.0, 1.5), &brush);
                        }
                    }
                    ItemHit::Desktops => {
                        ctx.DrawRoundedRectangle(&rounded(rect(7.0, 3.0, 22.0, 21.0), 3.0), &brush, 1.8, None);
                        ctx.DrawRoundedRectangle(&rounded(rect(2.0, 6.0, 4.0, 18.0), 1.0), &brush, 1.8, None);
                    }
                    _ => {
                        ctx.DrawRoundedRectangle(&rounded(rect(4.0, 5.0, 20.0, 16.0), 2.0), &brush, 1.8, Some(&stroke));
                        ctx.DrawLine(windows_numerics::Vector2 { X: 9.0, Y: 20.0 }, windows_numerics::Vector2 { X: 15.0, Y: 20.0 }, &brush, 1.8, Some(&stroke));
                    }
                }
            }
        });
    }
    Ok(())
}

/// Pixels an app icon is decoded at: the dock's size grown on hover, shared by the hidden apps panel so one picture
/// serves both.
pub(crate) fn icon_pixels(scale: f32) -> u32 {
    (ICON * HOVER_SCALE * scale + 0.5) as u32
}

/// The apps row on its plate (`Dock::DrawApps`; drag slides, badges, progress and attention come later). `scale` is the surface's DPI scale for icon decoding.
pub fn draw_apps(dc: &mut DrawCtx<'_>, write: &IDWriteFactory, layout: &DockLayout, scene: &DockScene<'_>, icons: &mut DockIcons, scale: f32) -> WinResult<()> {
    let ctx = dc.ctx;
    let dark = scene.dark_ink[1];
    let as_brush: ID2D1Brush = dc.paint_cache.brush(ctx, dc.generation, ink(dark, 1.0))?.cast()?;
    icons.bind(dc.generation);
    let stroke = icons.stroke(dc)?;
    let middle = HEIGHT / 2.0;
    let key_motion = |hit: ItemHit| motion_of(press_key(hit, scene.items).and_then(|k| scene.motion.press(k)));
    if let Some(left) = layout.dex_left {
        draw_dex_bar(dc, write, layout, scene, icons, left)?;
    }
    let dex = layout.dex_left.is_some();
    if layout.search_button && !dex {
        let (cell, fade, grow, lift) = key_motion(ItemHit::Search);
        let as_brush: ID2D1Brush = dc.paint_cache.brush(ctx, dc.generation, ink(dark, fade))?.cast()?;
        in_glyph_space(dc.ctx, at(layout, SEARCH_X + SEARCH_WIDTH / 2.0, middle + lift * cell), 22.0 * cell * grow, || {
            // SAFETY: strokes on the live context.
            unsafe {
                ctx.DrawEllipse(&ellipse(10.3, 10.3, 6.8), &as_brush, 1.9, Some(&stroke));
                ctx.DrawLine(
                    windows_numerics::Vector2 { X: 15.3, Y: 15.3 },
                    windows_numerics::Vector2 { X: 21.0, Y: 21.0 },
                    &as_brush,
                    1.9,
                    Some(&stroke),
                );
            }
        });
    }
    if layout.desktops_button && !dex {
        let (cell, fade, grow, lift) = key_motion(ItemHit::Desktops);
        let as_brush: ID2D1Brush = dc.paint_cache.brush(ctx, dc.generation, ink(dark, fade))?.cast()?;
        in_glyph_space(dc.ctx, at(layout, layout.desktops_x + SEARCH_WIDTH / 2.0, middle + lift * cell), 22.0 * cell * grow, || {
            // SAFETY: strokes on the live context.
            unsafe {
                ctx.DrawRoundedRectangle(&rounded(rect(7.0, 3.0, 22.0, 21.0), 3.0), &as_brush, 1.8, None);
                ctx.DrawRoundedRectangle(&rounded(rect(2.0, 6.0, 4.0, 18.0), 1.0), &as_brush, 1.8, None);
            }
        });
    }
    let shown = &scene.items[..layout.visible.min(scene.items.len())];
    let pinned = scene.drag.map_or_else(|| shown.iter().filter(|i| i.pinned).count(), |d| d.pinned);
    if pinned > 0 && pinned < shown.len() {
        let divider = layout.apps_first + layout.pitch * pinned as f32 + if dex { 10.0 } else { DIVIDER_GAP };
        // SAFETY: fill on the live context.
        unsafe { ctx.FillRoundedRectangle(&rounded(span(layout, rect(divider, 10.0, divider + 1.0, 34.0)), 0.5), &as_brush) };
    }
    let pixels = (ICON * HOVER_SCALE * scale + 0.5) as u32;
    for (i, item) in shown.iter().enumerate() {
        let slide = scene.drag.and_then(|d| d.slides.get(&item.key)).map_or(0.0, |t| t.value);
        let centre = layout.item_x(i) + slide + layout.pitch / 2.0;
        let dragged = scene.drag.is_some_and(|d| d.key == item.key);
        // The icon grows from its centre under the pointer and bounces on a click; the whole cell (icon and dot)
        // also scales about (centre, 22) and fades.
        let (cell, fade, grow, lift) = key_motion(ItemHit::App(i));
        let fade = if dragged { fade * 0.28 } else { fade };
        // The Dex bar is 2 shorter: its icons are 27 and sit 1 higher.
        let size = if dex { 27.0 } else { ICON } * cell * grow;
        let mid = 22.0 + (20.0 + lift - 22.0) * cell - if dex { 1.0 } else { 0.0 };
        let place = span(layout, rect(centre - size / 2.0, mid - size / 2.0, centre + size / 2.0, mid + size / 2.0));
        if let Some(bitmap) = icons.bitmap(dc, item, pixels) {
            // SAFETY: draw on the live context.
            unsafe { ctx.DrawBitmap(&bitmap, Some(&place), fade, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None) };
        } else {
            // One cached 30-DIP shape, scaled to the animated size.
            let blank = dc.geom_cache.get_or_build(dc.factory, Rect::from_xywh(0.0, 0.0, ICON, ICON), CornerShape::g2(9.0))?;
            let faint = dc.paint_cache.brush(ctx, dc.generation, ink(dark, 0.3 * fade))?;
            let k = size / ICON;
            let local = Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: place.left, M32: place.top };
            // SAFETY: fill on the live context (the cached shape is origin-aligned).
            with_transform(ctx, local, || unsafe { ctx.FillGeometry(&blank, &faint, None) });
        }
        if scene.running_dots && !item.windows.is_empty() {
            let front = item.windows.contains(&scene.foreground);
            let (width, dot_y, half) = ((if front { 12.0 } else { 4.0 }) * cell, 22.0 + 17.0 * cell - if dex { 1.0 } else { 0.0 }, 2.0 * cell);
            let dot = dc.paint_cache.brush(ctx, dc.generation, ink(dark, (if front { 1.0 } else { 0.55 }) * fade))?;
            let r = span(layout, rect(centre - width / 2.0, dot_y - half, centre + width / 2.0, dot_y + half));
            // SAFETY: fill on the live context.
            unsafe { ctx.FillRoundedRectangle(&rounded(r, half), &dot) };
        }
    }
    if layout.hidden > 0 {
        let (cell, fade, grow, _) = key_motion(ItemHit::More);
        let k = 23.0 / 24.0 * cell * grow;
        let dots = dc.paint_cache.brush(ctx, dc.generation, ink(dark, fade))?;
        for d in [-1.0f32, 0.0, 1.0] {
            // SAFETY: fill on the live context.
            let p = at(layout, layout.more_x + APP_PITCH / 2.0 + d * 7.0 * k, middle);
            // SAFETY: fill on the live context.
            unsafe { ctx.FillEllipse(&ellipse(p.x, p.y, 1.5 * k), &dots) };
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Pin;

    #[test]
    fn icon_paths_follow_the_pin_kind() {
        let mut item = DockItem::new(Pin { app_id: "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App".into(), ..Default::default() }, true);
        assert_eq!(icon_path(&item), "shell:AppsFolder\\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App");
        item.pin.app_id = r"C:\Tools\a.exe".into();
        item.pin.target = r"C:\Links\a.lnk".into();
        assert_eq!(icon_path(&item), r"C:\Links\a.lnk");
        item.pin.target.clear();
        item.pin.executable = r"C:\Tools\a.exe".into();
        assert_eq!(icon_path(&item), r"C:\Tools\a.exe");
        assert_eq!(ink(true, 0.5).a, 0.5);
    }
}
