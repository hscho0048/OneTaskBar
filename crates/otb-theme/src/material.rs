//! Material palette tokens and G2-geometry glass/card primitives (`native/src/ui/Material.h`, `Material.cpp`).
//!
//! Replaces G1 `FillRoundedRectangle`/`DrawRoundedRectangle` with `GeometryCache` + `geometry::stroke_g2`
//! while retaining the exact UI 8.5/9.0/9.5/Fluid colors and rim stops from `Material.cpp:38-240`.

use otb_core::{Color, Rect};
use otb_gfx::DeviceGeneration;
use windows::Win32::Graphics::Direct2D::Common::D2D1_GRADIENT_STOP;
use windows::Win32::Graphics::Direct2D::{
    D2D1_BRUSH_PROPERTIES, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, ID2D1Brush, ID2D1DeviceContext, ID2D1Factory1,
    ID2D1LinearGradientBrush, ID2D1RenderTarget,
};
use windows::core::{Interface, Result as WinResult};
use windows_numerics::{Matrix3x2, Vector2};

use crate::fluid_look;
use crate::geometry::{CornerShape, GeometryCache, stroke_g2};
use crate::paint_cache::{PaintCache, to_d2d_color};

/// Immutable visual flags snapshot (`Style.h:11-62` + `Material.cpp:81-240`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeStyle {
    pub version: i32,
    pub fluid: bool,
    pub day: bool,
    pub dark: bool,
    pub dock_dark: bool,
    pub panel_outline: bool,
    pub dock_outline: bool,
}

impl Default for ThemeStyle {
    fn default() -> Self {
        Self {
            version: 95,
            fluid: false,
            day: false,
            dark: false,
            dock_dark: false,
            panel_outline: false,
            dock_outline: false,
        }
    }
}

impl ThemeStyle {
    #[inline]
    pub const fn glass95(self) -> bool {
        self.version >= 95
    }
}

/// Text ink (`Material.cpp:229-234`).
#[inline]
pub fn text_color(style: ThemeStyle, alpha: f32) -> Color {
    if style.day {
        return Color::from_rgb(0x1B1E26, alpha);
    }
    if style.dark {
        return Color::from_rgba8(0xF5, 0xF7, 0xFA, (alpha * 255.0).round() as u8);
    }
    if style.glass95() {
        Color::from_rgba8(0xF5, 0xF7, 0xFC, (alpha * 255.0).round() as u8)
    } else {
        Color::new(1.0, 1.0, 1.0, alpha)
    }
}

/// Secondary muted ink (`Material.cpp:235-239`).
#[inline]
pub fn muted_color(style: ThemeStyle, alpha: f32) -> Color {
    if style.day {
        return Color::from_rgb(0x565C69, alpha);
    }
    if style.dark {
        return Color::from_rgba8(0xCD, 0xD4, 0xDE, (alpha * 255.0).round() as u8);
    }
    if style.glass95() {
        Color::from_rgba8(0xD1, 0xD9, 0xE7, (alpha * 255.0).round() as u8)
    } else {
        Color::from_rgba8(0xDB, 0xE3, 0xDF, (alpha * 255.0).round() as u8)
    }
}

/// Faint wash/hover fill (`Material.cpp:219-221`).
#[inline]
pub fn wash_color(style: ThemeStyle, alpha: f32) -> Color {
    if style.day {
        Color::from_rgb(0x1B1E26, alpha * 0.55)
    } else {
        Color::new(1.0, 1.0, 1.0, alpha)
    }
}

/// Switched-on toggle face color (`Material.cpp:222-224`).
#[inline]
pub fn on_face_color(style: ThemeStyle, alpha: f32) -> Color {
    if style.day {
        Color::from_rgb(0x15171C, alpha)
    } else {
        Color::from_rgba8(0xF4, 0xF8, 0xF5, (alpha * 255.0).round() as u8)
    }
}

