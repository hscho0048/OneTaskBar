//! Single G2 continuous-corner geometry engine, radius tokens, concentricity, and D2D path cache.
//!
//! Replaces G1 `FillRoundedRectangle` / uncached superellipse polylines (`native/src/ui/Shapes.cpp:9-54`)
//! and follows `docs/RUST_MIGRATION_REFACTOR_PLAN.md` §5.2 plus `continuous-corner-curvature-plan.md` §4:
//! - Three cubic Béziers per corner for `ContinuousG2` (`kappa(0) == 0` at flat edges, `kappa(1) == 1/r` at arc joins).
//! - Explicit circle/pill preservation (`CornerShape::Circle`, `CornerShape::Pill`, and `w == h && r >= w/2`).
//! - Continuous convergence to a circular capsule (`Pill`) as `radius -> min(w, h)/2`.
//! - Concentric nesting (`concentric(outer, inset)`) and stroke inset (`stroke_g2` = `width * 0.5`).

use otb_core::{Point, Rect};
use otb_gfx::DeviceGeneration;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D1_FILL_MODE_WINDING,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ELLIPSE, ID2D1Factory1, ID2D1Geometry, ID2D1PathGeometry,
};
#[cfg(test)]
use windows::core::Interface;
use windows::core::Result as WinResult;
use windows_numerics::Vector2;

use crate::icon_shape;
use crate::lru::LruCache;

/// Default Figma/Apple-aligned G2 corner smoothing factor.
pub const DEFAULT_SMOOTHING: f32 = 0.6;
/// Quarter-circle cubic Bézier constant `4 * (sqrt(2) - 1) / 3`.
pub const CIRCLE_KAPPA: f64 = 0.5522847498307936;
/// Default LRU capacity for `GeometryCache` (`docs/RUST_MIGRATION_REFACTOR_PLAN.md` §0.1).
pub const DEFAULT_GEOMETRY_CACHE_CAP: usize = 128;

/// Rounded shape classification across all surfaces, controls, cards, pills, circles, and app icons.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CornerShape {
    /// True G2 continuous corner (3 cubic Béziers per corner).
    ContinuousG2 { radius: f32, smoothing: f32 },
    /// True circular shape (`border-radius: 50%`); never squircled.
    Circle,
    /// Stadium/capsule (`r = min(w, h) / 2` circular caps + straight sides); never squircled.
    Pill,
    /// Superellipse app icon silhouette (`n = 2.8`, matching `IconShape.cpp:18`).
    IconSquircle,
}

impl CornerShape {
    #[inline]
    pub const fn g2(radius: f32) -> Self {
        Self::ContinuousG2 {
            radius,
            smoothing: DEFAULT_SMOOTHING,
        }
    }

    #[inline]
    pub const fn g2_with_smoothing(radius: f32, smoothing: f32) -> Self {
        Self::ContinuousG2 { radius, smoothing }
    }
}

/// Design-token radius ladder aligned with OneTaskBar C++ surfaces and `docs/RUST_MIGRATION_REFACTOR_PLAN.md` §1.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RadiusToken {
    /// 2 DIP: slider tracks, fine dividers (`SettingsBlocks.cpp:255`).
    Micro,
    /// 4 DIP: compact media artwork thumbnails.
    MediaXs,
    /// 8 DIP: small chips, badges, inner pill accents.
    Chip,
    /// 10 DIP: compact inner controls and segmented cells.
    ControlSm,
    /// 12 DIP: standard controls, buttons, text fields (`DetailPanel.cpp`, §1.2).
    Control,
    /// 16 DIP: toolbar tiles, small cards.
    Tile,
    /// 22 DIP: secondary cards (`DetailPanel.cpp:553`).
    Card,
    /// 24 DIP: Glass95 menu / primary panels (`GlassMenu.cpp:24`, `SettingsWindow`).
    Panel,
    /// 28 DIP: modal sheets, top-level popovers (`SettingsWindow.cpp:346`, `SearchPanel.cpp:32`).
    Dialog,
    /// 32 DIP: launcher / Start panel (`StartMenu.cpp:33`).
    Launcher,
    /// 38 DIP: Dynamic Island cards (`IslandParts.h:19`).
    IslandCard,
}

impl RadiusToken {
    #[inline]
    pub const fn dip(self) -> f32 {
        match self {
            Self::Micro => 2.0,
            Self::MediaXs => 4.0,
            Self::Chip => 8.0,
            Self::ControlSm => 10.0,
            Self::Control => 12.0,
            Self::Tile => 16.0,
            Self::Card => 22.0,
            Self::Panel => 24.0,
            Self::Dialog => 28.0,
            Self::Launcher => 32.0,
            Self::IslandCard => 38.0,
        }
    }

