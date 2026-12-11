//! The island on screen (`Island.cpp` host and `IslandMac.cpp` pictures): a black shape at the top centre of the
//! primary monitor, the Mac style. This slice: the idle and compact pills, the media pill (cover place and the
//! playing bars), the volume, brightness and charge moments. The cards, activities, notices and the squircle style
//! come next.
//!
//! The window is only as large as the shapes it shows (the C++ host kept the biggest card's 380x200 at rest), and it
//! wakes only for motion, a moment's end, or the playing bars at 30 frames a second while they show.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use otb_core::{Color, Point, Rect};
use otb_gfx::{GraphicsDevice, Surface, WinComp};
use otb_system::audio::{AudioCommand, AudioState, AudioWorkerDriver};
use otb_theme::{CornerShape, DrawCtx, GeometryCache, GlyphPathCache, PaintCache, fill_shape, stroke_shape, to_d2d_color};
use otb_winrt::media_session::{MediaCommand, MediaState, MediaWorkerDriver, WinRtMediaBackend};
use otb_winrt::service::Subscription;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::ID2D1Geometry;
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
use otb_widgets::text::{TextAlign, TextFormatCache, draw_text};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};
use windows::Win32::System::Power::{HPOWERNOTIFY, RegisterPowerSettingNotification, UnregisterPowerSettingNotification};
use windows::Win32::System::SystemServices::GUID_ACDC_POWER_SOURCE;
use windows::Win32::UI::WindowsAndMessaging::{DEVICE_NOTIFY_WINDOW_HANDLE, PostMessageW, WM_LBUTTONUP, WM_NULL, WM_POWERBROADCAST};
use windows::core::{Interface, Result as WinResult};
use windows_numerics::Matrix3x2;

use crate::state::{Content, IslandState, Kind, Source, radius, satellite, smooth};

const BARS_FRAME: Duration = Duration::from_millis(33);
const PBT_POWERSETTINGCHANGE: usize = 0x8013;
const SPEAKER: &str = "M3,9 L7,9 12,5 12,19 7,15 3,15 Z";
const NEAR_WAVE: &str = "M15.5,8 Q19.5,12 15.5,16";
const FAR_WAVE: &str = "M18.5,4.5 Q25,12 18.5,19.5";
const MUTE: &str = "M16,9 L22,15 M22,9 L16,15";
const BOLT: &str = "M14,1 L4,14 11,14 9,23 21,9 14,9 Z";

type AudioSub = Subscription<AudioState, AudioCommand, AudioWorkerDriver<otb_system::Win32AudioBackend>>;
type MediaSub = Subscription<MediaState, MediaCommand, MediaWorkerDriver<WinRtMediaBackend>>;
type Queue = Rc<RefCell<Vec<(u32, usize, isize)>>>;

/// The island's signals: the shared audio and media services (the owner's).
pub struct IslandServices {
    pub audio: Option<Arc<otb_system::audio::AudioService>>,
    pub media: Option<Arc<otb_winrt::media_session::MediaSessionService>>,
}

pub struct Island {
    surface: Surface,
    queue: Queue,
    monitor: HMONITOR,
    pub state: IslandState,
    audio: Option<AudioSub>,
    media_sub: Option<MediaSub>,
    media: MediaState,
    /// The first audio state is where things stand, not a change to show.
    audio_seen: Option<(u8, bool)>,
    power: Option<HPOWERNOTIFY>,
    on_ac: Option<bool>,
    /// The window's box in host DIPs (the part of the 380x200 host it covers now).
    placed: Rect,
    last_frame: Option<Instant>,
    bars_at: Option<Instant>,
    started: Instant,
    geom_cache: GeometryCache,
    paint_cache: PaintCache,
    glyphs: GlyphPathCache,
    formats: Option<TextFormatCache>,
    painted: u64,
    resizes: u64,
}

fn union(a: Rect, b: Rect) -> Rect {
    Rect::from_ltrb(a.left.min(b.left), a.top.min(b.top), a.right.max(b.right), a.bottom.max(b.bottom))
}

fn rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
}

