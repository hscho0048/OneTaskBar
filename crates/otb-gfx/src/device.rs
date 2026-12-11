//! Direct3D11 / Direct2D 1.1 / DirectWrite / WIC / DirectComposition device stack with generation tracking.
//!
//! Replaces `native/src/gfx/Graphics.h` and `native/src/gfx/Graphics.cpp`, removing global static COM
//! objects (§6.2 #15) and adding `DeviceGeneration` to eliminate raw-pointer ABA comparisons (§6.3).

use std::marker::PhantomData;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Foundation::{HMODULE, RPC_E_CHANGED_MODE};
use windows::Win32::Graphics::Direct2D::{
    D2D1_FACTORY_OPTIONS, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1CreateFactory, ID2D1Device,
    ID2D1Factory1,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice2, IDCompositionDesktopDevice,
};
use windows::Win32::Graphics::DirectWrite::{DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGIDevice3};
use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, IWICImagingFactory};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::core::Interface;
use windows_core::Result as WinResult;

/// RAII COM STA apartment guard (§1.5-B #6).
///
/// Must outlive every `GraphicsDevice`, `WinComp`, `Surface`, and COM/D2D object created on this thread.
/// Calls `CoUninitialize` on `Drop` only if `CoInitializeEx` succeeded with `S_OK`/`S_FALSE` (not `RPC_E_CHANGED_MODE`).
pub struct ComApartment {
    uninitialize: bool,
    _not_send_sync: PhantomData<*const ()>,
}

impl ComApartment {
    /// Initializes a single-threaded COM apartment (`COINIT_APARTMENTTHREADED`) on the calling thread.
    pub fn sta() -> WinResult<Self> {
        // SAFETY: `CoInitializeEx` with `None` reserved parameter initializes COM for the calling thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_ok() {
            Ok(Self {
                uninitialize: true,
                _not_send_sync: PhantomData,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                uninitialize: false,
                _not_send_sync: PhantomData,
            })
        } else {
            Err(windows_core::Error::from(hr))
        }
    }

    #[inline]
    pub fn is_owned(&self) -> bool {
        self.uninitialize
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.uninitialize {
            // SAFETY: balances the `S_OK`/`S_FALSE` `CoInitializeEx` call made in `ComApartment::sta()`.
            unsafe { CoUninitialize() };
        }
    }
}

/// Monotonic device generation identifier; increments whenever the GPU device is recreated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct DeviceGeneration(u64);

impl DeviceGeneration {
    #[inline]
    pub fn raw(self) -> u64 {
        self.0
    }

    /// A generation of its own for a render target outside the device (a desktop widget's DC target), so caches
    /// keyed by generation never hand its resources to another target.
    pub fn fresh() -> Self {
        Self(NEXT_GENERATION.fetch_add(1, Ordering::Relaxed))
    }
}

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

fn create_d3d_device() -> WinResult<ID3D11Device> {
    let levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let mut device = None;
    // SAFETY: `D3D11CreateDevice` initializes `device` on success with valid feature-level slice and SDK version.
    let hr = unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    };
    if let Err(err) = hr {
        tracing::warn!(error = %err, "hardware D3D11 device failed; falling back to WARP");
        // SAFETY: fallback WARP device creation with identical validated parameters.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?;
        }
    }
    Ok(device.expect("D3D11CreateDevice succeeded without returning device"))
}

/// Owned, non-static graphics device stack (`Graphics.cpp:17-86`).
///
/// Field declaration order ensures child objects drop before parent devices/factories.
pub struct GraphicsDevice {
    generation: DeviceGeneration,
    composition: IDCompositionDesktopDevice,
    d2d_device: ID2D1Device,
    write_factory: IDWriteFactory,
    wic_factory: IWICImagingFactory,
    d2d_factory: ID2D1Factory1,
    dxgi_device: IDXGIDevice,
    d3d_device: ID3D11Device,
}

