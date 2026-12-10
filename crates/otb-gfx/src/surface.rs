//! Shrinkable/lazy Win32 + `Windows.UI.Composition` window surface.
//!
//! Replaces `native/src/gfx/Surface.h` and `native/src/gfx/Surface.cpp`:
//! - Fixes `SetGlassShape` cache key missing `squircle` (`Surface.cpp:305-307`) by keying on `SurfaceShapeKind`.
//! - Releases GPU backing stores (`content`, `plate`, `backdrop`) after `hide()` + grace period (§4.1) and
//!   lazily recreates them when shown/drawn again.
//! - Preserves `~Surface` teardown invariant (§6.2 #5): clear callback -> zero `GWLP_USERDATA` -> drop visuals -> `DestroyWindow`.

use std::sync::Once;
use std::time::{Duration, Instant};

use otb_core::Rect;
use otb_core::text::to_wide_null;
use windows_numerics::{Matrix3x2, Vector2, Vector3};
use windows::Win32::Foundation::{GENERIC_WRITE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{ID2D1DeviceContext, ID2D1Geometry};
use windows::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows::Win32::Graphics::Gdi::{
    CreateRectRgn, DeleteObject, EqualRect, HBRUSH, HRGN, MonitorFromWindow,
    MONITOR_DEFAULTTOPRIMARY, SetWindowRgn,
};
use windows::Win32::Graphics::Imaging::{
    GUID_ContainerFormatPng, GUID_WICPixelFormat32bppPBGRA, IWICBitmap, WICBitmapCacheOnDemand,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::WinRT::Composition::ICompositionDrawingSurfaceInterop;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetWindowLongPtrW, GetWindowRect, IDC_ARROW, KillTimer, LoadCursorW, MA_NOACTIVATE,
    RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_MOUSEACTIVATE, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionBrush, CompositionDrawingSurface, ContainerVisual, SpriteVisual, Visual,
};
use windows::core::{Interface, PCWSTR, Result as WinResult};
use windows_core::BOOL;

use crate::device::GraphicsDevice;
use crate::wincomp::WinComp;

const SURFACE_CLASS: &str = "OneTaskBar.Native.Surface";
const RESAMPLE_TIMER_ID: usize = 0x7A51;
static REGISTER_CLASS: Once = Once::new();

/// Full corner-shape variant included in `Surface`'s glass-clip cache key (fixes `Surface.cpp:305-307`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfaceShapeKind {
    ContinuousG2 { radius_q: i32, smoothing_q: i32 },
    Circle,
    Pill,
    IconSquircle { radius_q: i32 },
    RoundedArc { radius_q: i32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct GlassClipCacheKey {
    left_q: i32,
    top_q: i32,
    right_q: i32,
    bottom_q: i32,
    scale_q: i32,
    kind: SurfaceShapeKind,
}

impl GlassClipCacheKey {
    fn from_rect(rect: Rect, scale: f32, kind: SurfaceShapeKind) -> Self {
        let q = |v: f32| (v * 100.0).round() as i32;
        Self {
            left_q: q(rect.left),
            top_q: q(rect.top),
            right_q: q(rect.right),
            bottom_q: q(rect.bottom),
            scale_q: q(scale),
            kind,
        }
    }
}

/// Callback invoked for custom Win32 messages on a `Surface`.
pub type MessageHandler = Box<dyn FnMut(u32, WPARAM, LPARAM) -> Option<LRESULT>>;

struct Layer {
    surface: CompositionDrawingSurface,
    _brush: CompositionBrush,
    visual: SpriteVisual,
}

struct Backing {
    backdrop: Option<SpriteVisual>,
    plate: Option<Layer>,
    content: Layer,
}

type DpiChangedCallback = Box<dyn FnMut(f32, Option<RECT>)>;

struct WindowOwnerState {
    scale: f32,
    zoom: f32,
    shown: bool,
    placing: bool,
    nudged: bool,
    on_message: Option<MessageHandler>,
    on_dpi_changed: Option<DpiChangedCallback>,
}

/// Top-level `WS_EX_NOREDIRECTIONBITMAP` window with shrinkable `Windows.UI.Composition` backing.
pub struct Surface {
    hwnd: HWND,
    glass: bool,
    dock_glass: bool,
    custom_blur: f32,
    backdrop_hidden: bool,
    backdrop_opacity: f32,
    backdrop_key: Option<i32>,
    pixel_width: i32,
    pixel_height: i32,
    input_rect: RECT,
    glass_clip_key: Option<GlassClipCacheKey>,
    hidden_at: Option<Instant>,
    target: Option<DesktopWindowTarget>,
    root: Option<ContainerVisual>,
    backing: Option<Backing>,
    owner: Box<WindowOwnerState>,
}

fn ensure_window_class() {
    REGISTER_CLASS.call_once(|| {
        let class_name = to_wide_null(SURFACE_CLASS);
        // SAFETY: `DefWindowProcW` and `GetModuleHandleW(None)` are valid for process lifetime;
        // `REGISTER_CLASS` guarantees single registration.
        unsafe {
            let module = GetModuleHandleW(None).unwrap_or_default();
            let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(surface_wnd_proc),
                hInstance: module.into(),
                hCursor: cursor,
                lpszClassName: PCWSTR(class_name.as_ptr()),
                hbrBackground: HBRUSH::default(),
                ..Default::default()
            };
            RegisterClassExW(&wc);
        }
    });
}

unsafe extern "system" fn surface_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: `GWLP_USERDATA` is either 0 or points to `Surface::owner` which stays valid until `Drop` zeroes it
    // before calling `DestroyWindow`.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowOwnerState;
    if !ptr.is_null() {
        // SAFETY: `ptr` points to `Surface::owner` box kept alive until `Drop` clears `GWLP_USERDATA` before `DestroyWindow`.
        let owner = unsafe { &mut *ptr };
        if msg == WM_DISPLAYCHANGE && !owner.shown {
            // SAFETY: queries primary monitor DPI when hidden (`Surface.cpp:119`).
            let mon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY) };
            let mut x = 96u32;
            let mut y = 96u32;
            // SAFETY: `mon` is a valid `HMONITOR` returned by `MonitorFromWindow`; `x` and `y` are initialized locals.
            if unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut x, &mut y).is_ok() } {
                owner.scale = (x as f32 / 96.0) * owner.zoom;
            }
        }
        if msg == WM_DPICHANGED {
            let dpi = ((wparam.0 >> 16) & 0xFFFF) as f32;
            if dpi > 0.0 {
                owner.scale = (dpi / 96.0) * owner.zoom;
            }
            let suggested = if !owner.placing && lparam.0 != 0 {
                // SAFETY: `WM_DPICHANGED` passes a valid `*const RECT` in `lparam`.
                Some(unsafe { *(lparam.0 as *const RECT) })
            } else {
                None
            };
            if let Some(cb) = owner.on_dpi_changed.as_mut() {
                cb(owner.scale, suggested);
            }
            if let Some(handler) = owner.on_message.as_mut() {
                let _ = handler(msg, wparam, lparam);
            }
            return LRESULT(0);
        }
        if let Some(handler) = owner.on_message.as_mut()
            && let Some(res) = handler(msg, wparam, lparam)
        {
            return res;
        }
        if msg == WM_MOUSEACTIVATE {
            return LRESULT(MA_NOACTIVATE as isize);
        }
        if msg == WM_TIMER && wparam.0 == RESAMPLE_TIMER_ID {
            let mut rect = RECT::default();
            // SAFETY: `hwnd` is live here; shifts window by ±1 px to force DWM backdrop resample.
            unsafe {
                if GetWindowRect(hwnd, &mut rect).is_ok() {
                    let dx = if owner.nudged { -1 } else { 1 };
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        rect.left + dx,
                        rect.top,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    owner.nudged = !owner.nudged;
                    if owner.nudged {
                        SetTimer(Some(hwnd), RESAMPLE_TIMER_ID, 16, None);
                    } else {
                        let _ = KillTimer(Some(hwnd), RESAMPLE_TIMER_ID);
                    }
                }
            }
            return LRESULT(0);
        }
    }
    // SAFETY: standard fallback window procedure.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