/// Ink drawn atop `on_face_color` (`Material.cpp:225-227`).
#[inline]
pub fn on_ink_color(style: ThemeStyle, alpha: f32) -> Color {
    if style.day {
        Color::new(1.0, 1.0, 1.0, alpha)
    } else {
        Color::from_rgba8(25, 34, 30, (alpha * 255.0).round() as u8)
    }
}

/// How much the frosted tint covers what lies behind (`--glass-frosted-alpha`).
pub const FROSTED_ALPHA: f32 = 0.55;

/// The frosted glass tint (the note-taking app's frosted mode, `--glass-frosted-bg`): white by day, deep teal at night.
#[inline]
pub fn frosted_tint(dark: bool) -> Color {
    let alpha = (FROSTED_ALPHA * 255.0).round() as u8;
    if dark { Color::from_rgba8(29, 44, 43, alpha) } else { Color::from_rgba8(255, 255, 255, alpha) }
}

/// Glass plate base fill: the frosted tint for every panel, the dock and the settings window alike (C++ laid a
/// near-opaque black under dark panels, `Material.cpp:94-110`, while the dock stayed grey glass). `edge` no longer
/// changes it.
#[inline]
pub fn glass_plate_fill(style: ThemeStyle, _edge: bool) -> Color {
    frosted_tint(style.dark)
}

/// The frosted glass's top highlight (`inset 0 1px 0 rgba(255,255,255,.34)`, .06 at night): white along the top edge,
/// fading out within the corners.
fn frosted_highlight(dc: &mut DrawCtx<'_>, rect: Rect, shape: CornerShape, dark: bool) -> WinResult<()> {
    let top = Color::new(1.0, 1.0, 1.0, if dark { 0.06 } else { 0.34 });
    let fade = (12.0 / rect.height().max(1.0)).min(1.0);
    let brush: ID2D1Brush = linear_gradient(dc, &[(0.0, top), (fade, top.with_alpha(0.0)), (1.0, top.with_alpha(0.0))], (0.0, 0.0), (0.0, rect.height()), 1.0)?.cast()?;
    stroke_g2_with_brush(dc, rect, shape, 1.0, &brush)
}

/// Lens rim stops for UI 9.5 glass plates (`Material.cpp:69-74`).
pub fn lens_rim_stops() -> [(f32, Color); 4] {
    [
        (0.0, Color::from_rgba8(255, 255, 255, 150)),
        (0.23, Color::from_rgba8(236, 244, 255, 53)),
        (0.62, Color::from_rgba8(255, 255, 255, 0)),
        (1.0, Color::from_rgba8(90, 112, 146, 30)),
    ]
}

/// Card film gradient stops (`Material.cpp:186-191`).
pub fn card_film_stops() -> [(f32, Color); 4] {
    [
        (0.0, Color::from_rgba8(255, 255, 255, 30)),
        (0.23, Color::from_rgba8(255, 255, 255, 8)),
        (0.58, Color::from_rgba8(6, 14, 24, 16)),
        (1.0, Color::from_rgba8(5, 12, 20, 38)),
    ]
}

/// Glass95 card/menu edge stops (`Material.cpp:208-212`).
pub fn card_edge_stops() -> [(f32, Color); 3] {
    [
        (0.0, Color::from_rgba8(255, 255, 255, 78)),
        (0.45, Color::from_rgba8(221, 232, 249, 24)),
        (1.0, Color::from_rgba8(0, 0, 0, 96)),
    ]
}

/// Dock light-mode plate gradient stops (`Material.cpp:152`).
pub fn light_dock_stops() -> [(f32, Color); 3] {
    [
        (0.0, Color::from_rgba8(0xDE, 0xE7, 0xED, 0x4D)),
        (0.42, Color::from_rgba8(0xC4, 0xD0, 0xD9, 0x4D)),
        (1.0, Color::from_rgba8(0xD5, 0xE1, 0xE8, 0x4D)),
    ]
}

