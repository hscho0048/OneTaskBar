//! A widget's window and drawing surface (`WidgetHost.h`, `DesktopWidgets.cpp` Start/Place, `WidgetPresent.cpp`): a
//! layered child window of the desktop's icon view (as C#: never a top-level window), drawn with Direct2D into a
//! 32-bit DIB through a DC render target and handed to the window with `UpdateLayeredWindow`. Its drawing resources
//! have a generation of their own, so the theme's caches never mix them with the GPU device's.

use otb_core::Rect;
use otb_theme::{DrawCtx, GeometryCache, PaintCache};
use windows::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT};
use windows::Win32::Graphics::Direct2D::{
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, ID2D1DCRenderTarget, ID2D1DeviceContext,
    ID2D1Factory1,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP,
    HDC, HGDIOBJ, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, FindWindowExW, GetClassNameW, ULW_ALPHA, UpdateLayeredWindow};
use windows::core::{BOOL, Interface, Result as WinResult, w};

/// The desktop's icon view (`DesktopWidgetNative.FindDesktop`): SHELLDLL_DefView inside Progman or a WorkerW.
pub fn desktop_view() -> Option<HWND> {
    unsafe extern "system" fn each(window: HWND, data: windows::Win32::Foundation::LPARAM) -> BOOL {
        let mut class = [0u16; 80];
        // SAFETY: the class name into a sized buffer; `data` is the result slot below, alive for the walk.
        unsafe {
            let length = GetClassNameW(window, &mut class).max(0) as usize;
            let name = String::from_utf16_lossy(&class[..length]);
            if name != "Progman" && name != "WorkerW" {
                return true.into();
            }
            let Ok(view) = FindWindowExW(Some(window), None, w!("SHELLDLL_DefView"), None) else { return true.into() };
            *(data.0 as *mut Option<HWND>) = Some(view);
        }
        false.into()
    }
    let mut found: Option<HWND> = None;
    // SAFETY: the callback writes only the slot, which outlives the walk.
    let _ = unsafe { EnumWindows(Some(each), windows::Win32::Foundation::LPARAM(&mut found as *mut _ as isize)) };
    found
}

/// A bitmap from premultiplied BGRA pixels on `ctx` (a sheet's wallpaper).
pub fn bitmap_on(ctx: &ID2D1DeviceContext, pixels: &[u8], width: u32, height: u32) -> WinResult<windows::Win32::Graphics::Direct2D::ID2D1Bitmap> {
    use windows::Win32::Graphics::Direct2D::D2D1_BITMAP_PROPERTIES;
    let props = D2D1_BITMAP_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0 };
    let target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget = ctx;
    // SAFETY: the pixels hold height rows of width x 4 bytes.
    unsafe { target.CreateBitmap(windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U { width, height }, Some(pixels.as_ptr().cast()), width * 4, &props) }
}

/// A widget's drawing: the DIB the layered window takes and the render target bound to it.
pub struct Canvas {
    memory: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    pub width: i32,
    pub height: i32,
    target: ID2D1DCRenderTarget,
    context: ID2D1DeviceContext,
    factory: ID2D1Factory1,
    generation: otb_gfx::DeviceGeneration,
    pub geometry: GeometryCache,
    pub paint: PaintCache,
}

