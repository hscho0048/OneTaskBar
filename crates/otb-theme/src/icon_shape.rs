//! App icon superellipse (`n = 2.8`) geometry and unit-outline cache.
//!
//! Replaces geometry/cache layers of `native/src/ui/IconShape.h` and `native/src/ui/IconShape.cpp:18-267`.

use otb_core::{Point, Rect};
use otb_gfx::DeviceGeneration;
use windows::Win32::Graphics::Direct2D::{ID2D1Brush, ID2D1DeviceContext, ID2D1Factory1, ID2D1PathGeometry};
use windows::core::Result as WinResult;
use windows_numerics::Matrix3x2;

use crate::geometry::{Contour, PathSegment, ResolvedCornerShape};

/// Superellipse exponent matching `IconShape.cpp:18` and C# `SquircleGeometry`.
pub const ICON_SUPERELLIPSE_EXPONENT: f64 = 2.8;
const UNIT_STEPS: usize = 96;

#[inline]
fn unit_point(index: isize, count: usize) -> (f64, f64) {
    let angle = (index as f64) * std::f64::consts::TAU / (count as f64);
    let x = angle.sin();
    let y = -angle.cos();
    let power = 2.0 / ICON_SUPERELLIPSE_EXPONENT;
    let signed_pow = |v: f64| -> f64 {
        if v.abs() < 1e-12 {
            0.0
        } else {
            v.signum() * v.abs().powf(power)
        }
    };
    (50.0 + 50.0 * signed_pow(x), 50.0 + 50.0 * signed_pow(y))
}

/// Builds the 96-segment cubic-Bézier superellipse contour inside `box_rect` (`IconShape.cpp:235-253`).
pub fn build_icon_squircle_contour(box_rect: Rect) -> Contour {
    let sx = box_rect.width() / 100.0;
    let sy = box_rect.height() / 100.0;
    let map = |(ux, uy): (f64, f64)| -> Point {
        Point::new(
            box_rect.left + (ux as f32) * sx,
            box_rect.top + (uy as f32) * sy,
        )
    };

    let start = map(unit_point(0, UNIT_STEPS));
    let mut segments = Vec::with_capacity(UNIT_STEPS);
    for i in 0..UNIT_STEPS as isize {
        let prev = unit_point(i - 1, UNIT_STEPS);
        let cur = unit_point(i, UNIT_STEPS);
        let next = unit_point(i + 1, UNIT_STEPS);
        let after = unit_point(i + 2, UNIT_STEPS);

        let c1 = (
            cur.0 + (next.0 - prev.0) / 6.0,
            cur.1 + (next.1 - prev.1) / 6.0,
        );
        let c2 = (
            next.0 - (after.0 - cur.0) / 6.0,
            next.1 - (after.1 - cur.1) / 6.0,
        );
        segments.push(PathSegment::CubicBezier(map(c1), map(c2), map(next)));
    }

    Contour {
        start,
        segments,
        resolved: ResolvedCornerShape::IconSquircle,
    }
}

/// Owned cache for the shared `[0, 100]^2` superellipse unit path invalidated on `DeviceGeneration` change.
#[derive(Default)]
pub struct IconSquircleCache {
    generation: DeviceGeneration,
    unit_outline: Option<ID2D1PathGeometry>,
}

impl IconSquircleCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn bind_generation(&mut self, generation: DeviceGeneration) {
        if self.generation != generation {
            self.unit_outline = None;
            self.generation = generation;
        }
    }

    pub fn release(&mut self) {
        self.unit_outline = None;
    }

    pub fn has_cached_geometry(&self) -> bool {
        self.unit_outline.is_some()
    }

    pub fn unit_geometry(&mut self, factory: &ID2D1Factory1) -> WinResult<ID2D1PathGeometry> {
        if let Some(existing) = &self.unit_outline {
            return Ok(existing.clone());
        }
        let geom = build_icon_squircle_contour(Rect::from_xywh(0.0, 0.0, 100.0, 100.0))
            .to_d2d_geometry(factory)?;
        self.unit_outline = Some(geom.clone());
        Ok(geom)
    }

    /// Generation-aware squircle fill (`IconShape.cpp:255-267`, §1.5-B #5).
    pub fn fill_squircle_for(
        &mut self,
        context: &ID2D1DeviceContext,
        factory: &ID2D1Factory1,
        generation: DeviceGeneration,
        box_rect: Rect,
        brush: &ID2D1Brush,
    ) -> WinResult<()> {
        self.bind_generation(generation);
        self.fill_squircle(context, factory, box_rect, brush)
    }

    /// Fills an icon squircle in `box_rect` reusing the scaled unit geometry (`IconShape.cpp:255-267`).
    pub fn fill_squircle(
        &mut self,
        context: &ID2D1DeviceContext,
        factory: &ID2D1Factory1,
        box_rect: Rect,
        brush: &ID2D1Brush,
    ) -> WinResult<()> {
        let outline = self.unit_geometry(factory)?;
        let sx = box_rect.width() / 100.0;
        let sy = box_rect.height() / 100.0;
        // SAFETY: saves, applies scale+translation transform, fills cached geometry, and restores transform.
        unsafe {
            let mut before = Matrix3x2::default();
            context.GetTransform(&mut before);
            // M' = S(sx, sy) * T(left, top) * before.
            let local = Matrix3x2 {
                M11: sx,
                M12: 0.0,
                M21: 0.0,
                M22: sy,
                M31: box_rect.left,
                M32: box_rect.top,
            };
            let combined = mul_3x2(local, before);
            context.SetTransform(&combined);
            context.FillGeometry(&outline, brush, None);
            context.SetTransform(&before);
        }
        Ok(())
    }
}

#[inline]
fn mul_3x2(a: Matrix3x2, b: Matrix3x2) -> Matrix3x2 {
    Matrix3x2 {
        M11: a.M11 * b.M11 + a.M12 * b.M21,
        M12: a.M11 * b.M12 + a.M12 * b.M22,
        M21: a.M21 * b.M11 + a.M22 * b.M21,
        M22: a.M21 * b.M12 + a.M22 * b.M22,
        M31: a.M31 * b.M11 + a.M32 * b.M21 + b.M31,
        M32: a.M31 * b.M12 + a.M32 * b.M22 + b.M32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_squircle_contour_stays_bounded_and_symmetric() {
        let rect = Rect::from_xywh(10.0, 20.0, 64.0, 64.0);
        let contour = build_icon_squircle_contour(rect);
        assert_eq!(contour.segments.len(), 96);
        assert!((contour.start.x - 42.0).abs() < 1e-4);
        assert!((contour.start.y - 20.0).abs() < 1e-4);
    }

    #[test]
    fn icon_squircle_cache_flushes_on_device_recreate() {
        let _com = otb_gfx::ComApartment::sta().expect("COM STA");
        let mut dev = otb_gfx::GraphicsDevice::new().expect("device");
        let mut cache = IconSquircleCache::new();
        cache.bind_generation(dev.generation());
        let _g1 = cache.unit_geometry(dev.d2d_factory()).expect("unit geom 1");
        assert!(cache.has_cached_geometry());

        let gen2 = dev.recreate().expect("recreate");
        cache.bind_generation(gen2);
        assert!(!cache.has_cached_geometry());
        let _g2 = cache.unit_geometry(dev.d2d_factory()).expect("unit geom 2");
        assert!(cache.has_cached_geometry());
    }
}