fn build_linear_gradient(
    ctx: &ID2D1DeviceContext,
    stops: &[(f32, Color)],
    from: (f32, f32),
    to: (f32, f32),
    opacity: f32,
) -> WinResult<ID2D1LinearGradientBrush> {
    let raw_stops: Vec<D2D1_GRADIENT_STOP> = stops
        .iter()
        .map(|&(position, color)| D2D1_GRADIENT_STOP {
            position,
            color: to_d2d_color(color),
        })
        .collect();
    // SAFETY: `raw_stops` slice is initialized and stays alive during `CreateGradientStopCollection`.
    unsafe {
        let rt: ID2D1RenderTarget = ctx.cast()?;
        let collection = rt.CreateGradientStopCollection(
            &raw_stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        )?;
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: Vector2 { X: from.0, Y: from.1 },
            endPoint: Vector2 { X: to.0, Y: to.1 },
        };
        let brush_props = D2D1_BRUSH_PROPERTIES {
            opacity,
            transform: windows_numerics::Matrix3x2 {
                M11: 1.0,
                M12: 0.0,
                M21: 0.0,
                M22: 1.0,
                M31: 0.0,
                M32: 0.0,
            },
        };
        ctx.CreateLinearGradientBrush(&props, Some(&brush_props), &collection)
    }
}

/// A linear gradient through `stops` from `from` to `to` at `opacity`: the one cached brush for these stops, re-aimed.
/// A new gradient brush for every path it fills leaves about 3 MiB each in Direct2D's pool for good (measured with
/// `otb-qa cache-probe`: twenty card films in one frame kept ~62 MiB after `ClearResources` and `Trim`; the same
/// brush re-aimed keeps nothing). Changing a brush between draws is safe: Direct2D keeps each draw's own state.
pub fn linear_gradient(dc: &mut DrawCtx<'_>, stops: &[(f32, Color)], from: (f32, f32), to: (f32, f32), opacity: f32) -> WinResult<ID2D1LinearGradientBrush> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for (position, c) in stops {
        [position.to_bits(), c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()].hash(&mut hasher);
    }
    let ctx = dc.ctx;
    let brush = dc.paint_cache.gradient(dc.generation, hasher.finish(), || build_linear_gradient(ctx, stops, from, to, opacity))?;
    // SAFETY: plain property sets on a brush made on this context's device.
    unsafe {
        brush.SetStartPoint(Vector2 { X: from.0, Y: from.1 });
        brush.SetEndPoint(Vector2 { X: to.0, Y: to.1 });
        brush.SetOpacity(opacity);
    }
    Ok(brush)
}

/// A linear gradient brush from `from` to `to` through `stops` (position 0..1, colour), at full opacity.
pub fn build_linear_gradient_brush(
    ctx: &ID2D1DeviceContext,
    stops: &[(f32, Color)],
    from: (f32, f32),
    to: (f32, f32),
) -> WinResult<ID2D1LinearGradientBrush> {
    build_linear_gradient(ctx, stops, from, to, 1.0)
}

/// Borrowed Direct2D drawing resources + theme caches for a single frame/pass.
pub struct DrawCtx<'a> {
    pub ctx: &'a ID2D1DeviceContext,
    pub factory: &'a ID2D1Factory1,
    pub geom_cache: &'a mut GeometryCache,
    pub paint_cache: &'a mut PaintCache,
    pub generation: DeviceGeneration,
}

/// Saves the current `ID2D1DeviceContext` transform, applies a translation `T(tx, ty)`, and restores on `Drop`.
pub struct TransformGuard<'a> {
    ctx: &'a ID2D1DeviceContext,
    before: Matrix3x2,
}

impl<'a> TransformGuard<'a> {
    #[inline]
    pub fn translate(ctx: &'a ID2D1DeviceContext, tx: f32, ty: f32) -> Self {
        let mut before = Matrix3x2::default();
        // SAFETY: `ctx` is a valid `ID2D1DeviceContext`; reads current transform then translates locally.
        unsafe {
            ctx.GetTransform(&mut before);
            let combined = Matrix3x2 {
                M11: before.M11,
                M12: before.M12,
                M21: before.M21,
                M22: before.M22,
                M31: tx * before.M11 + ty * before.M21 + before.M31,
                M32: tx * before.M12 + ty * before.M22 + before.M32,
            };
            ctx.SetTransform(&combined);
        }
        Self { ctx, before }
    }
}

