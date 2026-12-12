//! Shrinkable/lazy Win32 + `Windows.UI.Composition` window surface.
//!
//! Replaces `native/src/gfx/Surface.h` and `native/src/gfx/Surface.cpp`:
//! - Fixes `SetGlassShape` cache key missing `squircle` (`Surface.cpp:305-307`) by keying on `SurfaceShapeKind`.
//! - Releases GPU backing stores (`content`, `plate`, `backdrop`) after `hide()` + grace period (§4.1) and
//!   lazily recreates them when shown/drawn again.
//! - Preserves `~Surface` teardown invariant (§6.2 #5): clear callback -> zero `GWLP_USERDATA` -> drop visuals -> `DestroyWindow`.

use std::cell::RefCell;
use std::rc::Rc;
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
    CreateRectRgn, DeleteObject, EqualRect, HBRUSH, HMONITOR, HRGN, MonitorFromWindow,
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

use crate::device::{DeviceGeneration, GraphicsDevice};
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

/// Called with the new total scale (DPI x zoom) and the system-suggested window rect (`WM_DPICHANGED`).
pub type DpiChangedCallback = Box<dyn FnMut(f32, Option<RECT>)>;

struct WindowOwnerInner {
    scale: f32,
    zoom: f32,
    shown: bool,
    placing: bool,
    nudged: bool,
    on_message: Option<MessageHandler>,
    on_dpi_changed: Option<DpiChangedCallback>,
}

struct HwndGuard(Option<HWND>);

impl HwndGuard {
    fn new(hwnd: HWND) -> Self {
        Self(Some(hwnd))
    }

    fn into_hwnd(mut self) -> HWND {
        self.0.take().unwrap_or_default()
    }
}

impl Drop for HwndGuard {
    fn drop(&mut self) {
        if let Some(hwnd) = self.0.take() {
            // SAFETY: zeroes `GWLP_USERDATA` before `DestroyWindow` so `surface_wnd_proc` never observes stale state.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

/// Top-level `WS_EX_NOREDIRECTIONBITMAP` window with shrinkable `Windows.UI.Composition` backing.
pub struct Surface {
    hwnd: HWND,
    generation: DeviceGeneration,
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
    glass_shape: Option<(Rect, SurfaceShapeKind, ID2D1Geometry)>,
    hidden_at: Option<Instant>,
    target: Option<DesktopWindowTarget>,
    root: Option<ContainerVisual>,
    backing: Option<Backing>,
    owner: Rc<RefCell<WindowOwnerInner>>,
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
    // SAFETY: `GWLP_USERDATA` is either 0 or `Rc::as_ptr` of `Surface::owner`, kept valid until
    // `Drop` / `HwndGuard` zeroes `GWLP_USERDATA` before calling `DestroyWindow`.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<WindowOwnerInner>;
    if !ptr.is_null() {
        // SAFETY: `ptr` points to a live `RefCell<WindowOwnerInner>` owned by `Surface`.
        // We never hold any `Ref`/`RefMut` across Win32 calls or user callbacks (§1.5-A #1).
        let owner = unsafe { &*ptr };

        if msg == WM_DISPLAYCHANGE {
            let shown = owner.try_borrow().map(|s| s.shown).unwrap_or(false);
            if !shown {
                // SAFETY: queries primary monitor DPI when hidden (`Surface.cpp:119`).
                let mon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY) };
                let mut x = 96u32;
                let mut y = 96u32;
                // SAFETY: `mon` is a valid `HMONITOR` returned by `MonitorFromWindow`; `x` and `y` are initialized locals.
                if unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut x, &mut y).is_ok() }
                    && let Ok(mut s) = owner.try_borrow_mut()
                {
                    s.scale = (x as f32 / 96.0) * s.zoom;
                }
            }
        }

