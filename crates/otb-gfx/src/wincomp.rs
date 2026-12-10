//! `Windows.UI.Composition` compositor wrapper built on official `windows` bindings.
//!
//! Replaces `native/src/gfx/WinComp.h` and `native/src/gfx/WinComp.cpp`, removing all hand-written
//! IIDs and vtable slot declarations (§3.1, §6.2 #13).

use std::marker::PhantomData;
use std::mem::size_of;

use windows::Foundation::Size;
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::Graphics::{IGeometrySource2D, IGeometrySource2D_Impl};
use windows::System::DispatcherQueueController;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionBrush, CompositionDrawingSurface, CompositionGeometricClip,
    CompositionGraphicsDevice, CompositionPath, Compositor,
};
use windows::Win32::Foundation::{E_NOTIMPL, HWND};
use windows::Win32::Graphics::Direct2D::{ID2D1Factory, ID2D1Geometry};
use windows::Win32::System::WinRT::Composition::{ICompositorDesktopInterop, ICompositorInterop};
use windows::Win32::System::WinRT::Graphics::Direct2D::{
    IGeometrySource2DInterop, IGeometrySource2DInterop_Impl,
};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
};
use windows::core::{Interface, Ref, Result as WinResult, implement};

use crate::backdrop::BackdropEffectCache;
use crate::device::{DeviceGeneration, GraphicsDevice};

#[implement(IGeometrySource2D, IGeometrySource2DInterop)]
struct D2dGeometrySource {
    geometry: ID2D1Geometry,
}

impl IGeometrySource2D_Impl for D2dGeometrySource_Impl {}

impl IGeometrySource2DInterop_Impl for D2dGeometrySource_Impl {
    fn GetGeometry(&self) -> WinResult<ID2D1Geometry> {
        Ok(self.geometry.clone())
    }

    fn TryGetGeometryUsingFactory(&self, _factory: Ref<'_, ID2D1Factory>) -> WinResult<ID2D1Geometry> {
        Err(E_NOTIMPL.into())
    }
}

/// UI-thread `Windows.UI.Composition` runtime (`WinComp.cpp:94-174`).
///
/// UI-thread confined (`!Send + !Sync`) and must be dropped before `GraphicsDevice` and `ComApartment`.
pub struct WinComp {
    backdrop_cache: BackdropEffectCache,
    graphics_device: CompositionGraphicsDevice,
    compositor: Compositor,
    dispatcher_queue: Option<DispatcherQueueController>,
    owns_dispatcher_queue: bool,
    generation: DeviceGeneration,
    _not_send_sync: PhantomData<*const ()>,
}

impl WinComp {
    /// Creates the `DispatcherQueueController` (if absent on this thread), `Compositor`, and
    /// `CompositionGraphicsDevice` bound to `device.d2d_device()`.
    pub fn new(device: &GraphicsDevice) -> WinResult<Self> {
        let options = DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        };
        // SAFETY: `options` is initialized with exact struct size; if a dispatcher queue already exists on
        // the calling thread, `CreateDispatcherQueueController` returns an error so we do not own it.
        let dispatcher_queue = unsafe { CreateDispatcherQueueController(options).ok() };
        let owns_dispatcher_queue = dispatcher_queue.is_some();

        let compositor = Compositor::new()?;
        let interop: ICompositorInterop = compositor.cast()?;
        // SAFETY: `device.d2d_device()` is a live `ID2D1Device` valid for the lifetime of `WinComp`.
        let graphics_device = unsafe { interop.CreateGraphicsDevice(device.d2d_device())? };

