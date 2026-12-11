//! What a widget tile draws with (the C++ `draw::` helpers on a widget's render target): words, named glyphs, filled
//! and stroked shapes, arcs, and the spots its presses land on. Tiles draw in design units (cells of 88 with 14 between)
//! and the host scales them into the card.

use otb_core::{Color, Point, Rect};
use otb_theme::{CornerShape, DrawCtx, GlyphPathCache, fill_shape};
use otb_widgets::text::{TextAlign, TextFormatCache, draw_text, measure_text_width};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_CAP_STYLE_ROUND, D2D1_SWEEP_DIRECTION_CLOCKWISE,
    D2D1_DRAW_TEXT_OPTIONS_NONE,
};
use windows::Win32::Graphics::DirectWrite::{DWRITE_TEXT_METRICS, IDWriteFactory, IDWriteTextLayout};
use windows::core::Result as WinResult;
use windows_numerics::{Matrix3x2, Vector2};

/// A spot a press lands on: design-unit rectangle and its id.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub rect: Rect,
    pub id: i32,
}

pub struct TilePainter<'a, 'b> {
    pub dc: &'a mut DrawCtx<'b>,
    pub write: &'a IDWriteFactory,
    pub formats: &'a mut TextFormatCache,
    pub glyphs: &'a mut GlyphPathCache,
    pub spots: &'a mut Vec<Spot>,
}

impl TilePainter<'_, '_> {
    /// One line of words in `rect`.
    pub fn label(&mut self, text: &str, size: f32, weight: u32, align: TextAlign, rect: Rect, color: Color) -> WinResult<()> {
        let format = self.formats.ui(self.write, size, weight, align)?;
        draw_text(self.dc.ctx, self.dc.paint_cache, self.dc.generation, text, &format, rect, color)
    }

