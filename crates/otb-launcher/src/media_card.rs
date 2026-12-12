//! The shared media card (`native/src/ui/MediaCard.cpp`, `ArtworkPalette.cpp`; the modern dense MediaPlayerView, no
//! poster), as quick settings' 4 x 2 widget and the notification centre show it: the cover filling the card under a
//! tone made from it, the output route with its key, the centred "title · artist", the wave timeline with the times,
//! and shuffle at the left of previous / play / next. The host registers the keys through its painter, forwards the
//! seek drag and runs the commands; the card only says when it wants its next frame (33 ms while the wave moves).
//!
//! ponytail: the poster layout (large cover), the Fluid arrival, the cover ripple, the app's logo and the scrolling
//! long title come with the Now Bar.

use std::time::{Duration, Instant};

use otb_core::{Color, Point, Rect};
use otb_widgets::text::TextAlign;
use otb_winrt::media_cover::CoverPixels;
use otb_winrt::media_session::MediaState;
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1,
    ID2D1Bitmap, ID2D1DeviceContext,
};
use windows::core::{Interface, Result as WinResult};
use windows_numerics::{Matrix3x2, Vector2};

use crate::panel::Painter;

const WHITE: Color = Color { r: 0xF4 as f32 / 255.0, g: 0xF8 as f32 / 255.0, b: 0xF5 as f32 / 255.0, a: 1.0 };

/// The keys' ids in the host.
#[derive(Debug, Clone, Copy)]
pub struct MediaIds {
    pub output: i32,
    pub shuffle: i32,
    pub previous: i32,
    pub play: i32,
    pub next: i32,
    pub seek: i32,
}

/// What a press on the card asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MediaAction {
    Command(otb_winrt::media_session::MediaCommand),
    /// The output key: the sound page.
    Output,
}

/// `ArtworkPalette`: the cover's dominant colour (32 px sample, colourful bins preferred), the player tone made from
/// it (darkened until white words on it reach 5.4:1) and the progress colour (the dominant stretched to full range).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub tone: [u8; 3],
    pub progress: [u8; 3],
}

