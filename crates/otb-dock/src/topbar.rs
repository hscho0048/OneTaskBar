//! The top status bar (`native/src/dock/TopBar.cpp`, C# `TopStatusBar`): two transparent pieces in a 26 DIP band
//! along the top, so the middle stays free. Left: the time and date (the calendar). Right: screen capture, the input
//! language, notifications, the tray chevron, and the network, sound and battery capsule (quick settings). The words
//! are light or dark by the wallpaper behind each piece.
//!
//! The values come from the dock's feeds (audio, Wi-Fi, power, input language by events, no 700 ms IME polling);
//! the ink is read from the strip just below the bar only when something behind may have changed (shown, settings
//! or wallpaper, foreground after a pause), never on a timer. Not here yet: the media chip and its card, notification app icons,
//! the full-screen black band, the charge animation, the pinned tray and the replace mode's reserved band.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use otb_core::{Color, Point, Rect};
use otb_gfx::{GraphicsDevice, Surface, WinComp};
use otb_theme::{DrawCtx, GeometryCache, PaintCache, to_d2d_color};
use otb_widgets::text::{TextAlign, draw_text, measure_text_width};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, WM_CAPTURECHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP};
use windows::core::Result as WinResult;

use crate::feeds::{DockServices, Feeds};
use crate::paint::{DockIcons, rect, rounded};
use crate::status::StatusScene;

/// The band's height (`IslandSafeArea.Height`).
pub const BAND: f32 = 26.0;
const WM_MOUSELEAVE: u32 = 0x02A3;
/// After the foreground changes, the screen behind is read once it settled.
const INK_SETTLE: Duration = Duration::from_millis(300);

/// A part of the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopHit {
    Clock,
    Capture,
    Language,
    Notices,
    Tray,
    Status,
}

/// What the bar asks of its owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopAction {
    /// The calendar, the notification centre, the tray panel, quick settings.
    Open(TopHit),
}

/// The pieces' parts (`TopBar::Layout`): the clock capsule's width on the left, and the right piece's parts from
/// its left edge, given the measured text widths.
#[derive(Debug, Clone, PartialEq)]
pub struct TopLayout {
    pub pill: f32,
    pub time_width: f32,
    pub parts: Vec<(TopHit, f32, f32)>,
    pub right_width: f32,
    /// Where the pinned tray starts on the right piece.
    pub tray_at: f32,
}

impl TopLayout {
    /// `tray(at, available)` lays the pinned tray out after the chevron and returns its length (the room it gets is
    /// what the screen `width` leaves, 24 to 288).
    pub fn compute(time_width: f32, date_width: f32, language_width: f32, battery: bool, width: f32, tray: impl FnOnce(f32, f32) -> f32) -> Self {
        let pill = 8.0 + time_width + 8.0 + date_width + 8.0;
        let status = 8.0 + 15.0 + 5.0 + 14.0 + if battery { 7.0 + 46.0 } else { 0.0 } + 4.0 + 6.0;
        let mut parts = Vec::new();
        let mut x = 0.0;
        let mut add = |hit, w: f32| {
            parts.push((hit, x, w));
            x += w;
        };
        add(TopHit::Capture, 15.0 + 18.0);
        add(TopHit::Language, language_width + 16.0);
        // The bell alone until notification apps are shown.
        add(TopHit::Notices, 7.0 + 12.0 + 7.0 + 6.0);
        add(TopHit::Tray, 11.0 + 4.0);
        let tray_at = x;
        x += tray(tray_at, (width - pill - tray_at - status - 100.0).clamp(24.0, 288.0));
        let mut add = |hit, w: f32| {
            parts.push((hit, x, w));
            x += w;
        };
        add(TopHit::Status, status);
        Self { pill, time_width, parts, right_width: x + 4.0, tray_at }
    }

    /// The right piece's part under `x` DIPs.
    pub fn hit_right(&self, x: f32) -> Option<TopHit> {
        self.parts.iter().find(|(_, left, w)| x >= *left && x < left + w).map(|(hit, ..)| *hit)
    }
}