impl Surface {
    /// Creates a composition-backed Win32 tool window (`Surface.cpp:41-79`).
    pub fn new(
        comp: &WinComp,
        title: &str,
        click_through: bool,
        glass: bool,
    ) -> WinResult<Self> {
        ensure_window_class();
        let class_w = to_wide_null(SURFACE_CLASS);
        let title_w = to_wide_null(title);

        let mut ex_style =
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        if click_through {
            ex_style |= WS_EX_TRANSPARENT;
        }

        // SAFETY: `CreateWindowExW` creates a popup tool window owned by the calling thread.
        let hwnd = unsafe {
            let module = GetModuleHandleW(None).unwrap_or_default();
            CreateWindowExW(
                ex_style,
                PCWSTR(class_w.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(module.into()),
                None,
            )?
        };

        // SAFETY: `hwnd` was just created and is valid.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };

        if glass {
            let use_backdrop = BOOL::from(true);
            // SAFETY: `DWMWA_USE_HOSTBACKDROPBRUSH` (17) accepts a `BOOL` on Windows 10/11.
            unsafe {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(17),
                    (&use_backdrop as *const BOOL).cast(),
                    std::mem::size_of::<BOOL>() as u32,
                );
            }
        }

        let mut owner = Box::new(WindowOwnerState {
            scale,
            zoom: 1.0,
            shown: false,
            placing: false,
            nudged: false,
            on_message: None,
            on_dpi_changed: None,
        });
        let owner_ptr: *mut WindowOwnerState = &mut *owner;
        // SAFETY: `owner` is heap-allocated (`Box`) with stable address until `Drop` zeroes `GWLP_USERDATA`.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, owner_ptr as isize);
        }

