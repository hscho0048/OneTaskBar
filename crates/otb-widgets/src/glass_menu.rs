//! Glass95/G2 context menu layout and surface drawing (`native/src/ui/GlassMenu.h`, `GlassMenu.cpp`).

use otb_core::{Color, Point, Rect};
use otb_theme::{
    CornerShape, DrawCtx, GlyphPathCache, ThemeStyle, concentric, draw_card, fill_shape, lookup_svg_glyph,
    text_color,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_SOLID, D2D1_LINE_JOIN_ROUND, D2D1_STROKE_STYLE_PROPERTIES1,
    D2D1_STROKE_TRANSFORM_TYPE_NORMAL, ID2D1Geometry, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
use windows::core::Interface;
use windows_numerics::Matrix3x2;
use windows::core::Result as WinResult;

use crate::text::{TextAlign, TextFormatCache, draw_text, measure_text_width};

/// GlassMenu layout constants matching `native/src/ui/GlassMenu.cpp:24-25`.
pub const MENU_PADDING: f32 = 6.0;
pub const MENU_ROW_HEIGHT: f32 = 40.0;
pub const MENU_ROW_MARGIN: f32 = 1.0;
pub const MENU_ICON_COLUMN: f32 = 28.0;
pub const MENU_LEFT_PAD: f32 = 11.0;
pub const MENU_RIGHT_PAD: f32 = 14.0;
pub const MENU_SEPARATOR_HEIGHT: f32 = 13.0;
pub const MENU_GLASS95_RADIUS: f32 = 24.0;
pub const MENU_CLASSIC_RADIUS: f32 = 18.0;
pub const MENU_MIN_WIDTH: f32 = 200.0;
pub const MENU_MAX_WIDTH: f32 = 380.0;
pub const MENU_CHEVRON_WIDTH: f32 = 18.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlassMenuItem {
    pub id: i32,
    pub text: String,
    pub glyph: Option<&'static str>,
    pub enabled: bool,
    pub children: Vec<GlassMenuItem>,
}

impl GlassMenuItem {
    pub fn separator() -> Self {
        Self {
            id: 0,
            text: String::new(),
            glyph: None,
            enabled: false,
            children: Vec::new(),
        }
    }

    pub fn action(id: i32, text: impl Into<String>) -> Self {
        Self {
            id,
            text: text.into(),
            glyph: None,
            enabled: true,
            children: Vec::new(),
        }
    }

    #[inline]
    pub fn is_separator(&self) -> bool {
        self.text.is_empty()
    }
}

/// Measured menu dimensions, row bounding boxes, and concentric G2 corner tokens.
#[derive(Debug, Clone, PartialEq)]
pub struct GlassMenuLayout {
    pub width: f32,
    pub height: f32,
    pub rows: Vec<Rect>,
    pub outer_shape: CornerShape,
    pub row_shape: CornerShape,
}

impl GlassMenuLayout {
    /// Computes menu layout (`GlassMenu.cpp:106-124`) using exact concentric row radius.
    pub fn measure(
        items: &[GlassMenuItem],
        style: ThemeStyle,
        mut measure_text: impl FnMut(&str) -> f32,
    ) -> Self {
        let mut max_words = 0.0f32;
        let mut has_arrows = false;
        for item in items {
            if item.is_separator() {
                continue;
            }
            max_words = max_words.max(measure_text(&item.text));
            has_arrows = has_arrows || !item.children.is_empty();
        }
        let width = (max_words
            + MENU_LEFT_PAD
            + MENU_ICON_COLUMN
            + MENU_RIGHT_PAD
            + if has_arrows { MENU_CHEVRON_WIDTH } else { 0.0 }
            + MENU_ROW_MARGIN * 2.0
            + MENU_PADDING * 2.0
            + 2.0)
            .clamp(MENU_MIN_WIDTH, MENU_MAX_WIDTH);

        let mut rows = Vec::with_capacity(items.len());
        let mut y = MENU_PADDING;
        for item in items {
            let line = item.is_separator();
            let tall = if line {
                MENU_SEPARATOR_HEIGHT
            } else {
                MENU_ROW_HEIGHT + MENU_ROW_MARGIN * 2.0
            };
            let v_margin = if line { 0.0 } else { MENU_ROW_MARGIN };
            rows.push(Rect::from_ltrb(
                MENU_PADDING + MENU_ROW_MARGIN,
                y + v_margin,
                width - MENU_PADDING - MENU_ROW_MARGIN,
                y + tall - v_margin,
            ));
            y += tall;
        }
        let height = y + MENU_PADDING;
        let outer_r = if style.glass95() {
            MENU_GLASS95_RADIUS
        } else {
            MENU_CLASSIC_RADIUS
        };
        let outer_shape = CornerShape::g2(outer_r);
        // Concentric rule (`continuous-corner-curvature-plan.md` §4.4): inner radius = outer - padding.
        let row_shape = concentric(outer_shape, MENU_PADDING + MENU_ROW_MARGIN);

        Self {
            width,
            height,
            rows,
            outer_shape,
            row_shape,
        }
    }

    /// Hit-tests `point` (menu-local DIPs), returning the index of the interactive item (`GlassMenu.cpp:87-93`).
    pub fn row_at(&self, items: &[GlassMenuItem], point: Point) -> Option<usize> {
        for (i, (item, row)) in items.iter().zip(self.rows.iter()).enumerate() {
            if !item.is_separator() && row.contains(point) {
                return Some(i);
            }
        }
        None
    }
}

/// Row icon size and stroke in the 24-unit glyph space (`Glyphs.cpp:154-161`).
const GLYPH_SIZE: f32 = 18.0;
const GLYPH_STROKE: f32 = 1.8;

/// Strokes the SVG-path glyph `kind` (24x24 design grid) scaled to `size` and centred on `center`.
/// Returns `Ok(false)` when `kind` is not a path glyph (nothing drawn).
pub fn draw_svg_glyph(
    dc: &mut DrawCtx<'_>,
    cache: &mut GlyphPathCache,
    stroke: &ID2D1StrokeStyle,
    kind: &str,
    ink: Color,
    center: Point,
    size: f32,
) -> WinResult<bool> {
    let Some(svg) = lookup_svg_glyph(kind) else {
        // The panels' named glyphs (power, restart, lock, battery...) for those the menu has no path of its own.
        return otb_theme::draw_named_glyph(dc, cache, kind, ink, center, size, None);
    };
    let path = cache.get_or_build_for(dc.factory, dc.generation, svg)?;
    let geometry: ID2D1Geometry = path.cast()?;
    let brush = dc.paint_cache.brush(dc.ctx, dc.generation, ink)?;
    let k = size / 24.0;
    let to_row = Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: center.x - size / 2.0, M32: center.y - size / 2.0 };
    // SAFETY: valid context; the previous transform is restored right after the stroke.
    unsafe {
        let mut before = Matrix3x2::identity();
        dc.ctx.GetTransform(&mut before);
        dc.ctx.SetTransform(&(to_row * before));
        dc.ctx.DrawGeometry(&geometry, &brush, GLYPH_STROKE, Some(stroke));
        dc.ctx.SetTransform(&before);
    }
    Ok(true)
}

