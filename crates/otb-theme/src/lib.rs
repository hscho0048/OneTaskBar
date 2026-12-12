//! G2 continuous corner engine, `RadiusToken`, `PaintCache`, `Material`, `FluidLook`, `Glyphs`, `IconShape`.

pub mod fluid_look;
pub mod geometry;
pub mod glyphs;
pub mod icon_shape;
pub mod lru;
pub mod material;
pub mod named_glyph;
pub mod paint_cache;
pub mod windows_look;

pub use fluid_look::{
    GLOW_FALLBACK_RGB, GLOW_PRESETS_RGB, GLOW_SILVER_RGB, GrooveEdge, MembraneSheet,
    build_membrane_contour, field_alpha, tint_for_glow,
};
pub use geometry::{
    CIRCLE_KAPPA, Contour, CornerShape, DEFAULT_GEOMETRY_CACHE_CAP, DEFAULT_SMOOTHING,
    GeometryCache, GeometryCacheKey, PathSegment, RadiusToken, ResolvedCornerShape, build_contour,
    centered_circle_ellipse, concentric, resolve_shape, stroke_g2,
};
pub use glyphs::{GlyphPathCache, SvgCommand, SvgFigure, WifiMark, figures_to_d2d_geometry, lookup_svg_glyph, parse_svg_path};
pub use icon_shape::{ICON_SUPERELLIPSE_EXPONENT, IconSquircleCache, build_icon_squircle_contour};
pub use lru::LruCache;
pub use windows_look::WindowsLook;
pub use named_glyph::draw_named_glyph;
pub use material::{
    DrawCtx, ThemeStyle, TransformGuard, card_edge_stops, card_film_stops, draw_card, draw_film,
    build_linear_gradient_brush, linear_gradient, draw_dock_plate, draw_glass_plate, draw_rim, fill_shape, glass_plate_fill, lens_rim_stops, light_dock_stops,
    muted_color, on_face_color, on_ink_color, stroke_g2_with_brush, stroke_shape, text_color,
    wash_color,
};
pub use paint_cache::{
    DEFAULT_BRUSH_CACHE_CAP, DEFAULT_LAYOUT_CACHE_CAP, PaintCache, TextLayoutKey, TextStyleDesc,
    to_d2d_color,
};
