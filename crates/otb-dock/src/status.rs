//! The status pill at rest (`Dock::DrawStatus`, `native/src/dock/Dock.cpp:904-1023`): the tray key, Wi-Fi and
//! volume, the battery pill, the input-language letter, the show-desktop strip, the clock and the notification
//! badge. The values come from the caller; the services that feed them, the pinned tray pictures, the shortcut
//! keys (`extras`) and the duo status come in later slices.

use otb_core::{Color, Point, Rect};
use otb_theme::{DrawCtx, WifiMark};
use otb_widgets::battery_pill::draw_battery_pill;
use otb_widgets::text::{TextAlign, TextFormatCache, draw_text};
use otb_gfx::ButtonPress;
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1,
    ID2D1DeviceContext, ID2D1Geometry,
};
use windows_numerics::Matrix3x2;
use windows::Win32::Graphics::DirectWrite::{DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_RANGE, IDWriteFactory, IDWriteTextLayout};
use windows::core::{Interface, Result as WinResult};

use crate::input::DockMotion;
use crate::layout::{ClockMode, DockLayout, Edge, HEIGHT, StatusHit, TRAY_WIDTH, TRAY_X};
use crate::paint::{DockIcons, ellipse, in_glyph_space, ink, rect, rounded};

const SEMIBOLD: u32 = 600;
const BOLD: u32 = 700;

/// What the status pill shows.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusScene {
    /// `None` when there is no Wi-Fi adapter.
    pub wifi: Option<(bool, WifiMark)>,
    pub volume: i32,
    pub muted: bool,
    pub battery: Option<i32>,
    pub charger: bool,
    pub time: String,
    pub date: String,
    pub clock_mode: ClockMode,
    /// 한 / A, empty for none.
    pub input_label: String,
    pub notices: u32,
}

impl Default for StatusScene {
    fn default() -> Self {
        Self {
            wifi: None,
            volume: 50,
            muted: false,
            battery: None,
            charger: false,
            time: String::new(),
            date: String::new(),
            clock_mode: ClockMode::Both,
            input_label: String::new(),
            notices: 0,
        }
    }
}

/// Wi-Fi bars for a signal quality (`Dock.cpp:950-951`): unknown shows full.
pub fn wifi_bars(signal: Option<u8>) -> i32 {
    match signal {
        None => 3,
        Some(s) if s >= 75 => 3,
        Some(s) if s >= 40 => 2,
        Some(s) if s > 0 => 1,
        Some(_) => 0,
    }
}

/// The local time ("tt h:mm[:ss]") and date ("yyyy-MM-dd") in the user's locale (`Dock.cpp:992-996`).
pub fn clock_text(seconds: bool) -> (String, String) {
    use windows::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, TIME_FORMAT_FLAGS};
    use windows::Win32::System::SystemInformation::GetLocalTime;
    use windows::core::{PCWSTR, w};
    let mut time = [0u16; 32];
    let mut date = [0u16; 32];
    // SAFETY: fixed buffers sized for the call; null locale is the user default.
    let (t, d) = unsafe {
        let now = GetLocalTime();
        let pattern = if seconds { w!("tt h:mm:ss") } else { w!("tt h:mm") };
        let t = GetTimeFormatEx(PCWSTR::null(), TIME_FORMAT_FLAGS(0), Some(&now), pattern, Some(&mut time));
        let d = GetDateFormatEx(PCWSTR::null(), Default::default(), Some(&now), w!("yyyy-MM-dd"), Some(&mut date), None);
        (t, d)
    };
    let text = |buf: &[u16], n: i32| String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize]);
    (text(&time, t), text(&date, d))
}

