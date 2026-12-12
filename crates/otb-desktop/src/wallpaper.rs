//! A monitor's desktop picture as Windows shows it (`native/src/desktop/Wallpaper.cpp`, C# DesktopWallpaper): the
//! file from `IDesktopWallpaper` (per monitor; slideshow and Spotlight included), else the classic setting, else
//! Windows' transcoded copy; laid out over the monitor by its position mode on the background colour, at half the
//! monitor's pixels (C# WidgetMaterial.Detail), with its average colour (the tiles' tint).

use windows::Win32::Foundation::RECT;
use windows::Win32::UI::Shell::{DESKTOP_WALLPAPER_POSITION, DWPOS_CENTER, DWPOS_FILL, DWPOS_FIT, DWPOS_STRETCH, DesktopWallpaper, IDesktopWallpaper};

/// The picture: premultiplied BGRA rows of `width` x 4 bytes, opaque; `average` is (r, g, b).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wallpaper {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub average: (u8, u8, u8),
}

/// The picture file for `monitor`, the background colour (0x00BBGGRR) and the position mode.
fn file_for(monitor: RECT) -> (String, u32, DESKTOP_WALLPAPER_POSITION) {
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
    let (mut path, mut background, mut position) = (String::new(), 0u32, DWPOS_FILL);
    // SAFETY: the shell's wallpaper object on this COM thread; every returned string is freed after it is copied.
    unsafe {
        if let Ok(desktop) = CoCreateInstance::<_, IDesktopWallpaper>(&DesktopWallpaper, None, CLSCTX_ALL) {
            let count = desktop.GetMonitorDevicePathCount().unwrap_or(0);
            let mut best = -1i64;
            for i in 0..count {
                let Ok(id) = desktop.GetMonitorDevicePathAt(i) else { continue };
                if let Ok(bounds) = desktop.GetMonitorRECT(windows::core::PCWSTR(id.0)) {
                    let area = i64::from((monitor.right.min(bounds.right) - monitor.left.max(bounds.left)).max(0)) * i64::from((monitor.bottom.min(bounds.bottom) - monitor.top.max(bounds.top)).max(0));
                    if let Ok(file) = desktop.GetWallpaper(windows::core::PCWSTR(id.0)) {
                        let text = file.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(file.0 as *const _));
                        if area > best && !text.is_empty() {
                            (best, path) = (area, text);
                        }
                    }
                }
                CoTaskMemFree(Some(id.0 as *const _));
            }
            if path.is_empty()
                && let Ok(any) = desktop.GetWallpaper(windows::core::PCWSTR::null())
            {
                path = any.to_string().unwrap_or_default();
                CoTaskMemFree(Some(any.0 as *const _));
            }
            background = desktop.GetBackgroundColor().map_or(0, |c| c.0);
            position = desktop.GetPosition().unwrap_or(DWPOS_FILL);
        }
    }
    let exists = |p: &str| !p.is_empty() && std::path::Path::new(p).is_file();
    if !exists(&path) {
        use windows::Win32::UI::WindowsAndMessaging::{SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW};
        let mut classic = [0u16; 260];
        // SAFETY: the setting is written into a sized buffer.
        if unsafe { SystemParametersInfoW(SPI_GETDESKWALLPAPER, classic.len() as u32, Some(classic.as_mut_ptr().cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) }.is_ok() {
            let end = classic.iter().position(|&c| c == 0).unwrap_or(classic.len());
            path = String::from_utf16_lossy(&classic[..end]);
        }
    }
    if !exists(&path)
        && let Some(roaming) = std::env::var_os("APPDATA")
    {
        let cached = std::path::Path::new(&roaming).join(r"Microsoft\Windows\Themes\TranscodedWallpaper");
        if cached.is_file() {
            path = cached.to_string_lossy().into_owned();
        }
    }
    (path, background, position)
}

/// The picture of `monitor` (`Wallpaper::Read`); the background colour alone when there is no picture. The caller's
/// thread must have COM.
/// What the desktop shows on `monitor` (file, colour, position), to tell whether the picture changed.
pub fn identity(monitor: RECT) -> String {
    let (file, colour, position) = file_for(monitor);
    format!("{file}|{colour}|{}", position.0)
}