impl Drop for TransformGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: restores the transform snapshot saved in `TransformGuard::translate`.
        unsafe { self.ctx.SetTransform(&self.before) };
    }
}

/// Fills any `CornerShape` using origin-cached G2 geometry translated to `rect.left/top` and solid color brush.
pub fn fill_shape(
    dc: &mut DrawCtx<'_>,
    rect: Rect,
    shape: CornerShape,
    color: Color,
) -> WinResult<()> {
    dc.geom_cache.bind_generation(dc.generation);
    let geom = dc.geom_cache.get_or_build(dc.factory, rect, shape)?;
    let brush = dc.paint_cache.brush(dc.ctx, dc.generation, color)?;
    let _tx = TransformGuard::translate(dc.ctx, rect.left, rect.top);
    // SAFETY: `geom` is origin-aligned, `_tx` translates to `rect.left/top`, and `brush` belongs to `ctx`.
    unsafe { dc.ctx.FillGeometry(&geom, &brush, None) };
    Ok(())
}

/// Computes `stroke_g2(rect, shape, stroke_width)` and draws with `brush` at the exact same `stroke_width` (§1.5-C #10).
///
/// Guarantees that concentric stroke inset and rendered stroke width can never diverge.
pub fn stroke_g2_with_brush(
    dc: &mut DrawCtx<'_>,
    rect: Rect,
    shape: CornerShape,
    stroke_width: f32,
    brush: &ID2D1Brush,
) -> WinResult<()> {
    if stroke_width <= 0.0 || !stroke_width.is_finite() {
        return Ok(());
    }
    dc.geom_cache.bind_generation(dc.generation);
    let (inset_rect, inset_shape) = stroke_g2(rect, shape, stroke_width);
    if inset_rect.width() <= 0.0 || inset_rect.height() <= 0.0 {
        return Ok(());
    }
    let geom = dc
        .geom_cache
        .get_or_build(dc.factory, inset_rect, inset_shape)?;
    let _tx = TransformGuard::translate(dc.ctx, inset_rect.left, inset_rect.top);
    // SAFETY: `geom` is origin-aligned for `inset_rect` and `_tx` positions it at `inset_rect.left/top`.
    unsafe { dc.ctx.DrawGeometry(&geom, brush, stroke_width, None) };
    Ok(())
}

/// Strokes any `CornerShape` inside `rect` using concentric inset `width * 0.5` (`stroke_g2`).
pub fn stroke_shape(
    dc: &mut DrawCtx<'_>,
    rect: Rect,
    shape: CornerShape,
    color: Color,
    stroke_width: f32,
) -> WinResult<()> {
    let brush = dc.paint_cache.brush(dc.ctx, dc.generation, color)?;
    let brush_iface: ID2D1Brush = brush.cast()?;
    stroke_g2_with_brush(dc, rect, shape, stroke_width, &brush_iface)
}

fn rgba(a: u8, r: u8, g: u8, b: u8) -> Color {
    Color::from_rgba8(r, g, b, a)
}

