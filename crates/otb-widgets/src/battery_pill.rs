//! Battery status pill and plug-in charge expansion (`native/src/ui/BatteryPill.h`, `BatteryPill.cpp`).
//!
//! Uses `CornerShape::Pill` strictly (never squircled) matching §5.2 & `continuous-corner-curvature-plan.md` §3.

use otb_core::{Color, Rect};
use otb_gfx::{ClipGuard, DeviceGeneration, LayerGuard};
use otb_theme::{CornerShape, DrawCtx, PaintCache, fill_shape, to_d2d_color};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_GRADIENT_STOP, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_BRUSH_PROPERTIES, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2,
    D2D1_LAYER_PARAMETERS1, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, ID2D1DeviceContext,
    ID2D1LinearGradientBrush, ID2D1RenderTarget,
};
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::core::{Interface, Result as WinResult};
use windows_numerics::{Matrix3x2, Vector2};

use crate::text::{TextAlign, TextFormatCache, draw_text, measure_text_width};

/// Default terminal gradient phase (`BatteryPill.cpp:143` / `custom::kEndPhase`).
pub const DEFAULT_CHARGE_END_PHASE: f32 = 0.25;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BatteryCharge {
    pub morph: f32,
    pub phase: f32,
    pub reveal: f32,
    pub expanded_width: f32,
    pub expanded_height: f32,
}