    #[inline]
    pub const fn shape(self) -> CornerShape {
        CornerShape::g2(self.dip())
    }
}

/// Normalizes non-finite or out-of-range G2 parameters identically across resolution and cache keys (§1.5-E #15).
#[inline]
pub(crate) fn sanitize_g2_params(radius: f32, smoothing: f32) -> (f32, f32) {
    let r = if radius.is_finite() {
        radius.max(0.0)
    } else {
        0.0
    };
    let s = if smoothing.is_finite() {
        smoothing.clamp(0.0, 1.0)
    } else {
        0.0
    };
    (r, s)
}

/// Computes the centered inscribed circle ellipse (`D2D1_ELLIPSE`) for `rect` (§1.5-E #14).
#[inline]
pub fn centered_circle_ellipse(rect: Rect) -> D2D1_ELLIPSE {
    let w = if rect.width().is_finite() {
        rect.width().max(0.0)
    } else {
        0.0
    };
    let h = if rect.height().is_finite() {
        rect.height().max(0.0)
    } else {
        0.0
    };
    let radius = 0.5 * w.min(h);
    D2D1_ELLIPSE {
        point: Vector2 {
            X: rect.left + 0.5 * w,
            Y: rect.top + 0.5 * h,
        },
        radiusX: radius,
        radiusY: radius,
    }
}

/// Canonical resolved shape after circle/pill preservation and bounds clamping.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ResolvedCornerShape {
    Rect,
    Circle,
    Pill,
    IconSquircle,
    ContinuousG2 { radius: f32, smoothing: f32 },
}

/// Resolves `shape` for `rect`, guaranteeing circle/pill preservation and smooth convergence.
pub fn resolve_shape(rect: Rect, shape: CornerShape) -> ResolvedCornerShape {
    let w = if rect.width().is_finite() {
        rect.width().max(0.0)
    } else {
        0.0
    };
    let h = if rect.height().is_finite() {
        rect.height().max(0.0)
    } else {
        0.0
    };
    let half_min = 0.5 * w.min(h);
    if half_min <= 1e-5 {
        return ResolvedCornerShape::Rect;
    }
    match shape {
        CornerShape::Circle => ResolvedCornerShape::Circle,
        CornerShape::Pill => {
            if (w - h).abs() <= 1e-4 {
                ResolvedCornerShape::Circle
            } else {
                ResolvedCornerShape::Pill
            }
        }
        CornerShape::IconSquircle => ResolvedCornerShape::IconSquircle,
        CornerShape::ContinuousG2 { radius, smoothing } => {
            let (r, clean_smoothing) = sanitize_g2_params(radius, smoothing);
            if r <= 1e-5 {
                return ResolvedCornerShape::Rect;
            }
            // Circle preservation: square whose radius reaches min(w,h)/2 never turns into a squircle.
            if (w - h).abs() <= 1e-4 && r >= half_min - 1e-4 {
                return ResolvedCornerShape::Circle;
            }
            let clamped_r = r.min(half_min);
            if clamped_r >= half_min - 1e-4 {
                return ResolvedCornerShape::Pill;
            }
            let max_s = ((half_min / clamped_r) - 1.0).clamp(0.0, 1.0);
            let s_eff = clean_smoothing.min(max_s);
            if s_eff <= 1e-4 && clamped_r >= half_min - 1e-3 {
                ResolvedCornerShape::Pill
            } else {
                ResolvedCornerShape::ContinuousG2 {
                    radius: clamped_r,
                    smoothing: s_eff,
                }
            }
        }
    }
}

/// Computes the concentric inner `CornerShape` for an inset gap (`outer_radius - inset`, clamped >= 0).
#[inline]
pub fn concentric(outer: CornerShape, inset: f32) -> CornerShape {
    let gap = if inset.is_finite() {
        inset.max(0.0)
    } else {
        0.0
    };
    match outer {
        CornerShape::ContinuousG2 { radius, smoothing } => {
            let (r, s) = sanitize_g2_params(radius, smoothing);
            CornerShape::ContinuousG2 {
                radius: (r - gap).max(0.0),
                smoothing: s,
            }
        }
        CornerShape::Circle => CornerShape::Circle,
        CornerShape::Pill => CornerShape::Pill,
        CornerShape::IconSquircle => CornerShape::IconSquircle,
    }
}

/// Insets `rect` by `stroke_width * 0.5` on every side and reduces `shape` concentrically (no negative radius).
#[inline]
pub fn stroke_g2(rect: Rect, shape: CornerShape, stroke_width: f32) -> (Rect, CornerShape) {
    let half = (stroke_width * 0.5).max(0.0);
    let max_dx = (rect.width() * 0.5).max(0.0);
    let max_dy = (rect.height() * 0.5).max(0.0);
    let dx = half.min(max_dx);
    let dy = half.min(max_dy);
    let inset_rect = Rect::from_ltrb(
        rect.left + dx,
        rect.top + dy,
        rect.right - dx,
        rect.bottom - dy,
    );
    (inset_rect, concentric(shape, half))
}