fn channel(c: u8) -> f64 {
    let x = f64::from(c) / 255.0;
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

fn luminance(c: [u8; 3]) -> f64 {
    0.2126 * channel(c[0]) + 0.7152 * channel(c[1]) + 0.0722 * channel(c[2])
}

fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

fn shade(c: [u8; 3], k: f64) -> [u8; 3] {
    c.map(|v| (f64::from(v) * k).round() as u8)
}

/// The tone as it shows at `opacity` over white (C# OnWhite, .955).
fn on_white(c: [u8; 3], opacity: u8) -> [u8; 3] {
    let a = f64::from(opacity) / 255.0 * 0.955;
    c.map(|v| (f64::from(v) * a + 255.0 * (1.0 - a)).round() as u8)
}

impl Palette {
    pub fn from_dominant(dominant: [u8; 3]) -> Self {
        let text = [244, 248, 245];
        let mut tone = shade(dominant, 0.45);
        for _ in 0..32 {
            if contrast(text, on_white(tone, 220)) >= 5.4 {
                break;
            }
            tone = shade(tone, 0.90);
        }
        let (low, high) = (*dominant.iter().min().unwrap_or(&0), *dominant.iter().max().unwrap_or(&0));
        let progress = if high - low < 24 { [99, 83, 255] } else { dominant.map(|v| (32 + 223 * u32::from(v - low) / u32::from(high - low)) as u8) };
        Self { tone, progress }
    }

    pub fn neutral() -> Self {
        Self::from_dominant([104, 115, 110])
    }

    /// C# Extract over a cover (premultiplied BGRA, sampled to about 32 px): 8 levels a channel; a colourful pixel
    /// weighs 2 + spread / 64; the heaviest colourful bin wins when at least 12 % of the picture is colourful.
    pub fn read(cover: &CoverPixels) -> Self {
        let (w, h) = (cover.width as usize, cover.height as usize);
        if w == 0 || h == 0 || cover.pixels.len() < w * h * 4 {
            return Self::neutral();
        }
        let step = (w.max(h) / 32).max(1);
        let mut weights = vec![0i64; 512];
        let mut sums = vec![[0i64; 3]; 512];
        let (mut total, mut colourful) = (0usize, 0usize);
        for y in (0..h).step_by(step) {
            for x in (0..w).step_by(step) {
                let i = (y * w + x) * 4;
                let a = cover.pixels[i + 3];
                if a < 128 {
                    continue;
                }
                // Un-premultiply.
                let un = |v: u8| (u32::from(v) * 255 / u32::from(a)).min(255) as i64;
                let (r, g, b) = (un(cover.pixels[i + 2]), un(cover.pixels[i + 1]), un(cover.pixels[i]));
                let (high, low) = (r.max(g).max(b), r.min(g).min(b));
                let colour = high - low >= 28 && high > 50 && low < 225;
                let weight = if colour { 2 + (high - low) / 64 } else { 1 };
                let key = ((r / 32) * 64 + (g / 32) * 8 + b / 32) as usize;
                weights[key] += weight;
                sums[key][0] += r * weight;
                sums[key][1] += g * weight;
                sums[key][2] += b * weight;
                total += 1;
                colourful += usize::from(colour);
            }
        }
        if total == 0 {
            return Self::neutral();
        }
        let prefer = colourful as f64 >= total as f64 * 0.12;
        let mut best: Option<usize> = None;
        for i in 0..512 {
            if weights[i] == 0 {
                continue;
            }
            let c = sums[i].map(|s| s / weights[i]);
            if prefer && c.iter().max().unwrap_or(&0) - c.iter().min().unwrap_or(&0) < 28 {
                continue;
            }
            if best.is_none_or(|b| weights[i] > weights[b]) {
                best = Some(i);
            }
        }
        match best {
            Some(i) => Self::from_dominant(sums[i].map(|s| (s / weights[i]) as u8)),
            None => Self::neutral(),
        }
    }
}

/// "m:ss", "h:mm:ss" from an hour (`NowBar.Clock`).
fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0).floor() as i64;
    if total >= 3600 { format!("{}:{:02}:{:02}", total / 3600, total / 60 % 60, total % 60) } else { format!("{}:{:02}", total / 60, total % 60) }
}

/// `MediaWave.Height`: a sine bump carrying a travelling ripple, and its slope.
fn wave_height(t: f64, phase: f64, layer: i32) -> (f64, f64) {
    use std::f64::consts::PI;
    let angle = PI * t;
    let frequency = PI * (4.2 + f64::from(layer) * 0.6);
    let oscillation = frequency * t - phase * (1.0 + f64::from(layer) * 0.12) + f64::from(layer) * 1.8;
    let (envelope, level) = (angle.sin(), 0.71 + 0.29 * oscillation.sin());
    let slope = PI * (2.0 * angle).sin() * level + envelope * envelope * 0.29 * frequency * oscillation.cos();
    (envelope * envelope * level, slope)
}

fn color(c: [u8; 3], alpha: f32) -> Color {
    Color::new(f32::from(c[0]) / 255.0, f32::from(c[1]) / 255.0, f32::from(c[2]) / 255.0, alpha)
}

/// The C# media9 check's track (`MediaCard::Sample`): 1:43 of 3:34, playing, a pink cover.
pub fn sample() -> MediaState {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0i64, |d| (d.as_nanos() / 100) as i64 + 116_444_736_000_000_000);
    let pixels: Vec<u8> = std::iter::repeat_n([144u8, 38, 210, 255], 16 * 16).flatten().collect();
    MediaState {
        active: true,
        playing: true,
        can_play: true,
        can_previous: true,
        can_next: true,
        can_seek: true,
        can_shuffle: true,
        title: "中央に表示する曲名".into(),
        artist: "아티스트".into(),
        duration: 214.0,
        position: 103.0,
        sampled_100ns: now,
        cover: Some(otb_winrt::media_cover::CoverImage(std::sync::Arc::new(CoverPixels { width: 16, height: 16, pixels }))),
        ..Default::default()
    }
}