        let target = comp.create_desktop_window_target(hwnd, true)?;
        let root = comp.compositor().CreateContainerVisual()?;
        let root_visual: Visual = root.cast()?;
        target.SetRoot(&root_visual)?;

        let mut surface = Self {
            hwnd,
            glass,
            dock_glass: false,
            custom_blur: -1.0,
            backdrop_hidden: false,
            backdrop_opacity: 1.0,
            backdrop_key: None,
            pixel_width: 0,
            pixel_height: 0,
            input_rect: RECT::default(),
            glass_clip_key: None,
            hidden_at: None,
            target: Some(target),
            root: Some(root),
            backing: None,
            owner,
        };
        surface.ensure_backing(comp)?;
        Ok(surface)
    }

    #[inline]
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    #[inline]
    pub fn scale(&self) -> f32 {
        self.owner.scale
    }

    #[inline]
    pub fn visible(&self) -> bool {
        self.owner.shown
    }

    #[inline]
    pub fn pixel_width(&self) -> i32 {
        self.pixel_width
    }

    #[inline]
    pub fn pixel_height(&self) -> i32 {
        self.pixel_height
    }

    #[inline]
    pub fn backing_allocated(&self) -> bool {
        self.backing.is_some()
    }

    pub fn set_dock_glass(&mut self, dock_glass: bool) {
        self.dock_glass = dock_glass;
    }

    pub fn set_backdrop_blur(&mut self, radius: f32) {
        self.custom_blur = radius;
    }

    pub fn set_message_handler(&mut self, handler: Option<MessageHandler>) {
        self.owner.on_message = handler;
    }

    pub fn set_zoom(&mut self, factor: f32) {
        if factor <= 0.0 || (factor - self.owner.zoom).abs() < f32::EPSILON {
            return;
        }
        self.owner.zoom = factor;
        // SAFETY: `self.hwnd` is valid.
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        let base = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
        self.rescale(base * factor);
    }

    pub fn rescale(&mut self, next_scale: f32) {
        if (next_scale - self.owner.scale).abs() < 0.001 {
            return;
        }
        self.owner.scale = next_scale;
        self.glass_clip_key = None;
        self.input_rect = RECT::default();
    }

    /// Lazily allocates GPU drawing surfaces and composition visuals when absent.
    pub fn ensure_backing(&mut self, comp: &WinComp) -> WinResult<()> {
        if self.backing.is_some() {
            return Ok(());
        }
        let root = self.root.as_ref().expect("Surface root exists until Drop");
        let children = root.Children()?;

        let backdrop = if self.glass {
            let visual = comp.compositor().CreateSpriteVisual()?;
            if let Ok(brush) = comp.host_backdrop_brush() {
                visual.SetBrush(&brush)?;
            }
            let v: Visual = visual.cast()?;
            children.InsertAtTop(&v)?;
            Some(visual)
        } else {
            None
        };

        let plate = if self.glass {
            let layer = make_layer(comp)?;
            let v: Visual = layer.visual.cast()?;
            children.InsertAtTop(&v)?;
            Some(layer)
        } else {
            None
        };

        let content = make_layer(comp)?;
        let v: Visual = content.visual.cast()?;
        children.InsertAtTop(&v)?;

        let mut backing = Backing {
            backdrop,
            plate,
            content,
        };
        if self.pixel_width > 0 && self.pixel_height > 0 {
            resize_backing(&mut backing, self.pixel_width, self.pixel_height);
        }
        self.backing = Some(backing);
        self.backdrop_key = None;
        self.glass_clip_key = None;
        Ok(())
    }

    /// Releases GPU backing layers (`content`, `plate`, `backdrop`) to reclaim VRAM/Private WS after hiding (§4.1).
    pub fn release_backing(&mut self) {
        if let Some(root) = &self.root
            && let Ok(children) = root.Children()
        {
            let _ = children.RemoveAll();
        }
        self.backing = None;
        self.backdrop_key = None;
        self.glass_clip_key = None;
    }

    /// Releases backing if the surface has been hidden for at least `grace`.
    pub fn maybe_release_backing(&mut self, now: Instant, grace: Duration) -> bool {
        if self.owner.shown {
            return false;
        }
        if let Some(hidden_at) = self.hidden_at
            && now.saturating_duration_since(hidden_at) >= grace
            && self.backing.is_some()
        {
            self.release_backing();
            return true;
        }
        false
    }

    pub fn place(&mut self, comp: &WinComp, x: i32, y: i32, width: i32, height: i32) -> WinResult<()> {
        // SAFETY: `self.hwnd` is live; kill pending resample timer and position window.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), RESAMPLE_TIMER_ID);
            self.owner.nudged = false;
            self.owner.placing = true;
            let _ = SetWindowPos(self.hwnd, None, x, y, width, height, SWP_NOACTIVATE | SWP_NOZORDER);
            self.owner.placing = false;
        }
        if width == self.pixel_width && height == self.pixel_height {
            return Ok(());
        }
        self.pixel_width = width;
        self.pixel_height = height;
        self.ensure_backing(comp)?;
        if let Some(backing) = self.backing.as_mut() {
            resize_backing(backing, width, height);
        }
        Ok(())
    }

    pub fn show(&mut self, comp: &WinComp) -> WinResult<()> {
        self.hidden_at = None;
        self.ensure_backing(comp)?;
        if self.owner.shown {
            return Ok(());
        }
        // SAFETY: `self.hwnd` is valid.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        self.owner.shown = true;
        Ok(())
    }

    pub fn hide(&mut self) {
        if !self.owner.shown {
            return;
        }
        // SAFETY: `self.hwnd` is valid.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.owner.shown = false;
        self.hidden_at = Some(Instant::now());
    }

    /// Calls `draw` with a Direct2D `ID2D1DeviceContext` scaled to DIPs and cleared to transparent.
    pub fn draw(
        &mut self,
        comp: &WinComp,
        draw: impl FnOnce(&ID2D1DeviceContext),
    ) -> WinResult<()> {
        self.ensure_backing(comp)?;
        let scale = self.owner.scale;
        let pixel_width = self.pixel_width;
        let Some(backing) = self.backing.as_ref() else {
            return Ok(());
        };
        paint_layer(&backing.content, pixel_width, scale, draw)
    }

    /// Updates backdrop blur/saturation and draws into the intermediate `plate` layer (`Surface.cpp:262-265`).
    pub fn draw_plate(
        &mut self,
        comp: &mut WinComp,
        liquid_blur_saturation: Option<(f32, f32)>,
        draw: impl FnOnce(&ID2D1DeviceContext),
    ) -> WinResult<()> {
        self.ensure_backing(comp)?;
        self.update_backdrop(comp, liquid_blur_saturation);
        let scale = self.owner.scale;
        let pixel_width = self.pixel_width;
        let Some(backing) = self.backing.as_ref() else {
            return Ok(());
        };
        if let Some(plate) = backing.plate.as_ref() {
            paint_layer(plate, pixel_width, scale, draw)?;
        }
        Ok(())
    }

    fn update_backdrop(&mut self, comp: &mut WinComp, liquid_blur_saturation: Option<(f32, f32)>) {
        let Some(backing) = self.backing.as_ref() else {
            return;
        };
        let Some(backdrop) = backing.backdrop.as_ref() else {
            return;
        };
        let (blur, saturation, vivid) = if self.custom_blur >= 0.0 {
            let b = self.custom_blur.clamp(0.0, 40.0);
            (b, 1.0f32, b > 0.0)
        } else if let Some((b, s)) = liquid_blur_saturation {
            (b, s, true)
        } else {
            (0.0, 1.0, false)
        };
        let key = if self.custom_blur >= 0.0 { 100_000 } else { 0 }
            + if vivid {
                (blur as i32) * 1000 + (saturation * 100.0) as i32
            } else {
                0
            };
        if self.backdrop_key == Some(key) {
            return;
        }
        self.backdrop_key = Some(key);
        let Ok(live) = comp.host_backdrop_brush() else {
            return;
        };
        let brush = if vivid {
            comp.vivid_backdrop(&live, blur, saturation).unwrap_or(live)
        } else {
            live
        };
        let _ = backdrop.SetBrush(&brush);
    }

    /// Sets the glass backdrop clip using the full `SurfaceShapeKind` cache key (fixing `Surface.cpp:305-307`).
    pub fn set_glass_shape_with_geometry(
        &mut self,
        comp: &WinComp,
        shape: Rect,
        kind: SurfaceShapeKind,
        outline_pixels: &ID2D1Geometry,
    ) -> WinResult<()> {
        if !self.glass {
            return Ok(());
        }
        let next_key = GlassClipCacheKey::from_rect(shape, self.owner.scale, kind);
        if self.glass_clip_key == Some(next_key) {
            return Ok(());
        }
        let Some(backing) = self.backing.as_ref() else {
            return Ok(());
        };
        let Some(backdrop) = backing.backdrop.as_ref() else {
            return Ok(());
        };
        let clip = comp.geometry_clip(outline_pixels)?;
        backdrop.SetClip(&clip)?;
        self.glass_clip_key = Some(next_key);
        Ok(())
    }

    pub fn set_content_motion(
        &self,
        opacity: f32,
        scale_val: f32,
        origin_x: f32,
        origin_y: f32,
        shift_y_dip: f32,
    ) {
        let Some(backing) = self.backing.as_ref() else {
            return;
        };
        let v = &backing.content.visual;
        let _ = v.SetOpacity(opacity);
        let _ = v.SetCenterPoint(Vector3 {
            X: self.pixel_width as f32 * origin_x,
            Y: self.pixel_height as f32 * origin_y,
            Z: 0.0,
        });
        let _ = v.SetScale(Vector3 {
            X: scale_val,
            Y: scale_val,
            Z: 1.0,
        });
        let _ = v.SetOffset(Vector3 {
            X: 0.0,
            Y: shift_y_dip * self.owner.scale,
            Z: 0.0,
        });
    }

    pub fn set_content_clip(&self, comp: &WinComp, outline_pixels: Option<&ID2D1Geometry>) {
        let Some(backing) = self.backing.as_ref() else {
            return;
        };
        let Some(outline) = outline_pixels else {
            let _ = backing.content.visual.SetClip(None);
            return;
        };
        if let Ok(clip) = comp.geometry_clip(outline) {
            let _ = backing.content.visual.SetClip(&clip);
        }
    }

    pub fn set_plate_opacity(&self, opacity: f32) {
        if let Some(backing) = self.backing.as_ref()
            && let Some(plate) = backing.plate.as_ref()
        {
            let _ = plate.visual.SetOpacity(opacity);
        }
    }

    pub fn set_backdrop_opacity(&mut self, opacity: f32) {
        self.backdrop_opacity = opacity;
        if let Some(backing) = self.backing.as_ref()
            && let Some(backdrop) = backing.backdrop.as_ref()
        {
            let effective = if self.backdrop_hidden { 0.0 } else { opacity };
            let _ = backdrop.SetOpacity(effective);
        }
    }

    pub fn set_backdrop_hidden(&mut self, hidden: bool) {
        if self.backdrop_hidden == hidden {
            return;
        }
        self.backdrop_hidden = hidden;
        self.set_backdrop_opacity(self.backdrop_opacity);
    }

    pub fn set_input_area(&mut self, area: Rect) {
        let s = self.owner.scale;
        let next = RECT {
            left: (area.left * s) as i32,
            top: (area.top * s) as i32,
            right: (area.right * s + 1.0) as i32,
            bottom: (area.bottom * s + 1.0) as i32,
        };
        // SAFETY: `EqualRect` / `CreateRectRgn` / `SetWindowRgn` operate on valid `RECT` and `self.hwnd`.
        unsafe {
            if EqualRect(&next, &self.input_rect).as_bool() {
                return;
            }
            self.input_rect = next;
            let region: HRGN = CreateRectRgn(next.left, next.top, next.right, next.bottom);
            if SetWindowRgn(self.hwnd, Some(region), false) == 0 {
                let _ = DeleteObject(region.into());
            }
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // Strict teardown invariant matching `Surface.cpp:81-95` (§6.2 #5):
        // 1. Clear owner callbacks.
        self.owner.on_message = None;
        self.owner.on_dpi_changed = None;
        // 2. Zero GWLP_USERDATA before any window messages fired by `DestroyWindow`.
        // SAFETY: `self.hwnd` is valid until `DestroyWindow` below.
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
        }
        // 3. Release GPU backing, root visual, and desktop target.
        self.release_backing();
        self.root = None;
        self.target = None;
        // 4. Destroy the HWND.
        // SAFETY: `self.hwnd` is owned solely by `Surface`.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn make_layer(comp: &WinComp) -> WinResult<Layer> {
    let surface = comp.create_drawing_surface()?;
    let surf_iface: windows::UI::Composition::ICompositionSurface = surface.cast()?;
    let surface_brush = comp
        .compositor()
        .CreateSurfaceBrushWithSurface(&surf_iface)?;
    let brush: CompositionBrush = surface_brush.cast()?;
    let visual = comp.compositor().CreateSpriteVisual()?;
    visual.SetBrush(&brush)?;
    Ok(Layer {
        surface,
        _brush: brush,
        visual,
    })
}