impl Island {
    pub fn new(comp: &WinComp, monitor: HMONITOR, services: &IslandServices, animations: bool) -> WinResult<Self> {
        let mut surface = Surface::new(comp, "One TaskBar \u{b7} island", false, false)?;
        surface.set_dock_glass(false);
        let queue: Queue = Rc::default();
        let sink = Rc::clone(&queue);
        surface.set_message_handler(Some(Box::new(move |msg, w: WPARAM, l: LPARAM| match msg {
            WM_LBUTTONUP | WM_POWERBROADCAST => {
                sink.borrow_mut().push((msg, w.0, l.0));
                Some(LRESULT(if msg == WM_POWERBROADCAST { 1 } else { 0 }))
            }
            _ => None,
        })));
        let target = surface.hwnd().0 as isize;
        let waker: otb_winrt::Waker = Arc::new(move || {
            // SAFETY: a stale window only makes the post fail.
            let _ = unsafe { PostMessageW(Some(HWND(target as *mut _)), WM_NULL, WPARAM(0), LPARAM(0)) };
        });
        let audio = services.audio.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&waker)));
        let media_sub = services.media.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&waker)));
        // SAFETY: power source notices for this window; unregistered in `Drop`.
        let power = unsafe { RegisterPowerSettingNotification(surface.hwnd().into(), &GUID_ACDC_POWER_SOURCE, DEVICE_NOTIFY_WINDOW_HANDLE) }.ok();
        let mut island = Self {
            surface,
            queue,
            monitor,
            state: IslandState::new(animations),
            audio,
            media_sub,
            media: MediaState::default(),
            audio_seen: None,
            power,
            on_ac: None,
            placed: Rect::from_ltrb(0.0, 0.0, 0.0, 0.0),
            last_frame: None,
            bars_at: None,
            started: Instant::now(),
            geom_cache: GeometryCache::new(16),
            paint_cache: PaintCache::new(16, 8),
            glyphs: GlyphPathCache::new(16),
            formats: None,
            painted: 0,
            resizes: 0,
        };
        island.read_signals(Instant::now());
        Ok(island)
    }

    pub fn show(&mut self, comp: &mut WinComp, device: &GraphicsDevice) -> WinResult<()> {
        self.surface.use_monitor_dpi(self.monitor);
        self.paint(comp, device)?;
        self.surface.show(comp)
    }

    pub fn hide(&mut self) {
        self.surface.hide();
    }

    pub fn hwnd(&self) -> HWND {
        self.surface.hwnd()
    }

    pub fn visible(&self) -> bool {
        self.surface.visible()
    }

    /// Something changed the state from outside (a test, the owner): step and paint from the next frame.
    pub fn wake(&mut self) {
        self.last_frame.get_or_insert(Instant::now());
    }

    /// How often the window changed size (twice per change at most).
    pub fn resizes(&self) -> u64 {
        self.resizes
    }

    pub fn painted(&self) -> u64 {
        self.painted
    }

    /// The playing bars move: a compact media pill (or its neighbour circle) while playing.
    fn bars(&self) -> bool {
        self.media.playing && self.surface.visible() && self.state.content.kind == Kind::Compact && self.state.content.source == Source::Media
    }

    pub fn animating(&self) -> bool {
        self.last_frame.is_some()
    }

    pub fn next_wake(&self) -> Option<Duration> {
        let now = Instant::now();
        [self.state.deadline(), self.bars_at].into_iter().flatten().min().map(|due| due.saturating_duration_since(now))
    }

    /// New audio, media and power states: moments and the live sources.
    fn read_signals(&mut self, now: Instant) {
        if let Some(latest) = self.audio.as_ref().and_then(|s| s.receiver().try_iter().last())
            && latest.available
        {
            let seen = (latest.volume, latest.muted);
            if self.audio_seen.is_some_and(|before| before != seen) {
                self.state.show_volume(i32::from(latest.volume), latest.muted, now);
                self.last_frame.get_or_insert(now);
            }
            self.audio_seen = Some(seen);
        }
        if let Some(latest) = self.media_sub.as_ref().and_then(|s| s.receiver().try_iter().last())
            && latest != self.media
        {
            let live = latest.active && !latest.title.is_empty();
            let was = self.media.active && !self.media.title.is_empty();
            self.media = latest;
            if live != was {
                self.state.set_live(if live { vec![Source::Media] } else { Vec::new() }, now);
                self.last_frame.get_or_insert(now);
            }
        }
    }

    /// Handles its messages, signals and motion, and paints what changed. Call each loop turn.
    pub fn frame(&mut self, comp: &mut WinComp, device: &GraphicsDevice) {
        let now = Instant::now();
        let events = std::mem::take(&mut *self.queue.borrow_mut());
        for (message, w, l) in events {
            match message {
                WM_POWERBROADCAST if w == PBT_POWERSETTINGCHANGE => {
                    // SAFETY: for this notice lParam points to a POWERBROADCAST_SETTING with at least a DWORD.
                    let ac = unsafe {
                        let setting = &*(l as *const windows::Win32::System::Power::POWERBROADCAST_SETTING);
                        setting.PowerSetting == GUID_ACDC_POWER_SOURCE && setting.DataLength >= 4 && *(setting.Data.as_ptr() as *const u32) == 0
                    };
                    // The first notice only reports the source; a change to AC after it is a plug-in.
                    if self.on_ac == Some(false) && ac {
                        let (level, _) = otb_widgets::battery_pill::system_battery_level();
                        self.state.show_charge(level.unwrap_or(-1), now);
                        self.last_frame.get_or_insert(now);
                    }
                    self.on_ac = Some(ac);
                }
                // ponytail: presses open the cards with the next slice.
                _ => {}
            }
        }
        self.read_signals(now);
        if self.state.deadline().is_some_and(|at| now >= at) {
            self.state.expire(now, false);
            self.last_frame.get_or_insert(now);
        }
        let mut repaint = false;
        if let Some(last) = self.last_frame {
            // The owner's frame pacer keeps this to one step per display frame (60, 120, 144 Hz alike).
            let moving = self.state.step(now.duration_since(last).as_secs_f64());
            self.last_frame = moving.then_some(now);
            repaint = true;
        }
        if self.bars() {
            if self.bars_at.is_none_or(|at| now >= at) {
                self.bars_at = Some(now + BARS_FRAME);
                repaint = true;
            }
        } else {
            self.bars_at = None;
        }
        if repaint && self.surface.visible() {
            let _ = self.paint(comp, device);
        }
    }

    /// The window over the part of the host the shapes take: from the shape it leaves to the one it goes to.
    fn place(&mut self, comp: &mut WinComp) -> WinResult<()> {
        // The window changes size twice per change at most: grown when the shape sets off (to cover where it comes
        // from, where it goes and the spring's overshoot), shrunk to the target once it settled. Never in between.
        let s = &self.state;
        let settled = self.last_frame.is_none();
        let (area, margin) = if settled { (s.covered(s.to), 2.0) } else { (s.covered(union(s.from, s.to)), 8.0) };
        let wanted = Rect::from_ltrb(area.left.floor() - margin, 0.0, area.right.ceil() + margin, area.bottom.ceil() + margin);
        let inside = !settled && wanted.left >= self.placed.left && wanted.right <= self.placed.right && wanted.bottom <= self.placed.bottom;
        if wanted == self.placed || inside {
            return Ok(());
        }
        self.placed = wanted;
        self.resizes += 1;
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: an initialised info block.
        let _ = unsafe { GetMonitorInfoW(self.monitor, &mut info) };
        let scale = self.surface.scale();
        let host_left = info.rcMonitor.left + ((info.rcMonitor.right - info.rcMonitor.left) as f32 - crate::state::HOST_WIDTH * scale) as i32 / 2;
        let px = |dip: f32| (dip * scale).round() as i32;
        self.surface.place(comp, host_left + px(wanted.left), info.rcMonitor.top, px(wanted.right - wanted.left), px(wanted.bottom))
    }

    fn paint(&mut self, comp: &mut WinComp, device: &GraphicsDevice) -> WinResult<()> {
        self.place(comp)?;
        let offset = self.placed;
        let input = self.state.covered(self.state.current);
        self.surface.set_input_area(Rect::from_ltrb(input.left - offset.left, input.top, input.right - offset.left, input.bottom));
        let (factory, generation, write) = (device.d2d_factory(), device.generation(), device.write_factory());
        let scale = self.surface.scale();
        let elapsed = self.started.elapsed().as_secs_f64();
        let (state, media) = (&self.state, &self.media);
        let Self { surface, geom_cache, paint_cache, glyphs, formats, .. } = self;
        let formats = formats.get_or_insert_with(|| TextFormatCache::new(write));
        let mut text = Text { write, formats };
        surface.draw(comp, |ctx| {
            // SAFETY: valid device context scaled to DIPs by `Surface::draw`; moved into host coordinates.
            unsafe {
                ctx.Clear(Some(&to_d2d_color(Color::from_rgba8(0, 0, 0, 0))));
                let mut before = Matrix3x2::identity();
                ctx.GetTransform(&mut before);
                ctx.SetTransform(&(Matrix3x2::translation(-offset.left, 0.0) * before));
            }
            let mut dc = DrawCtx { ctx, factory, geom_cache, paint_cache, generation };
            // ponytail: a failed draw keeps the last picture; the next change paints again.
            let _ = draw(&mut dc, glyphs, &mut text, state, media, scale, elapsed);
        })?;
        self.painted += 1;
        Ok(())
    }

    /// Where a press lands on the island, in host DIPs (for the next slice's presses).
    pub fn host_point(&self, x: i32, y: i32) -> Point {
        let scale = self.surface.scale();
        Point::new(x as f32 / scale + self.placed.left, y as f32 / scale)
    }
}