const UP: &str = "M5,15 L12,8 19,15";
const WAVES: [&str; 3] = ["M7.2,15.1 C8.9,13.4 11.1,13.4 12.8,15.1", "M4.3,11.9 C7.6,8.7 12.4,8.7 15.7,11.9", "M1.4,8.7 C6.2,3.9 13.8,3.9 18.6,8.7"];
const CROSS: &str = "M18,15 L22,19 M22,15 L18,19";
const SENT: &str = "M18.5,22 L18.5,16 M16.8,17.7 L18.5,16 20.2,17.7";
const RECEIVED: &str = "M22.5,16 L22.5,22 M20.8,20.3 L22.5,22 24.2,20.3";
const SPEAKER: &str = "M3,9 L7,9 12,5 12,19 7,15 3,15 Z";
const MUTE: &str = "M16,9 L22,15 M22,9 L16,15";
const NEAR_WAVE: &str = "M15.5,8 Q19.5,12 15.5,16";
const FAR_WAVE: &str = "M18.5,4.5 Q25,12 18.5,19.5";

/// One path glyph drawn in the current (glyph-space) transform: stroked at `width`, or filled when `width` is 0.
pub(crate) fn path(dc: &mut DrawCtx<'_>, icons: &mut DockIcons, svg: &'static str, colour: Color, width: f32) -> WinResult<()> {
    let geometry: ID2D1Geometry = icons.glyphs.get_or_build_for(dc.factory, dc.generation, svg)?.cast()?;
    let brush = dc.paint_cache.brush(dc.ctx, dc.generation, colour)?;
    let stroke = icons.stroke(dc)?;
    // SAFETY: draws on the live context inside `Surface::draw`.
    unsafe {
        if width > 0.0 {
            dc.ctx.DrawGeometry(&geometry, &brush, width, Some(&stroke));
        } else {
            dc.ctx.FillGeometry(&geometry, &brush, None);
        }
    }
    Ok(())
}

pub(crate) fn formats<'a>(icons: &'a mut DockIcons, write: &IDWriteFactory) -> &'a mut TextFormatCache {
    icons.formats.get_or_insert_with(|| TextFormatCache::new(write))
}

pub(crate) fn draw_wifi(dc: &mut DrawCtx<'_>, icons: &mut DockIcons, write: &IDWriteFactory, at: (Point, f32), dark: bool, connected: bool, mark: WifiMark) -> WinResult<()> {
    let (at, size) = at;
    let base = if connected { 1.0 } else { 0.55 };
    let badge = connected && (4..=7).contains(&mark.generation);
    let traffic = if connected { mark.traffic } else { -1 };
    let bars = if connected { mark.bars } else { 0 };
    let ctx = dc.ctx;
    in_glyph_space(ctx, at, size, || -> WinResult<()> {
        // Without a badge or arrows the fan sits 1.5 to the right, centred in its 22 box.
        let shift = if !badge && traffic < 0 { 1.5 } else { 0.0 };
        in_glyph_space(ctx, Point::new(12.0 + shift, 12.0), 24.0, || -> WinResult<()> {
            for (i, wave) in WAVES.iter().enumerate() {
                path(dc, icons, wave, ink(dark, base * if bars > i as i32 { 1.0 } else { 0.2 }), 2.0)?;
            }
            let dot = dc.paint_cache.brush(ctx, dc.generation, ink(dark, base))?;
            // SAFETY: fill on the live context.
            unsafe { ctx.FillEllipse(&ellipse(10.0, 18.9, 1.35), &dot) };
            Ok(())
        })?;
        if badge {
            let format = formats(icons, write).message(write, 7.4, BOLD, TextAlign::Leading, true)?;
            draw_text(ctx, dc.paint_cache, dc.generation, &mark.generation.to_string(), &format, Rect::from_ltrb(19.0, 0.2, 40.0, 20.0), ink(dark, base))?;
        }
        if traffic >= 0 {
            path(dc, icons, SENT, ink(dark, if traffic & 1 != 0 { 1.0 } else { 0.38 }), 1.25)?;
            path(dc, icons, RECEIVED, ink(dark, if traffic & 2 != 0 { 1.0 } else { 0.38 }), 1.25)?;
        }
        if !connected {
            path(dc, icons, CROSS, ink(dark, base), 1.8)?;
        }
        Ok(())
    })
}