/// "h:mm" on a 12-hour clock (`ClockText`).
pub fn clock_text(hour: u16, minute: u16) -> String {
    format!("{}:{minute:02}", if hour.is_multiple_of(12) { 12 } else { hour % 12 })
}

type Queue = Rc<RefCell<Vec<(bool, u32, i32, i32)>>>;

pub struct TopBar {
    left: Surface,
    right: Surface,
    queue: Queue,
    monitor: HMONITOR,
    services: DockServices,
    feeds: Option<Feeds>,
    /// The pinned tray, here instead of on the dock while the bar is up (`SetPinnedTray`).
    tray: crate::tray_view::TrayView,
    status: StatusScene,
    time: String,
    date: String,
    clock_due: Option<Instant>,
    layout: TopLayout,
    hover: Option<TopHit>,
    down: Option<TopHit>,
    /// Light words over a dark wallpaper, per piece (0 left, 1 right); filled by a background read.
    light: [bool; 2],
    ink_read: Arc<AtomicU8>,
    ink_at: Option<Instant>,
    visible: bool,
    dirty: bool,
    outbox: Vec<TopAction>,
    icons: DockIcons,
    geom_cache: GeometryCache,
    paint_cache: PaintCache,
}

impl TopBar {
    pub fn new(comp: &WinComp, monitor: HMONITOR, services: DockServices) -> WinResult<Self> {
        let queue: Queue = Rc::default();
        let make = |is_left: bool, title: &str| -> WinResult<Surface> {
            let mut surface = Surface::new(comp, title, false, false)?;
            let hwnd = surface.hwnd();
            let sink = Rc::clone(&queue);
            let mut tracking = false;
            surface.set_message_handler(Some(Box::new(move |msg, _w: WPARAM, l: LPARAM| {
                let (x, y) = ((l.0 & 0xFFFF) as i16 as i32, ((l.0 >> 16) & 0xFFFF) as i16 as i32);
                match msg {
                    WM_MOUSEMOVE if !tracking => {
                        let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                        // SAFETY: leave tracking for the piece's own window.
                        tracking = unsafe { TrackMouseEvent(&mut track) }.is_ok();
                    }
                    WM_MOUSELEAVE => tracking = false,
                    WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONUP | WM_CAPTURECHANGED | otb_system::PINNED_TRAY_CHANGED => {}
                    _ => return None,
                }
                sink.borrow_mut().push((is_left, msg, x, y));
                Some(LRESULT(0))
            })));
            Ok(surface)
        };
        let left = make(true, "One TaskBar \u{b7} top bar left")?;
        let right = make(false, "One TaskBar \u{b7} top bar right")?;
        let icons = DockIcons::default();
        icons.set_wake(right.hwnd());
        Ok(Self {
            left,
            right,
            queue,
            monitor,
            services,
            feeds: None,
            status: StatusScene::default(),
            time: String::new(),
            date: String::new(),
            clock_due: None,
            layout: TopLayout::compute(0.0, 0.0, 0.0, false, 0.0, |_, _| 0.0),
            tray: {
                let mut tray = crate::tray_view::TrayView::default();
                tray.set_cross(BAND);
                tray
            },
            hover: None,
            down: None,
            light: [true; 2],
            ink_read: Arc::new(AtomicU8::new(0)),
            ink_at: None,
            visible: false,
            dirty: true,
            outbox: Vec::new(),
            icons,
            geom_cache: GeometryCache::new(16),
            paint_cache: PaintCache::new(16, 8),
        })
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    /// The pinned tray moves here from the dock while the bar is up.
    pub fn set_tray_source(&mut self, source: Option<Arc<otb_system::PinnedTraySource>>) {
        self.tray.set_source(source);
        if self.visible {
            self.tray.attach(self.right.hwnd().0 as usize);
        }
        self.dirty = true;
    }

    /// With the taskbar hidden, tray clicks are handed to the owner (as on the dock).
    pub fn set_tray_reveal(&mut self, needed: bool) {
        self.tray.set_defer(needed);
    }

    pub fn take_tray_requests(&mut self) -> Vec<(String, bool)> {
        self.tray.take_requests()
    }

    pub fn take_actions(&mut self) -> Vec<TopAction> {
        std::mem::take(&mut self.outbox)
    }

    /// Shows the bar: feeds on, clock read, laid out and placed, the ink read.
    pub fn show(&mut self, comp: &mut WinComp, device: &GraphicsDevice) -> WinResult<()> {
        if !self.visible {
            self.tray.attach(self.right.hwnd().0 as usize);
            let feeds = Feeds::start(&self.services, self.right.hwnd());
            feeds.poll(&mut self.status);
            self.feeds = Some(feeds);
            let (battery, charger) = otb_widgets::battery_pill::system_battery_level();
            (self.status.battery, self.status.charger) = (battery, charger);
            self.read_clock();
        }
        self.visible = true;
        self.place(comp, device)?;
        self.left.show(comp)?;
        self.right.show(comp)?;
        self.read_ink();
        Ok(())
    }

    /// Hidden (`Conceal`): nothing runs while it is away.
    pub fn hide(&mut self) {
        self.visible = false;
        self.tray.detach();
        self.feeds = None;
        self.clock_due = None;
        self.left.hide();
        self.right.hide();
    }

    /// The wallpaper, colours or display changed: laid out again, the ink read again.
    pub fn refresh(&mut self) {
        if self.visible {
            self.dirty = true;
            self.ink_at = Some(Instant::now());
        }
    }

    pub fn time_changed(&mut self) {
        if self.visible {
            self.read_clock();
        }
    }

    pub fn input_changed(&self) {
        if let Some(feeds) = &self.feeds {
            feeds.input.request();
        }
    }

    pub fn next_wake(&self) -> Option<Duration> {
        let now = Instant::now();
        [self.clock_due, self.ink_at].into_iter().flatten().min().map(|due| due.saturating_duration_since(now))
    }

    /// The bar's two windows (the panels it opens take presses on them as their own).
    pub fn windows(&self) -> Vec<HWND> {
        vec![self.left.hwnd(), self.right.hwnd()]
    }

    /// Whether `pointer` is over one of the pieces (the panels they open take it as their own).
    pub fn contains(&self, x: i32, y: i32) -> bool {
        [&self.left, &self.right].iter().any(|piece| {
            let mut r = RECT::default();
            // SAFETY: plain window read.
            self.visible && unsafe { GetWindowRect(piece.hwnd(), &mut r) }.is_ok() && x >= r.left && x < r.right && y >= r.top && y < r.bottom
        })
    }

    fn read_clock(&mut self) {
        use windows::Win32::System::SystemInformation::GetLocalTime;
        // SAFETY: plain clock read.
        let now = unsafe { GetLocalTime() };
        let (time, date) = (clock_text(now.wHour, now.wMinute), otb_shell::i18n::format_date(&now, "M월 d일 dddd"));
        if (&time, &date) != (&self.time, &self.date) {
            (self.time, self.date) = (time, date);
            self.dirty = true;
        }
        // The next minute.
        self.clock_due = Some(Instant::now() + Duration::from_millis(u64::from(60 - now.wSecond.min(59)) * 1000 - u64::from(now.wMilliseconds)));
    }

    /// Reads the screen just below both pieces on a worker (a 32x2 shrink of the 2 px strip under each, `Luminance`):
    /// the bar itself is never in it, and that strip is the wallpaper or the caption the band sits on. C++ read the
    /// band itself (plan §9.1). The result arrives by `WM_NULL` and is taken in [`TopBar::frame`].
    fn read_ink(&mut self) {
        self.ink_at = None;
        let areas = [&self.left, &self.right].map(|piece| {
            let mut r = RECT::default();
            // SAFETY: plain window read.
            let _ = unsafe { GetWindowRect(piece.hwnd(), &mut r) };
            RECT { top: r.bottom, bottom: r.bottom + 2, ..r }
        });
        let out = Arc::clone(&self.ink_read);
        let wake = self.right.hwnd().0 as isize;
        std::thread::spawn(move || {
            // 1 = light words, 2 = dark words, per piece in two bits each; 0x80 marks a fresh result.
            let mut code = 0x80u8;
            for (i, area) in areas.iter().enumerate() {
                if let Some(behind) = luminance(*area) {
                    code |= (if behind < 0.55 { 1 } else { 2 }) << (i * 2);
                }
            }
            out.store(code, Ordering::Release);
            // SAFETY: a stale window only makes the post fail.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(HWND(wake as *mut _)), windows::Win32::UI::WindowsAndMessaging::WM_NULL, WPARAM(0), LPARAM(0)) };
        });
    }

    /// Lays out for the current values and places the pieces on the monitor's top edge.
    fn place(&mut self, comp: &mut WinComp, device: &GraphicsDevice) -> WinResult<()> {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: an initialised info block.
        let _ = unsafe { GetMonitorInfoW(self.monitor, &mut info) };
        self.left.use_monitor_dpi(self.monitor);
        self.right.use_monitor_dpi(self.monitor);
        let s = self.right.scale();
        let write = device.write_factory();
        let formats = crate::status::formats(&mut self.icons, write);
        let semibold = formats.message(write, 11.5, 600, TextAlign::Leading, false)?;
        let normal = formats.message(write, 11.5, 400, TextAlign::Leading, false)?;
        let small = formats.message(write, 11.0, 400, TextAlign::Center, false)?;
        let language = if self.status.input_label.is_empty() { "EN" } else { self.status.input_label.as_str() };
        let wide = (info.rcMonitor.right - info.rcMonitor.left) as f32 / s;
        let tray = &mut self.tray;
        self.layout = TopLayout::compute(
            measure_text_width(write, &semibold, &self.time),
            measure_text_width(write, &normal, &self.date),
            measure_text_width(write, &small, language),
            self.status.battery.is_some(),
            wide,
            |at, available| tray.layout(at, available, false),
        );
        let px = |dip: f32| (dip * s + 0.5) as i32;
        let (top, band) = (info.rcMonitor.top, px(BAND));
        self.left.place(comp, info.rcMonitor.left + px(6.0), top, px(self.layout.pill + 8.0), band)?;
        self.right.place(comp, info.rcMonitor.left + px(wide - self.layout.right_width - 6.0), top, px(self.layout.right_width), band)?;
        self.left.set_input_area(Rect::from_xywh(0.0, 0.0, self.layout.pill + 8.0, BAND));
        self.right.set_input_area(Rect::from_xywh(0.0, 0.0, self.layout.right_width, BAND));
        self.paint(comp, device)
    }

    fn paint(&mut self, comp: &WinComp, device: &GraphicsDevice) -> WinResult<()> {
        let (factory, generation, write) = (device.d2d_factory(), device.generation(), device.write_factory());
        let (layout, status, light, hover, tray) = (&self.layout, &self.status, self.light, self.hover, &self.tray);
        let (time, date) = (&self.time, &self.date);
        let Self { left, right, icons, geom_cache, paint_cache, .. } = self;
        icons.bind(generation);
        let words = |side: usize, alpha: f32| if light[side] { Color::from_rgba8(0xF7, 0xFA, 0xFC, (alpha * 255.0) as u8) } else { Color::from_rgba8(0x10, 0x15, 0x1C, (alpha * 255.0) as u8) };
        let tint = |side: usize, lit: bool| match (light[side], lit) {
            (true, false) => Color::new(1.0, 1.0, 1.0, 0.2),
            (true, true) => Color::new(1.0, 1.0, 1.0, 0.32),
            (false, false) => Color::from_rgba8(0x12, 0x1C, 0x26, 36),
            (false, true) => Color::from_rgba8(0x12, 0x1C, 0x26, 56),
        };
        // A nearly clear fill so the whole capsule takes the pointer.
        let clear = Color::new(0.0, 0.0, 0.0, 0.012);
        let capsule = |dc: &mut DrawCtx<'_>, r: [f32; 4], colour: Color| -> WinResult<()> {
            let brush = dc.paint_cache.brush(dc.ctx, dc.generation, colour)?;
            // SAFETY: fill on the live context.
            unsafe { dc.ctx.FillRoundedRectangle(&rounded(rect(r[0], r[1], r[2], r[3]), (r[3] - r[1]) / 2.0), &brush) };
            Ok(())
        };
        left.draw(comp, |ctx| {
            // SAFETY: valid device context scaled to DIPs by `Surface::draw`.
            unsafe { ctx.Clear(Some(&to_d2d_color(Color::from_rgba8(0, 0, 0, 0)))) };
            let mut dc = DrawCtx { ctx, factory, geom_cache, paint_cache, generation };
            let _ = (|| -> WinResult<()> {
                capsule(&mut dc, [2.0, 3.0, 2.0 + layout.pill, 23.0], if hover == Some(TopHit::Clock) { tint(0, false) } else { clear })?;
                let formats = crate::status::formats(icons, write);
                let semibold = formats.message(write, 11.5, 600, TextAlign::Leading, false)?;
                let normal = formats.message(write, 11.5, 400, TextAlign::Leading, false)?;
                draw_text(ctx, dc.paint_cache, generation, time, &semibold, Rect::from_ltrb(10.0, 3.0, 12.0 + layout.time_width, 23.0), words(0, 1.0))?;
                draw_text(ctx, dc.paint_cache, generation, date, &normal, Rect::from_ltrb(10.0 + layout.time_width + 8.0, 3.0, 2.0 + layout.pill, 23.0), words(0, 1.0))
            })();
        })?;
        right.draw(comp, |ctx| {
            // SAFETY: valid device context scaled to DIPs by `Surface::draw`.
            unsafe { ctx.Clear(Some(&to_d2d_color(Color::from_rgba8(0, 0, 0, 0)))) };
            let mut dc = DrawCtx { ctx, factory, geom_cache, paint_cache, generation };
            let dark = !light[1];
            let _ = (|| -> WinResult<()> {
                let formats = crate::status::formats(icons, write);
                tray.draw(&mut dc, write, formats, words(1, 1.0))?;
                for &(hit, x, w) in &layout.parts {
                    let over = hover == Some(hit);
                    match hit {
                        TopHit::Capture => {
                            capsule(&mut dc, [x + 4.0, 3.0, x + w - 4.0, 23.0], if over { tint(1, false) } else { clear })?;
                            crate::paint::in_glyph_space(ctx, Point::new(x + w / 2.0, 13.0), 15.0, || -> WinResult<()> {
                                crate::status::path(&mut dc, icons, "M3,8 L3,3 8,3 M16,3 L21,3 21,8 M21,16 L21,21 16,21 M8,21 L3,21 3,16", words(1, 1.0), 1.8)?;
                                crate::status::path(&mut dc, icons, "M10,8 L14,8 Q16,8 16,10 L16,14 Q16,16 14,16 L10,16 Q8,16 8,14 L8,10 Q8,8 10,8 Z", words(1, 1.0), 1.8)
                            })?;
                        }
                        TopHit::Language => {
                            capsule(&mut dc, [x + 2.0, 3.0, x + w - 2.0, 23.0], if over { tint(1, false) } else { clear })?;
                            let small = crate::status::formats(icons, write).message(write, 11.0, 400, TextAlign::Center, false)?;
                            let label = if status.input_label.is_empty() { "EN" } else { status.input_label.as_str() };
                            draw_text(ctx, dc.paint_cache, generation, label, &small, Rect::from_ltrb(x, 3.0, x + w, 23.0), words(1, 1.0))?;
                        }
                        TopHit::Notices => {
                            capsule(&mut dc, [x + 3.0, 3.0, x + w - 3.0, 23.0], tint(1, over))?;
                            let bell = otb_theme::lookup_svg_glyph("notification").unwrap_or_default();
                            crate::paint::in_glyph_space(ctx, Point::new(x + w / 2.0, 13.0), 12.0, || crate::status::path(&mut dc, icons, bell, words(1, 1.0), 1.8))?;
                        }
                        TopHit::Tray => {
                            capsule(&mut dc, [x, 3.0, x + w, 23.0], clear)?;
                            // The chevron turned down (90°).
                            crate::paint::in_glyph_space(ctx, Point::new(x + w / 2.0, 13.0), 11.0, || crate::status::path(&mut dc, icons, "M5,8 L12,15 19,8", words(1, 1.0), 1.8))?;
                        }
                        TopHit::Status => {
                            capsule(&mut dc, [x + 3.0, 3.0, x + w - 3.0, 23.0], tint(1, over))?;
                            let at = x + 3.0 + 8.0;
                            if let Some((connected, mark)) = status.wifi {
                                crate::status::draw_wifi(&mut dc, icons, write, (Point::new(at + 7.5, 13.0), 15.0), dark, connected, mark)?;
                            }
                            crate::status::draw_volume(&mut dc, icons, (Point::new(at + 20.0 + 7.0, 13.0), 14.0), dark, status.volume, status.muted)?;
                            if status.battery.is_some() {
                                let pill = Rect::from_ltrb(at + 41.0, 4.0, at + 41.0 + 46.0, 22.0);
                                let formats = crate::status::formats(icons, write);
                                otb_widgets::battery_pill::draw_battery_pill(&mut dc, write, formats, pill, status.battery, status.charger, !dark, None, None)?;
                            }
                        }
                        TopHit::Clock => {}
                    }
                }
                Ok(())
            })();
        })
    }

