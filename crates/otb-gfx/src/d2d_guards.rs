//! RAII Direct2D `PushLayer` / `PushAxisAlignedClip` guards ensuring matching `Pop` on early `?` returns.

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE, D2D1_LAYER_PARAMETERS1, ID2D1DeviceContext, ID2D1Layer,
};

/// Pushes a D2D axis-aligned clip on creation and always pops it in `Drop` (§1.5-D #11).
pub struct ClipGuard<'a> {
    ctx: &'a ID2D1DeviceContext,
}

impl<'a> ClipGuard<'a> {
    #[inline]
    pub fn push(
        ctx: &'a ID2D1DeviceContext,
        clip_rect: &D2D_RECT_F,
        antialias: D2D1_ANTIALIAS_MODE,
    ) -> Self {
        // SAFETY: `ctx` is an active `ID2D1DeviceContext` and `Drop` balances this push with `PopAxisAlignedClip`.
        unsafe { ctx.PushAxisAlignedClip(clip_rect, antialias) };
        Self { ctx }
    }
}

impl Drop for ClipGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: balances the `PushAxisAlignedClip` performed in `ClipGuard::push`.
        unsafe { self.ctx.PopAxisAlignedClip() };
    }
}

/// Pushes a D2D layer on creation and always pops it in `Drop` (§1.5-D #11).
pub struct LayerGuard<'a> {
    ctx: &'a ID2D1DeviceContext,
}

impl<'a> LayerGuard<'a> {
    #[inline]
    pub fn push(
        ctx: &'a ID2D1DeviceContext,
        params: &D2D1_LAYER_PARAMETERS1,
        layer: Option<&ID2D1Layer>,
    ) -> Self {
        // SAFETY: `ctx` is an active `ID2D1DeviceContext` and `Drop` balances this push with `PopLayer`.
        unsafe {
            match layer {
                Some(l) => ctx.PushLayer(params, l),
                None => ctx.PushLayer(params, None),
            }
        }
        Self { ctx }
    }
}

impl Drop for LayerGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: balances the `PushLayer` performed in `LayerGuard::push`.
        unsafe { self.ctx.PopLayer() };
    }
}