/// Renders a measured `GlassMenuLayout` onto `dc` at `origin` with G2 card + concentric hover highlight.
#[allow(clippy::too_many_arguments)]
pub fn draw_glass_menu(
    dc: &mut DrawCtx<'_>,
    write_factory: &IDWriteFactory,
    formats: &mut TextFormatCache,
    style: ThemeStyle,
    origin: Point,
    items: &[GlassMenuItem],
    layout: &GlassMenuLayout,
    hover_index: Option<usize>,
    open_parent: Option<usize>,
    glyphs: &mut GlyphPathCache,
) -> WinResult<()> {
    let stroke: Option<ID2D1StrokeStyle> = if items.iter().any(|i| i.glyph.is_some()) {
        let props = D2D1_STROKE_STYLE_PROPERTIES1 {
            transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            dashCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            miterLimit: 10.0,
            dashStyle: D2D1_DASH_STYLE_SOLID,
            dashOffset: 0.0,
        };
        // SAFETY: plain stroke-style creation on the live factory.
        Some(unsafe { dc.factory.CreateStrokeStyle(&props, None)? }.cast::<ID2D1StrokeStyle>()?)
    } else {
        None
    };
    let bounds = Rect::from_xywh(origin.x, origin.y, layout.width, layout.height);
    draw_card(dc, style, bounds, layout.outer_shape, 1.0)?;
    let text_fmt = formats.message(write_factory, 13.0, 400, TextAlign::Leading, false)?;
    let chevron_fmt = formats.message(write_factory, 15.0, 400, TextAlign::Trailing, false)?;

    for (i, (item, &rel_row)) in items.iter().zip(layout.rows.iter()).enumerate() {
        let row = rel_row.offset(origin.x, origin.y);
        if item.is_separator() {
            let sep_rect = Rect::from_ltrb(row.left + 13.0, row.top + 6.0, row.right - 13.0, row.top + 7.0);
            fill_shape(
                dc,
                sep_rect,
                CornerShape::g2(0.0),
                Color::from_rgba8(0, 0, 0, 0x27),
            )?;
            continue;
        }
        let active = (hover_index == Some(i) || open_parent == Some(i)) && item.enabled;
        if active {
            fill_shape(
                dc,
                row,
                layout.row_shape,
                Color::from_rgba8(0, 0, 0, 0x22),
            )?;
        }
        let ink = text_color(style, if item.enabled { 1.0 } else { 0.4 });
        if let (Some(kind), Some(stroke)) = (item.glyph, stroke.as_ref()) {
            let middle = (row.top + row.bottom) / 2.0;
            draw_svg_glyph(dc, glyphs, stroke, kind, ink, Point::new(row.left + MENU_LEFT_PAD + 9.0, middle), GLYPH_SIZE)?;
        }
        let mut right = row.right - MENU_RIGHT_PAD;
        if !item.children.is_empty() {
            draw_text(
                dc.ctx,
                dc.paint_cache,
                dc.generation,
                "\u{203A}",
                &chevron_fmt,
                Rect::from_ltrb(right - MENU_CHEVRON_WIDTH, row.top, right, row.bottom),
                ink,
            )?;
            right -= MENU_CHEVRON_WIDTH;
        }
        let text_rect = Rect::from_ltrb(
            row.left + MENU_LEFT_PAD + MENU_ICON_COLUMN,
            row.top,
            right,
            row.bottom,
        );
        draw_text(
            dc.ctx,
            dc.paint_cache,
            dc.generation,
            &item.text,
            &text_fmt,
            text_rect,
            ink,
        )?;
    }
    Ok(())
}