    /// Handles the pieces' pointer messages, the feeds, the clock and the ink; repaints what changed.
    pub fn frame(&mut self, comp: &mut WinComp, device: &GraphicsDevice) {
        let events = std::mem::take(&mut *self.queue.borrow_mut());
        for (is_left, message, x, y) in events {
            let scale = self.right.scale();
            if !is_left {
                if message == otb_system::PINNED_TRAY_CHANGED {
                    if self.tray.update() {
                        self.dirty = true;
                    }
                    continue;
                }
                match self.tray.pointer(message, x as f32 / scale, y as f32 / scale) {
                    crate::tray_view::TrayPointer::Pass => {}
                    crate::tray_view::TrayPointer::Repaint => {
                        self.dirty = true;
                        continue;
                    }
                    crate::tray_view::TrayPointer::Taken => {
                        self.dirty = true;
                        // SAFETY: capture while an icon is held; released on its button-up.
                        unsafe {
                            if message == WM_LBUTTONDOWN {
                                windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(self.right.hwnd());
                            } else {
                                let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
                            }
                        }
                        continue;
                    }
                    crate::tray_view::TrayPointer::More => {
                        // SAFETY: releases this thread's capture.
                        let _ = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture() };
                        self.outbox.push(TopAction::Open(TopHit::Tray));
                        continue;
                    }
                }
            }
            let at = if is_left { Some(TopHit::Clock).filter(|_| (x as f32 / scale) < self.layout.pill + 4.0) } else { self.layout.hit_right(x as f32 / scale) };
            match message {
                WM_MOUSEMOVE | WM_MOUSELEAVE => {
                    let next = if message == WM_MOUSELEAVE { None } else { at };
                    if next != self.hover {
                        self.hover = next;
                        self.dirty = true;
                    }
                }
                WM_LBUTTONDOWN => self.down = at,
                WM_LBUTTONUP => {
                    if let Some(hit) = at.filter(|h| self.down.take() == Some(*h)) {
                        self.press(hit);
                    }
                }
                _ => {}
            }
        }
        if let Some(feeds) = &self.feeds {
            let label = self.status.input_label.clone();
            if feeds.poll(&mut self.status) {
                self.dirty = true;
            }
            if label != self.status.input_label {
                // Its width changes the right piece.
                self.dirty = true;
            }
            if feeds.take_foreground().is_some() {
                // A maximised window's caption may now be behind the band.
                self.ink_at = Some(Instant::now() + INK_SETTLE);
            }
        }
        if self.clock_due.is_some_and(|due| Instant::now() >= due) {
            self.read_clock();
        }
        if self.ink_at.is_some_and(|at| Instant::now() >= at) && self.visible {
            self.read_ink();
        }
        let code = self.ink_read.swap(0, Ordering::AcqRel);
        if code & 0x80 != 0 {
            for side in 0..2 {
                match (code >> (side * 2)) & 3 {
                    1 if !self.light[side] => (self.light[side], self.dirty) = (true, true),
                    2 if self.light[side] => (self.light[side], self.dirty) = (false, true),
                    _ => {}
                }
            }
        }
        if std::mem::take(&mut self.dirty) && self.visible {
            // ponytail: one paint lays out both pieces; the bar is small and changes seldom.
            let _ = self.place(comp, device);
        }
    }

    fn press(&mut self, hit: TopHit) {
        match hit {
            TopHit::Capture => {
                use windows::Win32::UI::Shell::ShellExecuteW;
                // SAFETY: opens the screen-clip URI with the shell.
                unsafe { ShellExecuteW(None, windows::core::w!("open"), windows::core::w!("ms-screenclip:"), None, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL) };
            }
            // Win+Space: the next input language.
            TopHit::Language => otb_shell::start_key_hook::system_chord(0x20),
            other => self.outbox.push(TopAction::Open(other)),
        }
    }
}

