//! The named line glyphs (`native/src/ui/Glyphs.cpp` `glyphs::Draw`, the C# Paint.Icon set): drawn on a 24-unit
//! grid scaled to `size - 2` about `center`, 1.8 strokes with round caps and joins. Path strings go through the
//! caller's [`GlyphPathCache`], so a repaint builds no geometry. ponytail: the Wi-Fi generation number badge (a
//! DirectWrite label) is left out; the bars and traffic arrows are drawn.

use std::f32::consts::PI;
use std::sync::OnceLock;

use otb_core::{Color, Point};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{
    D2D1_CAP_STYLE_ROUND, D2D1_ELLIPSE, D2D1_LINE_JOIN_ROUND, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES1, ID2D1Brush, ID2D1Factory1, ID2D1Geometry,
    ID2D1StrokeStyle,
};
use windows::core::{Interface, Result as WinResult};
use windows_numerics::{Matrix3x2, Vector2};

use crate::{DrawCtx, GlyphPathCache, WifiMark};

thread_local! {
    static ROUND: std::cell::RefCell<Option<(usize, ID2D1StrokeStyle)>> = const { std::cell::RefCell::new(None) };
}

fn round(factory: &ID2D1Factory1) -> Option<ID2D1StrokeStyle> {
    ROUND.with(|r| {
        let key = factory.as_raw() as usize;
        if let Some((k, s)) = &*r.borrow()
            && *k == key
        {
            return Some(s.clone());
        }
        let props = D2D1_STROKE_STYLE_PROPERTIES1 {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            dashCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            ..Default::default()
        };
        // SAFETY: a stroke style from the live factory.
        let made: ID2D1StrokeStyle = unsafe { factory.CreateStrokeStyle(&props, None) }.ok()?.cast().ok()?;
        *r.borrow_mut() = Some((key, made.clone()));
        Some(made)
    })
}

/// The settings gear (`Gear(8, 3.5)`, `Gear(6, 4.2)`): teeth on radii 8.3 / 10.6 and a round hole, drawn the other
/// way round so the hole stays open under the non-zero fill.
fn gear(teeth: usize, hole: f32) -> String {
    let mut path = String::new();
    for i in 0..teeth * 6 {
        let angle = i as f32 / (teeth * 6) as f32 * 2.0 * PI - PI / 2.0;
        let radius = if i % 6 == 0 || i % 6 == 5 { 8.3 } else { 10.6 };
        path += &format!("{}{:.3},{:.3} ", if i == 0 { "M" } else { "L" }, 12.0 + radius * angle.cos(), 12.0 + radius * angle.sin());
    }
    path += &format!("Z M{a},12 A{h},{h} 0 0 0 {b},12 A{h},{h} 0 0 0 {a},12 Z", a = 12.0 + hole, b = 12.0 - hole, h = hole);
    path
}

fn leaked(cell: &'static OnceLock<&'static str>, make: impl FnOnce() -> String) -> &'static str {
    cell.get_or_init(|| Box::leak(make().into_boxed_str()))
}