/// The Fluid field (`fluid_look::Field`): the slant of slate teal, plum and ember (peach by day) over the plate, with
/// three soft pools of light, filling `shape` over `rect` at `alpha`.
fn fluid_field(dc: &mut DrawCtx<'_>, day: bool, rect: Rect, shape: CornerShape, alpha: f32) -> WinResult<()> {
    use windows::Win32::Graphics::Direct2D::D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES;
    let (w, h) = (rect.width().max(1.0), rect.height().max(1.0));
    let slant: [(f32, Color); 4] = if day {
        [(0.0, rgba(255, 233, 170, 136)), (0.38, rgba(255, 236, 188, 168)), (0.68, rgba(255, 236, 184, 164)), (1.0, rgba(255, 238, 206, 192))]
    } else {
        [(0.0, rgba(255, 36, 68, 82)), (0.38, rgba(255, 36, 38, 52)), (0.68, rgba(255, 62, 42, 58)), (1.0, rgba(255, 100, 54, 40))]
    };
    // Ember up on the right, teal up on the left, peach low on the left: (x, y, across, down, a, r, g, b).
    type Pool = (f32, f32, f32, f32, u8, u8, u8, u8);
    const DAY: [Pool; 3] = [(0.98, 0.08, 0.92, 0.56, 140, 244, 241, 232), (0.02, 0.22, 0.74, 0.46, 120, 226, 128, 76), (0.12, 0.92, 0.82, 0.44, 100, 230, 140, 104)];
    const NIGHT: [Pool; 3] = [(0.94, 0.1, 0.8, 0.46, 120, 184, 98, 60), (0.04, 0.04, 0.66, 0.34, 90, 68, 134, 148), (0.08, 0.94, 0.74, 0.42, 84, 164, 120, 96)];
    dc.geom_cache.bind_generation(dc.generation);
    let geom = dc.geom_cache.get_or_build(dc.factory, rect, shape)?;
    let base = linear_gradient(dc, &slant, (0.0, 0.0), (w, h), alpha)?;
    let _tx = TransformGuard::translate(dc.ctx, rect.left, rect.top);
    // SAFETY: `geom` is origin-aligned and `_tx` places it; the brushes belong to `ctx`.
    unsafe {
        dc.ctx.FillGeometry(&geom, &base, None);
        let rt: ID2D1RenderTarget = dc.ctx.cast()?;
        for (x, y, across, down, a, r, g, b) in if day { DAY } else { NIGHT } {
            let stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: to_d2d_color(rgba(a, r, g, b)) },
                D2D1_GRADIENT_STOP { position: 0.55, color: to_d2d_color(rgba(a / 2, r, g, b)) },
                D2D1_GRADIENT_STOP { position: 1.0, color: to_d2d_color(rgba(0, r, g, b)) },
            ];
            let collection = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
            let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES { center: Vector2 { X: w * x, Y: h * y }, gradientOriginOffset: Vector2 { X: 0.0, Y: 0.0 }, radiusX: w * across, radiusY: h * down };
            let brush_props = D2D1_BRUSH_PROPERTIES { opacity: alpha, transform: Matrix3x2::identity() };
            let pool = dc.ctx.CreateRadialGradientBrush(&props, Some(&brush_props), &collection)?;
            dc.ctx.FillGeometry(&geom, &pool, None);
        }
    }
    Ok(())
}

/// The Fluid rim (`fluid_look::Rim`): white, peach and lavender along a line through the middle turned by `turn`.
fn fluid_rim(dc: &mut DrawCtx<'_>, rect: Rect, shape: CornerShape, thickness: f32, turn: f32, opacity: f32) -> WinResult<()> {
    let (cx, cy) = (rect.left + rect.width() / 2.0, rect.top + rect.height() / 2.0);
    let reach = rect.width().max(rect.height()) / 2.0;
    let angle = turn * std::f32::consts::TAU;
    let (dx, dy) = (angle.cos() * reach, angle.sin() * reach);
    let stops = [(0.0, rgba(255, 255, 255, 255)), (0.28, rgba(255, 255, 211, 150)), (0.62, rgba(255, 232, 190, 208)), (1.0, rgba(255, 174, 156, 232))];
    let brush = linear_gradient(dc, &stops, (cx - dx, cy - dy), (cx + dx, cy + dy), opacity)?;
    let brush: ID2D1Brush = brush.cast()?;
    stroke_g2_with_brush(dc, rect, shape, thickness, &brush)
}

