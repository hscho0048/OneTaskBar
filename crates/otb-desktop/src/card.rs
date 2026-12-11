//! A widget's card under its tile (`WidgetPresent.cpp` Paint): the wallpaper behind it blurred (at half detail, C#
//! WidgetMaterial), then its own colour, the plain card, the weather's navy or the wallpaper's tint as a frosted film,
//! the glass optics (a shade at the foot, the sheen, the light-facing rim, the soft reflection) and the 1 px rim.

use otb_core::{Color, Rect};
use otb_theme::DrawCtx;
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F, D2D1_GRADIENT_STOP};
use windows::Win32::Graphics::Direct2D::{
    CLSID_D2D1GaussianBlur, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES,
    ID2D1Bitmap, ID2D1Brush,
};
use windows::core::{Interface, Result as WinResult};
use windows_numerics::{Matrix3x2, Vector2};

/// How the cards look (the settings): the glass, the plain card's opacity, the blur, the outline, a dark card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardLook {
    pub glass: bool,
    pub opacity: f32,
    /// In monitor pixels at 1x (26 for the glass at least).
    pub blur: f32,
    pub outline: bool,
    pub dark: bool,
}

/// The wallpaper piece behind a widget: its bitmap (half the monitor's pixels) and where it lies, in monitor pixels,
/// from the widget's corner.
pub struct Backdrop<'a> {
    pub bitmap: &'a ID2D1Bitmap,
    pub offset_x: f32,
    pub offset_y: f32,
}

fn d2d(c: Color) -> D2D1_COLOR_F {
    otb_theme::to_d2d_color(c)
}

fn argb(a: u8, r: u8, g: u8, b: u8) -> Color {
    Color::from_rgba8(r, g, b, a)
}

/// A colour of `0xRRGGBB` with its channels kept to `keep` and `alpha`.
fn shade(value: u32, keep: f32, alpha: f32) -> Color {
    let c = crate::catalog::rgb(value, alpha);
    Color::new((c.r * keep).min(1.0), (c.g * keep).min(1.0), (c.b * keep).min(1.0), alpha)
}

fn linear(dc: &DrawCtx<'_>, stops: &[(f32, Color)], from: (f32, f32), to: (f32, f32)) -> WinResult<ID2D1Brush> {
    let stops: Vec<D2D1_GRADIENT_STOP> = stops.iter().map(|&(position, color)| D2D1_GRADIENT_STOP { position, color: d2d(color) }).collect();
    // SAFETY: a gradient brush on the live context.
    unsafe {
        let target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget = dc.ctx;
        let collection = target.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: Vector2 { X: from.0, Y: from.1 }, endPoint: Vector2 { X: to.0, Y: to.1 } };
        dc.ctx.CreateLinearGradientBrush(&props, None, &collection)?.cast()
    }
}

/// A rounded card filled with a top-left to bottom-right gradient of two `0xRRGGBB` colours (the gallery's keys).
pub fn gradient_card(dc: &mut DrawCtx<'_>, r: Rect, radius: f32, top: u32, bottom: u32) -> WinResult<()> {
    let brush = linear(dc, &[(0.0, crate::catalog::rgb(top, 1.0)), (1.0, crate::catalog::rgb(bottom, 1.0))], (r.left, r.top), (r.right, r.bottom))?;
    // SAFETY: a fill on the live context.
    let shape = g2(dc, r, radius)?;
    // SAFETY: a fill on the live context.
    unsafe { dc.ctx.FillGeometry(&shape, &brush, None) };
    Ok(())
}

/// A soft pool of `color` fading out from `centre` over the radii, inside `area` (`Pool`).
fn pool(dc: &DrawCtx<'_>, area: Rect, centre: (f32, f32), rx: f32, ry: f32, color: Color) -> WinResult<()> {
    let stops = [D2D1_GRADIENT_STOP { position: 0.0, color: d2d(color) }, D2D1_GRADIENT_STOP { position: 1.0, color: d2d(color.with_alpha(0.0)) }];
    // SAFETY: a radial brush filling a rectangle on the live context.
    unsafe {
        let target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget = dc.ctx;
        let collection = target.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
        let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES { center: Vector2 { X: centre.0, Y: centre.1 }, gradientOriginOffset: Vector2::default(), radiusX: rx, radiusY: ry };
        let brush = dc.ctx.CreateRadialGradientBrush(&props, None, &collection)?;
        dc.ctx.FillRectangle(&rect(area), &brush);
    }
    Ok(())
}