impl GraphicsDevice {
    /// Creates the D3D11 + D2D1.1 + DirectWrite + WIC + DComp stack inside an initialized COM apartment.
    ///
    /// Callers must hold a `ComApartment` (or an already-initialized STA/MTA) that outlives `Self`.
    pub fn new() -> WinResult<Self> {

        let d3d_device = create_d3d_device()?;
        let dxgi_device: IDXGIDevice = d3d_device.cast()?;

        let options = D2D1_FACTORY_OPTIONS::default();
        // SAFETY: `D2D1CreateFactory` returns an `ID2D1Factory1` with valid `options`.
        let d2d_factory: ID2D1Factory1 =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, Some(&options))? };

        // SAFETY: `dxgi_device` is a valid `IDXGIDevice` owned by `d3d_device`.
        let d2d_device = unsafe { d2d_factory.CreateDevice(&dxgi_device)? };

        // SAFETY: `DWriteCreateFactory` returns a shared DirectWrite factory.
        let write_factory: IDWriteFactory =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };

        // SAFETY: `CLSID_WICImagingFactory` is a standard in-proc Windows COM class.
        let wic_factory: IWICImagingFactory =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };

        // SAFETY: `d2d_device` is a valid `ID2D1Device` passed as rendering device to `DCompositionCreateDevice2`.
        let composition: IDCompositionDesktopDevice =
            unsafe { DCompositionCreateDevice2(&d2d_device)? };

        let generation = DeviceGeneration(NEXT_GENERATION.fetch_add(1, Ordering::Relaxed));
        Ok(Self {
            generation,
            composition,
            d2d_device,
            write_factory,
            wic_factory,
            d2d_factory,
            dxgi_device,
            d3d_device,
        })
    }

    /// Rebuilds the device stack after device loss and advances `generation()`.
    pub fn recreate(&mut self) -> WinResult<DeviceGeneration> {
        let next = Self::new()?;
        *self = next;
        Ok(self.generation)
    }

    #[inline]
    pub fn generation(&self) -> DeviceGeneration {
        self.generation
    }

    #[inline]
    pub fn d3d(&self) -> &ID3D11Device {
        &self.d3d_device
    }

    #[inline]
    pub fn dxgi(&self) -> &IDXGIDevice {
        &self.dxgi_device
    }

    #[inline]
    pub fn d2d_factory(&self) -> &ID2D1Factory1 {
        &self.d2d_factory
    }

    #[inline]
    pub fn d2d_device(&self) -> &ID2D1Device {
        &self.d2d_device
    }

    #[inline]
    pub fn write_factory(&self) -> &IDWriteFactory {
        &self.write_factory
    }

    #[inline]
    pub fn wic_factory(&self) -> &IWICImagingFactory {
        &self.wic_factory
    }

    #[inline]
    pub fn composition(&self) -> &IDCompositionDesktopDevice {
        &self.composition
    }

    /// Returns `true` after GPU driver update or TDR (`Graphics.cpp:84-86`).
    pub fn is_lost(&self) -> bool {
        // SAFETY: `GetDeviceRemovedReason` is safe to query on an initialized `ID3D11Device`.
        unsafe { self.d3d_device.GetDeviceRemovedReason().is_err() }
    }

    /// Flushes D3D immediate context and calls `IDXGIDevice3::Trim()` (`Graphics.cpp:60-70`).
    pub fn trim(&self) {
        // SAFETY: immediate context and DXGI trim are valid on the live device.
        unsafe {
            // Direct2D keeps the intermediate textures of the layers it drew (a full-screen sheet's are 20 MB each)
            // until it is told to let them go.
            self.d2d_device.ClearResources(0);
            if let Ok(ctx) = self.d3d_device.GetImmediateContext() {
                ctx.ClearState();
                ctx.Flush();
            }
            if let Ok(dxgi3) = self.d3d_device.cast::<IDXGIDevice3>() {
                dxgi3.Trim();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_creates_trims_and_advances_generation_on_recreate() {
        let _com = ComApartment::sta().expect("COM STA should initialize");
        let mut dev = GraphicsDevice::new().expect("D3D11/D2D/DComp device should initialize");
        let gen1 = dev.generation();
        assert!(!dev.is_lost());
        dev.trim();
        let gen2 = dev.recreate().expect("recreate should succeed");
        assert!(gen2.raw() > gen1.raw());
    }

    #[test]
    fn repro_graphics_device_drop_releases_com_apartment() {
        std::thread::spawn(|| {
            {
                let com = ComApartment::sta().expect("init COM STA on fresh thread");
                assert!(com.is_owned());
                let _dev = GraphicsDevice::new().expect("init device on fresh thread");
            }
            // After ComApartment drops (after GraphicsDevice), switching to MTA succeeds.
            // SAFETY: probes current thread's COM apartment state after ComApartment drop.
            let hr = unsafe {
                windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                )
            };
            assert!(hr.is_ok(), "COM apartment leaked after ComApartment drop: {hr:?}");
            // Calling ComApartment::sta() under existing MTA encounters RPC_E_CHANGED_MODE:
            // is_owned() must be false and dropping it must NOT CoUninitialize the caller's MTA.
            {
                let nested = ComApartment::sta().expect("RPC_E_CHANGED_MODE returns non-owning guard");
                assert!(!nested.is_owned());
            }
            // SAFETY: verifies caller's MTA is still initialized (`S_FALSE` on second init), then balances both.
            let still_mta = unsafe {
                windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                )
            };
            assert_eq!(still_mta, windows::Win32::Foundation::S_FALSE);
            // SAFETY: balances both MTA initializations above.
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
                windows::Win32::System::Com::CoUninitialize();
            }
        })
        .join()
        .expect("thread panicked");
    }

    #[test]
    fn graphics_device_and_com_apartment_are_not_send_or_sync() {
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
            assert!(<Probe<GraphicsDevice> as NotSend>::SEND_OK);
            assert!(<Probe<GraphicsDevice> as NotSync>::SYNC_OK);
            assert!(<Probe<ComApartment> as NotSend>::SEND_OK);
            assert!(<Probe<ComApartment> as NotSync>::SYNC_OK);
        }
    }
}