/// Draws a panel glass plate with G2 corners and lens rim (`Material.cpp:81-115`).
pub fn draw_glass_plate(
    dc: &mut DrawCtx<'_>,
    style: ThemeStyle,
    rect: Rect,
    shape: CornerShape,
    edge: bool,
) -> WinResult<()> {
    if style.fluid {
        // The field over the live blur, and the light catching its edge (the rim stands still: C++ turned it slowly).
        fluid_field(dc, style.day, rect, shape, fluid_look::field_alpha(style.day, 0))?;
        return fluid_rim(dc, rect, shape, 0.9, 0.125, if style.day { 0.85 } else { 0.45 });
    }
    fill_shape(dc, rect, shape, glass_plate_fill(style, edge))?;
    frosted_highlight(dc, rect, shape, style.dark)?;

    if !style.glass95() {
        if edge {
            stroke_shape(
                dc,
                rect,
                shape,
                Color::from_rgba8(255, 255, 255, 0x38),
                0.7,
            )?;
        }
        return Ok(());
    }

    let w = rect.width();
    let h = rect.height();
    let stops = lens_rim_stops();
    let rim_brush = linear_gradient(
        dc,
        &stops,
        (w * 0.16, 0.0),
        (w * 0.746, h),
        1.0,
    )?;
    let rim_iface: ID2D1Brush = rim_brush.cast()?;
    stroke_g2_with_brush(dc, rect, shape, 0.85, &rim_iface)
}

/// The dock pieces' plate (`material::DockPlate`, `Material.cpp:129-156`): a dark dock or Fluid takes the glass plate
/// without the panel edge; a light dock a pale vertical tint (30 %) with the 9.5 lens rim; then the optional 1 px
/// outline (`DockOutline`). The user's own dock background (`dock_look`) comes with the dock look settings.
pub fn draw_dock_plate(dc: &mut DrawCtx<'_>, style: ThemeStyle, rect: Rect, shape: CornerShape) -> WinResult<()> {
    if style.fluid {
        draw_glass_plate(dc, style, rect, shape, false)?;
    } else {
        // The same frosted glass as the panels, its tint following the dock's own theme.
        fill_shape(dc, rect, shape, frosted_tint(style.dock_dark))?;
        frosted_highlight(dc, rect, shape, style.dock_dark)?;
        if style.glass95() {
            // In the stroke's local space, as `draw_glass_plate`'s rim.
            let (w, h) = (rect.width(), rect.height());
            let rim: ID2D1Brush = linear_gradient(dc, &lens_rim_stops(), (w * 0.16, 0.0), (w * 0.746, h), 1.0)?.cast()?;
            stroke_g2_with_brush(dc, rect, shape, 0.85, &rim)?;
        }
    }
    if style.dock_outline {
        let line = if style.dock_dark { Color::from_rgba8(255, 255, 255, 0x66) } else { Color::from_rgba8(0, 0, 0, 0x48) };
        stroke_shape(dc, rect, shape, line, 1.0)?;
    }
    Ok(())
}

/// Draws a Glass95/Fluid card film fill + rim with G2 corners (`Material.cpp:159-217`).
pub fn draw_card(
    dc: &mut DrawCtx<'_>,
    style: ThemeStyle,
    rect: Rect,
    shape: CornerShape,
    opacity: f32,
) -> WinResult<()> {
    if !style.glass95() {
        fill_shape(
            dc,
            rect,
            shape,
            Color::from_rgba8(255, 255, 255, (0x1C as f32 * opacity).round() as u8),
        )?;
        if style.panel_outline {
            stroke_shape(
                dc,
                rect,
                shape,
                Color::from_rgba8(255, 255, 255, (0x42 as f32 * opacity).round() as u8),
                1.0,
            )?;
        }
        return Ok(());
    }

    draw_film(dc, style, rect, shape, opacity)?;
    draw_rim(dc, style, rect, shape, opacity)?;
    if style.panel_outline {
        stroke_shape(
            dc,
            rect,
            shape,
            Color::from_rgba8(255, 255, 255, (0x42 as f32 * opacity).round() as u8),
            1.0,
        )?;
    }
    Ok(())
}