/// Pure-Rust closed contour segment used by unit tests and D2D path builder.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathSegment {
    Line(Point),
    CubicBezier(Point, Point, Point),
}

/// Pure-Rust vector contour in clockwise screen coordinates (`+X` right, `+Y` down).
#[derive(Debug, Clone, PartialEq)]
pub struct Contour {
    pub start: Point,
    pub segments: Vec<PathSegment>,
    pub resolved: ResolvedCornerShape,
}

impl Contour {
    /// Compiles this contour into a `ID2D1PathGeometry`.
    pub fn to_d2d_geometry(&self, factory: &ID2D1Factory1) -> WinResult<ID2D1PathGeometry> {
        // SAFETY: `CreatePathGeometry` and `ID2D1GeometrySink` follow standard Direct2D path construction.
        unsafe {
            let path = factory.CreatePathGeometry()?;
            let sink = path.Open()?;
            sink.SetFillMode(D2D1_FILL_MODE_WINDING);
            sink.BeginFigure(pt(self.start), D2D1_FIGURE_BEGIN_FILLED);
            for seg in &self.segments {
                match *seg {
                    PathSegment::Line(to) => sink.AddLine(pt(to)),
                    PathSegment::CubicBezier(c1, c2, to) => sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt(c1),
                        point2: pt(c2),
                        point3: pt(to),
                    }),
                }
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            Ok(path.into())
        }
    }
}

#[inline]
fn pt(p: Point) -> Vector2 {
    Vector2 { X: p.x, Y: p.y }
}

/// Three cubic Bézier segments defining one symmetric 90° G2 corner in local coordinates:
/// apex at `(0, 0)`, incoming edge on `-X` axis at `(-p, 0)`, outgoing edge on `+Y` axis at `(0, p)`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LocalCornerBeziers {
    pub p: f64,
    pub c1: [(f64, f64); 4],
    pub c2: [(f64, f64); 4],
    pub c3: [(f64, f64); 4],
}

/// Computes exact G2 3-cubic-Bézier control points for one corner (`radius > 0`, `smoothing in [0, 1]`).
///
/// Algebra:
/// - `theta = (pi/4) * smoothing`, central circular arc `alpha = pi/2 - 2*theta`.
/// - Total setback from apex is `p = (1 + smoothing) * radius`.
/// - Middle circular arc (centered at `(-radius, radius)`):
///   `Q0 = (-radius + radius*sin(theta), radius*(1 - cos(theta)))`
///   `Q3 = (-radius + radius*cos(theta), radius*(1 - sin(theta)))`
///   `k_arc = (4/3) * tan(alpha / 4)`.
/// - Transition segment 1 (`P0..P3`):
///   `P0 = (-p, 0)`, `P1 = (-p + a, 0)`, `P2 = (-radius + radius*tan(theta/2), 0)`, `P3 = Q0`.
///   Wait: `P0, P1, P2` lie strictly on `y = 0` so `kappa(0) = 0` identically; `P2->P3` has tangent angle `theta`
///   and `b = |P2 - P1| = (3/4) * radius * sin(theta/2) / cos^3(theta/2)` makes `kappa(1) = 1 / radius` identically!
pub(crate) fn compute_local_g2_corner(radius: f64, smoothing: f64) -> LocalCornerBeziers {
    let r = radius.max(0.0);
    let s = smoothing.clamp(0.0, 1.0);
    let theta = (std::f64::consts::FRAC_PI_4) * s;
    let alpha = std::f64::consts::FRAC_PI_2 - 2.0 * theta;

    let half_t = (0.5 * theta).tan();
    let u = r * half_t;
    let sin_t = theta.sin();
    let cos_t = theta.cos();
    let half_sin = (0.5 * theta).sin();
    let half_cos = (0.5 * theta).cos();

    // Circular arc endpoints (for circle centered at (-r, +r) with radius r).
    let q0 = (-r + r * sin_t, r * (1.0 - cos_t));
    let q3 = (-r + r * cos_t, r * (1.0 - sin_t));

    let k_arc = (4.0 / 3.0) * (0.25 * alpha).tan();
    let q1 = (q0.0 + r * k_arc * cos_t, q0.1 + r * k_arc * sin_t);
    let q2 = (q3.0 - r * k_arc * sin_t, q3.1 - r * k_arc * cos_t);

    if s <= 1e-6 {
        let p0 = (-r, 0.0);
        let p_end = (0.0, r);
        return LocalCornerBeziers {
            p: r,
            c1: [p0, p0, p0, q0],
            c2: [q0, q1, q2, q3],
            c3: [q3, p_end, p_end, p_end],
        };
    }

    let p = (1.0 + s) * r;
    let x2 = -r + u;
    let b = 0.75 * r * half_sin / (half_cos * half_cos * half_cos);
    let x1 = x2 - b;
    let x0 = -p;

    let p0 = (x0, 0.0);
    let p1 = (x1, 0.0);
    let p2 = (x2, 0.0);

    // Mirror across diagonal `x = -y`: `(x, y) -> (-y, -x)` maps incoming `-X` to outgoing `+Y`.
    let mirror = |(x, y): (f64, f64)| (-y, -x);
    let r0 = mirror(q0); // == q3
    let r1 = mirror(p2);
    let r2 = mirror(p1);
    let r3 = mirror(p0); // == (0, p)

    LocalCornerBeziers {
        p,
        c1: [p0, p1, p2, q0],
        c2: [q0, q1, q2, q3],
        c3: [r0, r1, r2, r3],
    }
}