impl Drop for Island {
    fn drop(&mut self) {
        if let Some(power) = self.power.take() {
            // SAFETY: unregisters the notice made in `new`.
            let _ = unsafe { UnregisterPowerSettingNotification(power) };
        }
    }
}

/// One SVG glyph in a 24 box centred on `at`, `size` across: stroked at 1.8, or filled.
fn glyph(dc: &mut DrawCtx<'_>, glyphs: &mut GlyphPathCache, svg: &'static str, at: Point, size: f32, colour: Color, fill: bool) -> WinResult<()> {
    let geometry: ID2D1Geometry = glyphs.get_or_build_for(dc.factory, dc.generation, svg)?.cast()?;
    let brush = dc.paint_cache.brush(dc.ctx, dc.generation, colour)?;
    let k = size / 24.0;
    let local = Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: at.x - size / 2.0, M32: at.y - size / 2.0 };
    // SAFETY: draws on the live context; the transform is restored.
    unsafe {
        let mut before = Matrix3x2::identity();
        dc.ctx.GetTransform(&mut before);
        dc.ctx.SetTransform(&(local * before));
        if fill {
            dc.ctx.FillGeometry(&geometry, &brush, None);
        } else {
            dc.ctx.DrawGeometry(&geometry, &brush, 1.8, None);
        }
        dc.ctx.SetTransform(&before);
    }
    Ok(())
}