/// Convenience helper measuring menu width using DirectWrite metrics (`GlassMenu.cpp:111`).
pub fn measure_glass_menu(
    items: &[GlassMenuItem],
    style: ThemeStyle,
    write_factory: &IDWriteFactory,
    formats: &mut TextFormatCache,
) -> WinResult<GlassMenuLayout> {
    let fmt = formats.message(write_factory, 13.0, 400, TextAlign::Leading, false)?;
    Ok(GlassMenuLayout::measure(items, style, |txt| {
        measure_text_width(write_factory, &fmt, txt)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_concentric_row_shape_and_hit_tests() {
        let items = vec![
            GlassMenuItem::action(1, "Pin to dock"),
            GlassMenuItem::separator(),
            GlassMenuItem::action(2, "Settings"),
        ];
        let layout = GlassMenuLayout::measure(&items, ThemeStyle::default(), |s| s.len() as f32 * 7.0);
        assert!(layout.width >= MENU_MIN_WIDTH);
        assert_eq!(layout.outer_shape, CornerShape::g2(24.0));
        // Inset = padding (6) + row margin (1) = 7 -> radius 17.
        assert_eq!(
            layout.row_shape,
            CornerShape::g2_with_smoothing(17.0, otb_theme::DEFAULT_SMOOTHING)
        );
        assert_eq!(layout.row_at(&items, Point::new(20.0, 20.0)), Some(0));
        // Separator falls in middle; should not hit.
        assert_eq!(layout.row_at(&items, Point::new(20.0, 52.0)), None);
        assert_eq!(layout.row_at(&items, Point::new(20.0, 80.0)), Some(2));
    }

    #[test]
    fn repro_row_at_handles_shorter_items_slice_without_panic() {
        let items = vec![
            GlassMenuItem::action(1, "Pin"),
            GlassMenuItem::action(2, "Open"),
        ];
        let layout = GlassMenuLayout::measure(&items, ThemeStyle::default(), |_| 40.0);
        // Pass mismatched shorter slice: must return None cleanly instead of OOB panic.
        assert_eq!(layout.row_at(&items[..1], Point::new(20.0, 60.0)), None);
    }
}