/// The top band reserved for the bar in replace mode (`TopBar::Reserve`): windows keep clear of it. Fail closed:
/// the band goes into the guard's lease first (so a crash gives it back, `ABM_REMOVE`), and without that record it
/// is not reserved. Given back (and its record removed) on drop.
pub struct TopBand {
    window: HWND,
    lease: std::path::PathBuf,
}

impl TopBand {
    pub fn reserve(bar: &TopBar, lease: &std::path::Path) -> Option<Self> {
        Self::reserve_window(bar.right.hwnd(), bar.monitor, bar.right.scale(), lease)
    }

    /// The band for another top-edge window (the island's, `Island::Band`) on `monitor` at `scale`.
    pub fn reserve_window(window: HWND, monitor: HMONITOR, scale: f32, lease: &std::path::Path) -> Option<Self> {
        use otb_guard::{AppBarLeaseEntry, GuardLeaseRegistry, LeaseStore, query_process_info};
        use windows::Win32::UI::Shell::{ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_SETPOS, APPBARDATA, SHAppBarMessage};
        let store = LeaseStore::new(lease);
        let me = std::process::id();
        let mut registry = store.load().ok().flatten().unwrap_or_else(|| GuardLeaseRegistry {
            owner_pid: me,
            owner_start_time_100ns: query_process_info(me).map_or(0, |i| i.2),
            ..GuardLeaseRegistry::default()
        });
        registry.appbars.retain(|a| a.hwnd != window.0 as usize);
        registry.appbars.push(AppBarLeaseEntry { hwnd: window.0 as usize, edge: ABE_TOP });
        crate::takeover::lease_thread();
        if let Err(error) = store.save_atomic(&registry) {
            tracing::warn!(%error, "top band lease not written: band not reserved");
            return None;
        }
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: an initialised info block.
        let _ = unsafe { GetMonitorInfoW(monitor, &mut info) };
        let band = (BAND * scale + 0.5) as i32;
        let mut data = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: window, uCallbackMessage: windows::Win32::UI::WindowsAndMessaging::WM_APP + 151, ..Default::default() };
        // SAFETY: registers this bar's own window as an appbar and reserves the band; removed in `Drop`.
        unsafe {
            if SHAppBarMessage(ABM_NEW, &mut data) == 0 {
                let band = Self { window, lease: lease.to_path_buf() };
                drop(band);
                return None;
            }
            data.uEdge = ABE_TOP;
            data.rc = RECT { left: info.rcMonitor.left, top: info.rcMonitor.top, right: info.rcMonitor.right, bottom: info.rcMonitor.top + band };
            SHAppBarMessage(ABM_QUERYPOS, &mut data);
            data.rc.bottom = data.rc.top + band;
            SHAppBarMessage(ABM_SETPOS, &mut data);
        }
        tracing::info!(band, "top band reserved");
        Some(Self { window, lease: lease.to_path_buf() })
    }
}