fn shape_of(kind: Kind, box_: Rect) -> CornerShape {
    match kind {
        // A card's corners are continuous; the pills stay capsules.
        Kind::Card | Kind::Notice => CornerShape::g2(radius(kind, box_)),
        _ => CornerShape::Pill,
    }
}

/// The black island and what it shows (`Render`, `DrawCompact`, `DrawLevel`).
/// DirectWrite for the island's words.
struct Text<'a> {
    write: &'a IDWriteFactory,
    formats: &'a mut TextFormatCache,
}

fn draw(dc: &mut DrawCtx<'_>, glyphs: &mut GlyphPathCache, text: &mut Text<'_>, state: &IslandState, media: &MediaState, scale: f32, elapsed: f64) -> WinResult<()> {
    let black = Color::from_rgba8(0, 0, 0, 255);
    let edge = Color::new(0.0, 0.0, 0.0, 0.34);
    let content = state.content;
    if content.kind == Kind::Compact {
        let grown = smooth(state.neighbour_age / 0.3);
        for i in 0..state.neighbours.len() {
            let circle = satellite(state.current, i, grown);
            fill_shape(dc, circle, CornerShape::Circle, black)?;
            stroke_shape(dc, circle, CornerShape::Circle, edge, 1.0 / scale.max(1.0))?;
        }
    }
    let shape = shape_of(content.kind, state.current);
    fill_shape(dc, state.current, shape, black)?;
    stroke_shape(dc, state.current, shape, edge, 1.0 / scale.max(1.0))?;
    if content.kind == Kind::Idle {
        return Ok(());
    }
    // The content waits until the shape is most of the way there, then fades in.
    // ponytail: C++ also blurs it in (6 DIPs); the blur comes with the cards' slice.
    let shown = smooth((state.content_age - 0.1) / 0.24);
    if shown <= 0.0 {
        return Ok(());
    }
    // Laid out at the settled size, so the words do not slide while the shape springs.
    let box_ = state.to;
    let params = windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS1 {
        contentBounds: rect(state.current),
        geometricMask: std::mem::ManuallyDrop::new(None),
        maskAntialiasMode: windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        maskTransform: Matrix3x2::identity(),
        opacity: shown,
        opacityBrush: std::mem::ManuallyDrop::new(None),
        layerOptions: windows::Win32::Graphics::Direct2D::D2D1_LAYER_OPTIONS1_NONE,
    };
    // SAFETY: the layer is popped below on the same context.
    unsafe { dc.ctx.PushLayer(&params, None) };
    let out = match content.kind {
        Kind::Compact if content.source == Source::Media => draw_media_pill(dc, box_, media, elapsed),
        Kind::Volume | Kind::Charge => draw_level(dc, glyphs, text, box_, &content, state.level_shown, elapsed),
        _ => Ok(()),
    };
    // SAFETY: pops the layer pushed above.
    unsafe { dc.ctx.PopLayer() };
    out
}