        if msg == WM_DPICHANGED {
            let (next_scale, suggested, mut dpi_cb, mut msg_cb) =
                if let Ok(mut s) = owner.try_borrow_mut() {
                    let dpi = ((wparam.0 >> 16) & 0xFFFF) as f32;
                    if dpi > 0.0 {
                        s.scale = (dpi / 96.0) * s.zoom;
                    }
                    let suggested = if !s.placing && lparam.0 != 0 {
                        // SAFETY: `WM_DPICHANGED` passes a valid `*const RECT` in `lparam`.
                        Some(unsafe { *(lparam.0 as *const RECT) })
                    } else {
                        None
                    };
                    (s.scale, suggested, s.on_dpi_changed.take(), s.on_message.take())
                } else {
                    (1.0, None, None, None)
                };

            if let Some(cb) = dpi_cb.as_mut() {
                cb(next_scale, suggested);
            }
            if let Some(handler) = msg_cb.as_mut() {
                let _ = handler(msg, wparam, lparam);
            }
            if let Ok(mut s) = owner.try_borrow_mut() {
                if s.on_dpi_changed.is_none() {
                    s.on_dpi_changed = dpi_cb;
                }
                if s.on_message.is_none() {
                    s.on_message = msg_cb;
                }
            }
            return LRESULT(0);
        }

        let taken_handler = owner
            .try_borrow_mut()
            .ok()
            .and_then(|mut s| s.on_message.take());
        if let Some(mut handler) = taken_handler {
            let res = handler(msg, wparam, lparam);
            if let Ok(mut s) = owner.try_borrow_mut()
                && s.on_message.is_none()
            {
                s.on_message = Some(handler);
            }
            if let Some(r) = res {
                return r;
            }
        }

        if msg == WM_MOUSEACTIVATE {
            return LRESULT(MA_NOACTIVATE as isize);
        }