impl Canvas {
    /// A canvas of `width` x `height` pixels at `scale` (the target draws in DIPs).
    pub fn new(factory: &ID2D1Factory1, width: i32, height: i32, scale: f32) -> WinResult<Self> {
        let (width, height) = (width.max(1), height.max(1));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: width, biHeight: -height, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
            ..Default::default()
        };
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0 * scale,
            dpiY: 96.0 * scale,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        // SAFETY: a DIB selected into a memory DC; the render target is bound to it; all freed on drop.
        unsafe {
            let memory = CreateCompatibleDC(None);
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(memory), &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let old = SelectObject(memory, bitmap.into());
            let target = factory.CreateDCRenderTarget(&props)?;
            target.BindDC(memory, &RECT { left: 0, top: 0, right: width, bottom: height })?;
            let context = target.cast::<ID2D1DeviceContext>()?;
            Ok(Self {
                memory,
                bitmap,
                old,
                bits: bits.cast(),
                width,
                height,
                target,
                context,
                factory: factory.clone(),
                generation: otb_gfx::DeviceGeneration::fresh(),
                geometry: GeometryCache::default(),
                paint: PaintCache::default(),
            })
        }
    }

    /// Draws with `body` (cleared first) between BeginDraw and EndDraw.
    pub fn draw(&mut self, body: impl FnOnce(&mut DrawCtx<'_>) -> WinResult<()>) -> WinResult<()> {
        // SAFETY: drawing on the target bound to this canvas's DIB.
        unsafe {
            self.target.BeginDraw();
            self.context.Clear(Some(&otb_theme::to_d2d_color(otb_core::Color::new(0.0, 0.0, 0.0, 0.0))));
        }
        let Self { context, factory, geometry, paint, generation, .. } = self;
        let mut dc = DrawCtx { ctx: context, factory, geom_cache: geometry, paint_cache: paint, generation: *generation };
        let drawn = body(&mut dc);
        // SAFETY: ends the draw begun above.
        let ended = unsafe { self.target.EndDraw(None, None) };
        drawn.and(ended)
    }

    /// A bitmap on this canvas's target from premultiplied BGRA pixels (the wallpaper piece behind the widget).
    pub fn bitmap(&self, pixels: &[u8], width: u32, height: u32) -> WinResult<windows::Win32::Graphics::Direct2D::ID2D1Bitmap> {
        use windows::Win32::Graphics::Direct2D::D2D1_BITMAP_PROPERTIES;
        let props = D2D1_BITMAP_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0 };
        let target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget = &self.target;
        // SAFETY: the pixels hold height rows of width x 4 bytes.
        unsafe { target.CreateBitmap(windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U { width, height }, Some(pixels.as_ptr().cast()), width * 4, &props) }
    }

    /// The wallpaper piece `back` blurred into a bitmap of this canvas's size (the widget's blur cache): made when the
    /// wallpaper, the monitor, the widget's place or size or the blur change, and laid down on every redraw.
    pub fn blurred(&self, back: &crate::card::Backdrop<'_>, blur: f32, scale: f32) -> WinResult<windows::Win32::Graphics::Direct2D::ID2D1Bitmap> {
        use windows::Win32::Graphics::Direct2D::D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE;
        let target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget = &self.target;
        // SAFETY: an offscreen target of this canvas's size, drawn once and read as a bitmap.
        unsafe {
            let size = windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U { width: self.width as u32, height: self.height as u32 };
            let cache = target.CreateCompatibleRenderTarget(None, Some(&size), None, D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE)?;
            let ctx: ID2D1DeviceContext = cache.cast()?;
            cache.BeginDraw();
            let drawn = crate::card::blur(&ctx, back, blur, scale);
            let ended = cache.EndDraw(None, None);
            drawn.and(ended)?;
            cache.GetBitmap()
        }
    }

    /// Hands the pixels to `window` at screen pixel `at` (alpha blended, `opacity` 0..1).
    pub fn present(&self, window: HWND, at: POINT, opacity: f32) -> WinResult<()> {
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: (opacity.clamp(0.0, 1.0) * 255.0) as u8, AlphaFormat: AC_SRC_ALPHA as u8 };
        let size = SIZE { cx: self.width, cy: self.height };
        let from = POINT { x: 0, y: 0 };
        // SAFETY: the window's layered contents from this canvas's DC; `at` is in its parent's coordinates.
        unsafe { UpdateLayeredWindow(window, None, Some(&at), Some(&size), Some(self.memory), Some(&from), windows::Win32::Foundation::COLORREF(0), Some(&blend), ULW_ALPHA) }
    }

    /// The pixels (premultiplied BGRA, rows of width x 4), for pictures and checks.
    pub fn pixels(&self) -> &[u8] {
        // SAFETY: the DIB holds width x height x 4 bytes for as long as the canvas lives; GDI is flushed first.
        unsafe {
            let _ = windows::Win32::Graphics::Gdi::GdiFlush();
            std::slice::from_raw_parts(self.bits, (self.width * self.height * 4) as usize)
        }
    }

    /// The whole canvas in DIPs at `scale`.
    pub fn rect(&self, scale: f32) -> Rect {
        Rect::from_ltrb(0.0, 0.0, self.width as f32 / scale, self.height as f32 / scale)
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: undoes the selection and frees the DC and the DIB made in `new`.
        unsafe {
            SelectObject(self.memory, self.old);
            let _ = DeleteDC(self.memory);
            let _ = DeleteObject(self.bitmap.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_canvas_draws_into_its_pixels() {
        use windows::Win32::Graphics::Direct2D::{D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1CreateFactory};
        // SAFETY: a single-threaded factory for this test.
        let factory: ID2D1Factory1 = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }.expect("factory");
        let mut canvas = Canvas::new(&factory, 40, 20, 2.0).expect("canvas");
        canvas
            .draw(|dc| otb_theme::fill_shape(dc, Rect::from_ltrb(0.0, 0.0, 20.0, 10.0), otb_theme::CornerShape::g2(0.0), otb_core::Color::from_rgba8(255, 0, 0, 255)))
            .expect("draw");
        let px = canvas.pixels();
        assert_eq!(&px[..4], &[0, 0, 255, 255], "a red premultiplied pixel");
        assert!(desktop_view().is_some() || std::env::var_os("CI").is_some(), "a desktop has an icon view");
    }
}