const PREFERENCE_ICONS: &[(&str, &str)] = &[
    ("blur", "M4,5 L4,19 M9,3 L9,21 M14,5 L14,19 M19,8 L19,16"),
    ("charge-motion", "M14,1 L6,13 12,13 10,23 19,10 13,10 Z M3,6 L1,10 M21,14 L23,18"),
    ("hover", "M4,2 L4,19 9,14 13,22 17,20 13,12 21,11 Z"),
    ("running-dots", "M3,3 L21,3 21,17 3,17 Z M6,21 L7,21 M11,21 L12,21 M16,21 L17,21"),
    ("seconds", "M12,2 A10,10 0 1 1 11.9,2 M12,5 L12,12 17,16 M12,2 L12,3"),
    ("notification-popups", "M2,4 L22,4 22,18 14,18 9,22 9,18 2,18 Z M6,9 L18,9 M6,13 L14,13"),
    ("buds-popup", "M3,5 C3,1 9,1 9,5 L9,13 6,17 6,9 M15,5 C15,1 21,1 21,5 L21,13 18,17 18,9 M9,21 L15,21"),
    ("dock-theme", "M12,2 A10,10 0 1 1 11.9,2 M12,2 L12,22 M3,8 L9,8 M2,12 L9,12 M3,16 L9,16"),
    ("solid-dock", "M3,4 L21,4 21,20 3,20 Z M4,5 L20,19 M9,5 L20,14 M4,10 L14,20"),
    ("duo", "M4,17 A9,9 0 1 1 20,17 M8,12 Q12,8 16,12 M10,15 Q12,13 14,15 M8,21 L8.2,21 M12,22 L12.2,22 M16,21 L16.2,21"),
    ("numbers", "M9,2 L5,22 M18,2 L14,22 M3,8 L22,8 M1,16 L20,16"),
    ("window-drop", "M2,4 L22,4 22,21 2,21 Z M12,4 L12,21 M5,10 L8,13 5,16 M19,10 L16,13 19,16"),
    ("cover", "M2,2 L22,2 22,22 2,22 Z M5,18 L10,11 14,15 18,9 21,14 M7,6 A1,1 0 1 1 6.9,6"),
    ("charge-sound", "M9,1 L3,12 8,12 6,22 15,9 10,9 Z M17,8 Q22,12 17,16 M19,4 Q27,12 19,20"),
    ("emergency-exit", "M10,2 L3,2 3,22 10,22 M9,12 L23,12 M18,7 L23,12 18,17"),
    ("native-start", "M2,5 L22,5 22,20 2,20 Z M8,9 L12,9 12,13 8,13 Z M14,9 L18,9 18,13 14,13 Z M8,16 L18,16"),
    ("native-search", "M10,3 A7,7 0 1 1 9.9,3 M15,15 L22,22 M6,7 L13,7 M6,11 L13,11"),
    ("native-switcher", "M2,7 L17,7 17,22 2,22 Z M7,2 L22,2 22,17 M7,12 L12,12 M10,10 L12,12 10,14"),
    ("native-center", "M2,3 L22,3 22,21 2,21 Z M8,3 L8,21 M12,8 L19,8 M12,12 L19,12 M12,16 L16,16"),
    ("native-quick", "M3,3 L9,3 9,9 3,9 Z M15,3 L21,3 21,9 15,9 Z M3,15 L9,15 9,21 3,21 Z M18,14 L18,22 M14,18 L22,18"),
    ("native-button", "M3,3 L10,3 10,10 3,10 Z M14,3 L21,3 21,10 14,10 Z M3,14 L10,14 10,21 3,21 Z M15,14 L15,22 18,19 22,19 Z"),
    ("notification-sync", "M6,16 L6,9 A6,6 0 0 1 18,9 L18,16 21,18 3,18 Z M9,21 Q12,24 15,21 M1,9 L1,13 M23,9 L23,13"),
];

struct Pen<'p, 'a> {
    dc: &'p mut DrawCtx<'a>,
    cache: &'p mut GlyphPathCache,
    color: Color,
    brush: ID2D1Brush,
    round: Option<ID2D1StrokeStyle>,
}

fn v(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

fn r(l: f32, t: f32, rr: f32, b: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: l, top: t, right: rr, bottom: b }
}

impl Pen<'_, '_> {
    /// The brush at a fraction of the colour's opacity (the Wi-Fi bars).
    fn faded(&mut self, k: f32) -> WinResult<()> {
        let c = Color::new(self.color.r, self.color.g, self.color.b, self.color.a * k);
        self.brush = self.dc.paint_cache.brush(self.dc.ctx, self.dc.generation, c)?.cast()?;
        Ok(())
    }

    fn line(&self, x: f32, y: f32, a: f32, b: f32) {
        self.line_w(x, y, a, b, 1.8);
    }

    fn line_w(&self, x: f32, y: f32, a: f32, b: f32, w: f32) {
        // SAFETY: draws on the live context.
        unsafe { self.dc.ctx.DrawLine(v(x, y), v(a, b), &self.brush, w, self.round.as_ref()) };
    }

    fn path(&mut self, svg: &'static str) -> WinResult<ID2D1Geometry> {
        self.cache.get_or_build_for(self.dc.factory, self.dc.generation, svg)?.cast()
    }

    fn stroke(&mut self, svg: &'static str) -> WinResult<()> {
        self.stroke_w(svg, 1.8)
    }

    fn stroke_w(&mut self, svg: &'static str, w: f32) -> WinResult<()> {
        let g = self.path(svg)?;
        // SAFETY: draws on the live context.
        unsafe { self.dc.ctx.DrawGeometry(&g, &self.brush, w, self.round.as_ref()) };
        Ok(())
    }