/// Maps local top-right corner coordinates `(u along incoming edge, v inward)` into world coordinates for each corner:
/// 0 = top-right, 1 = bottom-right, 2 = bottom-left, 3 = top-left.
#[inline]
fn map_corner_point(
    apex: Point,
    incoming_axis: Point,
    outgoing_axis: Point,
    (u, v): (f64, f64),
) -> Point {
    // incoming_axis points along the edge INTO apex (so u < 0 steps back along incoming edge).
    // outgoing_axis points along the edge OUT OF apex (so v > 0 steps forward along outgoing edge).
    Point::new(
        (apex.x as f64 + u * incoming_axis.x as f64 + v * outgoing_axis.x as f64) as f32,
        (apex.y as f64 + u * incoming_axis.y as f64 + v * outgoing_axis.y as f64) as f32,
    )
}

fn push_corner_segments(
    segments: &mut Vec<PathSegment>,
    apex: Point,
    incoming_axis: Point,
    outgoing_axis: Point,
    corner: &LocalCornerBeziers,
    include_circular_only: bool,
) {
    if include_circular_only {
        let p1 = map_corner_point(apex, incoming_axis, outgoing_axis, corner.c2[1]);
        let p2 = map_corner_point(apex, incoming_axis, outgoing_axis, corner.c2[2]);
        let p3 = map_corner_point(apex, incoming_axis, outgoing_axis, corner.c2[3]);
        segments.push(PathSegment::CubicBezier(p1, p2, p3));
        return;
    }

    for bez in [&corner.c1, &corner.c2, &corner.c3] {
        let p1 = map_corner_point(apex, incoming_axis, outgoing_axis, bez[1]);
        let p2 = map_corner_point(apex, incoming_axis, outgoing_axis, bez[2]);
        let p3 = map_corner_point(apex, incoming_axis, outgoing_axis, bez[3]);
        segments.push(PathSegment::CubicBezier(p1, p2, p3));
    }
}

/// Generates a pure-Rust contour for `rect` and `shape`.
pub fn build_contour(rect: Rect, shape: CornerShape) -> Contour {
    let w = rect.width().max(0.0);
    let h = rect.height().max(0.0);
    let resolved = resolve_shape(rect, shape);

    if w <= 1e-5 || h <= 1e-5 {
        let p = Point::new(rect.left, rect.top);
        return Contour {
            start: p,
            segments: Vec::new(),
            resolved,
        };
    }

    match resolved {
        ResolvedCornerShape::Rect => {
            let tl = Point::new(rect.left, rect.top);
            let tr = Point::new(rect.right, rect.top);
            let br = Point::new(rect.right, rect.bottom);
            let bl = Point::new(rect.left, rect.bottom);
            Contour {
                start: tl,
                segments: vec![
                    PathSegment::Line(tr),
                    PathSegment::Line(br),
                    PathSegment::Line(bl),
                    PathSegment::Line(tl),
                ],
                resolved,
            }
        }
        ResolvedCornerShape::IconSquircle => icon_shape::build_icon_squircle_contour(rect),
        ResolvedCornerShape::Circle => build_rounded_contour_impl(
            rect,
            0.5 * w.min(h),
            0.0,
            true,
            resolved,
        ),
        ResolvedCornerShape::Pill => build_rounded_contour_impl(
            rect,
            0.5 * w.min(h),
            0.0,
            true,
            resolved,
        ),
        ResolvedCornerShape::ContinuousG2 { radius, smoothing } => {
            build_rounded_contour_impl(rect, radius, smoothing, false, resolved)
        }
    }
}

