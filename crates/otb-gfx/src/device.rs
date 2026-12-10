//! Direct3D11 / Direct2D 1.1 / DirectWrite / WIC / DirectComposition device stack with generation tracking.
//!
//! Replaces `native/src/gfx/Graphics.h` and `native/src/gfx/Graphics.cpp`, removing global static COM
//! objects (§6.2 #15) and adding `DeviceGeneration` to eliminate raw-pointer ABA comparisons (§6.3).

use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Foundation::HMODULE;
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
};
use windows::core::Interface;
use windows_core::Result as WinResult;

/// Monotonic device generation identifier; increments whenever the GPU device is recreated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct DeviceGeneration(u64);

impl DeviceGeneration {
    #[inline]
    pub fn raw(self) -> u64 {
        self.0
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
    /// Initializes COM STA if needed and creates the D3D11 + D2D1.1 + DirectWrite + WIC + DComp stack.
    pub fn new() -> WinResult<Self> {
        // SAFETY: `CoInitializeEx` on the current thread is idempotent; `RPC_E_CHANGED_MODE` is acceptable when
        // the caller already initialized an apartment.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }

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
        let mut dev = GraphicsDevice::new().expect("D3D11/D2D/DComp device should initialize");
        let gen1 = dev.generation();
        assert!(!dev.is_lost());
        dev.trim();
        let gen2 = dev.recreate().expect("recreate should succeed");
        assert!(gen2.raw() > gen1.raw());
    }
}