pub fn current_position(media: &MediaState) -> f64 {
    if !media.playing || media.sampled_100ns == 0 {
        return media.position;
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0i64, |d| (d.as_nanos() / 100) as i64 + 116_444_736_000_000_000);
    (media.position + (now - media.sampled_100ns) as f64 / 1e7).clamp(0.0, media.duration.max(media.position))
}

pub struct MediaCard {
    ids: MediaIds,
    /// The cover on the current device: (the picture it came from, held so no other picture can take its address, the
    /// bitmap, its palette).
    cover: Option<(otb_winrt::media_cover::CoverImage, ID2D1Bitmap, Palette)>,
    /// A picture whose bitmap could not be made: not tried again until the device changes.
    failed: Option<otb_winrt::media_cover::CoverImage>,
    palette: Palette,
    wave_strength: f64,
    wave_from: f64,
    wave_target: f64,
    wave_at: Instant,
    wave_start: Instant,
    seeking: bool,
    seek_until: Option<Instant>,
    seek_shown: f64,
    seek_rect: Rect,
}

impl MediaCard {
    pub fn new(ids: MediaIds) -> Self {
        let now = Instant::now();
        Self {
            ids,
            cover: None,
            failed: None,
            palette: Palette::neutral(),
            wave_strength: 0.0,
            wave_from: 0.0,
            wave_target: 0.0,
            wave_at: now,
            wave_start: now,
            seeking: false,
            seek_until: None,
            seek_shown: 0.0,
            seek_rect: Rect::from_ltrb(0.0, 0.0, 0.0, 0.0),
        }
    }

    /// A fresh opening: the wave starts flat and grows in.
    pub fn reset(&mut self) {
        (self.wave_strength, self.wave_from, self.wave_target, self.seeking) = (0.0, 0.0, 0.0, false);
    }

    /// The device went away (the host released its surfaces): the cover is made again on the next draw.
    pub fn release(&mut self) {
        self.cover = None;
        self.failed = None;
    }

    /// `PillSlider.UpdateWaveClock`: the wave grows in over .26 s while a track plays and settles after; when the
    /// card wants its next frame (33 ms while the wave moves or a drag holds the bar), `None` at rest.
    pub fn next_frame(&mut self, media: &MediaState, shown: bool) -> Option<Instant> {
        let now = Instant::now();
        let target = if shown && media.active && media.playing && media.duration > 0.0 { 1.0 } else { 0.0 };
        if target != self.wave_target {
            (self.wave_from, self.wave_target, self.wave_at) = (self.wave_strength, target, now);
        }
        let t = (now.duration_since(self.wave_at).as_secs_f64() / 0.26).min(1.0);
        self.wave_strength = self.wave_from + (self.wave_target - self.wave_from) * t * t * (3.0 - 2.0 * t);
        (shown && (target > 0.0 || self.wave_strength > 0.001)).then(|| now + Duration::from_millis(33))
    }

    /// 0..1: the dragged value, held for a second after a seek, else the track's moving position.
    fn seek_value(&self, media: &MediaState) -> f64 {
        if self.seeking || self.seek_until.is_some_and(|t| Instant::now() < t) {
            return self.seek_shown;
        }
        if media.duration > 0.0 { current_position(media) / media.duration } else { 0.0 }
    }

    fn seek_to(&mut self, x: f32) {
        let span = (self.seek_rect.width() - 24.0).max(1.0);
        self.seek_shown = f64::from(((x - self.seek_rect.left - 12.0) / span).clamp(0.0, 1.0));
    }