        if msg == WM_TIMER && wparam.0 == RESAMPLE_TIMER_ID {
            let mut rect = RECT::default();
            // SAFETY: `hwnd` is live here; shifts window by ±1 px to force DWM backdrop resample.
            if unsafe { GetWindowRect(hwnd, &mut rect).is_ok() } {
                let nudged_now = owner.try_borrow().map(|s| s.nudged).unwrap_or(false);
                let dx = if nudged_now { -1 } else { 1 };
                // SAFETY: `SetWindowPos` runs with zero `RefCell` borrows held so synchronous WM_* reentry cannot panic.
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        rect.left + dx,
                        rect.top,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                let next_nudged = if let Ok(mut s) = owner.try_borrow_mut() {
                    s.nudged = !s.nudged;
                    s.nudged
                } else {
                    false
                };
                // SAFETY: `hwnd` is live; timer APIs run outside any borrow.
                unsafe {
                    if next_nudged {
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
        let raw_hwnd = unsafe {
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
        let hwnd_guard = HwndGuard::new(raw_hwnd);

        // SAFETY: `raw_hwnd` was just created and is guarded by `HwndGuard`.
        let dpi = unsafe { GetDpiForWindow(raw_hwnd) };
        let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };

        if glass {
            let use_backdrop = BOOL::from(true);
            // SAFETY: `DWMWA_USE_HOSTBACKDROPBRUSH` (17) accepts a `BOOL` on Windows 10/11.
            unsafe {
                let _ = DwmSetWindowAttribute(
                    raw_hwnd,
                    windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(17),
                    (&use_backdrop as *const BOOL).cast(),
                    std::mem::size_of::<BOOL>() as u32,
                );
            }
        }

        let owner = Rc::new(RefCell::new(WindowOwnerInner {
            scale,
            zoom: 1.0,
            shown: false,
            placing: false,
            nudged: false,
            on_message: None,
            on_dpi_changed: None,
        }));
        let owner_ptr: *const RefCell<WindowOwnerInner> = Rc::as_ptr(&owner);
        // SAFETY: `owner` is heap-allocated (`Rc`) with stable address until `Drop` / `HwndGuard` zeroes `GWLP_USERDATA`.
        unsafe {
            SetWindowLongPtrW(raw_hwnd, GWLP_USERDATA, owner_ptr as isize);
        }

        let target = comp.create_desktop_window_target(raw_hwnd, true)?;
        let root = comp.compositor().CreateContainerVisual()?;
        let root_visual: Visual = root.cast()?;
        target.SetRoot(&root_visual)?;

        let mut surface = Self {
            hwnd: hwnd_guard.into_hwnd(),
            generation: comp.generation(),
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
            glass_shape: None,
            hidden_at: Some(Instant::now()),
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
        self.owner.borrow().scale
    }

    #[inline]
    pub fn visible(&self) -> bool {
        self.owner.borrow().shown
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
        self.owner.borrow_mut().on_message = handler;
    }

    pub fn set_zoom(&mut self, factor: f32) {
        let zoom_changed = {
            let mut owner = self.owner.borrow_mut();
            if factor <= 0.0 || (factor - owner.zoom).abs() < f32::EPSILON {
                false
            } else {
                owner.zoom = factor;
                true
            }
        };
        if !zoom_changed {
            return;
        }
        // SAFETY: `self.hwnd` is valid.
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        let base = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
        self.rescale(base * factor);
    }

    /// Registers (or clears) the `WM_DPICHANGED` observer.
    pub fn set_dpi_changed_handler(&mut self, handler: Option<DpiChangedCallback>) {
        self.owner.borrow_mut().on_dpi_changed = handler;
    }

    /// Adopts the DPI of `monitor` before the window is shown there (`Surface.cpp:162`).
    pub fn use_monitor_dpi(&mut self, monitor: HMONITOR) {
        let mut x = 96u32;
        let mut y = 96u32;
        // SAFETY: `monitor` comes from the caller; `x`/`y` are initialised locals.
        if monitor.is_invalid() || unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) }.is_err() {
            return;
        }
        let zoom = self.owner.borrow().zoom;
        self.rescale(x as f32 / 96.0 * zoom);
    }

    /// Makes DWM read the live backdrop again by nudging the window 1 px and back (`Surface.cpp:168`).
    /// No-op while hidden or without a backdrop.
    pub fn resample(&mut self) {
        let has_backdrop = self.backing.as_ref().is_some_and(|b| b.backdrop.is_some());
        if !self.owner.borrow().shown || !has_backdrop {
            return;
        }
        self.owner.borrow_mut().nudged = false;
        // SAFETY: `self.hwnd` is live; no `RefCell` borrow is held across the call.
        unsafe {
            SetTimer(Some(self.hwnd), RESAMPLE_TIMER_ID, 16, None);
        }
    }

    /// Glass windows only: clips the live blur to any outline given in DIPs (`Surface.cpp:327`).
    pub fn set_glass_outline(
        &mut self,
        comp: &WinComp,
        device: &GraphicsDevice,
        outline_dips: &ID2D1Geometry,
    ) -> WinResult<()> {
        if !self.glass {
            return Ok(());
        }
        let Some(backdrop) = self.backing.as_ref().and_then(|b| b.backdrop.as_ref()) else {
            return Ok(());
        };
        let scale = self.owner.borrow().scale;
        let matrix = windows_numerics::Matrix3x2::scale(scale, scale);
        // SAFETY: `outline_dips` is a live geometry.
        let pixels = unsafe { device.d2d_factory().CreateTransformedGeometry(outline_dips, &matrix)? };
        let clip = comp.geometry_clip(&pixels.cast::<ID2D1Geometry>()?)?;
        backdrop.SetClip(&clip)?;
        // The next rounded-shape request must be applied again.
        self.glass_clip_key = None;
        self.glass_shape = None;
        Ok(())
    }

    pub fn rescale(&mut self, next_scale: f32) {
        {
            let mut owner = self.owner.borrow_mut();
            if (next_scale - owner.scale).abs() < 0.001 {
                return;
            }
            owner.scale = next_scale;
        }
        self.glass_clip_key = None;
        self.glass_shape = None;
        self.input_rect = RECT::default();
    }

    /// Lazily allocates GPU drawing surfaces and composition visuals when absent, rebinding on device loss (§1.5-B #5).
    pub fn ensure_backing(&mut self, comp: &WinComp) -> WinResult<()> {
        // A new device, or a surface whose visuals were let go while hidden (`release_visuals`): made again.
        if self.generation != comp.generation() || self.target.is_none() {
            self.release_backing();
            self.glass_shape = None;
            self.root = None;
            self.target = None;
            let target = comp.create_desktop_window_target(self.hwnd, true)?;
            let root = comp.compositor().CreateContainerVisual()?;
            let root_visual: Visual = root.cast()?;
            target.SetRoot(&root_visual)?;
            self.target = Some(target);
            self.root = Some(root);
            self.generation = comp.generation();
        }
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
            let effective = if self.backdrop_hidden {
                0.0
            } else {
                self.backdrop_opacity
            };
            let _ = visual.SetOpacity(effective);
            if let Some((rect, kind, ref outline)) = self.glass_shape
                && let Ok(clip) = comp.geometry_clip(outline)
            {
                let _ = visual.SetClip(&clip);
                let scale = self.owner.borrow().scale;
                self.glass_clip_key = Some(GlassClipCacheKey::from_rect(rect, scale, kind));
            } else {
                self.glass_clip_key = None;
            }
            let v: Visual = visual.cast()?;
            children.InsertAtTop(&v)?;
            Some(visual)
        } else {
            self.glass_clip_key = None;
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

    /// Lets go of the drawing surfaces and the window's composition target and root as well (a hidden panel's long
    /// rest): the compositor keeps a target's resources, sized to the window, for as long as the target lives. The
    /// next `ensure_backing` makes them again.
    pub fn release_visuals(&mut self) {
        self.release_backing();
        self.glass_shape = None;
        self.root = None;
        self.target = None;
    }

    /// Releases backing if the surface has been hidden for at least `grace`.
    pub fn maybe_release_backing(&mut self, now: Instant, grace: Duration) -> bool {
        if self.owner.borrow().shown {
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
        {
            let mut owner = self.owner.borrow_mut();
            owner.nudged = false;
            owner.placing = true;
        }
        // SAFETY: `self.hwnd` is live and NO `RefCell` borrow is held across Win32 calls (§1.5-A #1).
        unsafe {
            let _ = KillTimer(Some(self.hwnd), RESAMPLE_TIMER_ID);
            let _ = SetWindowPos(self.hwnd, None, x, y, width, height, SWP_NOACTIVATE | SWP_NOZORDER);
        }
        self.owner.borrow_mut().placing = false;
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
        if self.owner.borrow().shown {
            return Ok(());
        }
        // SAFETY: `self.hwnd` is valid and zero borrows are held across `ShowWindow`.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        self.owner.borrow_mut().shown = true;
        Ok(())
    }

    pub fn hide(&mut self) {
        if !self.owner.borrow().shown {
            if self.hidden_at.is_none() {
                self.hidden_at = Some(Instant::now());
            }
            return;
        }
        // SAFETY: `self.hwnd` is valid and zero borrows are held across `ShowWindow`.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.owner.borrow_mut().shown = false;
        self.hidden_at = Some(Instant::now());
    }

    /// Calls `draw` with a Direct2D `ID2D1DeviceContext` scaled to DIPs and cleared to transparent.
    pub fn draw(
        &mut self,
        comp: &WinComp,
        draw: impl FnOnce(&ID2D1DeviceContext),
    ) -> WinResult<()> {
        self.ensure_backing(comp)?;
        let scale = self.owner.borrow().scale;
        let pixel_width = self.pixel_width;
        let Some(backing) = self.backing.as_ref() else {
            return Ok(());
        };
        paint_layer(&backing.content, pixel_width, scale, draw)
    }

    /// Draws only `part` (DIPs) of the content again, the rest kept as it was (a clock's digits): DComp updates that
    /// rectangle alone and `draw` is clipped to it. A part outside the surface draws nothing.
    pub fn draw_part(&mut self, comp: &WinComp, part: (f32, f32, f32, f32), draw: impl FnOnce(&ID2D1DeviceContext)) -> WinResult<()> {
        self.ensure_backing(comp)?;
        let scale = self.owner.borrow().scale;
        let (pixel_width, pixel_height) = (self.pixel_width, self.pixel_height);
        let Some(backing) = self.backing.as_ref() else {
            return Ok(());
        };
        let pixels = RECT {
            left: ((part.0 * scale).floor() as i32).clamp(0, pixel_width),
            top: ((part.1 * scale).floor() as i32).clamp(0, pixel_height),
            right: ((part.2 * scale).ceil() as i32).clamp(0, pixel_width),
            bottom: ((part.3 * scale).ceil() as i32).clamp(0, pixel_height),
        };
        if pixels.right <= pixels.left || pixels.bottom <= pixels.top {
            return Ok(());
        }
        paint_region(&backing.content, Some(pixels), scale, draw)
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
        let scale = self.owner.borrow().scale;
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
            // Every other glass: the frosted look's colour lift over the system's blurred backdrop.
            (0.0, crate::backdrop::FROSTED_SATURATION, true)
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
        let scale = self.owner.borrow().scale;
        let next_key = GlassClipCacheKey::from_rect(shape, scale, kind);
        self.glass_shape = Some((shape, kind, outline_pixels.clone()));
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
        let scale = self.owner.borrow().scale;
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
            Y: shift_y_dip * scale,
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
        let s = self.owner.borrow().scale;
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
        {
            let mut owner = self.owner.borrow_mut();
            owner.on_message = None;
            owner.on_dpi_changed = None;
        }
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
    paint_region(layer, None, scale, draw)
}

/// `BeginDraw` over the whole layer, or only `part` (surface pixels, the rest kept): DIP drawing, cleared first,
/// clipped to the part.
fn paint_region(layer: &Layer, part: Option<RECT>, scale: f32, draw: impl FnOnce(&ID2D1DeviceContext)) -> WinResult<()> {
    let interop: ICompositionDrawingSurfaceInterop = layer.surface.cast()?;
    let mut offset = POINT::default();
    // SAFETY: `BeginDraw` returns an `ID2D1DeviceContext` and atlas `offset` (of the part's corner); `EndDraw` is
    // always called.
    let context: ID2D1DeviceContext = unsafe { interop.BeginDraw(part.as_ref().map(|r| r as *const RECT), &mut offset)? };
    let (left, top) = part.map_or((0, 0), |r| (r.left, r.top));
    let transform = Matrix3x2 {
        M11: scale,
        M12: 0.0,
        M21: 0.0,
        M22: scale,
        M31: (offset.x - left) as f32,
        M32: (offset.y - top) as f32,
    };
    // SAFETY: `context` is actively bracketed by `BeginDraw`/`EndDraw`; the clip is popped before `EndDraw`.
    unsafe {
        context.SetTransform(&transform);
        if let Some(r) = part {
            let k = 1.0 / scale;
            context.PushAxisAlignedClip(
                &windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: r.left as f32 * k, top: r.top as f32 * k, right: r.right as f32 * k, bottom: r.bottom as f32 * k },
                windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED,
            );
        }
        context.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));
    }
    draw(&context);
    // SAFETY: closes the clip and the `BeginDraw` bracket opened above.
    unsafe {
        if part.is_some() {
            context.PopAxisAlignedClip();
        }
        interop.EndDraw()
    }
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
    use crate::device::ComApartment;

    #[test]
    fn surface_is_not_send_or_sync() {
        struct Probe<U>(std::marker::PhantomData<U>);
        trait NotSend {
            const SEND_OK: bool = true;
        }
        impl<U> NotSend for Probe<U> {}
        #[allow(dead_code)]
        impl<U: Send> Probe<U> {
            const SEND_OK: bool = false;
        }
        trait NotSync {
            const SYNC_OK: bool = true;
        }
        impl<U> NotSync for Probe<U> {}
        #[allow(dead_code)]
        impl<U: Sync> Probe<U> {
            const SYNC_OK: bool = false;
        }
        const {
            assert!(<Probe<Surface> as NotSend>::SEND_OK);
            assert!(<Probe<Surface> as NotSync>::SYNC_OK);
        }
    }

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
        let _com = ComApartment::sta().expect("COM STA");
        let mut dev = GraphicsDevice::new().expect("graphics device");
        let mut comp = WinComp::new(&dev).expect("WinComp");
        let mut surf = Surface::new(&comp, "test-surface", false, true).expect("surface");
        assert!(surf.backing_allocated());

        // Never-shown hidden surface starts hidden and releases after grace.
        let future = Instant::now() + Duration::from_secs(30);
        assert!(surf.maybe_release_backing(future, Duration::from_secs(10)));
        assert!(!surf.backing_allocated());
        // `show` -> `hide` also releases after grace.
        surf.show(&comp).expect("show");
        surf.hide();
        let later = Instant::now() + Duration::from_secs(20);
        assert!(surf.maybe_release_backing(later, Duration::from_secs(10)));
        assert!(!surf.backing_allocated());
        assert!(!surf.maybe_release_backing(later, Duration::from_secs(10)));

        // Recreating device + WinComp must seamlessly rebind Surface backing on next ensure_backing.
        let new_gen = dev.recreate().expect("device recreate");
        comp.recreate(&dev).expect("WinComp recreate");
        surf.ensure_backing(&comp).expect("Surface rebind");
        assert_eq!(surf.generation, new_gen);
        assert!(surf.backing_allocated());
    }

    #[test]
    fn dpi_outline_and_resample_apis_are_safe_on_a_glass_surface() {
        let _com = ComApartment::sta().expect("COM STA");
        let dev = GraphicsDevice::new().expect("graphics device");
        let comp = WinComp::new(&dev).expect("WinComp");
        let mut surf = Surface::new(&comp, "test-dpi", false, true).expect("surface");
        surf.ensure_backing(&comp).expect("backing");

        // Invalid monitor leaves the scale untouched; the DPI observer can be set and cleared.
        let before = surf.scale();
        surf.use_monitor_dpi(HMONITOR::default());
        assert_eq!(surf.scale(), before);
        surf.set_dpi_changed_handler(Some(Box::new(|_, _| {})));
        surf.set_dpi_changed_handler(None);

        // Hidden surface: resample must not arm the nudge timer.
        surf.resample();
        assert!(!surf.owner.borrow().nudged);

        // SAFETY: simple rectangle geometry on the active factory.
        let geom: ID2D1Geometry = unsafe {
            dev.d2d_factory()
                .CreateRectangleGeometry(&windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: 20.0,
                    bottom: 20.0,
                })
                .expect("rect geom")
                .cast()
                .expect("cast")
        };
        surf.set_glass_outline(&comp, &dev, &geom).expect("outline");
        assert!(surf.glass_clip_key.is_none(), "next rounded shape must be re-applied");
    }