fn resize_backing(backing: &mut Backing, width: i32, height: i32) {
    let size_vec = Vector2 {
        X: width as f32,
        Y: height as f32,
    };
    let px_size = SIZE {
        cx: width,
        cy: height,
    };
    resize_layer(&backing.content, px_size, size_vec);
    if let Some(plate) = backing.plate.as_mut() {
        resize_layer(plate, px_size, size_vec);
    }
    if let Some(backdrop) = backing.backdrop.as_ref() {
        let _ = backdrop.SetSize(size_vec);
    }
}

fn resize_layer(layer: &Layer, px_size: SIZE, size_vec: Vector2) {
    if let Ok(interop) = layer.surface.cast::<ICompositionDrawingSurfaceInterop>() {
        // SAFETY: `px_size` has non-negative dimensions for `ICompositionDrawingSurfaceInterop::Resize`.
        unsafe {
            let _ = interop.Resize(px_size);
        }
    }
    let _ = layer.visual.SetSize(size_vec);
}

fn paint_layer(
    layer: &Layer,
    pixel_width: i32,
    scale: f32,
    draw: impl FnOnce(&ID2D1DeviceContext),
) -> WinResult<()> {
    if pixel_width <= 0 {
        return Ok(());
    }
    let interop: ICompositionDrawingSurfaceInterop = layer.surface.cast()?;
    let mut offset = POINT::default();
    // SAFETY: `BeginDraw` returns an `ID2D1DeviceContext` and atlas `offset`; `EndDraw` is always called.
    let context: ID2D1DeviceContext = unsafe { interop.BeginDraw(None, &mut offset)? };
    let transform = Matrix3x2 {
        M11: scale,
        M12: 0.0,
        M21: 0.0,
        M22: scale,
        M31: offset.x as f32,
        M32: offset.y as f32,
    };
    // SAFETY: `context` is actively bracketed by `BeginDraw`/`EndDraw`.
    unsafe {
        context.SetTransform(&transform);
        context.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));
    }
    draw(&context);
    // SAFETY: closes the `BeginDraw` bracket opened above.
    unsafe { interop.EndDraw() }
}