pub(crate) fn draw_volume(dc: &mut DrawCtx<'_>, icons: &mut DockIcons, at: (Point, f32), dark: bool, volume: i32, muted: bool) -> WinResult<()> {
    let colour = ink(dark, 1.0);
    in_glyph_space(dc.ctx, at.0, at.1, || -> WinResult<()> {
        path(dc, icons, SPEAKER, colour, 0.0)?;
        path(dc, icons, SPEAKER, colour, 0.6)?;
        if muted || volume <= 0 {
            return path(dc, icons, MUTE, colour, 1.8);
        }
        path(dc, icons, NEAR_WAVE, colour, 1.8)?;
        if volume > 33 {
            path(dc, icons, FAR_WAVE, colour, 1.8)?;
        }
        Ok(())
    })
}

/// Runs `body` scaled about `centre` and faded by a pressed or hovered status button (`Motion.Button`).
fn part(ctx: &ID2D1DeviceContext, press: Option<&ButtonPress>, centre: Point, body: impl FnOnce() -> WinResult<()>) -> WinResult<()> {
    let Some(press) = press.filter(|p| !p.at_rest()) else {
        return body();
    };
    let s = press.scale.value;
    let about = Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: centre.x * (1.0 - s), M32: centre.y * (1.0 - s) };
    let params = D2D1_LAYER_PARAMETERS1 {
        contentBounds: rect(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::INFINITY, f32::INFINITY),
        geometricMask: std::mem::ManuallyDrop::new(None),
        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        maskTransform: Matrix3x2::identity(),
        opacity: press.opacity.value,
        opacityBrush: std::mem::ManuallyDrop::new(None),
        layerOptions: D2D1_LAYER_OPTIONS1_NONE,
    };
    // SAFETY: the layer and transform are popped/restored on the same context before returning.
    unsafe {
        let mut before = Matrix3x2::identity();
        ctx.GetTransform(&mut before);
        ctx.SetTransform(&(about * before));
        ctx.PushLayer(&params, None);
        let out = body();
        ctx.PopLayer();
        ctx.SetTransform(&before);
        out
    }
}