        Ok(Self {
            backdrop_cache: BackdropEffectCache::default(),
            graphics_device,
            compositor,
            dispatcher_queue,
            owns_dispatcher_queue,
            generation: device.generation(),
            _not_send_sync: PhantomData,
        })
    }

    #[inline]
    pub fn generation(&self) -> DeviceGeneration {
        self.generation
    }

    #[inline]
    pub fn owns_dispatcher_queue(&self) -> bool {
        self.owns_dispatcher_queue
    }

    /// Rebinds `CompositionGraphicsDevice` to `device` and invalidates cached backdrop brushes (§1.5-B #5).
    pub fn recreate(&mut self, device: &GraphicsDevice) -> WinResult<()> {
        if self.generation == device.generation() {
            return Ok(());
        }
        self.backdrop_cache.clear();
        let interop: ICompositorInterop = self.compositor.cast()?;
        // SAFETY: `device.d2d_device()` is a live `ID2D1Device` valid after device recreation.
        self.graphics_device = unsafe { interop.CreateGraphicsDevice(device.d2d_device())? };
        self.generation = device.generation();
        Ok(())
    }

    #[inline]
    pub fn compositor(&self) -> &Compositor {
        &self.compositor
    }

    #[inline]
    pub fn graphics_device(&self) -> &CompositionGraphicsDevice {
        &self.graphics_device
    }

    /// Trims unused backing memory inside the composition graphics device (`WinComp.cpp:118-124`).
    pub fn trim(&self) {
        let _ = self.graphics_device.Trim();
    }

    /// Creates a `DesktopWindowTarget` bound to `hwnd`.
    pub fn create_desktop_window_target(
        &self,
        hwnd: HWND,
        is_topmost: bool,
    ) -> WinResult<DesktopWindowTarget> {
        let interop: ICompositorDesktopInterop = self.compositor.cast()?;
        // SAFETY: `hwnd` is a valid top-level window handle owned by the calling thread.
        unsafe { interop.CreateDesktopWindowTarget(hwnd, is_topmost) }
    }

    /// Creates a `1x1` premultiplied `B8G8R8A8` composition drawing surface.
    pub fn create_drawing_surface(&self) -> WinResult<CompositionDrawingSurface> {
        self.graphics_device.CreateDrawingSurface(
            Size {
                Width: 1.0,
                Height: 1.0,
            },
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXAlphaMode::Premultiplied,
        )
    }

    /// Creates a system `HostBackdrop` brush (`WinComp.cpp:134-145`).
    pub fn host_backdrop_brush(&self) -> WinResult<CompositionBrush> {
        self.compositor.CreateHostBackdropBrush()?.cast()
    }

    /// Builds or fetches a cached vivid backdrop brush (Gaussian blur + saturation lift).
    pub fn vivid_backdrop(
        &mut self,
        backdrop: &CompositionBrush,
        blur: f32,
        saturation: f32,
    ) -> WinResult<CompositionBrush> {
        self.backdrop_cache
            .vivid_backdrop(&self.compositor, backdrop, blur, saturation)
    }

    pub fn clear_backdrop_cache(&mut self) {
        self.backdrop_cache.clear();
    }

    pub fn backdrop_cache_len(&self) -> usize {
        self.backdrop_cache.len()
    }

    /// Wraps an `ID2D1Geometry` into a `CompositionGeometricClip` (`WinComp.cpp:147-174`).
    pub fn geometry_clip(&self, geometry: &ID2D1Geometry) -> WinResult<CompositionGeometricClip> {
        let source: IGeometrySource2D = D2dGeometrySource {
            geometry: geometry.clone(),
        }
        .into();
        let path = CompositionPath::Create(&source)?;
        let path_geom = self.compositor.CreatePathGeometryWithPath(&path)?;
        self.compositor.CreateGeometricClipWithGeometry(&path_geom)
    }
}

impl Drop for WinComp {
    fn drop(&mut self) {
        if self.owns_dispatcher_queue
            && let Some(dq) = self.dispatcher_queue.take()
        {
            let _ = dq.ShutdownQueueAsync();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::ComApartment;

    #[test]
    fn wincomp_is_not_send_or_sync() {
        struct Probe<U>(PhantomData<U>);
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
            assert!(<Probe<WinComp> as NotSend>::SEND_OK);
            assert!(<Probe<WinComp> as NotSync>::SYNC_OK);
        }
    }

    #[test]
    fn wincomp_rebinds_on_device_recreate_and_respects_queue_ownership() {
        std::thread::spawn(|| {
            let _com = ComApartment::sta().expect("COM STA");
            let mut dev = GraphicsDevice::new().expect("GraphicsDevice");

            let options = DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            };
            // SAFETY: thread has no DispatcherQueue yet; caller owns `preexisting`.
            let preexisting = unsafe { CreateDispatcherQueueController(options).expect("owner dq") };

            {
                let mut comp = WinComp::new(&dev).expect("WinComp under caller dq");
                assert!(!comp.owns_dispatcher_queue());
                let host = comp.host_backdrop_brush().expect("host backdrop");
                let _ = comp.vivid_backdrop(&host, 20.0, 1.2).expect("vivid backdrop");
                assert_eq!(comp.backdrop_cache_len(), 1);

                let new_gen = dev.recreate().expect("device recreate");
                assert_ne!(comp.generation(), new_gen);
                comp.recreate(&dev).expect("WinComp rebind");
                assert_eq!(comp.generation(), new_gen);
                assert_eq!(comp.backdrop_cache_len(), 0);
                let _surf = comp.create_drawing_surface().expect("surface after rebind");
            }

            // Dropping non-owning WinComp must leave `preexisting` dispatcher queue active.
            let dq = windows::System::DispatcherQueue::GetForCurrentThread();
            assert!(dq.is_ok(), "pre-existing DispatcherQueue must remain alive");
            let _ = preexisting.ShutdownQueueAsync();
        })
        .join()
        .expect("thread panicked");
    }
}
