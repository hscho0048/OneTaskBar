//! Fluid UI color tokens and G2 membrane geometry (`native/src/ui/FluidLook.cpp`, `Fluid.cpp`).
//!
//! Replaces circular `k = 0.5523` membrane corners (`FluidLook.cpp:226`) with true 3-cubic-Bézier G2
//! continuous corners (`geometry::compute_local_g2_corner`) while keeping the inward edge groove.

use otb_core::{Color, Point, Rect};

use crate::geometry::{
    Contour, CornerShape, PathSegment, ResolvedCornerShape, build_contour, compute_local_g2_corner,
    resolve_shape,
};

/// Fluid glow presets matching `native/src/ui/Fluid.cpp:17-19`.
pub const GLOW_PRESETS_RGB: [u32; 5] = [0xFF8A3D, 0xFF5C9E, 0x9A6BFF, 0x3D9BFF, 0x3DD68C];
pub const GLOW_FALLBACK_RGB: u32 = 0xFF8A3D;
pub const GLOW_SILVER_RGB: u32 = 0xE4EAF4;

/// Which edge carries a groove on a `MembraneSheet` (`FluidLook.h:51`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GrooveEdge {
    Top = 0,
    Left = 1,
    Right = 2,
    Bottom = 3,
}

/// Membrane descriptor (`FluidLook.h:48-55`) upgraded to accept full `CornerShape` tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MembraneSheet {
    pub bounds: Rect,
    pub shape: CornerShape,
    pub edge: GrooveEdge,
    pub depth: f32,
    pub at: f32,
    pub wide: f32,
}

impl Default for MembraneSheet {
    fn default() -> Self {
        Self {
            bounds: Rect::default(),
            shape: CornerShape::g2(20.0),
            edge: GrooveEdge::Top,
            depth: 0.0,
            at: 0.0,
            wide: 64.0,
        }
    }
}

/// Computes `FieldAlpha` (`FluidLook.h:23-26`) for `day` mode and background readability `level`.
#[inline]
pub fn field_alpha(day: bool, level: i32) -> f32 {
    let base = if day { 0.32 } else { 0.26 };
    (base + 0.13 * (level.max(0) as f32)).min(0.84)
}

#[inline]
pub fn card_color(day: bool, alpha: f32) -> Color {
    Color::new(1.0, 1.0, 1.0, (if day { 0.9 } else { 0.13 }) * alpha)
}

#[inline]
pub fn pill_color(day: bool, alpha: f32) -> Color {
    if day {
        Color::from_rgba8(252, 252, 253, (alpha * 255.0).round() as u8)
    } else {
        Color::from_rgba8(38, 40, 52, (alpha * 255.0).round() as u8)
    }
}

#[inline]
pub fn ink_color(day: bool, alpha: f32) -> Color {
    if day {
        Color::from_rgba8(18, 19, 22, (alpha * 255.0).round() as u8)
    } else {
        Color::from_rgba8(245, 247, 250, (alpha * 255.0).round() as u8)
    }
}

#[inline]
pub fn faded_color(day: bool, alpha: f32) -> Color {
    if day {
        Color::from_rgba8(110, 113, 122, (alpha * 255.0).round() as u8)
    } else {
        Color::from_rgba8(178, 183, 198, (alpha * 255.0).round() as u8)
    }
}