impl Default for BatteryCharge {
    fn default() -> Self {
        Self {
            morph: 0.0,
            phase: 0.0,
            reveal: 1.0,
            expanded_width: 164.0,
            expanded_height: 32.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PillOptions {
    pub watts: f64,
    pub bolt: f32,
    pub desktop_watts: i32,
    pub desktop_charge_icon: bool,
    pub end_phase: f32,
}

impl Default for PillOptions {
    fn default() -> Self {
        Self {
            watts: -1.0,
            bolt: -1.0,
            desktop_watts: 0,
            desktop_charge_icon: false,
            end_phase: DEFAULT_CHARGE_END_PHASE,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BatteryPillLayout {
    pub pill_rect: Rect,
    pub fill_rect: Rect,
    pub shape: CornerShape,
    pub label: String,
    pub track_color: Color,
    pub fill_color: Option<Color>,
    pub fill_ink: Color,
    pub track_ink: Color,
    pub use_charge_gradient: bool,
    pub charge_phase: f32,
}

/// Evaluates cubic Bezier key spline (`BatteryPill.cpp:44,46`).
fn eval_key_spline(x1: f64, y1: f64, x2: f64, y2: f64, progress: f64) -> f64 {
    let t = progress.clamp(0.0, 1.0);
    if t <= 0.0 || t >= 1.0 {
        return t;
    }
    // Solve X(u) = t with 6 Newton-Raphson iterations then evaluate Y(u).
    let sample_x = |u: f64| {
        let v = 1.0 - u;
        3.0 * v * v * u * x1 + 3.0 * v * u * u * x2 + u * u * u
    };
    let sample_dx = |u: f64| {
        let v = 1.0 - u;
        3.0 * v * v * x1 + 6.0 * v * u * (x2 - x1) + 3.0 * u * u * (1.0 - x2)
    };
    let sample_y = |u: f64| {
        let v = 1.0 - u;
        3.0 * v * v * u * y1 + 3.0 * v * u * u * y2 + u * u * u
    };
    let mut u = t;
    for _ in 0..6 {
        let err = sample_x(u) - t;
        let deriv = sample_dx(u);
        if deriv.abs() < 1e-6 {
            break;
        }
        u = (u - err / deriv).clamp(0.0, 1.0);
    }
    sample_y(u)
}

/// Advances charge animation at `seconds` since plug-in; returns `false` after `3.85s` (`BatteryPill.cpp:41-50`).
pub fn charge_at(seconds: f64, charge: &mut BatteryCharge) -> bool {
    if seconds >= 3.85 {
        return false;
    }
    if seconds < 0.27 {
        charge.morph = eval_key_spline(0.18, 0.8, 0.2, 1.0, seconds / 0.27) as f32;
    } else if seconds < 3.3 {
        charge.morph = 1.0;
    } else {
        charge.morph =
            (1.0 - eval_key_spline(0.2, 0.0, 0.18, 1.0, ((seconds - 3.3) / 0.5).min(1.0))) as f32;
    }
    charge.phase = ((seconds % 1.6) / 1.6) as f32;
    charge.reveal = ((seconds - 0.2) / 0.55).clamp(0.0, 1.0) as f32;
    true
}

/// Queries Windows battery percent (`None` if absent) and AC state (`BatteryPill.cpp:33-39`).
pub fn system_battery_level() -> (Option<i32>, bool) {
    let mut power = SYSTEM_POWER_STATUS::default();
    // SAFETY: `GetSystemPowerStatus` writes into valid stack `SYSTEM_POWER_STATUS`.
    let ok = unsafe { GetSystemPowerStatus(&mut power).is_ok() };
    if !ok || power.BatteryLifePercent > 100 {
        return (None, false);
    }
    (Some(power.BatteryLifePercent as i32), power.ACLineStatus == 1)
}

/// Pure-Rust geometry + palette calculation for `BatteryPill` (`BatteryPill.cpp:52-186`).
pub fn compute_battery_pill_layout(
    at: Rect,
    level: Option<i32>,
    connected: bool,
    on_dark: bool,
    charge: Option<BatteryCharge>,
    options: Option<PillOptions>,
) -> Option<BatteryPillLayout> {
    let opts = options.unwrap_or_default();
    let pill_rect = if let Some(ch) = charge {
        let base_w = at.width();
        let base_h = at.height();
        let grown_w = base_w + (base_w.max(ch.expanded_width) - base_w) * ch.morph;
        let tall = base_h + (base_h.max(ch.expanded_height) - base_h) * ch.morph;
        let mid_y = 0.5 * (at.top + at.bottom);
        Rect::from_ltrb(at.right - grown_w, mid_y - tall * 0.5, at.right, mid_y + tall * 0.5)
    } else {
        at
    };

    let width = pill_rect.width();
    let white = Color::WHITE;
    let light_ink = Color::from_argb(0xFF14201C);
    let mut track = if on_dark { 0xFFA7B0AB } else { 0xFF2A322E };
    let rest_ink = if on_dark { light_ink } else { white };
    let plugged = connected || charge.is_some();
    if plugged && on_dark {
        track = 0xFF55605B;
    }

    let Some(pct) = level else {
        if opts.desktop_watts <= 0 {
            return None;
        }
        let share = if opts.watts >= 0.0 {
            (opts.watts / opts.desktop_watts as f64).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let label = if opts.watts >= 0.0 {
            format!("{:.0} W", opts.watts.round())
        } else {
            format!("{} W", opts.desktop_watts)
        };
        let fill_right = pill_rect.left + width * (share as f32);
        let fill_rect = Rect::from_ltrb(pill_rect.left, pill_rect.top, fill_right, pill_rect.bottom);
        return Some(BatteryPillLayout {
            pill_rect,
            fill_rect,
            shape: CornerShape::Pill,
            label,
            track_color: Color::from_argb(if opts.desktop_charge_icon && !on_dark {
                0xFF2A322E
            } else if opts.desktop_charge_icon {
                0xFF55605B
            } else {
                track
            }),
            fill_color: if opts.desktop_charge_icon {
                None
            } else {
                Some(Color::from_argb(if on_dark { 0xFFFFFFFF } else { 0xFF0F1512 }))
            },
            fill_ink: if opts.desktop_charge_icon { white } else { rest_ink },
            track_ink: if opts.desktop_charge_icon { white } else { rest_ink },
            use_charge_gradient: opts.desktop_charge_icon && share > 0.0,
            charge_phase: opts.end_phase,
        });
    };

    let clamped = pct.clamp(0, 100);
    let share = (clamped as f32 / 100.0) * charge.map_or(1.0, |c| c.reveal);
    let fill_right = pill_rect.left + width * share;
    let fill_rect = Rect::from_ltrb(pill_rect.left, pill_rect.top, fill_right, pill_rect.bottom);
    let low = clamped <= 20 && !plugged;
    let fill_argb = if low {
        if on_dark { 0xFFE0606C } else { 0xFFB92835 }
    } else if on_dark {
        if plugged { 0xFF8A9690 } else { 0xFFFFFFFF }
    } else {
        0xFF0F1512
    };

    Some(BatteryPillLayout {
        pill_rect,
        fill_rect,
        shape: CornerShape::Pill,
        label: clamped.to_string(),
        track_color: Color::from_argb(track),
        fill_color: if plugged || clamped <= 0 {
            None
        } else {
            Some(Color::from_argb(fill_argb))
        },
        fill_ink: if low || !on_dark || plugged {
            white
        } else {
            light_ink
        },
        track_ink: if plugged { white } else { rest_ink },
        use_charge_gradient: plugged && share > 0.0,
        charge_phase: charge.map_or(opts.end_phase, |c| c.phase),
    })
}

fn build_charge_gradient(
    ctx: &ID2D1DeviceContext,
    phase: f32,
    left: f32,
    right: f32,
) -> WinResult<ID2D1LinearGradientBrush> {
    let blend = ((phase * std::f32::consts::TAU).sin() + 1.0) * 0.5;
    let purple = Color::from_argb(0xFF9D70FF);
    let cyan = Color::from_argb(0xFF1BDBF1);
    let blue = Color::from_argb(0xFF1D26F6);
    let stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: to_d2d_color(purple.lerp(cyan, blend)),
        },
        D2D1_GRADIENT_STOP {
            position: 0.48,
            color: to_d2d_color(cyan.lerp(blue, blend)),
        },
        D2D1_GRADIENT_STOP {
            position: 1.0,
            color: to_d2d_color(blue.lerp(purple, blend)),
        },
    ];
    // SAFETY: `stops` array lives across `CreateGradientStopCollection` and `CreateLinearGradientBrush`.
    unsafe {
        let rt: ID2D1RenderTarget = ctx.cast()?;
        let collection =
            rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: Vector2 { X: left, Y: 0.0 },
            endPoint: Vector2 {
                X: right.max(left + 1.0),
                Y: 0.0,
            },
        };
        let brush_props = D2D1_BRUSH_PROPERTIES {
            opacity: 1.0,
            transform: Matrix3x2 {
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

/// Renders the `BatteryPill` inside `dc` clipped strictly to a `CornerShape::Pill` silhouette.
#[allow(clippy::too_many_arguments)]
pub fn draw_battery_pill(
    dc: &mut DrawCtx<'_>,
    write_factory: &IDWriteFactory,
    formats: &mut TextFormatCache,
    at: Rect,
    level: Option<i32>,
    connected: bool,
    on_dark: bool,
    charge: Option<BatteryCharge>,
    options: Option<PillOptions>,
) -> WinResult<()> {
    let Some(layout) = compute_battery_pill_layout(at, level, connected, on_dark, charge, options)
    else {
        return Ok(());
    };

    dc.geom_cache.bind_generation(dc.generation);
    let capsule = dc
        .geom_cache
        .get_or_build(dc.factory, layout.pill_rect, layout.shape)?;
    let layer_params = D2D1_LAYER_PARAMETERS1 {
        contentBounds: D2D_RECT_F {
            left: f32::NEG_INFINITY,
            top: f32::NEG_INFINITY,
            right: f32::INFINITY,
            bottom: f32::INFINITY,
        },
        geometricMask: std::mem::ManuallyDrop::new(Some(capsule)),
        maskAntialiasMode: windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        maskTransform: Matrix3x2 {
            M11: 1.0,
            M12: 0.0,
            M21: 0.0,
            M22: 1.0,
            M31: layout.pill_rect.left,
            M32: layout.pill_rect.top,
        },
        opacity: 1.0,
        opacityBrush: std::mem::ManuallyDrop::new(None),
        layerOptions: windows::Win32::Graphics::Direct2D::D2D1_LAYER_OPTIONS1_NONE,
    };

    let _layer = LayerGuard::push(dc.ctx, &layer_params, None);
    let _ = std::mem::ManuallyDrop::into_inner(layer_params.geometricMask);

    fill_shape(
        dc,
        layout.pill_rect,
        layout.shape,
        layout.track_color,
    )?;

    if layout.fill_rect.width() > 0.0 {
        if layout.use_charge_gradient {
            let grad = build_charge_gradient(
                dc.ctx,
                layout.charge_phase,
                layout.pill_rect.left,
                layout.pill_rect.right,
            )?;
            let rect_d2 = D2D_RECT_F {
                left: layout.fill_rect.left,
                top: layout.fill_rect.top,
                right: layout.fill_rect.right,
                bottom: layout.fill_rect.bottom,
            };
            // SAFETY: valid layer and gradient brush.
            unsafe { dc.ctx.FillRectangle(&rect_d2, &grad) };
        } else if let Some(fill_c) = layout.fill_color {
            let fill_brush = dc.paint_cache.brush(dc.ctx, dc.generation, fill_c)?;
            let rect_d2 = D2D_RECT_F {
                left: layout.fill_rect.left,
                top: layout.fill_rect.top,
                right: layout.fill_rect.right,
                bottom: layout.fill_rect.bottom,
            };
            // SAFETY: valid brush and rect.
            unsafe { dc.ctx.FillRectangle(&rect_d2, &fill_brush) };
        }
    }

    draw_digits(
        dc.ctx,
        write_factory,
        formats,
        dc.paint_cache,
        dc.generation,
        &layout,
    )?;
    Ok(())
}

fn draw_digits(
    ctx: &ID2D1DeviceContext,
    write_factory: &IDWriteFactory,
    formats: &mut TextFormatCache,
    paint_cache: &mut PaintCache,
    generation: DeviceGeneration,
    layout: &BatteryPillLayout,
) -> WinResult<()> {
    let h = layout.pill_rect.height();
    let w = layout.pill_rect.width();
    let mut size = h * 0.61;
    let mut fmt = formats.message(write_factory, size, 600, TextAlign::Leading, false)?;
    let mut text_w = measure_text_width(write_factory, &fmt, &layout.label);
    if text_w > w - 8.0 && text_w > 0.0 {
        let shrink = ((w - 8.0) / text_w).max(0.5);
        size *= shrink;
        fmt = formats.message(write_factory, size, 600, TextAlign::Leading, false)?;
        text_w = measure_text_width(write_factory, &fmt, &layout.label);
    }
    let text_x = layout.pill_rect.left + (w - text_w) * 0.5;
    let text_rect = Rect::from_ltrb(
        text_x,
        layout.pill_rect.top - 2.0,
        text_x + text_w + 2.0,
        layout.pill_rect.bottom + 2.0,
    );

    let fill_right = layout.fill_rect.right;
    let passes = [
        (
            Rect::from_ltrb(
                layout.pill_rect.left,
                layout.pill_rect.top,
                fill_right.max(layout.pill_rect.left),
                layout.pill_rect.bottom,
            ),
            layout.fill_ink,
        ),
        (
            Rect::from_ltrb(
                fill_right.min(layout.pill_rect.right),
                layout.pill_rect.top,
                layout.pill_rect.right,
                layout.pill_rect.bottom,
            ),
            layout.track_ink,
        ),
    ];

    for (clip, ink) in passes {
        if clip.width() <= 0.0 {
            continue;
        }
        let d2_clip = D2D_RECT_F {
            left: clip.left,
            top: clip.top,
            right: clip.right,
            bottom: clip.bottom,
        };
        let _clip = ClipGuard::push(ctx, &d2_clip, D2D1_ANTIALIAS_MODE_ALIASED);
        draw_text(
            ctx,
            paint_cache,
            generation,
            &layout.label,
            &fmt,
            text_rect,
            ink,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_pill_uses_pill_shape_and_low_battery_red() {
        let rect = Rect::from_xywh(0.0, 0.0, 62.0, 25.0);
        let low = compute_battery_pill_layout(rect, Some(15), false, false, None, None)
            .expect("battery layout");
        assert_eq!(low.shape, CornerShape::Pill);
        assert_eq!(low.fill_color, Some(Color::from_argb(0xFFB92835)));

        let mut ch = BatteryCharge::default();
        assert!(charge_at(0.15, &mut ch));
        assert!(ch.morph > 0.0 && ch.morph <= 1.0);
        assert!(!charge_at(3.9, &mut ch));
    }

    #[test]
    fn repro_desktop_on_dark_non_charge_text_contrasts_white_fill() {
        let rect = Rect::from_xywh(0.0, 0.0, 74.0, 28.0);
        let opts = PillOptions {
            desktop_watts: 65,
            desktop_charge_icon: false,
            ..Default::default()
        };
        let layout = compute_battery_pill_layout(rect, None, false, true, None, Some(opts))
            .expect("desktop battery pill layout");
        // On dark dock without charge icon: fill is white (0xFFFFFFFF), so text MUST be dark (0xFF14201C), NOT white-on-white!
        assert_eq!(layout.fill_color, Some(Color::from_argb(0xFFFFFFFF)));
        assert_eq!(layout.fill_ink, Color::from_argb(0xFF14201C));
    }
}