fn rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
}

/// The card's outline: continuous (G2) corners of `radius`, as every other card (§1.3), not a circular-arc rounded rect.
fn g2(dc: &DrawCtx<'_>, r: Rect, radius: f32) -> WinResult<windows::Win32::Graphics::Direct2D::ID2D1PathGeometry> {
    otb_theme::build_contour(r, otb_theme::CornerShape::g2(radius)).to_d2d_geometry(dc.factory)
}

/// Draws the wallpaper piece `back` blurred by `blur` monitor pixels at 1x (26 for the glass) at `scale`, as the
/// card's backdrop (C# WidgetMaterial: the half-detail picture blurred with radius 13 x scale, a hard border). Done once
/// per widget into its blur cache (`Canvas::blurred`), never on each redraw.
pub fn blur(ctx: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext, back: &Backdrop<'_>, blur: f32, scale: f32) -> WinResult<()> {
    let blur = blur * scale * 0.5;
    // SAFETY: a blur effect drawn on the live context; the DPI and transform are restored after.
    unsafe {
        let effect = ctx.CreateEffect(&CLSID_D2D1GaussianBlur)?;
        let deviation = blur / 3.0;
        effect.SetValue(0, windows::Win32::Graphics::Direct2D::D2D1_PROPERTY_TYPE_FLOAT, &deviation.to_le_bytes())?;
        // D2D1_BORDER_MODE_HARD: no dark fringe at the picture's edge.
        effect.SetValue(2, windows::Win32::Graphics::Direct2D::D2D1_PROPERTY_TYPE_ENUM, &1u32.to_le_bytes())?;
        effect.SetInput(0, back.bitmap, true);
        let (mut dx, mut dy) = (96.0f32, 96.0f32);
        ctx.GetDpi(&mut dx, &mut dy);
        ctx.SetDpi(96.0, 96.0);
        let mut before = Matrix3x2::identity();
        ctx.GetTransform(&mut before);
        ctx.SetTransform(&Matrix3x2 { M11: 2.0, M12: 0.0, M21: 0.0, M22: 2.0, M31: back.offset_x, M32: back.offset_y });
        let image: windows::Win32::Graphics::Direct2D::ID2D1Image = effect.cast()?;
        ctx.DrawImage(&image, None, None, D2D1_INTERPOLATION_MODE_LINEAR, windows::Win32::Graphics::Direct2D::Common::D2D1_COMPOSITE_MODE_SOURCE_OVER);
        ctx.SetTransform(&before);
        ctx.SetDpi(dx, dy);
    }
    Ok(())
}