/// The status pill's contents on its plate.
pub fn draw_status(
    dc: &mut DrawCtx<'_>,
    write: &IDWriteFactory,
    layout: &DockLayout,
    scene: &StatusScene,
    dark: bool,
    icons: &mut DockIcons,
    motion: &DockMotion,
) -> WinResult<()> {
    icons.bind(dc.generation);
    if layout.vertical {
        return draw_side_status(dc, write, layout, scene, dark, icons, motion);
    }
    let ctx = dc.ctx;
    let middle = HEIGHT / 2.0;
    let tray_x = TRAY_X + layout.lead;
    let tray_cx = tray_x + TRAY_WIDTH / 2.0;
    part(ctx, motion.status_press(StatusHit::Tray), Point::new(tray_cx, middle), || {
        in_glyph_space(ctx, Point::new(tray_cx, middle), 15.0, || path(dc, icons, UP, ink(dark, 1.0), 1.8))
    })?;
    // ponytail: pinned tray pictures (`PinnedTrayView::Draw`) join with the tray capture wiring.

    // Quick settings: Wi-Fi 22 (margin 2 | 10) and volume 19 side by side, centred in their column.
    let quick_width = layout.input_x - layout.quick_x;
    let left = layout.quick_x + (quick_width - (2.0 + 22.0 + 10.0 + 19.0)) / 2.0;
    part(ctx, motion.status_press(StatusHit::Quick), Point::new(layout.quick_x + quick_width / 2.0, middle), || {
        if let Some((connected, mark)) = scene.wifi {
            draw_wifi(dc, icons, write, (Point::new(left + 13.0, middle), 22.0), dark, connected, mark)?;
        }
        draw_volume(dc, icons, (Point::new(left + 2.0 + 22.0 + 10.0 + 9.5, middle), 19.0), dark, scene.volume, scene.muted)
    })?;

    if layout.power_width > 0.0 {
        let cx = layout.power_x + layout.power_width / 2.0;
        let half = if scene.battery.is_none() { 35.0 } else { 26.0 };
        let at = Rect::from_ltrb(cx - half, middle - 11.5, cx + half, middle + 11.5);
        let formats = icons.formats.get_or_insert_with(|| TextFormatCache::new(write));
        part(ctx, motion.status_press(StatusHit::Power), Point::new(cx, middle), || draw_battery_pill(dc, write, formats, at, scene.battery, scene.charger, !dark, None, None))?;
    }

    if layout.input_width > 0.0 && !scene.input_label.is_empty() {
        let size = if scene.input_label.chars().count() > 1 { 10.5 } else { 13.0 };
        let format = formats(icons, write).message(write, size, SEMIBOLD, TextAlign::Center, false)?;
        let at = Rect::from_ltrb(layout.input_x, 0.0, layout.input_x + layout.input_width, HEIGHT);
        part(ctx, motion.status_press(StatusHit::Input), Point::new(layout.input_x + layout.input_width / 2.0, middle), || {
            draw_text(ctx, dc.paint_cache, dc.generation, &scene.input_label, &format, at, ink(dark, 1.0))
        })?;
    }

    if layout.strip_width > 0.0 {
        let x = layout.clock_x + layout.clock_width + 3.0;
        let faint = dc.paint_cache.brush(dc.ctx, dc.generation, ink(dark, 0.35))?;
        part(ctx, motion.status_press(StatusHit::DesktopStrip), Point::new(x, middle), || {
            // SAFETY: fill on the live context.
            unsafe { ctx.FillRectangle(&rect(x, middle - 10.0, x + 1.0, middle + 10.0), &faint) };
            Ok(())
        })?;
    }

    part(ctx, motion.status_press(StatusHit::Clock), Point::new(layout.clock_x + layout.clock_width / 2.0, middle), || draw_clock(dc, write, layout, scene, dark, icons))?;

    if scene.notices > 0 {
        let wide = scene.notices > 9;
        let w = if wide { 20.0 } else { 15.0 };
        let right = layout.clock_x + layout.clock_width;
        let red = dc.paint_cache.brush(dc.ctx, dc.generation, Color::from_rgba8(0xEF, 0x4C, 0x4C, 255))?;
        // SAFETY: fill on the live context.
        unsafe { dc.ctx.FillRoundedRectangle(&rounded(rect(right - w, 2.0, right, 17.0), 7.5), &red) };
        let count = if wide { "9+".to_owned() } else { scene.notices.to_string() };
        let format = formats(icons, write).message(write, 9.0, BOLD, TextAlign::Center, false)?;
        draw_text(dc.ctx, dc.paint_cache, dc.generation, &count, &format, Rect::from_ltrb(right - w, 2.0, right, 17.0), Color::WHITE)?;
    }
    Ok(())
}