fn fill_round(dc: &mut DrawCtx<'_>, r: Rect, radius: f32, colour: Color) -> WinResult<()> {
    let brush = dc.paint_cache.brush(dc.ctx, dc.generation, colour)?;
    let rounded = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT { rect: rect(r), radiusX: radius, radiusY: radius };
    // SAFETY: fill on the live context.
    unsafe { dc.ctx.FillRoundedRectangle(&rounded, &brush) };
    Ok(())
}

/// The media pill: the cover's place at the left, five round bars at the right (dots while paused).
fn draw_media_pill(dc: &mut DrawCtx<'_>, box_: Rect, media: &MediaState, elapsed: f64) -> WinResult<()> {
    let middle = (box_.top + box_.bottom) / 2.0;
    // ponytail: the cover picture itself comes with the media card; its place shows meanwhile.
    fill_round(dc, Rect::from_ltrb(box_.left + 11.0, middle - 7.0, box_.left + 31.0, middle + 7.0), 3.5, Color::from_rgba8(0x3A, 0x3F, 0x4A, 255))?;
    let shape = [0.45f32, 0.75, 1.0, 0.65, 0.35];
    let x = box_.right - 22.0 - 8.5;
    let now = elapsed * 1000.0;
    for (i, k) in shape.iter().enumerate() {
        let tall = if media.playing {
            let beat = (now / (95.0 + i as f64 * 17.0) + i as f64 * 1.9).sin() * 0.5 + 0.5;
            (12.0 * k * (0.35 + 0.65 * beat as f32)).max(2.0)
        } else {
            2.0
        };
        let left = x + i as f32 * 3.8;
        fill_round(dc, Rect::from_ltrb(left, middle - tall / 2.0, left + 2.0, middle + tall / 2.0), 1.0, Color::new(1.0, 1.0, 1.0, 0.9))?;
    }
    Ok(())
}

