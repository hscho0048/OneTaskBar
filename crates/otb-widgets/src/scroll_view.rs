//! Vertically scrolled feathered viewport + `Pill` thumb (`native/src/ui/ScrollView.h`, `ScrollView.cpp`).

use otb_core::{Color, Rect};
use otb_gfx::{ClipGuard, LayerGuard};
use otb_theme::{CornerShape, DrawCtx, fill_shape, to_d2d_color};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_GRADIENT_STOP, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_BRUSH_PROPERTIES, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2,
    D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    ID2D1RenderTarget,
};
use windows::core::{Interface, Result as WinResult};
use windows_numerics::{Matrix3x2, Vector2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollPointerKind {
    Down,
    Move,
    Up,
}

#[derive(Debug, Clone)]
pub struct ScrollView {
    bar: f32,
    view: Rect,
    thumb: Option<Rect>,
    offset: f32,
    range: f32,
    track: f32,
    grab: f32,
    layered: bool,
    dragging: bool,
}

impl ScrollView {
    pub fn new(bar_width: f32) -> Self {
        Self {
            bar: bar_width.max(0.0),
            view: Rect::default(),
            thumb: None,
            offset: 0.0,
            range: 0.0,
            track: 0.0,
            grab: 0.0,
            layered: false,
            dragging: false,
        }
    }

    #[inline]
    pub fn dragging(&self) -> bool {
        self.dragging
    }

    #[inline]
    pub fn thumb(&self) -> Option<Rect> {
        self.thumb
    }

    /// Bar width subtracted from viewport only when content overflows (`ScrollView.h:18`).
    #[inline]
    pub fn taken_width(&self, view_height: f32, content_height: f32) -> f32 {
        if content_height - view_height > 1.0 {
            self.bar
        } else {
            0.0
        }
    }

    /// Updates thumb rectangle & feather flags (`ScrollView.cpp:7-21`) without requiring D2D.
    pub fn update_layout(&mut self, view: Rect, at: f32, content_height: f32) -> (bool, bool) {
        self.view = view;
        self.offset = at;
        let height = view.height().max(0.0);
        self.range = content_height - height;
        self.thumb = None;
        if self.bar > 0.0 && self.range > 1.0 && height > 0.0 {
            self.track = height;
            let length = (height * height / content_height).max(8.5);
            let t = (self.offset / self.range).clamp(0.0, 1.0);
            let top = view.top + (height - length) * t;
            self.thumb = Some(Rect::from_ltrb(view.right - self.bar, top, view.right, top + length));
        } else {
            self.dragging = false;
        }
        let above = self.range > 1.0 && self.offset > 1.0;
        let below = self.range > 1.0 && self.range - self.offset > 1.0;
        (above, below)
    }

    /// Draws clipped/feathered scroll viewport and `Pill` thumb (`ScrollView.cpp:7-52`).
    ///
    /// Uses RAII [`LayerGuard`] / [`ClipGuard`] so early `?` returns from `body` always pop cleanly (§1.5-D #11).
    pub fn draw(
        &mut self,
        dc: &mut DrawCtx<'_>,
        area: Rect,
        at: f32,
        content_height: f32,
        body: impl FnOnce(&mut DrawCtx<'_>) -> WinResult<()>,
    ) -> WinResult<()> {
        let (above, below) = self.update_layout(area, at, content_height);
        let height = area.height().max(0.0);
        self.layered = false;
        let clip_rect = D2D_RECT_F {
            left: area.left,
            top: area.top,
            right: area.right,
            bottom: area.bottom,
        };

        if (above || below) && height > 0.0 {
            let feather = (18.0 / height.max(1.0)).min(0.10);
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: to_d2d_color(Color::new(0.0, 0.0, 0.0, if above { 0.0 } else { 1.0 })),
                },
                D2D1_GRADIENT_STOP {
                    position: feather,
                    color: to_d2d_color(Color::BLACK),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0 - feather,
                    color: to_d2d_color(Color::BLACK),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: to_d2d_color(Color::new(0.0, 0.0, 0.0, if below { 0.0 } else { 1.0 })),
                },
            ];
            // SAFETY: `stops` lives across `CreateGradientStopCollection` and `CreateLinearGradientBrush`.
            let mask = unsafe {
                let rt: ID2D1RenderTarget = dc.ctx.cast()?;
                let collection = rt.CreateGradientStopCollection(
                    &stops,
                    D2D1_GAMMA_2_2,
                    D2D1_EXTEND_MODE_CLAMP,
                )?;
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: Vector2 { X: 0.0, Y: area.top },
                    endPoint: Vector2 {
                        X: 0.0,
                        Y: area.bottom,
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
                dc.ctx
                    .CreateLinearGradientBrush(&props, Some(&brush_props), &collection)?
            };
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: clip_rect,
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_ALIASED,
                maskTransform: Matrix3x2 {
                    M11: 1.0,
                    M12: 0.0,
                    M21: 0.0,
                    M22: 1.0,
                    M31: 0.0,
                    M32: 0.0,
                },
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(Some(mask.into())),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            let _layer = LayerGuard::push(dc.ctx, &params, None);
            let _ = std::mem::ManuallyDrop::into_inner(params.opacityBrush);
            self.layered = true;
            body(dc)?;
        } else {
            let _clip = ClipGuard::push(dc.ctx, &clip_rect, D2D1_ANTIALIAS_MODE_ALIASED);
            body(dc)?;
        }

        if let Some(thumb) = self.thumb {
            fill_shape(
                dc,
                thumb,
                CornerShape::Pill,
                Color::from_rgba8(0xD5, 0xDF, 0xD9, 0x55),
            )?;
        }
        Ok(())
    }

    /// Handles pointer hit/drag on the scrollbar thumb (`ScrollView.cpp:54-69`).
    pub fn pointer(&mut self, kind: ScrollPointerKind, x: f32, y: f32) -> Option<f32> {
        let thumb = self.thumb?;
        match kind {
            ScrollPointerKind::Down => {
                if thumb.contains(otb_core::Point::new(x, y)) {
                    self.dragging = true;
                    self.grab = y - thumb.top;
                    Some(self.offset)
                } else {
                    None
                }
            }
            ScrollPointerKind::Up => {
                if self.dragging {
                    self.dragging = false;
                    Some(self.offset)
                } else {
                    None
                }
            }
            ScrollPointerKind::Move => {
                if !self.dragging {
                    return None;
                }
                let travel = self.track - thumb.height();
                if travel > 0.0 {
                    let next = ((y - self.grab - self.view.top) / travel * self.range)
                        .clamp(0.0, self.range);
                    self.offset = next;
                    Some(next)
                } else {
                    Some(self.offset)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_thumb_and_handles_drag_clamping() {
        let mut sv = ScrollView::new(4.0);
        let view = Rect::from_xywh(0.0, 0.0, 200.0, 100.0);
        assert_eq!(sv.taken_width(100.0, 90.0), 0.0);
        assert_eq!(sv.taken_width(100.0, 250.0), 4.0);

        let (above, below) = sv.update_layout(view, 0.0, 250.0);
        assert!(!above);
        assert!(below);
        let thumb = sv.thumb().expect("thumb visible");
        assert_eq!(thumb.height(), 40.0); // 100*100/250

        // Dragging outside thumb returns None.
        assert_eq!(sv.pointer(ScrollPointerKind::Down, 10.0, 10.0), None);
        // Grabbing inside thumb and dragging down moves offset cleanly within [0, 150].
        assert!(sv.pointer(ScrollPointerKind::Down, 198.0, 10.0).is_some());
        let moved = sv
            .pointer(ScrollPointerKind::Move, 198.0, 40.0)
            .expect("dragged offset");
        assert!((moved - 75.0).abs() < 1e-3);
        assert!(sv.pointer(ScrollPointerKind::Up, 198.0, 40.0).is_some());
        assert!(!sv.dragging());
    }

    #[test]
    fn repro_scroll_view_clears_dragging_if_thumb_disappears() {
        let mut sv = ScrollView::new(4.0);
        let view = Rect::from_xywh(0.0, 0.0, 200.0, 100.0);
        sv.update_layout(view, 0.0, 250.0);
        assert!(sv.pointer(ScrollPointerKind::Down, 198.0, 10.0).is_some());
        assert!(sv.dragging());

        // Content shrinks below viewport while dragging -> thumb becomes None.
        sv.update_layout(view, 0.0, 50.0);
        assert!(sv.thumb().is_none());
        assert!(
            !sv.dragging(),
            "dragging must reset when content shrinks so thumb disappears"
        );
    }
}