/// The status column of a vertical dock (`Dock::DrawSideStatus`): tray key turned toward the screen, Wi-Fi and volume
/// side by side, a 40x18 battery pill, the clock stacked in small type ("tt / h:mm / MM-dd") and the badge.
fn draw_side_status(dc: &mut DrawCtx<'_>, write: &IDWriteFactory, layout: &DockLayout, scene: &StatusScene, dark: bool, icons: &mut DockIcons, motion: &DockMotion) -> WinResult<()> {
    let ctx = dc.ctx;
    let centre = HEIGHT / 2.0;
    part(ctx, motion.status_press(StatusHit::Tray), Point::new(centre, 13.0), || {
        // The arrow points into the screen: right from the left edge, left from the right edge.
        let turn = if layout.edge == Edge::Left { 90.0f32 } else { -90.0 }.to_radians();
        let (sin, cos) = turn.sin_cos();
        let (cx, cy) = (centre, 13.0);
        let rotate = Matrix3x2 { M11: cos, M12: sin, M21: -sin, M22: cos, M31: cx - cx * cos + cy * sin, M32: cy - cx * sin - cy * cos };
        let mut before = Matrix3x2::identity();
        // SAFETY: the transform is restored on the same context before returning.
        unsafe {
            ctx.GetTransform(&mut before);
            ctx.SetTransform(&(rotate * before));
        }
        let out = in_glyph_space(ctx, Point::new(cx, cy), 14.0, || path(dc, icons, UP, ink(dark, 1.0), 1.8));
        // SAFETY: restores the transform saved above.
        unsafe { ctx.SetTransform(&before) };
        out
    })?;
    let quick = 41.0 + layout.pinned_tray;
    part(ctx, motion.status_press(StatusHit::Quick), Point::new(centre, quick), || {
        if let Some((connected, mark)) = scene.wifi {
            draw_wifi(dc, icons, write, (Point::new(12.0, quick), 18.0), dark, connected, mark)?;
        }
        draw_volume(dc, icons, (Point::new(32.0, quick), 16.0), dark, scene.volume, scene.muted)
    })?;
    if layout.power_width > 0.0 {
        let at = Rect::from_ltrb(2.0, layout.power_x + 2.0, 42.0, layout.power_x + 20.0);
        let formats = icons.formats.get_or_insert_with(|| TextFormatCache::new(write));
        part(ctx, motion.status_press(StatusHit::Power), Point::new(centre, layout.power_x + 11.0), || {
            draw_battery_pill(dc, write, formats, at, scene.battery, scene.charger, !dark, None, None)
        })?;
    }
    part(ctx, motion.status_press(StatusHit::Clock), Point::new(centre, layout.clock_x + layout.clock_width / 2.0), || draw_clock(dc, write, layout, scene, dark, icons))?;
    if scene.notices > 0 {
        let badge = Rect::from_ltrb(29.0, layout.clock_x, 43.0, layout.clock_x + 14.0);
        let red = dc.paint_cache.brush(dc.ctx, dc.generation, Color::from_rgba8(0xEF, 0x4C, 0x4C, 255))?;
        // SAFETY: fill on the live context.
        unsafe { dc.ctx.FillRoundedRectangle(&rounded(rect(badge.left, badge.top, badge.right, badge.bottom), 7.0), &red) };
        let count = if scene.notices > 9 { "9+".to_owned() } else { scene.notices.to_string() };
        let format = formats(icons, write).message(write, 8.0, BOLD, TextAlign::Center, false)?;
        draw_text(dc.ctx, dc.paint_cache, dc.generation, &count, &format, badge, Color::WHITE)?;
    }
    Ok(())
}

/// The side clock's text from the bottom clock's ("tt h:mm[:ss]", "yyyy-MM-dd"): "tt\nh:mm[:ss]" and "MM-dd"
/// (`DockSides.cpp:181-183`).
pub fn side_clock_text(mode: ClockMode, time: &str, date: &str) -> String {
    // No AM/PM marker in the locale (" 14:08"): no empty first line.
    let time = match time.split_once(' ') {
        Some((marker, clock)) if !marker.trim().is_empty() => format!("{marker}\n{clock}"),
        _ => time.trim().to_owned(),
    };
    let date = date.get(date.len().saturating_sub(5)..).unwrap_or(date);
    match mode {
        ClockMode::TimeOnly => time,
        ClockMode::DateOnly => date.to_owned(),
        ClockMode::Both => format!("{time}\n{date}"),
    }
}

/// The clock's text layout and what it was built from; rebuilt only when one of them changes.
pub(crate) struct ClockLayout {
    time: String,
    date: String,
    mode: ClockMode,
    width: f32,
    /// Built for the side column's stacked clock.
    vertical: bool,
    layout: IDWriteTextLayout,
}

impl ClockLayout {
    fn matches(&self, scene: &StatusScene, width: f32, vertical: bool) -> bool {
        self.mode == scene.clock_mode && self.width == width && self.vertical == vertical && self.time == scene.time && self.date == scene.date
    }
}