/// The keyboard bar's slider inside the island (`DrawLevel`): the pill is the bar, filled to the level; charging is
/// blue with its light running along and the percentage.
fn draw_level(dc: &mut DrawCtx<'_>, glyphs: &mut GlyphPathCache, text: &mut Text<'_>, box_: Rect, content: &Content, level: f32, elapsed: f64) -> WinResult<()> {
    const INSET: f32 = 4.0;
    let track = Rect::from_ltrb(box_.left + INSET, box_.top + INSET, box_.right - INSET, box_.bottom - INSET);
    let height = track.bottom - track.top;
    let middle = (track.top + track.bottom) / 2.0;
    fill_shape(dc, track, CornerShape::Pill, Color::new(1.0, 1.0, 1.0, 0.16))?;
    let fill = (track.right - track.left) * level.clamp(0.0, 100.0) / 100.0;
    // Below one round end the same shape slides out to the left, so the bar keeps shrinking down to nothing.
    let filled = Rect::from_ltrb(track.left + (fill - height).min(0.0), track.top, track.left + fill, track.bottom);
    let clip = |dc: &mut DrawCtx<'_>, inside: Rect, body: &mut dyn FnMut(&mut DrawCtx<'_>) -> WinResult<()>| -> WinResult<()> {
        let geometry = dc.geom_cache.get_or_build(dc.factory, inside, CornerShape::Pill)?;
        let mask: ID2D1Geometry = geometry.cast()?;
        let params = windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS1 {
            contentBounds: rect(inside),
            geometricMask: std::mem::ManuallyDrop::new(Some(mask)),
            maskAntialiasMode: windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::translation(inside.left, inside.top),
            opacity: 1.0,
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: windows::Win32::Graphics::Direct2D::D2D1_LAYER_OPTIONS1_NONE,
        };
        // SAFETY: the layer is popped below on the same context.
        unsafe { dc.ctx.PushLayer(&params, None) };
        let out = body(dc);
        // SAFETY: pops the layer pushed above.
        unsafe { dc.ctx.PopLayer() };
        let _ = std::mem::ManuallyDrop::into_inner(params.geometricMask);
        out
    };
    if content.kind == Kind::Charge {
        if fill > 0.0 {
            // Blue, its tones moving with the charging light (1.6 s).
            let run = (elapsed / 1.6).fract() as f32;
            let blend = ((run * std::f32::consts::TAU).sin() + 1.0) / 2.0;
            let mix = |a: u32, b: u32| {
                let channel = |shift: u32| ((a >> shift) & 0xFF) as f32 + (((b >> shift) & 0xFF) as f32 - ((a >> shift) & 0xFF) as f32) * blend;
                Color::new(channel(16) / 255.0, channel(8) / 255.0, channel(0) / 255.0, 1.0)
            };
            let tone = mix(0x1BA8F1, 0x2A5CF6);
            clip(dc, track, &mut |dc| fill_shape(dc, filled, CornerShape::Pill, tone))?;
        }
        let centre = (box_.left + box_.right) / 2.0;
        glyph(dc, glyphs, BOLT, Point::new(centre - 25.0, middle), 15.0, Color::WHITE, true)?;
        let label = if content.value >= 0 { format!("{}%", content.value) } else { "\u{2013}".to_owned() };
        let format = text.formats.message(text.write, 15.0, 700, TextAlign::Center, false)?;
        draw_text(dc.ctx, dc.paint_cache, dc.generation, &label, &format, Rect::from_ltrb(centre - 22.0, track.top, centre + 34.0, track.bottom), Color::WHITE)?;
        return Ok(());
    }
    if fill > 0.0 {
        clip(dc, track, &mut |dc| fill_shape(dc, filled, CornerShape::Pill, Color::new(1.0, 1.0, 1.0, 0.96)))?;
    }
    let mark = Point::new(track.left + height / 2.0 + 2.0, middle);
    let size = height * 0.5 + 1.0;
    // Light on the dark track, dark where the white fill covers it.
    let mut words = |dc: &mut DrawCtx<'_>, ink: Color| -> WinResult<()> {
        if content.light {
            return draw_sun(dc, mark, size, ink);
        }
        glyph(dc, glyphs, SPEAKER, mark, size, ink, true)?;
        if content.muted || content.value == 0 {
            return glyph(dc, glyphs, MUTE, mark, size, ink, false);
        }
        glyph(dc, glyphs, NEAR_WAVE, mark, size, ink, false)?;
        if content.value > 33 {
            glyph(dc, glyphs, FAR_WAVE, mark, size, ink, false)?;
        }
        Ok(())
    };
    words(dc, Color::WHITE)?;
    if fill > 0.0 {
        clip(dc, filled, &mut |dc| words(dc, Color::from_rgba8(0x23, 0x2A, 0x35, 255)))?;
    }
    Ok(())
}

/// The brightness mark: a disc with eight rays.
fn draw_sun(dc: &mut DrawCtx<'_>, at: Point, size: f32, ink: Color) -> WinResult<()> {
    let k = size / 24.0;
    let brush = dc.paint_cache.brush(dc.ctx, dc.generation, ink)?;
    let ellipse = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE { point: windows_numerics::Vector2 { X: at.x, Y: at.y }, radiusX: 4.2 * k, radiusY: 4.2 * k };
    // SAFETY: draws on the live context.
    unsafe {
        dc.ctx.FillEllipse(&ellipse, &brush);
        for i in 0..8 {
            let a = i as f32 * std::f32::consts::FRAC_PI_4;
            let (c, s) = (a.cos(), a.sin());
            dc.ctx.DrawLine(
                windows_numerics::Vector2 { X: at.x + 8.0 * k * c, Y: at.y + 8.0 * k * s },
                windows_numerics::Vector2 { X: at.x + 10.6 * k * c, Y: at.y + 10.6 * k * s },
                &brush,
                1.8 * k,
                None,
            );
        }
    }
    Ok(())
}