    fn layout(&mut self, text: &str, size: f32, weight: u32, width: f32) -> WinResult<IDWriteTextLayout> {
        let format = self.formats.ui(self.write, size, weight, TextAlign::Leading)?;
        let wide: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: a DirectWrite layout over a local buffer.
        unsafe {
            let layout = self.write.CreateTextLayout(&wide, &format, width.max(1.0), 10_000.0)?;
            layout.SetWordWrapping(windows::Win32::Graphics::DirectWrite::DWRITE_WORD_WRAPPING_WRAP)?;
            // The shared formats centre vertically; a paragraph starts at its top.
            layout.SetParagraphAlignment(windows::Win32::Graphics::DirectWrite::DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
            Ok(layout)
        }
    }

    /// Words wrapped in `rect`, clipped to it.
    pub fn paragraph(&mut self, text: &str, size: f32, weight: u32, align: TextAlign, rect: Rect, color: Color) -> WinResult<()> {
        if text.is_empty() {
            return Ok(());
        }
        let layout = self.layout(text, size, weight, rect.width())?;
        let brush = self.dc.paint_cache.brush(self.dc.ctx, self.dc.generation, color)?;
        // SAFETY: draws the layout clipped to its box on the live context.
        unsafe {
            layout.SetTextAlignment(match align {
                TextAlign::Leading => windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_LEADING,
                TextAlign::Center => windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_CENTER,
                TextAlign::Trailing => windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_TRAILING,
            })?;
            self.dc.ctx.PushAxisAlignedClip(&D2D_RECT_F { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom }, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.dc.ctx.DrawTextLayout(Vector2 { X: rect.left, Y: rect.top }, &layout, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
            self.dc.ctx.PopAxisAlignedClip();
        }
        Ok(())
    }

    /// The height of words wrapped at `width`.
    pub fn text_height(&mut self, text: &str, size: f32, weight: u32, width: f32) -> f32 {
        let Ok(layout) = self.layout(if text.is_empty() { "가" } else { text }, size, weight, width) else { return 0.0 };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        // SAFETY: the layout's metrics into a local.
        if unsafe { layout.GetMetrics(&mut metrics) }.is_err() {
            return 0.0;
        }
        metrics.height
    }

    /// The width of one line.
    pub fn text_width(&mut self, text: &str, size: f32, weight: u32) -> f32 {
        self.formats.ui(self.write, size, weight, TextAlign::Leading).map_or(0.0, |f| measure_text_width(self.write, &f, text))
    }

    /// A filled rounded rectangle (a pill when the corner is half its short side).
    pub fn fill(&mut self, rect: Rect, corner: f32, color: Color) -> WinResult<()> {
        if corner <= 0.0 {
            let brush = self.dc.paint_cache.brush(self.dc.ctx, self.dc.generation, color)?;
            // SAFETY: a plain fill on the live context.
            unsafe { self.dc.ctx.FillRectangle(&D2D_RECT_F { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom }, &brush) };
            return Ok(());
        }
        let shape = if corner * 2.0 >= rect.width().min(rect.height()) - 0.01 { CornerShape::Pill } else { CornerShape::g2(corner) };
        fill_shape(self.dc, rect, shape, color)
    }

    pub fn circle(&mut self, centre: Point, r: f32, color: Color) -> WinResult<()> {
        fill_shape(self.dc, Rect::from_ltrb(centre.x - r, centre.y - r, centre.x + r, centre.y + r), CornerShape::Circle, color)
    }

    /// A named glyph (the C++ `glyphs::Draw`) centred at `at`.
    pub fn named(&mut self, kind: &str, at: Point, size: f32, color: Color) -> WinResult<()> {
        otb_theme::draw_named_glyph(self.dc, self.glyphs, kind, color, at, size, None).map(|_| ())
    }

    /// An SVG path stretched uniformly into `rect` and filled (a Path with Stretch=Uniform).
    pub fn symbol(&mut self, svg: &'static str, rect: Rect, color: Color) -> WinResult<()> {
        let path = self.glyphs.get_or_build_for(self.dc.factory, self.dc.generation, svg)?;
        let brush = self.dc.paint_cache.brush(self.dc.ctx, self.dc.generation, color)?;
        // SAFETY: bounds of a live geometry, then a fill with the transform restored.
        unsafe {
            let b = path.GetBounds(None)?;
            let (bw, bh) = (b.right - b.left, b.bottom - b.top);
            if bw <= 0.0 || bh <= 0.0 {
                return Ok(());
            }
            let k = (rect.width() / bw).min(rect.height() / bh);
            let (x, y) = (rect.left + (rect.width() - bw * k) / 2.0 - b.left * k, rect.top + (rect.height() - bh * k) / 2.0 - b.top * k);
            let mut before = Matrix3x2::identity();
            self.dc.ctx.GetTransform(&mut before);
            self.dc.ctx.SetTransform(&(Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: x, M32: y } * before));
            self.dc.ctx.FillGeometry(&path, &brush, None);
            self.dc.ctx.SetTransform(&before);
        }
        Ok(())
    }

    /// A stroked line with round caps.
    pub fn line(&mut self, from: Point, to: Point, width: f32, color: Color) -> WinResult<()> {
        let brush = self.dc.paint_cache.brush(self.dc.ctx, self.dc.generation, color)?;
        let style = self.round_caps()?;
        // SAFETY: draws on the live context.
        unsafe { self.dc.ctx.DrawLine(Vector2 { X: from.x, Y: from.y }, Vector2 { X: to.x, Y: to.y }, &brush, width, &style) };
        Ok(())
    }

    fn round_caps(&mut self) -> WinResult<windows::Win32::Graphics::Direct2D::ID2D1StrokeStyle> {
        let props = windows::Win32::Graphics::Direct2D::D2D1_STROKE_STYLE_PROPERTIES1 { startCap: D2D1_CAP_STYLE_ROUND, endCap: D2D1_CAP_STYLE_ROUND, dashCap: D2D1_CAP_STYLE_ROUND, ..Default::default() };
        // SAFETY: a stroke style from the factory.
        unsafe { self.dc.factory.CreateStrokeStyle(&props, None) }.map(|s| s.into())
    }

    /// A ring stroke (`DrawEllipse`).
    pub fn ring(&mut self, centre: Point, r: f32, width: f32, color: Color) -> WinResult<()> {
        let brush = self.dc.paint_cache.brush(self.dc.ctx, self.dc.generation, color)?;
        let ellipse = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE { point: Vector2 { X: centre.x, Y: centre.y }, radiusX: r, radiusY: r };
        // SAFETY: draws on the live context.
        unsafe { self.dc.ctx.DrawEllipse(&ellipse, &brush, width, None) };
        Ok(())
    }

    /// An arc of radius `r` around `centre` from `start` degrees through `sweep` degrees (clockwise, 0 at three
    /// o'clock), round-capped.
    pub fn arc(&mut self, centre: Point, r: f32, start: f64, sweep: f64, width: f32, color: Color) -> WinResult<()> {
        if sweep <= 0.0 {
            return Ok(());
        }
        let at = |deg: f64| Vector2 { X: centre.x + (r as f64 * deg.to_radians().cos()) as f32, Y: centre.y + (r as f64 * deg.to_radians().sin()) as f32 };
        let sweep = sweep.min(359.9);
        let brush = self.dc.paint_cache.brush(self.dc.ctx, self.dc.generation, color)?;
        let style = self.round_caps()?;
        // SAFETY: a path geometry built and drawn on the live context.
        unsafe {
            let path = self.dc.factory.CreatePathGeometry()?;
            let sink = path.Open()?;
            sink.BeginFigure(at(start), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: at(start + sweep),
                size: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_F { width: r, height: r },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if sweep > 180.0 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            sink.Close()?;
            self.dc.ctx.DrawGeometry(&path, &brush, width, &style);
        }
        Ok(())
    }

    /// Draws `body` moved by `(dx, dy)` and scaled by `k`.
    pub fn placed(&mut self, dx: f32, dy: f32, k: f32, body: impl FnOnce(&mut Self) -> WinResult<()>) -> WinResult<()> {
        let mut before = Matrix3x2::identity();
        // SAFETY: the transform is restored below on the same context.
        unsafe {
            self.dc.ctx.GetTransform(&mut before);
            self.dc.ctx.SetTransform(&(Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: dx, M32: dy } * before));
        }
        let out = body(self);
        // SAFETY: restores the transform saved above.
        unsafe { self.dc.ctx.SetTransform(&before) };
        out
    }

    /// A picture filling `rect` cut to a G2 shape of `corner` (`draw::Cover`): the source cropped to the rect's shape.
    pub fn cover(&mut self, bitmap: &windows::Win32::Graphics::Direct2D::ID2D1Bitmap, rect: Rect, corner: f32) -> WinResult<()> {
        use windows::Win32::Graphics::Direct2D::{D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1};
        use windows::core::Interface;
        let shape = otb_theme::build_contour(rect, CornerShape::g2(corner)).to_d2d_geometry(self.dc.factory)?;
        let whole = D2D_RECT_F { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom };
        // SAFETY: the picture cut to the shape on the live context; the layer is popped below.
        unsafe {
            let size = bitmap.GetSize();
            let k = (size.width / rect.width()).min(size.height / rect.height());
            let (sw, sh) = (rect.width() * k, rect.height() * k);
            let source = D2D_RECT_F { left: (size.width - sw) / 2.0, top: (size.height - sh) / 2.0, right: (size.width + sw) / 2.0, bottom: (size.height + sh) / 2.0 };
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: whole,
                geometricMask: std::mem::ManuallyDrop::new(Some(shape.cast()?)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            self.dc.ctx.PushLayer(&params, None);
            self.dc.ctx.DrawBitmap(bitmap, Some(&whole), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, Some(&source), None);
            self.dc.ctx.PopLayer();
            drop(std::mem::ManuallyDrop::into_inner(params.geometricMask));
        }
        Ok(())
    }

    /// Draws `body` clipped to `rect` with G2 corners of `radius` (a card's shape: nothing pokes out of its corners).
    pub fn shaped(&mut self, rect: Rect, radius: f32, body: impl FnOnce(&mut Self) -> WinResult<()>) -> WinResult<()> {
        use windows::Win32::Graphics::Direct2D::{D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1};
        use windows::core::Interface;
        let shape = if radius * 2.0 >= rect.width().min(rect.height()) - 0.01 { CornerShape::Pill } else { CornerShape::g2(radius) };
        let geometry = otb_theme::build_contour(rect, shape).to_d2d_geometry(self.dc.factory)?;
        // SAFETY: a layer pushed here and popped below on the same context.
        unsafe {
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: D2D_RECT_F { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom },
                geometricMask: std::mem::ManuallyDrop::new(Some(geometry.cast()?)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            self.dc.ctx.PushLayer(&params, None);
            drop(std::mem::ManuallyDrop::into_inner(params.geometricMask));
        }
        let out = body(self);
        // SAFETY: pops the layer pushed above.
        unsafe { self.dc.ctx.PopLayer() };
        out
    }

    /// Records a spot a press lands on.
    pub fn spot(&mut self, id: i32, rect: Rect) {
        self.spots.push(Spot { rect, id });
    }
}