    /// The seek drag: a press on the timeline starts it, moves follow, the release seeks (the bar keeps the place a
    /// second while the app catches up). True when the message was the drag's.
    pub fn pointer(&mut self, message: u32, at: Point, media: &MediaState) -> Option<Option<MediaAction>> {
        use windows::Win32::UI::WindowsAndMessaging::{WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE};
        let r = self.seek_rect;
        match message {
            WM_LBUTTONDOWN if media.active && media.can_seek && media.duration > 0.0 && at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom => {
                self.seeking = true;
                self.seek_to(at.x);
                Some(None)
            }
            WM_MOUSEMOVE if self.seeking => {
                self.seek_to(at.x);
                Some(None)
            }
            WM_LBUTTONUP if self.seeking => {
                self.seek_to(at.x);
                self.seeking = false;
                self.seek_until = Some(Instant::now() + Duration::from_secs(1));
                Some(Some(MediaAction::Command(otb_winrt::media_session::MediaCommand::SeekSeconds(self.seek_shown * media.duration))))
            }
            _ if self.seeking && message != WM_MOUSEMOVE => {
                self.seeking = false;
                Some(None)
            }
            _ => None,
        }
    }

    /// A key pressed: what it asks for.
    pub fn pressed(&self, id: i32, media: &MediaState) -> Option<MediaAction> {
        use otb_winrt::media_session::MediaCommand;
        let ids = self.ids;
        let allowed = |ok: bool| ok.then_some(());
        if id == ids.output {
            return Some(MediaAction::Output);
        }
        let command = if id == ids.play {
            allowed(!media.active || media.can_play).map(|()| MediaCommand::PlayPause)
        } else if id == ids.previous {
            allowed(media.can_previous).map(|()| MediaCommand::Previous)
        } else if id == ids.next {
            allowed(media.can_next).map(|()| MediaCommand::Next)
        } else if id == ids.shuffle {
            allowed(media.can_shuffle).map(|()| MediaCommand::ToggleShuffle)
        } else {
            None
        };
        command.map(MediaAction::Command)
    }

    /// The cover of `media` on this context (made once per picture) and its palette.
    fn take_cover(&mut self, ctx: &ID2D1DeviceContext, media: &MediaState) {
        let key = media.cover.as_ref();
        if self.cover.as_ref().map(|c| &c.0) == key || (key.is_some() && self.failed.as_ref() == key) {
            return;
        }
        self.cover = media.cover.as_ref().and_then(|c| {
            let bitmap = bitmap_of(ctx, &c.0)?;
            Some((c.clone(), bitmap, Palette::read(&c.0)))
        });
        self.failed = if self.cover.is_none() { key.cloned() } else { None };
        self.palette = self.cover.as_ref().map_or_else(Palette::neutral, |c| c.2);
    }

    /// The cover of `media` as a bitmap on this device (made once per track), for drawing it elsewhere.
    pub fn cover_bitmap(&mut self, ctx: &ID2D1DeviceContext, media: &MediaState) -> Option<ID2D1Bitmap> {
        self.take_cover(ctx, media);
        self.cover.as_ref().map(|c| c.1.clone())
    }

    /// `ArtworkPalette.PlayerSurface`: the cover filling the shape under a tone made from it (176 to 196 alpha).
    /// The progress colour (the seek bar's, the Now Bar's ring), white without a cover.
    pub fn tone(&self) -> Color {
        if self.cover.is_some() { color(self.palette.progress, 1.0) } else { WHITE }
    }

    /// The player tone made from the cover (`ArtworkPalette.background`), the neutral one without a cover.
    pub fn glass(&self) -> [u8; 3] {
        self.palette.tone
    }