impl Drop for TopBand {
    fn drop(&mut self) {
        use windows::Win32::UI::Shell::{ABM_REMOVE, APPBARDATA, SHAppBarMessage};
        let mut data = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: self.window, ..Default::default() };
        // SAFETY: removes this bar's own appbar registration (harmless when it was never made).
        unsafe { SHAppBarMessage(ABM_REMOVE, &mut data) };
        crate::takeover::lease_thread();
        let store = otb_guard::LeaseStore::new(&self.lease);
        if let Ok(Some(mut registry)) = store.load() {
            registry.appbars.retain(|a| a.hwnd != self.window.0 as usize);
            if registry.is_empty() {
                let _ = std::fs::remove_file(&self.lease);
            } else {
                let _ = store.save_atomic(&registry);
            }
        }
    }
}

/// The mean luminance (0 dark .. 1 light) of the screen in `area`, shrunk to 32x2 (`LiquidReadability.Sample`).
fn luminance(area: RECT) -> Option<f64> {
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetPixel, HALFTONE, ReleaseDC, SRCCOPY, SelectObject, SetStretchBltMode, StretchBlt,
    };
    const WIDE: i32 = 32;
    const TALL: i32 = 2;
    if area.right - area.left < 4 || area.bottom <= area.top {
        return None;
    }
    // SAFETY: a screen DC, a memory DC and bitmap made, used and released here.
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, WIDE, TALL);
        let old = SelectObject(memory, bitmap.into());
        SetStretchBltMode(memory, HALFTONE);
        let mut total = 0.0;
        let mut count = 0;
        if StretchBlt(memory, 0, 0, WIDE, TALL, Some(screen), area.left, area.top, area.right - area.left, area.bottom - area.top, SRCCOPY).as_bool() {
            for y in 0..TALL {
                for x in 0..WIDE {
                    let c = GetPixel(memory, x, y).0;
                    if c == 0xFFFF_FFFF {
                        continue;
                    }
                    let (r, g, b) = ((c & 0xFF) as f64, ((c >> 8) & 0xFF) as f64, ((c >> 16) & 0xFF) as f64);
                    total += (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0;
                    count += 1;
                }
            }
        }
        SelectObject(memory, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        (count > 0).then(|| total / f64::from(count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_lays_out_its_parts_from_their_measured_words() {
        let l = TopLayout::compute(30.0, 70.0, 12.0, true, 1920.0, |at, available| {
            assert_eq!((at, available), (33.0 + 28.0 + 32.0 + 15.0, 288.0), "the tray after the chevron, at most 288");
            0.0
        });
        assert_eq!(l.pill, 8.0 + 30.0 + 8.0 + 70.0 + 8.0);
        let widths: Vec<f32> = l.parts.iter().map(|p| p.2).collect();
        assert_eq!(widths, [33.0, 28.0, 32.0, 15.0, 8.0 + 15.0 + 5.0 + 14.0 + 53.0 + 10.0]);
        assert_eq!(l.right_width, widths.iter().sum::<f32>() + 4.0);
        assert_eq!((l.hit_right(1.0), l.hit_right(40.0), l.hit_right(l.right_width - 6.0)), (Some(TopHit::Capture), Some(TopHit::Language), Some(TopHit::Status)));
        assert_eq!(TopLayout::compute(30.0, 70.0, 12.0, false, 1920.0, |_, _| 0.0).parts[4].2, 8.0 + 15.0 + 5.0 + 14.0 + 10.0, "no battery");
        // Two tray icons push the status capsule along.
        let tray = TopLayout::compute(30.0, 70.0, 12.0, true, 1920.0, |_, _| 48.0);
        assert_eq!((tray.tray_at, tray.parts[4].1), (108.0, 108.0 + 48.0));
        assert_eq!((clock_text(0, 5), clock_text(13, 7), clock_text(12, 0)), ("12:05".into(), "1:07".into(), "12:00".into()));
    }
}