    #[test]
    fn repro_ensure_backing_preserves_backdrop_and_never_shown_surface_releases() {
        let _com = ComApartment::sta().expect("COM STA");
        let dev = GraphicsDevice::new().expect("graphics device");
        let comp = WinComp::new(&dev).expect("WinComp");
        let mut surf = Surface::new(&comp, "test-repro", false, true).expect("surface");
        surf.set_backdrop_opacity(0.45);
        // Set a glass clip geometry too and confirm ensure_backing restores both opacity and clip.
        // SAFETY: creates a simple D2D rectangle geometry on the active factory.
        let geom: ID2D1Geometry = unsafe {
            dev.d2d_factory()
                .CreateRectangleGeometry(&windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: 40.0,
                    bottom: 40.0,
                })
                .expect("rect geom")
                .cast()
                .expect("cast to ID2D1Geometry")
        };
        surf.set_glass_shape_with_geometry(
            &comp,
            Rect::from_xywh(0.0, 0.0, 40.0, 40.0),
            SurfaceShapeKind::Circle,
            &geom,
        )
        .expect("set glass shape");

        surf.release_backing();
        surf.ensure_backing(&comp).expect("recreate backing");
        let backdrop = surf
            .backing
            .as_ref()
            .and_then(|b| b.backdrop.as_ref())
            .expect("backdrop visual");
        let opacity = backdrop.Opacity().expect("backdrop opacity");
        assert!(
            (opacity - 0.45).abs() < 1e-4,
            "backdrop opacity lost on ensure_backing: {opacity}"
        );
        assert!(backdrop.Clip().is_ok(), "glass clip should be restored on ensure_backing");