    /// The cover surface alone at `opacity` (the Now Bar under its capsule), after reading `media`'s cover.
    pub fn draw_surface(&mut self, p: &mut Painter<'_, '_>, rect: Rect, corner: f32, media: &MediaState, opacity: f32) -> WinResult<()> {
        self.take_cover(p.dc.ctx, media);
        self.surface(p, rect, corner, opacity)
    }

    /// The cover as a round (`draw::Cover` with a full radius), a faint round with a sound glyph without one.
    pub fn draw_round_cover(&mut self, p: &mut Painter<'_, '_>, media: &MediaState, centre: Point, radius: f32) -> WinResult<()> {
        self.take_cover(p.dc.ctx, media);
        let Some((_, bitmap, _)) = &self.cover else {
            p.circle(centre, radius, Color::new(1.0, 1.0, 1.0, 0.12))?;
            return p.named("volume", centre, radius, WHITE, None);
        };
        let r = Rect::from_ltrb(centre.x - radius, centre.y - radius, centre.x + radius, centre.y + radius);
        let dc = &mut p.dc;
        let shape = otb_theme::build_contour(r, otb_theme::CornerShape::Circle).to_d2d_geometry(dc.factory)?;
        // SAFETY: the cover cut to a round on the live context; the layer is popped below.
        unsafe {
            let size = bitmap.GetSize();
            let side = size.width.min(size.height);
            let source = D2D_RECT_F { left: (size.width - side) / 2.0, top: (size.height - side) / 2.0, right: (size.width + side) / 2.0, bottom: (size.height + side) / 2.0 };
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: D2D_RECT_F { left: r.left, top: r.top, right: r.right, bottom: r.bottom },
                geometricMask: std::mem::ManuallyDrop::new(Some(shape.cast()?)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            dc.ctx.PushLayer(&params, None);
            dc.ctx.DrawBitmap(bitmap, Some(&D2D_RECT_F { left: r.left, top: r.top, right: r.right, bottom: r.bottom }), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, Some(&source), None);
            dc.ctx.PopLayer();
            drop(std::mem::ManuallyDrop::into_inner(params.geometricMask));
        }
        Ok(())
    }

    fn surface(&self, p: &mut Painter<'_, '_>, rect: Rect, corner: f32, opacity: f32) -> WinResult<()> {
        let Some((_, bitmap, palette)) = &self.cover else { return Ok(()) };
        let dc = &mut p.dc;
        let shape = otb_theme::build_contour(rect, otb_theme::CornerShape::g2(corner)).to_d2d_geometry(dc.factory)?;
        // SAFETY: the cover cut to the card's shape on the live context; the layer is popped below.
        unsafe {
            let size = bitmap.GetSize();
            let scale = (rect.width() / size.width).max(rect.height() / size.height);
            let (sw, sh) = (rect.width() / scale, rect.height() / scale);
            let source = D2D_RECT_F { left: (size.width - sw) / 2.0, top: (size.height - sh) / 2.0, right: (size.width + sw) / 2.0, bottom: (size.height + sh) / 2.0 };
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: D2D_RECT_F { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom },
                geometricMask: std::mem::ManuallyDrop::new(Some(shape.cast()?)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            dc.ctx.PushLayer(&params, None);
            dc.ctx.DrawBitmap(bitmap, Some(&D2D_RECT_F { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom }), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, Some(&source), None);
            let tone = palette.tone.map(|v| (f64::from(v) * 0.2).round() as u8);
            let tint = otb_theme::build_linear_gradient_brush(dc.ctx, &[(0.0, color(tone, 176.0 / 255.0)), (1.0, color(tone, 196.0 / 255.0))], (0.0, rect.top), (0.0, rect.bottom))?;
            dc.ctx.FillRectangle(&D2D_RECT_F { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom }, &tint);
            dc.ctx.PopLayer();
            drop(std::mem::ManuallyDrop::into_inner(params.geometricMask));
        }
        Ok(())
    }

    /// `PillSlider.DrawWave`: a 3.2 track 12 in from both ends, the elapsed part in the progress colour (3.6) with
    /// three wave layers above it while playing, and the dot (three glow rings, white 6, colour 4.4).
    fn wave(&self, p: &mut Painter<'_, '_>, bar: Rect, value: f64, enabled: bool) -> WinResult<()> {
        let inset = 12.0;
        let y = bar.top + 6.0f32.max(bar.height() - 7.0);
        let span = (bar.width() - 2.0 * inset).max(0.0);
        let length = span * value.clamp(0.0, 1.0) as f32;
        let x = bar.left + inset + length;
        let accent = self.palette.progress;
        p.fill(Rect::from_ltrb(bar.left + inset, y - 1.6, bar.left + inset + span, y + 1.6), 1.6, Color::from_rgba8(0x8E, 0x96, 0x95, 0x60))?;
        if self.wave_strength > 0.001 && length > 0.0 {
            let phase = self.wave_start.elapsed().as_secs_f64() * 2.7;
            let light = Color::new((f32::from(accent[0]) / 255.0 + 1.0) / 2.0, (f32::from(accent[1]) / 255.0 + 1.0) / 2.0, (f32::from(accent[2]) / 255.0 + 1.0) / 2.0, 112.0 / 255.0);
            let layers = [light, Color::from_rgba8(255, 255, 255, 144), color(accent, 144.0 / 255.0)];
            for (layer, tint) in layers.into_iter().enumerate() {
                let amplitude = f64::from((y - bar.top - 3.0).max(0.0)) * (1.0 - layer as f64 * 0.14) * self.wave_strength;
                wave_shape(p, bar.left + inset, f64::from(length), f64::from(y), amplitude, phase, layer as i32, tint)?;
            }
        }
        if length > 0.0 {
            p.fill(Rect::from_ltrb(bar.left + inset, y - 1.8, bar.left + inset + length, y + 1.8), 1.8, color(accent, 1.0))?;
        }
        if !enabled {
            return Ok(());
        }
        for (i, glow) in [15u8, 36, 64].into_iter().enumerate() {
            p.circle(Point::new(x, y), 10.0 - i as f32 * 2.0, color(accent, f32::from(glow) / 255.0))?;
        }
        p.circle(Point::new(x, y), 6.0, WHITE)?;
        p.circle(Point::new(x, y), 4.4, color(accent, 1.0))
    }

    /// The card in `rect` (MediaPlayerModern, CompactMedia): margin 14 8; rows {16, 24, 30, 28} plus a share of the
    /// height over 98 (.125, 0, .375, .5).
    pub fn draw(&mut self, p: &mut Painter<'_, '_>, rect: Rect, corner: f32, media: &MediaState, device: &str) -> WinResult<()> {
        self.take_cover(p.dc.ctx, media);
        self.surface(p, rect, corner, 0.94)?;
        if self.cover.is_none() {
            // Without a cover the card takes the neutral tone (its light words need a dark surface).
            p.fill(rect, corner, color(Palette::neutral().tone, 220.0 / 255.0))?;
        }
        let ink = WHITE;
        let h = rect.height();
        let (left, right) = (rect.left + 14.0, rect.right - 14.0);
        let width = right - left;
        let content = 98.0f32.max(196.0f32.min(h - 16.0));
        let extra = (content - 98.0).max(0.0);
        let route_top = rect.top + 8.0 + (h - 16.0 - content) / 2.0;
        let route_h = 16.0 + extra * 0.125;
        let line_top = route_top + route_h;
        let time_top = line_top + 24.0;
        let time_h = 30.0 + extra * 0.375;
        let keys_top = time_top + time_h;
        let keys_h = 28.0 + extra * 0.5;
        // The route: the device glyph (14) in a 22 column, the output's name (10 semibold), the output key (28).
        let output = if device.is_empty() { otb_i18n::t("오디오 출력") } else { device.to_owned() };
        let phones = ["Buds", "buds", "헤드", "이어"].iter().any(|w| output.contains(w));
        let route_y = route_top + route_h / 2.0;
        p.named(if phones { "headphones" } else { "volume" }, Point::new(left + 11.0, route_y), 14.0, ink, None)?;
        p.label(&output, 10.0, 600, TextAlign::Leading, Rect::from_ltrb(left + 22.0, route_top - 2.0, right - 36.0, route_top + route_h + 2.0), ink)?;
        let output_key = Rect::from_ltrb(right - 32.0, route_y - 14.0, right - 4.0, route_y + 14.0);
        p.press(self.ids.output, output_key, |p| p.named("audio-output", Point::new(right - 18.0, route_y), 19.0, ink, None))?;
        // "title · artist", centred, 13 semibold.
        let title = if media.title.is_empty() {
            otb_i18n::t("미디어")
        } else if media.artist.is_empty() {
            media.title.clone()
        } else {
            format!("{} · {}", media.title, media.artist)
        };
        p.label(&title, 13.0, 600, TextAlign::Center, Rect::from_ltrb(left + 4.0, line_top, right - 4.0, line_top + 24.0), ink)?;
        // The timeline: the wave bar, the times under it (10).
        let bar_h = 16.0f32.max(time_h - 10.0 - 2.0);
        self.seek_rect = Rect::from_ltrb(left, time_top + 2.0, right, time_top + 2.0 + bar_h);
        let seekable = media.can_seek && media.duration > 0.0;
        if seekable {
            p.spot(self.ids.seek, self.seek_rect);
        }
        let value = self.seek_value(media);
        self.wave(p, self.seek_rect, value, seekable)?;
        let elapsed = if media.duration > 0.0 { clock(value * media.duration) } else { otb_i18n::t("실시간") };
        let times_top = time_top + time_h - 10.0;
        p.label(&elapsed, 10.0, 400, TextAlign::Leading, Rect::from_ltrb(left, times_top - 1.0, left + width / 2.0, times_top + 14.0), ink)?;
        if media.duration > 0.0 {
            p.label(&clock(media.duration), 10.0, 400, TextAlign::Trailing, Rect::from_ltrb(left + width / 2.0, times_top - 1.0, right, times_top + 14.0), ink)?;
        }
        // The transport: previous 28, play 32, next 28 (#24FFFFFF circles, 16 apart) centred; shuffle at the left,
        // #54FFFFFF behind it while shuffling; a key the app does not allow at .35.
        let cy = keys_top + keys_h / 2.0;
        let (small, big, gap) = if h < 128.0 { (24.0, 26.0, 16.0) } else { (28.0, 32.0, 16.0) };
        let shuffle = 18.0f32.max(26.0f32.min((width - (small * 2.0 + big + gap * 2.0)) / 2.0));
        let mid = (left + right) / 2.0;
        let face = Color::from_rgba8(255, 255, 255, 0x24);
        let key = |p: &mut Painter<'_, '_>, id: i32, glyph: &str, cx: f32, size: f32, allowed: bool, selected: bool, round: bool| -> WinResult<()> {
            let alpha = if allowed { 1.0 } else { 0.35 };
            let bx = Rect::from_ltrb(cx - size / 2.0, cy - size / 2.0, cx + size / 2.0, cy + size / 2.0);
            p.press(id, bx, |p| {
                if round {
                    p.circle(Point::new(cx, cy), size / 2.0, Color::new(1.0, 1.0, 1.0, face.a * alpha))?;
                } else if selected {
                    p.fill(bx, 13.0, Color::new(1.0, 1.0, 1.0, 0x54 as f32 / 255.0 * alpha))?;
                }
                p.named(glyph, Point::new(cx, cy), if id == self.ids.play { 20.0 } else { 18.0 }, Color::new(ink.r, ink.g, ink.b, alpha), None)
            })
        };
        key(p, self.ids.shuffle, "shuffle", left + shuffle / 2.0, shuffle, media.can_shuffle, media.shuffling, false)?;
        let reach = big / 2.0 + gap + small / 2.0;
        key(p, self.ids.previous, "previous", mid - reach, small, media.can_previous, false, true)?;
        key(p, self.ids.next, "next", mid + reach, small, media.can_next, false, true)?;
        key(p, self.ids.play, if media.playing { "pause" } else { "play" }, mid, big, media.can_play, false, true)
    }
}

/// `MediaWave.Shape`: the filled wave over the elapsed part, from `left` along `length`, resting on `baseline`.
#[allow(clippy::too_many_arguments)]
fn wave_shape(p: &mut Painter<'_, '_>, left: f32, length: f64, baseline: f64, amplitude: f64, phase: f64, layer: i32, tint: Color) -> WinResult<()> {
    let dc = &mut p.dc;
    let samples = 16.max(64.min((length / 20.0).ceil() as i32));
    let step = 1.0 / f64::from(samples);
    let v = |x: f64, y: f64| Vector2 { X: x as f32, Y: y as f32 };
    // SAFETY: a path built and filled on the live context's factory.
    unsafe {
        let path = dc.factory.CreatePathGeometry()?;
        let sink = path.Open()?;
        let (_, mut previous_slope) = wave_height(0.0, phase, layer);
        let mut previous = (f64::from(left), baseline);
        sink.BeginFigure(v(previous.0, previous.1), D2D1_FIGURE_BEGIN_FILLED);
        for i in 1..=samples {
            let t = f64::from(i) * step;
            let (level, slope) = wave_height(t, phase, layer);
            let next = (f64::from(left) + length * t, baseline - amplitude * level);
            let first_y = (previous.1 - amplitude * previous_slope * step / 3.0).clamp(baseline - amplitude, baseline);
            let second_y = (next.1 + amplitude * slope * step / 3.0).clamp(baseline - amplitude, baseline);
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: v(previous.0 + length * step / 3.0, first_y),
                point2: v(next.0 - length * step / 3.0, second_y),
                point3: v(next.0, next.1),
            });
            previous = next;
            previous_slope = slope;
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        let brush = dc.paint_cache.brush(dc.ctx, dc.generation, tint)?;
        dc.ctx.FillGeometry(&path, &brush, None);
    }
    Ok(())
}

/// The cover as a bitmap of `ctx`.
fn bitmap_of(ctx: &ID2D1DeviceContext, cover: &CoverPixels) -> Option<ID2D1Bitmap> {
    use windows::Win32::Graphics::Direct2D::Common::{D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT};
    use windows::Win32::Graphics::Direct2D::D2D1_BITMAP_PROPERTIES1;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    // SAFETY: `pixels` holds width*height premultiplied BGRA pixels, stride width*4.
    unsafe { ctx.CreateBitmap(D2D_SIZE_U { width: cover.width, height: cover.height }, Some(cover.pixels.as_ptr().cast()), cover.width * 4, &props) }.ok().and_then(|b| b.cast().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_palette_darkens_until_white_reads_and_stretches_the_progress() {
        let pink = Palette::from_dominant([210, 38, 144]);
        assert!(contrast([244, 248, 245], on_white(pink.tone, 220)) >= 5.4);
        assert_eq!(pink.progress, [255, 32, 169], "stretched to full range");
        assert_eq!(Palette::from_dominant([100, 104, 110]).progress, [99, 83, 255], "a grey takes the default violet");
        // A solid pink cover reads as its pink.
        let pixels: Vec<u8> = std::iter::repeat_n([144u8, 38, 210, 255], 16 * 16).flatten().collect();
        let read = Palette::read(&CoverPixels { width: 16, height: 16, pixels });
        assert_eq!(read, pink);
        assert_eq!(clock(214.0), "3:34");
        assert_eq!(clock(3725.0), "1:02:05");
    }
}