/// Draws the card of `w` x `h` DIPs with `radius`: `colours` (top, bottom) for a coloured widget, `navy` for the
/// weather on glass, `bare` for "배경 제거" (no card at all), `tint` the monitor's scheme; `scale` is the monitor's.
#[allow(clippy::too_many_arguments)]
pub fn draw(dc: &mut DrawCtx<'_>, (w, h): (f32, f32), radius: f32, look: &CardLook, tint: &crate::scheme::TileScheme, colours: Option<(u32, u32)>, navy: bool, bare: bool, backdrop: Option<&ID2D1Bitmap>, dark_theme: bool) -> WinResult<()> {
    let card = Rect::from_ltrb(0.0, 0.0, w, h);
    // The backdrop: the blurred wallpaper made once for this widget (`blur`), laid under the card.
    if let Some(back) = backdrop.filter(|_| !bare) {
        // SAFETY: draws a bitmap of the card's size on the live context.
        unsafe { dc.ctx.DrawBitmap(back, Some(&rect(card)), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None) };
    }
    // SAFETY: fills and strokes on the live context.
    unsafe {
        if bare {
            // No card: its place filled at 1/255 so the layered window still takes clicks there.
            let catcher = dc.paint_cache.brush(dc.ctx, dc.generation, Color::new(0.0, 0.0, 0.0, 1.0 / 255.0))?;
            dc.ctx.FillRectangle(&rect(card), &catcher);
        } else if let Some((top, bottom)) = colours {
            let (keep, alpha) = (if dark_theme { 0.8 } else { 1.0 }, if look.glass { 0.86 } else { look.opacity });
            let film = linear(dc, &[(0.0, shade(top, keep, alpha)), (1.0, shade(bottom, keep, alpha))], (w * 0.12, 0.0), (w * 0.88, h))?;
            dc.ctx.FillRectangle(&rect(card), &film);
            // The Fluid light: pale from the upper left, the second colour rising from the lower right.
            pool(dc, card, (w * 0.16, -h * 0.05), w * 0.85, h * 0.8, Color::new(1.0, 1.0, 1.0, if dark_theme { 0.16 } else { 0.3 }))?;
            pool(dc, card, (w, h * 1.05), w * 0.75, h * 0.75, shade(top, keep * 1.15, 0.55))?;
        } else if !look.glass {
            let plain = dc.paint_cache.brush(dc.ctx, dc.generation, tint.surface.with_alpha(look.opacity))?;
            dc.ctx.FillRectangle(&rect(card), &plain);
        } else if navy {
            let film = linear(dc, &[(0.0, argb(255, 0x1B, 0x2D, 0x66)), (1.0, argb(255, 0x1B, 0x45, 0x8E))], (w * 0.1, 0.0), (w * 0.9, h))?;
            dc.ctx.FillRectangle(&rect(card), &film);
        } else {
            let c = tint.surface;
            let lift = |v: f32| v + (1.0 - v) * 0.38;
            let film = linear(dc, &[(0.0, Color::new(lift(c.r), lift(c.g), lift(c.b), (c.a + 22.0 / 255.0).min(1.0))), (0.55, c), (1.0, c)], (w * 0.15, 0.0), (w * 0.7, h))?;
            dc.ctx.FillRectangle(&rect(card), &film);
        }
        // The 1 px rim, in a tone that shows on light and dark wallpapers alike when the outline is asked for.
        let rim_tone = if look.outline { if look.dark { argb(0x5C, 255, 255, 255) } else { argb(0x40, 0, 0, 0) } } else { argb(0x46, 255, 255, 255) };
        let edge_rect = g2(dc, Rect::from_ltrb(0.5, 0.5, w - 0.5, h - 0.5), radius - 0.5)?;
        if !look.glass && !bare && look.outline {
            let edge = dc.paint_cache.brush(dc.ctx, dc.generation, rim_tone)?;
            dc.ctx.DrawGeometry(&edge_rect, &edge, 1.0, None);
        }
        if look.glass && !bare {
            // `GlassOptics.Draw`: a shade at the foot, the sheen, the light-facing rim, the soft reflection.
            let b = Rect::from_ltrb(0.65, 0.65, w - 0.65, h - 0.65);
            let depth = linear(dc, &[(0.0, argb(0, 0, 0, 0)), (0.64, argb(0, 0, 0, 0)), (1.0, argb(27, 8, 16, 27))], (0.0, b.top), (0.0, b.bottom))?;
            dc.ctx.FillRectangle(&rect(b), &depth);
            let sheen_h = (b.height() * 0.42).min(radius * 1.6 + 10.0);
            let sheen = linear(dc, &[(0.0, argb(26, 255, 255, 255)), (1.0, argb(0, 255, 255, 255))], (0.0, b.top), (0.0, b.top + sheen_h))?;
            dc.ctx.FillRectangle(&rect(Rect::from_ltrb(b.left, b.top, b.right, b.top + sheen_h)), &sheen);
            let bw = b.width();
            let rim = linear(
                dc,
                &[(0.0, argb(155, 255, 255, 255)), (0.18, argb(72, 234, 245, 255)), (0.52, argb(12, 215, 231, 250)), (1.0, argb(33, 84, 108, 142))],
                (b.left + bw * 0.18, b.top),
                (b.left + bw * 0.78, b.bottom),
            )?;
            dc.ctx.DrawGeometry(&g2(dc, b, radius)?, &rim, 0.85, None);
            let inner = Rect::from_ltrb(1.5, 1.5, w - 1.5, h - 1.5);
            pool(dc, inner, (inner.left + inner.width() * 0.3, inner.top + inner.height() * 0.12), inner.width() * 0.75, inner.height() * 0.8, argb(10, 255, 255, 255))?;
            let edge = dc.paint_cache.brush(dc.ctx, dc.generation, rim_tone)?;
            dc.ctx.DrawGeometry(&edge_rect, &edge, 1.0, None);
        }
    }
    Ok(())
}