/// Offscreen WIC render helper that executes `draw` at `(width * scale) x (height * scale)` and writes a PNG file.
///
/// Used by `otb-qa` for headless visual verification (1x/2x DPI) without touching desktop capture APIs.
pub fn render_offscreen_to_png(
    device: &GraphicsDevice,
    width_dip: u32,
    height_dip: u32,
    scale: f32,
    output_path: &std::path::Path,
    draw: impl FnOnce(&ID2D1DeviceContext),
) -> WinResult<()> {
    use windows::Win32::Graphics::Direct2D::{
        D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
        D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::Win32::Graphics::Imaging::{
        WICBitmapEncoderNoCache, WICBitmapLockRead,
    };

    let px_w = ((width_dip as f32) * scale).round().max(1.0) as u32;
    let px_h = ((height_dip as f32) * scale).round().max(1.0) as u32;

    if let Some(parent) = output_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    // SAFETY: creates a D2D device context + CPU-readable staging bitmap + WIC PNG encoder on `device`.
    unsafe {
        let ctx = device
            .d2d_device()
            .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;

        let target_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0 * scale,
            dpiY: 96.0 * scale,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            ..Default::default()
        };
        let target_bmp = ctx.CreateBitmap(
            windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                width: px_w,
                height: px_h,
            },
            None,
            0,
            &target_props,
        )?;

        ctx.SetTarget(&target_bmp);
        ctx.BeginDraw();
        ctx.SetTransform(&Matrix3x2 {
            M11: scale,
            M12: 0.0,
            M21: 0.0,
            M22: scale,
            M31: 0.0,
            M32: 0.0,
        });
        ctx.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));
        draw(&ctx);
        ctx.EndDraw(None, None)?;

        let cpu_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: target_props.pixelFormat,
            dpiX: 96.0 * scale,
            dpiY: 96.0 * scale,
            bitmapOptions: windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_CPU_READ
                | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let cpu_bmp = ctx.CreateBitmap(
            windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                width: px_w,
                height: px_h,
            },
            None,
            0,
            &cpu_props,
        )?;
        cpu_bmp.CopyFromBitmap(None, &target_bmp, None)?;
        let mapped = cpu_bmp.Map(windows::Win32::Graphics::Direct2D::D2D1_MAP_OPTIONS_READ)?;

        let wic = device.wic_factory();
        let wic_bmp: IWICBitmap = wic.CreateBitmap(
            px_w,
            px_h,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapCacheOnDemand,
        )?;
        {
            let lock = wic_bmp.Lock(
                &windows::Win32::Graphics::Imaging::WICRect {
                    X: 0,
                    Y: 0,
                    Width: px_w as i32,
                    Height: px_h as i32,
                },
                WICBitmapLockRead.0 as u32 | windows::Win32::Graphics::Imaging::WICBitmapLockWrite.0 as u32,
            )?;
            let dst_stride = lock.GetStride()?;
            let mut dst_size = 0u32;
            let mut dst_ptr = std::ptr::null_mut();
            lock.GetDataPointer(&mut dst_size, &mut dst_ptr)?;
            let row_bytes = (px_w * 4) as usize;
            for y in 0..px_h as usize {
                let src = mapped.bits.add(y * mapped.pitch as usize);
                let dst = dst_ptr.add(y * dst_stride as usize);
                std::ptr::copy_nonoverlapping(src, dst, row_bytes);
            }
        }
        cpu_bmp.Unmap()?;

        let stream = wic.CreateStream()?;
        let path_w = to_wide_null(&output_path.to_string_lossy());
        stream.InitializeFromFilename(PCWSTR(path_w.as_ptr()), GENERIC_WRITE.0)?;
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.expect("WIC CreateNewFrame returned frame");
        frame.Initialize(None)?;
        frame.SetSize(px_w, px_h)?;
        let mut fmt = GUID_WICPixelFormat32bppPBGRA;
        frame.SetPixelFormat(&mut fmt)?;
        frame.WriteSource(&wic_bmp, std::ptr::null())?;
        frame.Commit()?;
        encoder.Commit()?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_clip_cache_key_distinguishes_corner_shape_variants() {
        let rect = Rect::from_xywh(0.0, 0.0, 200.0, 100.0);
        let arc_key = GlassClipCacheKey::from_rect(
            rect,
            1.0,
            SurfaceShapeKind::RoundedArc { radius_q: 2400 },
        );
        let g2_key = GlassClipCacheKey::from_rect(
            rect,
            1.0,
            SurfaceShapeKind::ContinuousG2 {
                radius_q: 2400,
                smoothing_q: 60,
            },
        );
        let circle_key = GlassClipCacheKey::from_rect(rect, 1.0, SurfaceShapeKind::Circle);
        assert_ne!(arc_key, g2_key);
        assert_ne!(g2_key, circle_key);
    }

    #[test]
    fn surface_creates_releases_backing_after_hide_and_drops_safely() {
        let dev = GraphicsDevice::new().expect("graphics device");
        let comp = WinComp::new(&dev).expect("WinComp");
        let mut surf = Surface::new(&comp, "test-surface", false, true).expect("surface");
        assert!(surf.backing_allocated());

        surf.hide();
        // Force past grace period
        let future = Instant::now() + Duration::from_secs(30);
        assert!(!surf.maybe_release_backing(future, Duration::from_secs(10)));
        // When `show` then `hide`, `hidden_at` is set and backing releases after grace.
        surf.show(&comp).expect("show");
        surf.hide();
        let later = Instant::now() + Duration::from_secs(20);
        assert!(surf.maybe_release_backing(later, Duration::from_secs(10)));
        assert!(!surf.backing_allocated());
        assert!(!surf.maybe_release_backing(later, Duration::from_secs(10)));
    }
}