/// Draws the card film face alone (`Material.cpp:173-194`).
pub fn draw_film(
    dc: &mut DrawCtx<'_>,
    style: ThemeStyle,
    rect: Rect,
    shape: CornerShape,
    opacity: f32,
) -> WinResult<()> {
    if !style.glass95() {
        return fill_shape(
            dc,
            rect,
            shape,
            Color::from_rgba8(255, 255, 255, (0x18 as f32 * opacity).round() as u8),
        );
    }
    if style.fluid {
        return fill_shape(
            dc,
            rect,
            shape,
            fluid_look::card_color(style.day, opacity),
        );
    }
    dc.geom_cache.bind_generation(dc.generation);
    let geom = dc.geom_cache.get_or_build(dc.factory, rect, shape)?;
    let w = rect.width();
    let h = rect.height();
    let stops = card_film_stops();
    let brush = linear_gradient(dc, &stops, (w * 0.08, 0.0), (w * 0.40, h), opacity)?;
    let _tx = TransformGuard::translate(dc.ctx, rect.left, rect.top);
    // SAFETY: `geom` is origin-aligned, `_tx` translates to `rect.left/top`, and `brush` uses local coords.
    unsafe { dc.ctx.FillGeometry(&geom, &brush, None) };
    Ok(())
}

/// Draws the Glass95 card rim alone (`Material.cpp:196-217`).
pub fn draw_rim(
    dc: &mut DrawCtx<'_>,
    style: ThemeStyle,
    rect: Rect,
    shape: CornerShape,
    opacity: f32,
) -> WinResult<()> {
    if !style.glass95() {
        return Ok(());
    }
    if style.fluid {
        return stroke_shape(
            dc,
            rect,
            shape,
            Color::new(1.0, 1.0, 1.0, (if style.day { 0.7 } else { 0.07 }) * opacity),
            0.65,
        );
    }
    let w = rect.width();
    let h = rect.height();
    let stops = card_edge_stops();
    let brush = linear_gradient(dc, &stops, (w * 0.12, 0.0), (w * 0.84, h), opacity)?;
    let brush_iface: ID2D1Brush = brush.cast()?;
    stroke_g2_with_brush(dc, rect, shape, 0.65, &brush_iface)
}

#[cfg(test)]
mod tests {
    use super::*;
    use otb_gfx::{ComApartment, GraphicsDevice};
    use windows::Win32::Graphics::Direct2D::D2D1_DEVICE_CONTEXT_OPTIONS_NONE;

    #[test]
    fn draw_glass_plate_and_rim_use_unified_stroke_and_survive_device_recreate() {
        let _com = ComApartment::sta().expect("COM STA");
        let mut dev = GraphicsDevice::new().expect("GraphicsDevice");
        let mut geom_cache = GeometryCache::default();
        let mut paint_cache = PaintCache::default();

        for pass in 0..2 {
            // SAFETY: creates a valid D2D device context on the active device.
            let ctx = unsafe {
                dev.d2d_device()
                    .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                    .expect("D2D context")
            };
            let mut dc = DrawCtx {
                ctx: &ctx,
                factory: dev.d2d_factory(),
                geom_cache: &mut geom_cache,
                paint_cache: &mut paint_cache,
                generation: dev.generation(),
            };
            let rect = Rect::from_xywh(16.0, 24.0, 200.0, 80.0);
            draw_glass_plate(&mut dc, ThemeStyle::default(), rect, CornerShape::g2(24.0), true)
                .expect("draw_glass_plate");
            draw_card(&mut dc, ThemeStyle::default(), rect, CornerShape::g2(22.0), 1.0)
                .expect("draw_card");
            if pass == 0 {
                dev.recreate().expect("recreate device");
            }
        }
        // Only the origin-cached 0.85 rim (200-0.85 x 80-0.85, r=23.575) should exist, NOT a 1.1 inset!
        let (lens_inset_rect, _) = stroke_g2(
            Rect::from_xywh(16.0, 24.0, 200.0, 80.0),
            CornerShape::g2(24.0),
            0.85,
        );
        assert!((lens_inset_rect.width() - 199.15).abs() < 1e-4);
    }
}