/// Hue-shifts a Fluid base color toward the active `glow` color (`Fluid.cpp:139-155`).
pub fn tint_for_glow(c: Color, glow_rgb: u32, glow_enabled: bool) -> Color {
    let gr = ((glow_rgb >> 16) & 0xFF) as f64 / 255.0;
    let gg = ((glow_rgb >> 8) & 0xFF) as f64 / 255.0;
    let gb = (glow_rgb & 0xFF) as f64 / 255.0;

    let top = gr.max(gg).max(gb);
    let span = top - gr.min(gg).min(gb);
    let hue = |r: f64, g: f64, b: f64, max: f64, delta: f64| -> f64 {
        if (max - r).abs() < 1e-12 {
            ((g - b) / delta + 6.0).rem_euclid(6.0)
        } else if (max - g).abs() < 1e-12 {
            (b - r) / delta + 2.0
        } else {
            (r - g) / delta + 4.0
        }
    };

    let turn = if span > 0.02 {
        hue(gr, gg, gb, top, span) * 60.0 - 23.8
    } else {
        0.0
    };
    let scale = if !glow_enabled || span <= 0.02 {
        0.0
    } else {
        (span / top / 0.76).min(1.15)
    };

    let cr = c.r as f64;
    let cg = c.g as f64;
    let cb = c.b as f64;
    let max = cr.max(cg).max(cb);
    let delta = max - cr.min(cg).min(cb);
    if delta < 0.004 {
        return c;
    }

    let rotated_hue = (hue(cr, cg, cb, max, delta) * 60.0 + turn + 720.0).rem_euclid(360.0);
    let chroma = max.min(delta * scale);
    let x = chroma * (1.0 - ((rotated_hue / 60.0) % 2.0 - 1.0).abs());
    let m = max - chroma;

    let (rr, gg2, bb) = if rotated_hue < 60.0 {
        (chroma, x, 0.0)
    } else if rotated_hue < 120.0 {
        (x, chroma, 0.0)
    } else if rotated_hue < 180.0 {
        (0.0, chroma, x)
    } else if rotated_hue < 240.0 {
        (0.0, x, chroma)
    } else if rotated_hue < 300.0 {
        (x, 0.0, chroma)
    } else {
        (chroma, 0.0, x)
    };
    Color::new((rr + m) as f32, (gg2 + m) as f32, (bb + m) as f32, c.a)
}