    fn fill(&mut self, svg: &'static str) -> WinResult<()> {
        let g = self.path(svg)?;
        // SAFETY: draws on the live context.
        unsafe { self.dc.ctx.FillGeometry(&g, &self.brush, None) };
        Ok(())
    }

    fn dot(&self, x: f32, y: f32, radius: f32) {
        // SAFETY: draws on the live context.
        unsafe { self.dc.ctx.FillEllipse(&D2D1_ELLIPSE { point: v(x, y), radiusX: radius, radiusY: radius }, &self.brush) };
    }

    fn ring(&self, x: f32, y: f32, radius: f32) {
        // SAFETY: draws on the live context.
        unsafe { self.dc.ctx.DrawEllipse(&D2D1_ELLIPSE { point: v(x, y), radiusX: radius, radiusY: radius }, &self.brush, 1.8, self.round.as_ref()) };
    }

    fn frame(&self, l: f32, t: f32, rr: f32, b: f32, corner: f32) {
        self.frame_w(l, t, rr, b, corner, 1.8);
    }

    fn frame_w(&self, l: f32, t: f32, rr: f32, b: f32, corner: f32, w: f32) {
        // SAFETY: draws on the live context.
        unsafe { self.dc.ctx.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r(l, t, rr, b), radiusX: corner, radiusY: corner }, &self.brush, w, self.round.as_ref()) };
    }

    fn block(&self, l: f32, t: f32, rr: f32, b: f32, corner: f32) {
        // SAFETY: draws on the live context.
        unsafe { self.dc.ctx.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r(l, t, rr, b), radiusX: corner, radiusY: corner }, &self.brush) };
    }
}

/// Draws glyph `kind`; false when the name is not one of them (nothing drawn).
pub fn draw_named_glyph(dc: &mut DrawCtx<'_>, cache: &mut GlyphPathCache, kind: &str, color: Color, center: Point, size: f32, wifi: Option<WifiMark>) -> WinResult<bool> {
    let s = size - 2.0;
    if s <= 0.0 {
        return Ok(true);
    }
    let mut outer = Matrix3x2::identity();
    // SAFETY: reads the live context's transform; restored below.
    unsafe { dc.ctx.GetTransform(&mut outer) };
    let k = s / 24.0;
    let local = Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: center.x - s / 2.0, M32: center.y - s / 2.0 };
    // SAFETY: as above.
    unsafe { dc.ctx.SetTransform(&(local * outer)) };
    let brush: ID2D1Brush = dc.paint_cache.brush(dc.ctx, dc.generation, color)?.cast()?;
    let round = round(dc.factory);
    let mut pen = Pen { dc, cache, color, brush, round };
    let drawn = draw(&mut pen, kind, wifi);
    // SAFETY: restores the transform read above.
    unsafe { pen.dc.ctx.SetTransform(&outer) };
    drawn
}