/// Time 12.5 semibold over the date 10.5 normal, centred together; or one of them alone (`DockClockMode`).
fn draw_clock(dc: &mut DrawCtx<'_>, write: &IDWriteFactory, layout: &DockLayout, scene: &StatusScene, dark: bool, icons: &mut DockIcons) -> WinResult<()> {
    let width = layout.clock_width;
    let vertical = layout.vertical;
    if vertical && !icons.clock.as_ref().is_some_and(|c| c.matches(scene, width, true)) {
        let wide: Vec<u16> = side_clock_text(scene.clock_mode, &scene.time, &scene.date).encode_utf16().collect();
        let format = formats(icons, write).message(write, 8.5, 400, TextAlign::Center, false)?;
        // SAFETY: DirectWrite layout over a local buffer.
        let built = unsafe { write.CreateTextLayout(&wide, &format, 42.0, width)? };
        icons.clock = Some(ClockLayout { time: scene.time.clone(), date: scene.date.clone(), mode: scene.clock_mode, width, vertical, layout: built });
    }
    if !icons.clock.as_ref().is_some_and(|c| c.matches(scene, width, vertical)) {
        let text = match scene.clock_mode {
            ClockMode::TimeOnly => scene.time.clone(),
            ClockMode::DateOnly => scene.date.clone(),
            ClockMode::Both => format!("{}\n{}", scene.time, scene.date),
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        let format = formats(icons, write).message(write, 12.5, SEMIBOLD, TextAlign::Center, false)?;
        // SAFETY: DirectWrite layout over a local buffer.
        let built = unsafe {
            let built = write.CreateTextLayout(&wide, &format, width, HEIGHT)?;
            if scene.clock_mode != ClockMode::TimeOnly {
                let start = if scene.clock_mode == ClockMode::DateOnly { 0 } else { scene.time.encode_utf16().count() as u32 + 1 };
                let range = DWRITE_TEXT_RANGE { startPosition: start, length: scene.date.encode_utf16().count() as u32 };
                built.SetFontSize(10.5, range)?;
                built.SetFontWeight(DWRITE_FONT_WEIGHT_NORMAL, range)?;
            }
            built
        };
        icons.clock = Some(ClockLayout { time: scene.time.clone(), date: scene.date.clone(), mode: scene.clock_mode, width, vertical, layout: built });
    }
    let Some(clock) = &icons.clock else {
        return Ok(());
    };
    let brush = dc.paint_cache.brush(dc.ctx, dc.generation, ink(dark, 1.0))?;
    let origin = if vertical { windows_numerics::Vector2 { X: 1.0, Y: layout.clock_x } } else { windows_numerics::Vector2 { X: layout.clock_x, Y: 0.0 } };
    // SAFETY: draws the cached layout on the live context.
    unsafe { dc.ctx.DrawTextLayout(origin, &clock.layout, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE) };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wifi_bars_follow_signal_steps_and_clock_text_is_formatted() {
        assert_eq!([None, Some(90), Some(75), Some(60), Some(40), Some(10), Some(0)].map(wifi_bars), [3, 3, 3, 2, 2, 1, 0]);
        let (time, date) = clock_text(false);
        assert!(time.contains(':'), "{time}");
        assert_eq!(date.len(), 10, "{date}");
        assert!(clock_text(true).0.matches(':').count() == 2);
        assert_eq!(side_clock_text(ClockMode::Both, "오후 3:07", "2026-12-11"), "오후\n3:07\n12-11");
        assert_eq!(side_clock_text(ClockMode::TimeOnly, "PM 3:07:09", "2026-12-11"), "PM\n3:07:09");
        assert_eq!(side_clock_text(ClockMode::DateOnly, "PM 3:07", "2026-12-11"), "12-11");
        assert_eq!(side_clock_text(ClockMode::Both, " 14:08", "2026-12-11"), "14:08\n12-11", "no AM/PM marker");
        assert_eq!(side_clock_text(ClockMode::TimeOnly, " 14:08:09", "2026-12-11"), "14:08:09");
    }
}