fn build_rounded_contour_impl(
    rect: Rect,
    radius: f32,
    smoothing: f32,
    circular_only: bool,
    resolved: ResolvedCornerShape,
) -> Contour {
    let local = compute_local_g2_corner(radius as f64, smoothing as f64);
    let p = local.p as f32;

    let corners = [
        // Top-right: incoming +X along top edge, outgoing +Y along right edge.
        (
            Point::new(rect.right, rect.top),
            Point::new(1.0, 0.0),
            Point::new(0.0, 1.0),
        ),
        // Bottom-right: incoming +Y along right edge, outgoing -X along bottom edge.
        (
            Point::new(rect.right, rect.bottom),
            Point::new(0.0, 1.0),
            Point::new(-1.0, 0.0),
        ),
        // Bottom-left: incoming -X along bottom edge, outgoing -Y along left edge.
        (
            Point::new(rect.left, rect.bottom),
            Point::new(-1.0, 0.0),
            Point::new(0.0, -1.0),
        ),
        // Top-left: incoming -Y along left edge, outgoing +X along top edge.
        (
            Point::new(rect.left, rect.top),
            Point::new(0.0, -1.0),
            Point::new(1.0, 0.0),
        ),
    ];

    let start = Point::new(rect.left + p, rect.top);
    let mut segments = Vec::with_capacity(if circular_only { 8 } else { 16 });

    for &(apex, incoming, outgoing) in &corners {
        let entry = map_corner_point(apex, incoming, outgoing, (-local.p, 0.0));
        // Only emit the connecting straight edge if it has non-trivial length.
        let prev = match segments.last() {
            Some(PathSegment::Line(pt_end)) | Some(PathSegment::CubicBezier(_, _, pt_end)) => *pt_end,
            None => start,
        };
        if (entry.x - prev.x).abs() > 1e-4 || (entry.y - prev.y).abs() > 1e-4 {
            segments.push(PathSegment::Line(entry));
        }
        push_corner_segments(&mut segments, apex, incoming, outgoing, &local, circular_only);
    }

    Contour {
        start,
        segments,
        resolved,
    }
}

/// Canonical origin-independent cache key for `GeometryCache` (§1.5-E #13, #15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GeometryCacheKey {
    width_q: i32,
    height_q: i32,
    shape: CacheShapeKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum CacheShapeKey {
    ContinuousG2 { radius_q: i32, smoothing_q: i32 },
    Circle,
    Pill,
    IconSquircle,
}

impl GeometryCacheKey {
    #[inline]
    fn quantize_dip(v: f32) -> i32 {
        if v.is_finite() {
            (v * 16.0).round() as i32
        } else {
            0
        }
    }

    #[inline]
    pub fn new(rect: Rect, shape: CornerShape) -> Self {
        let shape_key = match shape {
            CornerShape::ContinuousG2 { radius, smoothing } => {
                let (r, s) = sanitize_g2_params(radius, smoothing);
                CacheShapeKey::ContinuousG2 {
                    radius_q: Self::quantize_dip(r),
                    smoothing_q: (s * 1000.0).round() as i32,
                }
            }
            CornerShape::Circle => CacheShapeKey::Circle,
            CornerShape::Pill => CacheShapeKey::Pill,
            CornerShape::IconSquircle => CacheShapeKey::IconSquircle,
        };
        Self {
            width_q: Self::quantize_dip(rect.width().max(0.0)),
            height_q: Self::quantize_dip(rect.height().max(0.0)),
            shape: shape_key,
        }
    }
}

/// Owned LRU cache for origin-based Direct2D `ID2D1Geometry` instances invalidated on `DeviceGeneration` change.
pub struct GeometryCache {
    generation: DeviceGeneration,
    lru: LruCache<GeometryCacheKey, ID2D1Geometry>,
}

impl Default for GeometryCache {
    fn default() -> Self {
        Self::new(DEFAULT_GEOMETRY_CACHE_CAP)
    }
}

