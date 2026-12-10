//! Capsule sliders (Glass & Classic) preserving `Pill` tracks and low-value `Circle` dots (`native/src/ui/PillSlider.h`, `PillSlider.cpp`).

use otb_core::{Color, Rect};
use otb_theme::{CornerShape, DrawCtx, ThemeStyle, fill_shape, on_face_color, stroke_shape};
use windows::Win32::Graphics::Direct2D::Common::D2D1_GRADIENT_STOP;
use windows::Win32::Graphics::Direct2D::{
    D2D1_BRUSH_PROPERTIES, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, ID2D1RenderTarget,
};
use windows::core::{Interface, Result as WinResult};
use windows_numerics::{Matrix3x2, Vector2};

use otb_theme::to_d2d_color;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PillSliderFill {
    pub rect: Rect,
    pub shape: CornerShape,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PillSliderLayout {
    pub track_rect: Rect,
    pub track_shape: CornerShape,
    pub fill: Option<PillSliderFill>,
}

/// Computes Glass slider geometry (`PillSlider.cpp:40-62`): track and fill always keep `CornerShape::Pill`.
pub fn compute_glass_slider_layout(rect: Rect, value: i32, vertical: bool) -> PillSliderLayout {
    let w = rect.width().max(0.0);
    let h = rect.height().max(0.0);
    let clamped = value.clamp(0, 100) as f32 / 100.0;
    let fill_len = (if vertical { h } else { w }) * clamped;
    let fill = if fill_len > 0.0 {
        let filled = if vertical {
            Rect::from_ltrb(rect.left, rect.bottom - fill_len, rect.right, rect.bottom)
        } else {
            Rect::from_ltrb(rect.left, rect.top, rect.left + fill_len, rect.bottom)
        };
        Some(PillSliderFill {
            rect: filled,
            shape: CornerShape::Pill,
        })
    } else {
        None
    };

    PillSliderLayout {
        track_rect: rect,
        track_shape: CornerShape::Pill,
        fill,
    }
}

/// Computes Classic slider geometry (`PillSlider.cpp:114-120`): grows as a `Circle` dot up to value 10, then `Pill`.
pub fn compute_classic_slider_layout(rect: Rect, value: i32) -> PillSliderLayout {
    let w = rect.width().max(0.0);
    let h = rect.height().max(0.0);
    let p = value.clamp(0, 100) as f32;
    let fill = if p > 0.0 {
        let diameter = w.min(h);
        if p < 10.0 {
            let dot = diameter * (p / 10.0);
            Some(PillSliderFill {
                rect: Rect::from_ltrb(
                    rect.left + (diameter - dot) * 0.5,
                    rect.top + (h - dot) * 0.5,
                    rect.left + (diameter + dot) * 0.5,
                    rect.top + (h + dot) * 0.5,
                ),
                shape: CornerShape::Circle,
            })
        } else {
            let right = rect.left + diameter + (w - diameter) * ((p - 10.0) / 90.0);
            Some(PillSliderFill {
                rect: Rect::from_ltrb(rect.left, rect.top, right, rect.bottom),
                shape: CornerShape::Pill,
            })
        }
    } else {
        None
    };

    PillSliderLayout {
        track_rect: rect,
        track_shape: CornerShape::Pill,
        fill,
    }
}

/// Draws Glass PillSlider (`PillSlider.cpp:40-101`) using `Pill` geometry + optics rim.
pub fn draw_glass_slider(
    dc: &mut DrawCtx<'_>,
    style: ThemeStyle,
    rect: Rect,
    value: i32,
    optics: bool,
    vertical: bool,
) -> WinResult<()> {
    let layout = compute_glass_slider_layout(rect, value, vertical);

    if style.glass95() {
        otb_theme::draw_film(dc, style, layout.track_rect, layout.track_shape, 1.0)?;
    } else {
        fill_shape(
            dc,
            layout.track_rect,
            layout.track_shape,
            Color::from_rgba8(0x77, 0x81, 0x7F, 0x3C),
        )?;
    }

    if let Some(fill) = layout.fill {
        let fill_color = if style.glass95() {
            on_face_color(style, 1.0)
        } else {
            Color::from_rgba8(0xF4, 0xF8, 0xF5, 0xFF)
        };
        fill_shape(dc, fill.rect, fill.shape, fill_color)?;
    }

    if style.glass95() && optics {
        // Soft glass optics rim at 0.65 DIP (`PillSlider.cpp:62-80`).
        let rim_stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: to_d2d_color(Color::from_rgba8(255, 255, 255, 180)),
            },
            D2D1_GRADIENT_STOP {
                position: 0.18,
                color: to_d2d_color(Color::from_rgba8(234, 245, 255, 92)),
            },
            D2D1_GRADIENT_STOP {
                position: 0.52,
                color: to_d2d_color(Color::from_rgba8(215, 231, 250, 12)),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: to_d2d_color(Color::from_rgba8(84, 108, 142, 58)),
            },
        ];
        let (inset_rect, inset_shape) = otb_theme::stroke_g2(rect, CornerShape::Pill, 1.3);
        let geom = dc
            .geom_cache
            .get_or_build(dc.factory, inset_rect, inset_shape)?;
        let bw = inset_rect.width();
        // SAFETY: gradient collection and linear gradient brush constructed cleanly on `dc.ctx`.
        unsafe {
            let rt: ID2D1RenderTarget = dc.ctx.cast()?;
            let collection =
                rt.CreateGradientStopCollection(&rim_stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 {
                    X: inset_rect.left + bw * 0.18,
                    Y: inset_rect.top,
                },
                endPoint: Vector2 {
                    X: inset_rect.left + bw * 0.78,
                    Y: inset_rect.bottom,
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
            let rim_brush = dc
                .ctx
                .CreateLinearGradientBrush(&props, Some(&brush_props), &collection)?;
            dc.ctx.DrawGeometry(&geom, &rim_brush, 0.65, None);
        }
    }
    Ok(())
}

/// Draws Classic UI 8.5 PillSlider (`PillSlider.cpp:107-135`).
pub fn draw_classic_slider(
    dc: &mut DrawCtx<'_>,
    rect: Rect,
    value: i32,
) -> WinResult<()> {
    let layout = compute_classic_slider_layout(rect, value);
    fill_shape(
        dc,
        layout.track_rect,
        layout.track_shape,
        Color::from_rgba8(0, 0, 0, 0x26),
    )?;
    stroke_shape(
        dc,
        layout.track_rect,
        layout.track_shape,
        Color::from_rgba8(0x8B, 0x96, 0x92, 0x28),
        0.7,
    )?;
    if let Some(fill) = layout.fill {
        fill_shape(
            dc,
            fill.rect,
            fill.shape,
            Color::from_rgba8(0xF4, 0xF8, 0xF5, 0xFF),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_low_value_uses_true_circle_dot_and_switches_to_pill() {
        let track = Rect::from_xywh(0.0, 0.0, 200.0, 32.0);
        let low = compute_classic_slider_layout(track, 5);
        assert_eq!(low.track_shape, CornerShape::Pill);
        let low_fill = low.fill.expect("fill at 5%");
        assert_eq!(low_fill.shape, CornerShape::Circle);
        assert!((low_fill.rect.width() - 16.0).abs() < 1e-4);
        assert!((low_fill.rect.height() - 16.0).abs() < 1e-4);

        let high = compute_classic_slider_layout(track, 55);
        let high_fill = high.fill.expect("fill at 55%");
        assert_eq!(high_fill.shape, CornerShape::Pill);
        assert!((high_fill.rect.width() - 116.0).abs() < 1e-4);
    }
}