        let mut never_shown = Surface::new(&comp, "never-shown", false, true).expect("surface");
        drop(surf);
        never_shown.hide();
        let future = Instant::now() + Duration::from_secs(30);
        assert!(
            never_shown.maybe_release_backing(future, Duration::from_secs(10)),
            "never-shown hidden surface should release backing after grace"
        );
    }

    #[test]
    fn hwnd_guard_destroys_window_and_zeroes_userdata_on_drop() {
        ensure_window_class();
        let class_w = to_wide_null(SURFACE_CLASS);
        let title_w = to_wide_null("guard-test");
        // SAFETY: creates a dummy popup window wrapped in `HwndGuard` to simulate failure cleanup.
        let raw_hwnd = unsafe {
            let module = GetModuleHandleW(None).unwrap_or_default();
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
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
            )
            .expect("dummy hwnd")
        };
        // SAFETY: sets non-zero GWLP_USERDATA, drops `HwndGuard`, and verifies window destruction.
        unsafe {
            SetWindowLongPtrW(raw_hwnd, GWLP_USERDATA, 0x1234);
            let guard = HwndGuard::new(raw_hwnd);
            drop(guard);
            assert!(!windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(raw_hwnd)).as_bool());
        }
    }

    #[test]
    fn wnd_proc_timer_and_message_handler_do_not_hold_borrow_across_win32_calls() {
        let _com = ComApartment::sta().expect("COM STA");
        let dev = GraphicsDevice::new().expect("graphics device");
        let comp = WinComp::new(&dev).expect("WinComp");
        let mut surf = Surface::new(&comp, "reentry-test", false, false).expect("surface");
        surf.place(&comp, 10, 10, 40, 40).expect("place");

        let hwnd = surf.hwnd();
        let reentry_ok = Rc::new(std::cell::Cell::new(false));
        let reentry_flag = Rc::clone(&reentry_ok);
        surf.set_message_handler(Some(Box::new(move |msg, _, _| {
            if msg == windows::Win32::UI::WindowsAndMessaging::WM_APP + 1 {
                // Trigger synchronous WM_GETMINMAXINFO / WM_SIZE / WM_WINDOWPOSCHANGED via SetWindowPos during handler!
                // SAFETY: `hwnd` is live and `surface_wnd_proc` must not hold a `RefCell` borrow across callbacks.
                unsafe {
                    let _ = SetWindowPos(hwnd, None, 12, 12, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                }
                reentry_flag.set(true);
                return Some(LRESULT(1));
            }
            None
        })));

        // SAFETY: `SendMessageW` dispatches synchronously into `surface_wnd_proc` twice cleanly.
        let res = unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::WM_APP + 1,
                Some(WPARAM(0)),
                Some(LPARAM(0)),
            )
        };
        assert_eq!(res, LRESULT(1));
        assert!(reentry_ok.get());

        // Trigger resample WM_TIMER directly: invokes GetWindowRect + SetWindowPos + SetTimer cleanly.
        // SAFETY: dispatches `WM_TIMER` directly to `surface_wnd_proc`.
        let timer_res = unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                hwnd,
                WM_TIMER,
                Some(WPARAM(RESAMPLE_TIMER_ID)),
                Some(LPARAM(0)),
            )
        };
        assert_eq!(timer_res, LRESULT(0));
    }
}