impl GeometryCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            generation: DeviceGeneration::default(),
            lru: LruCache::new(capacity),
        }
    }

    #[inline]
    pub fn generation(&self) -> DeviceGeneration {
        self.generation
    }

    /// Clears cached geometries whenever the active [`GraphicsDevice`] generation changes (§1.5-B #5).
    pub fn bind_generation(&mut self, generation: DeviceGeneration) {
        if self.generation != generation {
            self.lru.clear();
            self.generation = generation;
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.lru.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.lru.is_empty()
    }

    pub fn clear(&mut self) {
        self.lru.clear();
    }

    /// Returns a cached origin-aligned `ID2D1Geometry` (`0, 0, width, height`) or builds and caches it on miss.
    ///
    /// Callers must translate to `(rect.left, rect.top)` when drawing or clipping (§1.5-E #13).
    pub fn get_or_build(
        &mut self,
        factory: &ID2D1Factory1,
        rect: Rect,
        shape: CornerShape,
    ) -> WinResult<ID2D1Geometry> {
        let key = GeometryCacheKey::new(rect, shape);
        if let Some(hit) = self.lru.get(&key) {
            return Ok(hit.clone());
        }
        let local_rect = Rect::from_xywh(
            0.0,
            0.0,
            if rect.width().is_finite() {
                rect.width().max(0.0)
            } else {
                0.0
            },
            if rect.height().is_finite() {
                rect.height().max(0.0)
            } else {
                0.0
            },
        );
        let resolved = resolve_shape(local_rect, shape);
        let geom: ID2D1Geometry = if resolved == ResolvedCornerShape::Circle {
            if matches!(shape, CornerShape::Circle) {
                debug_assert!(
                    (local_rect.width() - local_rect.height()).abs() <= 1e-4,
                    "CornerShape::Circle received non-square rect {}x{}",
                    local_rect.width(),
                    local_rect.height()
                );
            }
            let ellipse = centered_circle_ellipse(local_rect);
            // SAFETY: `CreateEllipseGeometry` returns a valid `ID2D1EllipseGeometry` convertible to `ID2D1Geometry`.
            unsafe { factory.CreateEllipseGeometry(&ellipse)?.into() }
        } else {
            build_contour(local_rect, shape).to_d2d_geometry(factory)?.into()
        };
        self.lru.insert(key, geom.clone());
        Ok(geom)
    }

    /// Generation-checked variant of [`Self::get_or_build`].
    pub fn get_or_build_for(
        &mut self,
        factory: &ID2D1Factory1,
        generation: DeviceGeneration,
        rect: Rect,
        shape: CornerShape,
    ) -> WinResult<ID2D1Geometry> {
        self.bind_generation(generation);
        self.get_or_build(factory, rect, shape)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn eval_cubic(p0: Point, p1: Point, p2: Point, p3: Point, t: f64) -> (f64, f64) {
        let u = 1.0 - t;
        let b0 = u * u * u;
        let b1 = 3.0 * u * u * t;
        let b2 = 3.0 * u * t * t;
        let b3 = t * t * t;
        (
            b0 * p0.x as f64 + b1 * p1.x as f64 + b2 * p2.x as f64 + b3 * p3.x as f64,
            b0 * p0.y as f64 + b1 * p1.y as f64 + b2 * p2.y as f64 + b3 * p3.y as f64,
        )
    }

    fn eval_cubic_tuple(bez: &[(f64, f64); 4], t: f64) -> (f64, f64) {
        let u = 1.0 - t;
        let b0 = u * u * u;
        let b1 = 3.0 * u * u * t;
        let b2 = 3.0 * u * t * t;
        let b3 = t * t * t;
        (
            b0 * bez[0].0 + b1 * bez[1].0 + b2 * bez[2].0 + b3 * bez[3].0,
            b0 * bez[0].1 + b1 * bez[1].1 + b2 * bez[2].1 + b3 * bez[3].1,
        )
    }

    fn cubic_curvature_at(bez: &[(f64, f64); 4], t: f64) -> f64 {
        let u = 1.0 - t;
        let dx = 3.0
            * (u * u * (bez[1].0 - bez[0].0)
                + 2.0 * u * t * (bez[2].0 - bez[1].0)
                + t * t * (bez[3].0 - bez[2].0));
        let dy = 3.0
            * (u * u * (bez[1].1 - bez[0].1)
                + 2.0 * u * t * (bez[2].1 - bez[1].1)
                + t * t * (bez[3].1 - bez[2].1));
        let ddx = 6.0 * (u * (bez[2].0 - 2.0 * bez[1].0 + bez[0].0) + t * (bez[3].0 - 2.0 * bez[2].0 + bez[1].0));
        let ddy = 6.0 * (u * (bez[2].1 - 2.0 * bez[1].1 + bez[0].1) + t * (bez[3].1 - 2.0 * bez[2].1 + bez[1].1));
        let cross = (dx * ddy - dy * ddx).abs();
        let speed = (dx * dx + dy * dy).sqrt();
        cross / (speed * speed * speed)
    }

    #[test]
    fn continuous_g2_uses_three_cubics_per_corner_and_matches_boundary_curvatures() {
        let rect = Rect::from_xywh(0.0, 0.0, 240.0, 120.0);
        let contour = build_contour(rect, CornerShape::g2(24.0));
        let cubics = contour
            .segments
            .iter()
            .filter(|s| matches!(s, PathSegment::CubicBezier(..)))
            .count();
        assert_eq!(cubics, 12, "4 corners * 3 cubic beziers = 12");

        // Verify analytical G2 boundary curvatures on segment 1:
        // kappa(0) == 0 at flat edge, kappa(1) == 1/radius at circular arc.
        let r = 24.0;
        let corner = compute_local_g2_corner(r, 0.6);
        assert!(cubic_curvature_at(&corner.c1, 0.0) < 1e-10);
        assert!((cubic_curvature_at(&corner.c1, 1.0) - (1.0 / r)).abs() < 1e-6);
    }

    #[test]
    fn square_at_half_width_preserves_true_circle() {
        let rect = Rect::from_xywh(10.0, 20.0, 48.0, 48.0);
        let from_g2 = build_contour(rect, CornerShape::g2(24.0));
        let from_large = build_contour(rect, CornerShape::g2(999.0));
        let from_circle = build_contour(rect, CornerShape::Circle);

        assert_eq!(from_g2.resolved, ResolvedCornerShape::Circle);
        assert_eq!(from_large.resolved, ResolvedCornerShape::Circle);
        assert_eq!(from_circle.resolved, ResolvedCornerShape::Circle);

        // Sample all 4 circular Béziers; every point must lie on r = 24.0 within Bezier accuracy.
        let cx = 34.0f64;
        let cy = 44.0f64;
        let mut cursor = from_circle.start;
        for seg in &from_circle.segments {
            if let PathSegment::CubicBezier(c1, c2, c3) = *seg {
                for step in 0..=8 {
                    let t = step as f64 / 8.0;
                    let (x, y) = eval_cubic(cursor, c1, c2, c3, t);
                    let dist = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
                    assert!((dist - 24.0).abs() < 0.02, "expected true circle dist=24, got {dist}");
                }
                cursor = c3;
            }
        }
    }

    #[test]
    fn g2_converges_continuously_to_capsule_without_jumps() {
        let rect = Rect::from_xywh(0.0, 0.0, 160.0, 48.0);
        let half_h = 24.0f64;
        let radii = [16.0, 19.0, 21.0, 22.5, 23.5, 23.95, 24.0];

        let mut prev_max_dev = f64::MAX;

        for r in radii {
            let resolved = resolve_shape(rect, CornerShape::g2(r as f32));
            let corner = match resolved {
                ResolvedCornerShape::ContinuousG2 { radius, smoothing } => {
                    compute_local_g2_corner(radius as f64, smoothing as f64)
                }
                ResolvedCornerShape::Pill => compute_local_g2_corner(half_h, 0.0),
                other => panic!("unexpected shape {other:?} for r={r}"),
            };

            // Measure pointwise deviation along the quarter corner vs semicircular Pill corner.
            let mut max_dev = 0.0f64;
            for seg in [&corner.c1, &corner.c2, &corner.c3] {
                for step in 0..=8 {
                    let t = step as f64 / 8.0;
                    let pt_g2 = eval_cubic_tuple(seg, t);
                    // Distance from point to the ideal pill corner circle centered at (-half_h, half_h)
                    // or horizontal flat line y=0 / vertical flat line x=0.
                    let radial_dist = ((pt_g2.0 + half_h).powi(2) + (pt_g2.1 - half_h).powi(2)).sqrt();
                    let dev = if pt_g2.0 <= -half_h {
                        pt_g2.1.abs()
                    } else if pt_g2.1 >= half_h {
                        pt_g2.0.abs()
                    } else {
                        (radial_dist - half_h).abs()
                    };
                    max_dev = max_dev.max(dev);
                }
            }
            assert!(
                max_dev <= prev_max_dev + 1e-6,
                "deviation from capsule must decrease monotonically: r={r}, dev={max_dev} > {prev_max_dev}"
            );
            prev_max_dev = max_dev;
        }
        assert!(prev_max_dev < 0.02, "at r=24.0 must match circular Pill, got {prev_max_dev}");
    }

    #[test]
    fn concentric_and_stroke_g2_inset_and_clamp_non_negative() {
        let outer = RadiusToken::Panel.shape();
        let inner = concentric(outer, 8.0);
        assert_eq!(inner, CornerShape::g2_with_smoothing(16.0, DEFAULT_SMOOTHING));
        let clamped = concentric(outer, 100.0);
        assert_eq!(clamped, CornerShape::g2_with_smoothing(0.0, DEFAULT_SMOOTHING));

        assert_eq!(RadiusToken::Control.dip(), 12.0);
        assert_eq!(RadiusToken::Card.dip(), 22.0);
        assert_eq!(RadiusToken::Panel.dip(), 24.0);
        assert_eq!(RadiusToken::Dialog.dip(), 28.0);
        assert_eq!(RadiusToken::Launcher.dip(), 32.0);
        assert_eq!(RadiusToken::IslandCard.dip(), 38.0);

        let box_rect = Rect::from_xywh(10.0, 20.0, 100.0, 40.0);
        let (stroke_rect, stroke_shape) = stroke_g2(box_rect, CornerShape::g2(12.0), 3.0);
        assert_eq!(stroke_rect, Rect::from_ltrb(11.5, 21.5, 108.5, 58.5));
        assert_eq!(stroke_shape, CornerShape::g2_with_smoothing(10.5, DEFAULT_SMOOTHING));

        // Circle / Pill remain Circle / Pill under concentric & stroke_g2.
        let (_, circle_stroke) = stroke_g2(Rect::from_xywh(0.0, 0.0, 20.0, 20.0), CornerShape::Circle, 2.0);
        assert_eq!(circle_stroke, CornerShape::Circle);
    }

    #[test]
    fn geometry_cache_distinguishes_shapes_and_flushes_on_recreate() {
        let _com = otb_gfx::ComApartment::sta().expect("COM STA");
        let mut dev = otb_gfx::GraphicsDevice::new().expect("graphics device");
        let mut cache = GeometryCache::new(2);
        let rect = Rect::from_xywh(0.0, 0.0, 120.0, 120.0);

        let _a = cache
            .get_or_build_for(dev.d2d_factory(), dev.generation(), rect, CornerShape::g2(24.0))
            .expect("G2 geometry");
        let _b = cache
            .get_or_build_for(dev.d2d_factory(), dev.generation(), rect, CornerShape::Circle)
            .expect("Circle geometry");
        assert_eq!(cache.len(), 2);

        // Cache hit on exact same key does not evict.
        let _a2 = cache
            .get_or_build_for(dev.d2d_factory(), dev.generation(), rect, CornerShape::g2(24.0))
            .expect("G2 hit");
        assert_eq!(cache.len(), 2);

        // Third distinct geometry evicts least-recently-used (`Circle`).
        let _c = cache
            .get_or_build_for(dev.d2d_factory(), dev.generation(), rect, CornerShape::IconSquircle)
            .expect("IconSquircle geometry");
        assert_eq!(cache.len(), 2);

        let gen2 = dev.recreate().expect("device recreate");
        let _d = cache
            .get_or_build_for(dev.d2d_factory(), gen2, rect, CornerShape::Circle)
            .expect("Circle geometry after recreate");
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn repro_origin_cache_circle_ellipse_and_nonfinite_normalization() {
        let _com = otb_gfx::ComApartment::sta().expect("COM STA");
        let dev = otb_gfx::GraphicsDevice::new().expect("graphics device");
        let mut cache = GeometryCache::new(128);
        for i in 0..100 {
            let r = Rect::from_xywh(i as f32 * 5.0, i as f32 * 3.0, 120.0, 40.0);
            cache
                .get_or_build(dev.d2d_factory(), r, CornerShape::g2(12.0))
                .expect("cached geom");
        }
        assert_eq!(
            cache.len(),
            1,
            "same-size translated rects must share 1 origin-cached entry"
        );

        let circle = cache
            .get_or_build(
                dev.d2d_factory(),
                Rect::from_xywh(10.0, 10.0, 40.0, 40.0),
                CornerShape::Circle,
            )
            .expect("circle geom");
        assert!(
            circle
                .cast::<windows::Win32::Graphics::Direct2D::ID2D1EllipseGeometry>()
                .is_ok(),
            "CornerShape::Circle must be ID2D1EllipseGeometry"
        );

        // Non-square centered circle fallback uses min(w, h) diameter centered inside rect.
        let non_sq = centered_circle_ellipse(Rect::from_xywh(10.0, 20.0, 100.0, 40.0));
        assert_eq!(non_sq.point.X, 60.0);
        assert_eq!(non_sq.point.Y, 40.0);
        assert_eq!(non_sq.radiusX, 20.0);
        assert_eq!(non_sq.radiusY, 20.0);

        let nan_shape = CornerShape::ContinuousG2 {
            radius: f32::INFINITY,
            smoothing: f32::NAN,
        };
        let rect = Rect::from_xywh(0.0, 0.0, 100.0, 60.0);
        let res = resolve_shape(rect, nan_shape);
        let res_zero = resolve_shape(rect, CornerShape::ContinuousG2 { radius: 0.0, smoothing: 0.0 });
        assert_eq!(res, res_zero);
        assert_eq!(
            GeometryCacheKey::new(rect, nan_shape),
            GeometryCacheKey::new(rect, CornerShape::ContinuousG2 { radius: 0.0, smoothing: 0.0 })
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "non-square")]
    fn nonsquare_circle_triggers_debug_assert() {
        let _com = otb_gfx::ComApartment::sta().expect("COM STA");
        let dev = otb_gfx::GraphicsDevice::new().expect("graphics device");
        let mut cache = GeometryCache::new(4);
        let _ = cache.get_or_build(
            dev.d2d_factory(),
            Rect::from_xywh(0.0, 0.0, 100.0, 40.0),
            CornerShape::Circle,
        );
    }
}