fn draw(p: &mut Pen<'_, '_>, kind: &str, wifi: Option<WifiMark>) -> WinResult<bool> {
    static GEAR8: OnceLock<&'static str> = OnceLock::new();
    static GEAR6: OnceLock<&'static str> = OnceLock::new();
    match kind {
        "wifi" | "wifi-off" | "wifi-disconnected" => {
            let mark = wifi.unwrap_or_default();
            let bars = if kind == "wifi" { mark.bars } else { 0 };
            let traffic = if kind == "wifi" { mark.traffic } else { -1 };
            let mut grid = Matrix3x2::identity();
            // SAFETY: shifts the glyph grid 1.5 right when there is nothing beside the waves; restored below.
            unsafe {
                p.dc.ctx.GetTransform(&mut grid);
                if traffic < 0 {
                    p.dc.ctx.SetTransform(&(Matrix3x2::translation(1.5, 0.0) * grid));
                }
            }
            let waves = ["M7.2,15.1 C8.9,13.4 11.1,13.4 12.8,15.1", "M4.3,11.9 C7.6,8.7 12.4,8.7 15.7,11.9", "M1.4,8.7 C6.2,3.9 13.8,3.9 18.6,8.7"];
            for (i, wave) in waves.iter().enumerate() {
                p.faded(if bars > i as i32 { 1.0 } else { 0.2 })?;
                p.stroke_w(wave, 2.0)?;
            }
            p.faded(1.0)?;
            p.dot(10.0, 18.9, 1.35);
            // SAFETY: back to the glyph grid.
            unsafe { p.dc.ctx.SetTransform(&grid) };
            if traffic >= 0 {
                p.faded(if traffic & 1 != 0 { 1.0 } else { 0.38 })?;
                p.stroke_w("M18.5,22 L18.5,16", 1.25)?;
                p.stroke_w("M16.8,17.7 L18.5,16 20.2,17.7", 1.25)?;
                p.faded(if traffic & 2 != 0 { 1.0 } else { 0.38 })?;
                p.stroke_w("M22.5,16 L22.5,22", 1.25)?;
                p.stroke_w("M20.8,20.3 L22.5,22 24.2,20.3", 1.25)?;
                p.faded(1.0)?;
            }
            if kind == "wifi-off" {
                p.line(3.0, 3.0, 21.0, 21.0);
            } else if kind == "wifi-disconnected" {
                p.line(18.0, 15.0, 22.0, 19.0);
                p.line(22.0, 15.0, 18.0, 19.0);
            }
        }
        "volume" | "mute" | "volume-low" => {
            let body = "M3,9 L7,9 12,5 12,19 7,15 3,15 Z";
            p.fill(body)?;
            p.stroke_w(body, 0.6)?;
            if kind == "mute" {
                p.line(16.0, 9.0, 22.0, 15.0);
                p.line(22.0, 9.0, 16.0, 15.0);
            } else {
                p.stroke("M15.5,8 Q19.5,12 15.5,16")?;
                if kind != "volume-low" {
                    p.stroke("M18.5,4.5 Q25,12 18.5,19.5")?;
                }
            }
        }
        "up" => {
            p.line(5.0, 15.0, 12.0, 8.0);
            p.line(12.0, 8.0, 19.0, 15.0);
        }
        "apps" => {
            for i in 0..9 {
                p.dot(5.0 + (i % 3) as f32 * 7.0, 5.0 + (i / 3) as f32 * 7.0, 1.5);
            }
        }
        "dock-search" => {
            // SAFETY: draws on the live context.
            unsafe { p.dc.ctx.DrawEllipse(&D2D1_ELLIPSE { point: v(10.3, 10.3), radiusX: 6.8, radiusY: 6.8 }, &p.brush, 1.9, p.round.as_ref()) };
            p.line_w(15.3, 15.3, 21.0, 21.0, 1.9);
        }
        "dock-desktops" => {
            p.frame(7.0, 3.0, 22.0, 21.0, 3.0);
            p.frame(2.0, 6.0, 4.0, 18.0, 1.0);
        }
        "task-manager" => {
            p.frame(2.0, 2.0, 22.0, 22.0, 3.0);
            p.block(6.0, 12.0, 8.5, 18.0, 0.6);
            p.block(10.8, 6.0, 13.3, 18.0, 0.6);
            p.block(15.5, 9.0, 18.0, 18.0, 0.6);
        }
        "calendar" => {
            p.frame(3.0, 5.0, 21.0, 22.0, 3.0);
            p.line(3.0, 10.0, 21.0, 10.0);
            p.line(8.0, 2.0, 8.0, 7.0);
            p.line(16.0, 2.0, 16.0, 7.0);
            p.dot(8.0, 15.0, 1.2);
            p.dot(15.0, 15.0, 1.2);
        }
        "cast" => {
            p.stroke("M3,8 L3,4 Q3,2 5,2 L21,2 Q23,2 23,4 L23,17 Q23,19 21,19 L16,19")?;
            p.stroke("M2,15 A7,7 0 0 1 9,22")?;
            p.stroke("M2,10 A12,12 0 0 1 14,22")?;
            p.dot(2.5, 21.5, 1.3);
        }
        "show-desktop" => {
            p.frame(2.0, 3.0, 22.0, 18.0, 2.0);
            p.line(12.0, 18.0, 12.0, 22.0);
            p.line(8.0, 22.0, 16.0, 22.0);
        }
        "search" => {
            p.ring(10.0, 10.0, 6.5);
            p.line(15.0, 15.0, 22.0, 22.0);
        }
        "close" => {
            p.line(6.0, 6.0, 18.0, 18.0);
            p.line(18.0, 6.0, 6.0, 18.0);
        }
        "user" => {
            p.ring(12.0, 7.0, 4.0);
            p.stroke("M3,22 L3,20 A9,8 0 0 1 21,20 L21,22")?;
        }
        "folder" => p.stroke("M2,7 L2,4 Q2,2 4,2 L10,2 13,5 20,5 Q22,5 22,7 L22,20 Q22,22 20,22 L4,22 Q2,22 2,20 Z M2,9 L22,9")?,
        "phone" => {
            p.frame(6.0, 1.0, 18.0, 23.0, 2.5);
            p.line(10.0, 4.0, 14.0, 4.0);
            p.line(10.0, 20.0, 14.0, 20.0);
        }
        "home" => p.stroke("M2,11 L12,2 22,11 M5,9 L5,21 10,21 10,14 14,14 14,21 19,21 19,9")?,
        "power" => p.stroke("M12,1 L12,12 M7,4 A9,9 0 1 0 17,4")?,
        "back" => {
            p.line(15.0, 5.0, 8.0, 12.0);
            p.line(8.0, 12.0, 15.0, 19.0);
        }
        "notification" => p.stroke("M4,17 L6,14 6,9 A6,6 0 0 1 18,9 L18,14 20,17 Z M10,21 Q12,23 14,21 M12,1 L12,3")?,
        "dex-capture" => {
            p.stroke("M3,8 L3,3 8,3 M16,3 L21,3 21,8 M21,16 L21,21 16,21 M8,21 L3,21 3,16")?;
            p.frame(8.0, 8.0, 16.0, 16.0, 2.0);
        }
        "windows-start" => {
            for x in [2.0, 13.0] {
                for y in [2.0, 13.0] {
                    p.block(x, y, x + 9.0, y + 9.0, 0.5);
                }
            }
        }
        "dex-desktop" => {
            p.frame(4.0, 5.0, 20.0, 16.0, 2.0);
            p.line(9.0, 20.0, 15.0, 20.0);
        }
        "chevron" => {
            p.line(8.0, 5.0, 15.0, 12.0);
            p.line(15.0, 12.0, 8.0, 19.0);
        }
        "rotation" => p.stroke("M3,11 A9,9 0 0 1 20,6 M17,3 L21,6 17,9 M21,13 A9,9 0 0 1 4,18 M7,15 L3,18 7,21")?,
        "network" | "network-off" => {
            p.frame(3.0, 3.0, 21.0, 15.0, 2.0);
            p.line(12.0, 15.0, 12.0, 21.0);
            p.line(7.0, 21.0, 17.0, 21.0);
            if kind == "network-off" {
                p.line(3.0, 22.0, 22.0, 2.0);
            }
        }
        "bluetooth" => p.stroke("M6,6 L18,17 12,22 12,2 18,7 6,18")?,
        "battery" => {
            p.frame(1.0, 6.0, 21.0, 18.0, 3.0);
            p.line(23.0, 10.0, 23.0, 14.0);
            p.fill("M12,7 L7,13 11,13 10,17 17,10 13,10 Z")?;
        }
        "battery-plain" => {
            p.frame(1.0, 6.0, 21.0, 18.0, 3.0);
            p.line(23.0, 10.0, 23.0, 14.0);
            p.block(4.0, 9.0, 16.0, 15.0, 1.0);
        }
        "message" => p.stroke("M5,3 L19,3 Q22,3 22,6 L22,15 Q22,18 19,18 L10,18 5,22 5,18 Q2,18 2,15 L2,6 Q2,3 5,3 Z M6,8 L18,8 M6,12 L14,12")?,
        "call" => p.stroke("M5,2 L9,6 7,10 Q9,15 14,17 L18,15 22,19 20,22 Q9,23 2,10 L2,5 Z")?,
        "photo" => {
            p.frame(2.0, 2.0, 22.0, 22.0, 3.0);
            p.ring(8.0, 8.0, 2.0);
            p.stroke("M3,19 L10,12 14,16 17,12 22,17")?;
        }
        "send" => p.stroke("M2,3 L23,12 2,21 6,12 Z M6,12 L23,12")?,
        "focus" => {
            p.ring(12.0, 12.0, 10.0);
            p.fill("M12,3 L12,12 20,7 A9,9 0 0 0 12,3 Z")?;
        }
        "timer" => p.stroke("M6,3 L18,3 M6,21 L18,21 M7.5,3 C7.5,8 12,10 12,12 C12,14 7.5,16 7.5,21 M16.5,3 C16.5,8 12,10 12,12 C12,14 16.5,16 16.5,21")?,
        "record" => {
            p.ring(12.0, 12.0, 10.0);
            p.dot(12.0, 12.0, 5.5);
        }
        "stopwatch" => {
            p.ring(12.0, 13.5, 8.5);
            p.line(9.5, 1.8, 14.5, 1.8);
            p.line(12.0, 1.8, 12.0, 5.0);
            p.line(18.5, 7.0, 20.5, 5.0);
            p.line(12.0, 13.5, 15.5, 10.0);
        }
        "window" => {
            p.frame(2.0, 3.0, 22.0, 21.0, 2.0);
            p.line(2.0, 8.0, 22.0, 8.0);
        }
        "keyboard" => {
            p.frame(1.0, 5.0, 23.0, 19.0, 2.5);
            for y in 0..2 {
                for x in 0..5 {
                    let (left, top) = (4.0 + x as f32 * 3.6, 8.0 + y as f32 * 3.3);
                    p.block(left, top, left + 1.5, top + 1.5, 0.2);
                }
            }
            p.line(7.0, 16.0, 17.0, 16.0);
        }
        "computer" => {
            p.frame(2.0, 3.0, 22.0, 16.0, 2.0);
            p.line(12.0, 16.0, 12.0, 21.0);
            p.line(7.0, 21.0, 17.0, 21.0);
        }
        "lock" => {
            p.frame(5.0, 10.0, 19.0, 22.0, 2.0);
            p.stroke("M8,10 L8,6 A4,4 0 0 1 16,6 L16,10")?;
            p.dot(12.0, 15.0, 1.2);
            p.line(12.0, 15.0, 12.0, 18.0);
        }
        "pin" => p.stroke("M8,3 L16,3 15,10 19,14 5,14 9,10 Z M12,14 L12,22")?,
        "shield" => p.stroke("M12,2 Q17,5 21,5 L21,12 Q20,19 12,23 Q4,19 3,12 L3,5 Q7,5 12,2 Z M12,3 L12,21 M4,11 L20,11")?,
        "laptop" => {
            p.frame_w(3.55, 5.05, 20.45, 16.45, 2.2, 1.7);
            // SAFETY: draws on the live context.
            unsafe { p.dc.ctx.FillRectangle(&r(2.2, 18.0, 21.8, 19.7), &p.brush) };
        }
        "microphone" => {
            p.block(8.0, 2.0, 16.0, 15.0, 4.0);
            p.stroke("M5,11 L5,12 A7,7 0 0 0 19,12 L19,11 M12,19 L12,22 M8,22 L16,22")?;
        }
        "clipboard" => {
            p.stroke("M8,4.5 L6,4.5 A2,2 0 0 0 4,6.5 L4,20 A2,2 0 0 0 6,22 L18,22 A2,2 0 0 0 20,20 L20,6.5 A2,2 0 0 0 18,4.5 L16,4.5")?;
            p.stroke("M9,2.5 L15,2.5 A1,1 0 0 1 16,3.5 L16,5.5 A1,1 0 0 1 15,6.5 L9,6.5 A1,1 0 0 1 8,5.5 L8,3.5 A1,1 0 0 1 9,2.5 Z")?;
            p.line(8.0, 12.0, 16.0, 12.0);
            p.line(8.0, 16.0, 13.0, 16.0);
        }
        "watch" => {
            p.frame(6.0, 6.0, 18.0, 18.0, 4.0);
            p.stroke("M9,6 L9.5,2 L14.5,2 L15,6 M9,18 L9.5,22 L14.5,22 L15,18")?;
            p.line(12.0, 12.0, 12.0, 9.0);
            p.line(12.0, 12.0, 14.0, 13.0);
        }
        "tablet" => {
            p.frame(3.0, 2.0, 21.0, 22.0, 2.5);
            p.line(11.0, 19.0, 13.0, 19.0);
        }
        "gamepad" => {
            p.stroke("M7,8 L17,8 Q21,8 22,13 L22,16 Q22,19 19,19 Q17,19 15,16 L9,16 Q7,19 5,19 Q2,19 2,16 L2,13 Q3,8 7,8 Z M6,10.5 L6,14.5 M4,12.5 L8,12.5")?;
            p.dot(16.0, 11.5, 0.9);
            p.dot(18.0, 13.5, 0.9);
        }
        "mouse" => {
            p.frame(6.0, 2.0, 18.0, 22.0, 6.0);
            p.line(12.0, 3.0, 12.0, 9.0);
            p.line(7.0, 10.0, 17.0, 10.0);
        }
        "brightness" => {
            p.dot(12.0, 12.0, 4.2);
            for i in 0..8 {
                let a = i as f32 * PI / 4.0;
                p.line(12.0 + 8.0 * a.cos(), 12.0 + 8.0 * a.sin(), 12.0 + 10.6 * a.cos(), 12.0 + 10.6 * a.sin());
            }
        }
        "ethernet" | "ethernet-off" => {
            p.stroke("M4,3 L20,3 Q21,3 21,4 L21,14 17,14 17,18 7,18 7,14 3,14 3,4 Q3,3 4,3 Z")?;
            for i in 0..4 {
                let x = 7.5 + i as f32 * 3.0;
                p.line(x, 6.0, x, 9.0);
            }
            p.line(12.0, 18.0, 12.0, 22.0);
            if kind == "ethernet-off" {
                p.line(4.0, 21.0, 21.0, 4.0);
            }
        }
        "moon" => p.fill("M16,2 A10,10 0 1 0 22,17 A10,10 0 0 1 16,2 Z")?,
        "scroll" => {
            p.frame(6.0, 2.0, 18.0, 22.0, 6.0);
            p.line(12.0, 6.0, 12.0, 10.0);
        }
        "startup" => {
            p.frame(3.0, 3.0, 21.0, 21.0, 3.0);
            p.stroke("M12,18 L12,7 M7,12 L12,7 17,12")?;
        }
        "night-light" => {
            p.fill("M12,5 A9,9 0 1 0 20,17 A7.4,7.4 0 0 1 12,5 Z")?;
            p.fill("M19,2 L20.1,4.4 22.5,5.5 20.1,6.6 19,9 17.9,6.6 15.5,5.5 17.9,4.4 Z")?;
        }
        "smart-select" => {
            p.frame(3.0, 3.0, 21.0, 21.0, 4.0);
            p.stroke("M12,6.5 C12,10 13,11 16.5,12 C13,13 12,14 12,17.5 C12,14 11,13 7.5,12 C11,11 12,10 12,6.5 Z")?;
        }
        "second-screen" => {
            p.frame(2.0, 5.0, 22.0, 18.0, 2.2);
            p.frame(9.0, 8.0, 22.0, 21.0, 2.0);
            p.line(5.0, 21.0, 9.0, 21.0);
        }
        "storage-share" => {
            p.stroke("M2.5,7 L2.5,5.5 Q2.5,4 4,4 L9,4 11.5,6.5 20,6.5 Q21.5,6.5 21.5,8 L21.5,18 Q21.5,19.5 20,19.5 L4,19.5 Q2.5,19.5 2.5,18 Z")?;
            p.stroke("M8,14 L16,14 M13,11 L16,14 13,17")?;
        }
        "quick-share" => {
            p.stroke("M4.5,10 A8,8 0 0 1 18.5,6.5 M16,5 L18.7,6.6 17.3,9.4")?;
            p.stroke("M19.5,14 A8,8 0 0 1 5.5,17.5 M8,19 L5.3,17.4 6.7,14.6")?;
            p.ring(12.0, 12.0, 2.6);
        }
        "camera-share" => {
            p.stroke("M2.5,8.5 Q2.5,6.5 4.5,6.5 L7.5,6.5 9,4 15,4 16.5,6.5 19.5,6.5 Q21.5,6.5 21.5,8.5 L21.5,18 Q21.5,20 19.5,20 L4.5,20 Q2.5,20 2.5,18 Z")?;
            p.ring(12.0, 13.0, 4.2);
            p.ring(12.0, 13.0, 1.3);
        }
        _ if kind.starts_with("pref-") => {
            let Some((_, path)) = PREFERENCE_ICONS.iter().find(|(name, _)| kind[5..] == **name) else { return Ok(false) };
            p.stroke(path)?;
        }
        "desktops" => {
            p.stroke("M8,5 L8,3 Q8,2 10,2 L21,2 Q23,2 23,4 L23,15 Q23,17 21,17 L19,17")?;
            p.frame(1.0, 7.0, 18.0, 22.0, 2.0);
        }
        "motion" => p.stroke("M3,7 L14,7 M3,12 L10,12 M3,17 L14,17 M14,4 L22,12 14,20")?,
        "dnd" => {
            p.ring(12.0, 12.0, 9.0);
            p.line(7.0, 12.0, 17.0, 12.0);
        }
        "leaf" => p.stroke("M4,17 Q1,5 21,3 Q23,22 9,21 Q5,20 4,17 M3,23 L17,9")?,
        "devices" => {
            p.frame(7.0, 3.0, 17.0, 21.0, 2.0);
            p.line(10.0, 18.0, 14.0, 18.0);
            p.stroke("M3,8 L1,12 3,16 M21,8 L23,12 21,16")?;
        }
        "screenshot" => {
            p.stroke("M8,3 L3,3 3,8 M16,3 L21,3 21,8 M21,16 L21,21 16,21 M8,21 L3,21 3,16")?;
            p.frame(7.0, 7.0, 17.0, 17.0, 2.0);
        }
        "play" => p.fill("M6,3 L22,12 6,21 Z")?,
        "pause" => {
            p.block(5.0, 3.0, 10.0, 21.0, 1.5);
            p.block(14.0, 3.0, 19.0, 21.0, 1.5);
        }
        "audio-output" => {
            p.fill("M3,6 L12,12 3,18 Z")?;
            p.stroke("M14,6 A7,7 0 0 1 14,18 M17,2 A11,11 0 0 1 17,22")?;
        }
        "earbuds" => {
            p.stroke("M8,12 C2,13 2,3 7,3 C11,3 12,8 9,11 L9,20 Q9,22 7,22 L6,22 L6,13")?;
            p.stroke("M16,12 C22,13 22,3 17,3 C13,3 12,8 15,11 L15,20 Q15,22 17,22 L18,22 L18,13")?;
        }
        "headphones" => {
            p.stroke("M4,16 L4,10 A8,8 0 0 1 20,10 L20,16")?;
            p.block(2.0, 12.0, 7.0, 21.0, 2.0);
            p.block(17.0, 12.0, 22.0, 21.0, 2.0);
        }
        "next" | "previous" => {
            let mut before = Matrix3x2::identity();
            // SAFETY: mirrors the grid for "previous"; restored below.
            unsafe {
                p.dc.ctx.GetTransform(&mut before);
                if kind == "previous" {
                    let mirror = Matrix3x2 { M11: -1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 24.0, M32: 0.0 };
                    p.dc.ctx.SetTransform(&(mirror * before));
                }
            }
            p.fill("M4,4 L17,12 4,20 Z")?;
            p.block(18.0, 4.0, 21.0, 20.0, 1.0);
            // SAFETY: restores the grid.
            unsafe { p.dc.ctx.SetTransform(&before) };
        }
        "shuffle" => p.stroke("M3,6 L6,6 C10,6 14,18 18,18 L22,18 M18,14 L22,18 18,22 M3,18 L6,18 C10,18 14,6 18,6 L22,6 M18,2 L22,6 18,10")?,
        "settings" => p.fill(leaked(&GEAR8, || gear(8, 3.5)))?,
        "windows-settings" => p.fill(leaked(&GEAR6, || gear(6, 4.2)))?,
        "bolt" => p.fill("M14,1 L4,14 11,14 9,23 21,9 14,9 Z")?,
        _ => return Ok(false),
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gear_closes_its_teeth_and_opens_its_hole() {
        let g = gear(8, 3.5);
        assert_eq!(g.matches('L').count(), 8 * 6 - 1);
        assert!(g.contains("Z M15.5,12 A3.5,3.5 0 0 0 8.5,12"));
        let figures = crate::parse_svg_path(leaked(Box::leak(Box::new(OnceLock::new())), || g.clone()));
        assert_eq!(figures.len(), 2);
        assert!(figures.iter().all(|f| f.closed));
        assert!(PREFERENCE_ICONS.iter().all(|(_, path)| !crate::parse_svg_path(path).is_empty()));
    }
}
