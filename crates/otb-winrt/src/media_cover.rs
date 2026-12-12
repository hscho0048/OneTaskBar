//! The playing track's cover (`MediaSession` thumbnail): read from the session's thumbnail stream and decoded with
//! WIC to a small premultiplied BGRA picture on the media worker, once per track.

use std::sync::Arc;

use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};

/// The largest side kept (the island's card shows it at 42 DIPs, up to 3x).
const MAX_SIDE: u32 = 160;
/// Thumbnails past this are not read.
const MAX_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug)]
pub struct CoverPixels {
    pub width: u32,
    pub height: u32,
    /// Premultiplied BGRA, `width * 4` per row.
    pub pixels: Vec<u8>,
}

/// A decoded cover, shared; two are equal when they are the same picture (one decode per track).
#[derive(Debug, Clone)]
pub struct CoverImage(pub Arc<CoverPixels>);

impl PartialEq for CoverImage {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Reads and decodes `thumbnail`; `None` on any failure. Runs on the media worker (COM initialised there).
pub fn read_cover(thumbnail: &IRandomAccessStreamReference) -> Option<CoverImage> {
    let stream = thumbnail.OpenReadAsync().ok()?.join().ok()?;
    let size = stream.Size().ok()?;
    if size == 0 || size > MAX_BYTES {
        return None;
    }
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
    let loaded = reader.LoadAsync(size as u32).ok()?.join().ok()?;
    let mut bytes = vec![0u8; loaded as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    decode(&bytes).map(|pixels| CoverImage(Arc::new(pixels)))
}

/// Decodes encoded image `bytes` (JPEG, PNG, ...) to premultiplied BGRA, scaled down to `MAX_SIDE`.
pub fn decode(bytes: &[u8]) -> Option<CoverPixels> {
    // SAFETY: WIC calls on this (COM-initialised) thread with a stream over `bytes`, which outlives them.
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = wic.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder = wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let k = (MAX_SIDE as f32 / w.max(h) as f32).min(1.0);
        let (sw, sh) = (((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1));
        let scaler = wic.CreateBitmapScaler().ok()?;
        scaler.Initialize(&frame, sw, sh, WICBitmapInterpolationModeFant).ok()?;
        let converter = wic.CreateFormatConverter().ok()?;
        converter.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
        let mut pixels = vec![0u8; (sw * sh * 4) as usize];
        converter.CopyPixels(std::ptr::null(), sw * 4, &mut pixels).ok()?;
        Some(CoverPixels { width: sw, height: sh, pixels })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_png_decodes_to_premultiplied_pixels_and_garbage_does_not() {
        // SAFETY: COM for this test thread (an apartment it may already have is fine).
        let _com = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED) };
        // A 1x1 opaque red PNG.
        let png: [u8; 69] = [
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
            0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8, 0xCF,
            0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let red = decode(&png).expect("decodes");
        assert_eq!((red.width, red.height), (1, 1));
        assert_eq!(&red.pixels[..], &[0, 0, 255, 255], "BGRA red");
        assert!(decode(b"not an image").is_none());
        let a = CoverImage(Arc::new(red));
        assert_eq!(a, a.clone());
    }
}