/// Builds a pure-Rust G2 membrane contour (`FluidLook.cpp:220-264` with G2 corners instead of `k=0.5523`).
pub fn build_membrane_contour(sheet: &MembraneSheet) -> Contour {
    let w = sheet.bounds.width().max(1.0);
    let h = sheet.bounds.height().max(1.0);
    let l = sheet.bounds.left;
    let t = sheet.bounds.top;
    let r = l + w;
    let b = t + h;
    let norm = Rect::from_ltrb(l, t, r, b);

    if sheet.depth <= 0.5 {
        return build_contour(norm, sheet.shape);
    }

    let resolved = resolve_shape(norm, sheet.shape);
    let (rad, smooth, circular_only) = match resolved {
        ResolvedCornerShape::Rect => (0.0f32, 0.0f32, true),
        ResolvedCornerShape::Circle | ResolvedCornerShape::Pill => (0.5 * w.min(h), 0.0, true),
        ResolvedCornerShape::IconSquircle => {
            return build_contour(norm, CornerShape::IconSquircle);
        }
        ResolvedCornerShape::ContinuousG2 { radius, smoothing } => (radius, smoothing, false),
    };

    let corner = compute_local_g2_corner(rad as f64, smooth as f64);
    let p = corner.p as f32;
    let start = Point::new(l + p, t);
    let mut segments = Vec::with_capacity(20);

    let push_groove = |segs: &mut Vec<PathSegment>,
                       edge: GrooveEdge,
                       u: Point,
                       n: Point| {
        if sheet.edge != edge || sheet.depth <= 0.5 {
            return;
        }
        let flat = matches!(edge, GrooveEdge::Top | GrooveEdge::Bottom);
        let from = (if flat { l } else { t }) + p;
        let to = (if flat { r } else { b }) - p;
        let wide = sheet.wide.min(to - from);
        if wide <= 28.0 {
            return;
        }
        let deep = (sheet.depth * (wide / sheet.wide).min(1.0))
            .min(0.5 * if flat { h } else { w });
        let middle = sheet
            .at
            .clamp(from + wide * 0.5, (to - wide * 0.5).max(from + wide * 0.5));
        let center = if flat {
            Point::new(middle, if edge == GrooveEdge::Top { t } else { b })
        } else {
            Point::new(if edge == GrooveEdge::Left { l } else { r }, middle)
        };
        let at = |along: f32, inward: f32| {
            Point::new(
                center.x + u.x * along + n.x * inward,
                center.y + u.y * along + n.y * inward,
            )
        };
        segs.push(PathSegment::Line(at(-wide * 0.5, 0.0)));
        segs.push(PathSegment::CubicBezier(
            at(-wide * 0.25, 0.0),
            at(-wide * 0.25, deep),
            at(0.0, deep),
        ));
        segs.push(PathSegment::CubicBezier(
            at(wide * 0.25, deep),
            at(wide * 0.25, 0.0),
            at(wide * 0.5, 0.0),
        ));
    };

    let map_corner = |apex: Point, inc: Point, out: Point, pt: (f64, f64)| -> Point {
        Point::new(
            (apex.x as f64 + pt.0 * inc.x as f64 + pt.1 * out.x as f64) as f32,
            (apex.y as f64 + pt.0 * inc.y as f64 + pt.1 * out.y as f64) as f32,
        )
    };
    let push_corner = |segs: &mut Vec<PathSegment>, apex: Point, inc: Point, out: Point| {
        if circular_only {
            segs.push(PathSegment::CubicBezier(
                map_corner(apex, inc, out, corner.c2[1]),
                map_corner(apex, inc, out, corner.c2[2]),
                map_corner(apex, inc, out, corner.c2[3]),
            ));
        } else {
            for bez in [&corner.c1, &corner.c2, &corner.c3] {
                segs.push(PathSegment::CubicBezier(
                    map_corner(apex, inc, out, bez[1]),
                    map_corner(apex, inc, out, bez[2]),
                    map_corner(apex, inc, out, bez[3]),
                ));
            }
        }
    };

    // Top edge (left -> right) + top-right G2 corner.
    push_groove(&mut segments, GrooveEdge::Top, Point::new(1.0, 0.0), Point::new(0.0, 1.0));
    segments.push(PathSegment::Line(Point::new(r - p, t)));
    if p > 1e-4 {
        push_corner(
            &mut segments,
            Point::new(r, t),
            Point::new(1.0, 0.0),
            Point::new(0.0, 1.0),
        );
    }

    // Right edge (top -> bottom) + bottom-right G2 corner.
    push_groove(&mut segments, GrooveEdge::Right, Point::new(0.0, 1.0), Point::new(-1.0, 0.0));
    segments.push(PathSegment::Line(Point::new(r, b - p)));
    if p > 1e-4 {
        push_corner(
            &mut segments,
            Point::new(r, b),
            Point::new(0.0, 1.0),
            Point::new(-1.0, 0.0),
        );
    }

    // Bottom edge (right -> left) + bottom-left G2 corner.
    push_groove(&mut segments, GrooveEdge::Bottom, Point::new(-1.0, 0.0), Point::new(0.0, -1.0));
    segments.push(PathSegment::Line(Point::new(l + p, b)));
    if p > 1e-4 {
        push_corner(
            &mut segments,
            Point::new(l, b),
            Point::new(-1.0, 0.0),
            Point::new(0.0, -1.0),
        );
    }

    // Left edge (bottom -> top) + top-left G2 corner.
    push_groove(&mut segments, GrooveEdge::Left, Point::new(0.0, -1.0), Point::new(1.0, 0.0));
    segments.push(PathSegment::Line(Point::new(l, t + p)));
    if p > 1e-4 {
        push_corner(
            &mut segments,
            Point::new(l, t),
            Point::new(0.0, -1.0),
            Point::new(1.0, 0.0),
        );
    }

    Contour {
        start,
        segments,
        resolved,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn membrane_uses_g2_corners_and_embeds_groove() {
        let sheet = MembraneSheet {
            bounds: Rect::from_xywh(0.0, 0.0, 260.0, 140.0),
            shape: CornerShape::g2(20.0),
            edge: GrooveEdge::Top,
            depth: 10.0,
            at: 130.0,
            wide: 64.0,
        };
        let contour = build_membrane_contour(&sheet);
        let cubics = contour
            .segments
            .iter()
            .filter(|s| matches!(s, PathSegment::CubicBezier(..)))
            .count();
        // 4 G2 corners * 3 cubics + 2 groove cubics = 14 cubics.
        assert_eq!(cubics, 14);
        assert!(contour.segments.iter().any(|seg| match *seg {
            PathSegment::CubicBezier(_, _, end) => (end.y - 10.0).abs() < 1e-4,
            _ => false,
        }));
    }
}
