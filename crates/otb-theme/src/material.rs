//! Material palette tokens and G2-geometry glass/card primitives (`native/src/ui/Material.h`, `Material.cpp`).
//!
//! Replaces G1 `FillRoundedRectangle`/`DrawRoundedRectangle` with `GeometryCache` + `geometry::stroke_g2`
//! while retaining the exact UI 8.5/9.0/9.5/Fluid colors and rim stops from `Material.cpp:38-240`.

use otb_core::{Color, Rect};
use otb_gfx::DeviceGeneration;
use windows::Win32::Graphics::Direct2D::Common::D2D1_GRADIENT_STOP;
use windows::Win32::Graphics::Direct2D::{
    D2D1_BRUSH_PROPERTIES, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, ID2D1DeviceContext, ID2D1Factory1,
    ID2D1LinearGradientBrush, ID2D1RenderTarget,
};
use windows::core::{Interface, Result as WinResult};
use windows_numerics::Vector2;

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

/// Glass plate base fill (`Material.cpp:94-110`).
#[inline]
pub fn glass_plate_fill(style: ThemeStyle, edge: bool) -> Color {
    let deep = style.dark && edge;
    if !style.glass95() {
        if deep {
            Color::from_rgba8(13, 16, 20, 224)
        } else {
            Color::from_rgba8(0, 0, 0, 77)
        }
    } else if deep {
        Color::from_rgba8(13, 16, 20, 224)
    } else {
        Color::from_rgba8(18, 23, 32, 77)
    }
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

/// Borrowed Direct2D drawing resources + theme caches for a single frame/pass.
pub struct DrawCtx<'a> {
    pub ctx: &'a ID2D1DeviceContext,
    pub factory: &'a ID2D1Factory1,
    pub geom_cache: &'a mut GeometryCache,
    pub paint_cache: &'a mut PaintCache,
    pub generation: DeviceGeneration,
}

/// Fills any `CornerShape` using cached G2 geometry and solid color brush.
pub fn fill_shape(
    dc: &mut DrawCtx<'_>,
    rect: Rect,
    shape: CornerShape,
    color: Color,
) -> WinResult<()> {
    let geom = dc.geom_cache.get_or_build(dc.factory, rect, shape)?;
    let brush = dc.paint_cache.brush(dc.ctx, dc.generation, color)?;
    // SAFETY: `geom` and `brush` belong to valid factory / `ctx` device stack.
    unsafe { dc.ctx.FillGeometry(&geom, &brush, None) };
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
    let (inset_rect, inset_shape) = stroke_g2(rect, shape, stroke_width);
    if inset_rect.width() <= 0.0 || inset_rect.height() <= 0.0 || stroke_width <= 0.0 {
        return Ok(());
    }
    let geom = dc.geom_cache.get_or_build(dc.factory, inset_rect, inset_shape)?;
    let brush = dc.paint_cache.brush(dc.ctx, dc.generation, color)?;
    // SAFETY: `geom` and `brush` are valid for `ctx`.
    unsafe { dc.ctx.DrawGeometry(&geom, &brush, stroke_width, None) };
    Ok(())
}

/// Draws a panel glass plate with G2 corners and lens rim (`Material.cpp:81-115`).
pub fn draw_glass_plate(
    dc: &mut DrawCtx<'_>,
    style: ThemeStyle,
    rect: Rect,
    shape: CornerShape,
    edge: bool,
) -> WinResult<()> {
    let fill = if style.fluid {
        Color::from_rgba8(
            36,
            38,
            52,
            (fluid_look::field_alpha(style.day, 0) * 255.0).round() as u8,
        )
    } else {
        glass_plate_fill(style, edge)
    };
    fill_shape(dc, rect, shape, fill)?;

    if style.fluid {
        let line_color = Color::new(1.0, 1.0, 1.0, if style.day { 0.75 } else { 0.10 });
        return stroke_shape(dc, rect, shape, line_color, 0.8);
    }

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

    let (inset_rect, inset_shape) = stroke_g2(rect, shape, 1.1);
    let rim_geom = dc.geom_cache.get_or_build(dc.factory, inset_rect, inset_shape)?;
    let w = rect.width();
    let stops = lens_rim_stops();
    let rim_brush = build_linear_gradient(
        dc.ctx,
        &stops,
        (rect.left + w * 0.16, rect.top),
        (rect.left + w * 0.746, rect.bottom),
        1.0,
    )?;
    // SAFETY: `rim_geom` and `rim_brush` are valid on `ctx`.
    unsafe { dc.ctx.DrawGeometry(&rim_geom, &rim_brush, 0.85, None) };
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
    let geom = dc.geom_cache.get_or_build(dc.factory, rect, shape)?;
    let w = rect.width();
    let stops = card_film_stops();
    let brush = build_linear_gradient(
        dc.ctx,
        &stops,
        (rect.left + w * 0.08, rect.top),
        (rect.left + w * 0.40, rect.bottom),
        opacity,
    )?;
    // SAFETY: `geom` and `brush` are valid on `ctx`.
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
    let (inset_rect, inset_shape) = stroke_g2(rect, shape, 0.65);
    let geom = dc.geom_cache.get_or_build(dc.factory, inset_rect, inset_shape)?;
    let w = rect.width();
    let stops = card_edge_stops();
    let brush = build_linear_gradient(
        dc.ctx,
        &stops,
        (rect.left + w * 0.12, rect.top),
        (rect.left + w * 0.84, rect.bottom),
        opacity,
    )?;
    // SAFETY: `geom` and `brush` are valid on `ctx`.
    unsafe { dc.ctx.DrawGeometry(&geom, &brush, 0.65, None) };
    Ok(())
}
