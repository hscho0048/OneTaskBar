//! The photo tile's pictures (`WidgetExtraTiles.cpp` CollectPictures / Scaled): the Pictures folder two folders deep,
//! screen captures and small files left out, 600 at most; one decoded and scaled to cover the tile. Run on a worker.

use std::path::{Path, PathBuf};

const LIMIT: usize = 600;
/// Pictures past this many bytes are not decoded (a decode holds the whole file's pixels).
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Screen captures are not photographs, and may show what should not be on the desktop.
fn capture(name: &str) -> bool {
    let lower = name.to_lowercase();
    ["screenshot", "screen shot", "스크린샷", "화면 캡처", "캡처", "sharex"].iter().any(|start| lower.starts_with(start))
}

fn collect(folder: &Path, depth: u32, found: &mut Vec<PathBuf>) {
    use std::os::windows::fs::MetadataExt;
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        if found.len() >= LIMIT {
            return;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(meta) = entry.metadata() else { continue };
        // hidden, system, reparse points (links), offline
        if name.starts_with('.') || meta.file_attributes() & (0x2 | 0x4 | 0x400 | 0x1000) != 0 || capture(&name) {
            continue;
        }
        let path = entry.path();
        if meta.is_dir() {
            if depth > 0 {
                collect(&path, depth - 1, found);
            }
            continue;
        }
        let extension = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        // Small files are icons and thumbnails.
        if meta.len() >= 40 * 1024 && meta.len() <= MAX_BYTES && ["jpg", "jpeg", "png", "bmp"].contains(&extension.as_str()) {
            found.push(path);
        }
    }
}

/// The user's Pictures folder.
fn pictures_folder() -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{FOLDERID_Pictures, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    // SAFETY: the shell's string is copied, then freed once.
    unsafe {
        let text = SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None).ok()?;
        let path = text.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(text.0 as *const _));
        path.map(PathBuf::from)
    }
}

/// Decoded premultiplied BGRA pixels.
pub struct Picture {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// A picture decoded and scaled so that it covers `width` x `height` pixels (at most 4096 a side).
fn scaled(path: &Path, width: u32, height: u32) -> Option<Picture> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    // SAFETY: WIC decoding on this thread's COM; the copy fits the buffer of the stated stride.
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let decoder = wic.CreateDecoderFromFilename(&windows::core::HSTRING::from(path.as_os_str()), None, windows::Win32::Foundation::GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let scale = (f64::from(width) / f64::from(w)).max(f64::from(height) / f64::from(h));
        let (sw, sh) = (((f64::from(w) * scale).round() as u32).max(1), ((f64::from(h) * scale).round() as u32).max(1));
        if sw > 4096 || sh > 4096 {
            return None;
        }
        let scaler = wic.CreateBitmapScaler().ok()?;
        scaler.Initialize(&frame, sw, sh, WICBitmapInterpolationModeFant).ok()?;
        let converter = wic.CreateFormatConverter().ok()?;
        converter.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut).ok()?;
        let mut pixels = vec![0u8; sw as usize * sh as usize * 4];
        converter.CopyPixels(std::ptr::null(), sw * 4, &mut pixels).ok()?;
        Some(Picture { pixels, width: sw, height: sh })
    }
}

/// One photo for a tile of `width` x `height` pixels, picked by `seed` (the C++ took the tick count); up to five
/// tries past pictures that do not decode. COM must be initialised on the calling worker.
pub fn pick(width: u32, height: u32, seed: u64) -> Option<Picture> {
    let mut files = Vec::new();
    collect(&pictures_folder()?, 2, &mut files);
    if files.is_empty() {
        return None;
    }
    let start = (seed % files.len() as u64) as usize;
    (0..5.min(files.len())).find_map(|attempt| scaled(&files[(start + attempt) % files.len()], width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_are_left_out() {
        assert!(capture("Screenshot 2026-12-11.png"));
        assert!(capture("스크린샷 1.png"));
        assert!(!capture("여행.jpg"));
        let mut found = Vec::new();
        collect(Path::new("Z:\\no such folder"), 2, &mut found);
        assert!(found.is_empty());
    }
}