pub fn read(monitor: RECT) -> Wallpaper {
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
        WICDecodeMetadataCacheOnDemand, WICRect,
    };
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    let (path, background, position) = file_for(monitor);
    let (cw, ch) = (((monitor.right - monitor.left) / 2).max(1) as u32, ((monitor.bottom - monitor.top) / 2).max(1) as u32);
    let (bg_r, bg_g, bg_b) = ((background & 0xFF) as u8, ((background >> 8) & 0xFF) as u8, ((background >> 16) & 0xFF) as u8);
    let mut canvas = Vec::with_capacity((cw * ch * 4) as usize);
    for _ in 0..cw * ch {
        canvas.extend_from_slice(&[bg_b, bg_g, bg_r, 255]);
    }
    // SAFETY: WIC on this COM thread; every pixel copy is into a buffer of the size asked.
    unsafe {
        if let Ok(wic) = CoCreateInstance::<_, IWICImagingFactory>(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
            && !path.is_empty()
            && let Ok(decoder) = wic.CreateDecoderFromFilename(&windows::core::HSTRING::from(path.as_str()), None, windows::Win32::Foundation::GENERIC_READ, WICDecodeMetadataCacheOnDemand)
            && let Ok(frame) = decoder.GetFrame(0)
        {
            let (mut iw, mut ih) = (0u32, 0u32);
            let _ = frame.GetSize(&mut iw, &mut ih);
            if iw > 0 && ih > 0 {
                let (sx, sy) = (f64::from(cw) / f64::from(iw), f64::from(ch) / f64::from(ih));
                let scale = match position {
                    DWPOS_FIT => sx.min(sy),
                    DWPOS_CENTER => 0.5,
                    _ => sx.max(sy),
                };
                let stretch = position == DWPOS_STRETCH;
                let tw = ((f64::from(iw) * if stretch { sx } else { scale }) + 0.5).max(1.0) as u32;
                let th = ((f64::from(ih) * if stretch { sy } else { scale }) + 0.5).max(1.0) as u32;
                if let (Ok(scaler), Ok(converter)) = (wic.CreateBitmapScaler(), wic.CreateFormatConverter())
                    && scaler.Initialize(&frame, tw, th, WICBitmapInterpolationModeFant).is_ok()
                    && converter.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).is_ok()
                {
                    let (ox, oy) = ((cw as i32 - tw as i32) / 2, (ch as i32 - th as i32) / 2);
                    let (from_x, from_y, to_x, to_y) = ((-ox).max(0), (-oy).max(0), ox.max(0), oy.max(0));
                    let (copy_w, copy_h) = ((tw as i32 - from_x).min(cw as i32 - to_x), (th as i32 - from_y).min(ch as i32 - to_y));
                    if copy_w > 0 && copy_h > 0 {
                        let mut part = vec![0u8; (copy_w * copy_h * 4) as usize];
                        let area = WICRect { X: from_x, Y: from_y, Width: copy_w, Height: copy_h };
                        if converter.CopyPixels(&area, (copy_w * 4) as u32, &mut part).is_ok() {
                            for y in 0..copy_h as usize {
                                let row = ((to_y as usize + y) * cw as usize + to_x as usize) * 4;
                                for x in (0..copy_w as usize * 4).step_by(4) {
                                    let src = &part[y * copy_w as usize * 4 + x..][..4];
                                    let a = u32::from(src[3]);
                                    for c in 0..3 {
                                        let under = u32::from(canvas[row + x + c]);
                                        canvas[row + x + c] = (u32::from(src[c]) + under * (255 - a) / 255).min(255) as u8;
                                    }
                                    canvas[row + x + 3] = 255;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    Wallpaper { average: average(&canvas), pixels: canvas, width: cw, height: ch }
}

/// The average of every seventh pixel, (r, g, b).
fn average(canvas: &[u8]) -> (u8, u8, u8) {
    let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
    for px in canvas.chunks_exact(4).step_by(7) {
        (b, g, r, n) = (b + u64::from(px[0]), g + u64::from(px[1]), r + u64::from(px[2]), n + 1);
    }
    if n == 0 { (0, 0, 0) } else { ((r / n) as u8, (g / n) as u8, (b / n) as u8) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_average_reads_bgra() {
        let canvas: Vec<u8> = [10u8, 20, 30, 255].repeat(70);
        assert_eq!(average(&canvas), (30, 20, 10));
    }

    /// Reads this PC's wallpaper; changes nothing.
    #[test]
    #[ignore = "live wallpaper (read-only)"]
    fn live_read_readonly() {
        // SAFETY: COM for this test thread.
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED) };
        let screen = crate::screens::read().into_iter().next().expect("a monitor");
        let picture = read(screen.bounds);
        println!("{}x{} average {:?}", picture.width, picture.height, picture.average);
    }
}
