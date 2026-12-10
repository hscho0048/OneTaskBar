//! Pinned tray icon pictures taken from the taskbar's own pixels (`native/src/system/TrayPixels.cpp`).
//!
//! `PixelFrame` and its hash/extract logic are pure so they can be tested; `FrameCapture` owns the reused
//! GDI DC/DIB and fills a `PixelFrame` with `PrintWindow(PW_RENDERFULLCONTENT)`.

use std::collections::VecDeque;
use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GdiFlush, HBITMAP, HDC, HGDIOBJ, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

const PW_RENDERFULLCONTENT: u32 = 2;
const MAX_FRAME_SIDE: i32 = 16_384;
const MAX_FRAME_PIXELS: usize = 16 * 1024 * 1024;

/// Premultiplied BGRA icon picture.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayIconImage {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
}

/// One snapshot of the tray host window in screen coordinates (`bounds`), row-major BGRX.
#[derive(Debug, Clone, Default)]
pub struct PixelFrame {
    pub bounds: RECT,
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
}

impl PixelFrame {
    /// The button's centred 82 % square in frame coordinates, or `None` when it falls outside the frame.
    fn icon_square(&self, button: &RECT) -> Option<(usize, usize, usize)> {
        let w = button.right - button.left;
        let h = button.bottom - button.top;
        let side = (f64::from(w.min(h)) * 0.82) as i32;
        let left = button.left - self.bounds.left + (f64::from(w - side) / 2.0 + 0.5) as i32;
        let top = button.top - self.bounds.top + (f64::from(h - side) / 2.0 + 0.5) as i32;
        let frame_len = usize::try_from(self.width).ok()? * usize::try_from(self.height).ok()?;
        if !(8..=256).contains(&side)
            || left < 0
            || top < 0
            || left + side > self.width
            || top + side > self.height
            || self.pixels.len() < frame_len
            || frame_len == 0
        {
            return None;
        }
        Some((left as usize, top as usize, side as usize))
    }

    /// FNV-1a of the icon square's colour channels; `0` means "nothing to compare" (`TrayPixels.cpp:53-66`).
    pub fn hash(&self, button: &RECT) -> u64 {
        let Some((left, top, side)) = self.icon_square(button) else {
            return 0;
        };
        let stride = self.width as usize;
        let mut hash = 14_695_981_039_346_656_037_u64;
        for y in 0..side {
            let row = (top + y) * stride + left;
            for pixel in &self.pixels[row..row + side] {
                hash ^= u64::from(pixel & 0x00FF_FFFF);
                hash = hash.wrapping_mul(1_099_511_628_211);
            }
        }
        if hash == 0 { 1 } else { hash }
    }

    /// The button's icon with the taskbar background removed and cropped to visible pixels (`TrayPixels.cpp:159-189`).
    pub fn extract(&self, button: &RECT) -> TrayIconImage {
        let b = &self.bounds;
        if button.left < b.left || button.top < b.top || button.right > b.right || button.bottom > b.bottom {
            return TrayIconImage::default();
        }
        let Some((left, top, side)) = self.icon_square(button) else {
            return TrayIconImage::default();
        };
        let stride = self.width as usize;
        let mut pixels = Vec::with_capacity(side * side);
        for y in 0..side {
            let row = (top + y) * stride + left;
            pixels.extend(self.pixels[row..row + side].iter().map(|p| p & 0x00FF_FFFF));
        }
        remove_background(&mut pixels, side);

        let (mut l, mut t, mut r, mut bottom, mut visible) = (side, side, 0, 0, 0usize);
        for y in 0..side {
            for x in 0..side {
                if pixels[y * side + x] >> 24 != 0 {
                    visible += 1;
                    l = l.min(x);
                    r = r.max(x);
                    t = t.min(y);
                    bottom = bottom.max(y);
                }
            }
        }
        if visible < 4 {
            return TrayIconImage::default();
        }
        let mut out = Vec::with_capacity((r - l + 1) * (bottom - t + 1));
        for y in t..=bottom {
            for &pixel in &pixels[y * side + l..=y * side + r] {
                let alpha = pixel >> 24;
                let mut result = alpha << 24;
                for shift in [0, 8, 16] {
                    result |= ((pixel >> shift & 255) * alpha / 255) << shift;
                }
                out.push(result);
            }
        }
        TrayIconImage { width: (r - l + 1) as i32, height: (bottom - t + 1) as i32, pixels: out }
    }
}

fn spread(a: u32, b: u32) -> i32 {
    [0, 8, 16]
        .into_iter()
        .map(|shift| ((a >> shift & 255) as i32 - (b >> shift & 255) as i32).abs())
        .max()
        .unwrap_or(0)
}

/// Clears the background connected to the square's border and softens the shell's anti-aliased edge
/// (`TrayPixels.cpp:76-155`, C# `TrayIconPixels.RemoveBackground`). Output is straight-alpha BGRA.
fn remove_background(pixels: &mut [u32], side: usize) {
    if side == 0 || pixels.len() != side * side {
        return;
    }
    let back = pixels[0];
    let source = pixels.to_vec();
    let mut seen = vec![false; pixels.len()];
    let mut cleared = vec![false; pixels.len()];
    let neighbours = |pixel: usize| {
        let (x, y) = (pixel % side, pixel / side);
        [
            (x > 0).then(|| pixel - 1),
            (x + 1 < side).then(|| pixel + 1),
            (y > 0).then(|| pixel - side),
            (y + 1 < side).then(|| pixel + side),
        ]
    };
    let mut queue: VecDeque<usize> = (0..side)
        .flat_map(|i| [i, (side - 1) * side + i, i * side, i * side + side - 1])
        .collect();
    for pixel in pixels.iter_mut() {
        *pixel |= 0xFF00_0000;
    }
    while let Some(pixel) = queue.pop_front() {
        if seen[pixel] {
            continue;
        }
        seen[pixel] = true;
        if spread(source[pixel], back) > 6 {
            continue;
        }
        pixels[pixel] = 0;
        cleared[pixel] = true;
        queue.extend(neighbours(pixel).into_iter().flatten());
    }

    // How far solid artwork sits from the background: the upper quartile of what is left.
    let mut distances: Vec<i32> = (0..pixels.len())
        .filter(|&p| !cleared[p])
        .map(|p| spread(source[p], back))
        .filter(|&d| d > 40)
        .collect();
    if distances.len() < 4 {
        return;
    }
    distances.sort_unstable();
    let reference = f64::from(distances[distances.len() * 3 / 4].max(48));

    // Two pixels deep from the cleared area is where the shell's smoothing lies.
    let mut depth = vec![0u8; pixels.len()];
    let mut frontier: VecDeque<usize> = (0..pixels.len()).filter(|&p| cleared[p]).collect();
    while let Some(pixel) = frontier.pop_front() {
        let reached = if cleared[pixel] { 0 } else { depth[pixel] };
        if reached >= 2 {
            continue;
        }
        for other in neighbours(pixel).into_iter().flatten() {
            if cleared[other] || depth[other] != 0 {
                continue;
            }
            depth[other] = reached + 1;
            frontier.push_back(other);
        }
    }
    for pixel in 0..pixels.len() {
        if depth[pixel] == 0 || cleared[pixel] {
            continue;
        }
        let alpha = (f64::from(spread(source[pixel], back)) / reference).min(1.0);
        if alpha >= 0.97 {
            continue;
        }
        if alpha < 0.05 {
            pixels[pixel] = 0;
            continue;
        }
        // The background taken back out of the blended colour.
        let mut result = ((alpha * 255.0 + 0.5) as u32) << 24;
        for shift in [0, 8, 16] {
            let value = (f64::from(source[pixel] >> shift & 255) - f64::from(back >> shift & 255) * (1.0 - alpha)) / alpha;
            result |= (value.clamp(0.0, 255.0) as u32) << shift;
        }
        pixels[pixel] = result;
    }
}

/// Reuses its DC, DIB and pixel capacity until the window size changes. Lives on one worker thread.
pub struct FrameCapture {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut c_void,
    pub frame: PixelFrame,
}

impl Default for FrameCapture {
    fn default() -> Self {
        Self {
            dc: HDC::default(),
            bitmap: HBITMAP::default(),
            previous: HGDIOBJ::default(),
            bits: std::ptr::null_mut(),
            frame: PixelFrame::default(),
        }
    }
}

impl FrameCapture {
    fn clear(&mut self) {
        // SAFETY: each handle was created by this object and is released once, previous bitmap reselected first.
        unsafe {
            if !self.dc.is_invalid() && !self.previous.is_invalid() {
                SelectObject(self.dc, self.previous);
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(self.bitmap.into());
            }
            if !self.dc.is_invalid() {
                let _ = DeleteDC(self.dc);
            }
        }
        self.dc = HDC::default();
        self.bitmap = HBITMAP::default();
        self.previous = HGDIOBJ::default();
        self.bits = std::ptr::null_mut();
        self.frame.width = 0;
        self.frame.height = 0;
    }

    /// Captures `window` into `self.frame`; `false` leaves the previous pixels untouched.
    pub fn read(&mut self, window: HWND) -> bool {
        let mut next = RECT::default();
        // SAFETY: `GetWindowRect` writes into a valid local `RECT`; an invalid HWND just fails.
        if window.is_invalid() || unsafe { GetWindowRect(window, &mut next) }.is_err() {
            return false;
        }
        let (w, h) = (next.right - next.left, next.bottom - next.top);
        if w < 1 || h < 1 || w > MAX_FRAME_SIDE || h > MAX_FRAME_SIDE || (w as usize) * (h as usize) > MAX_FRAME_PIXELS {
            return false;
        }
        if w != self.frame.width || h != self.frame.height || self.bitmap.is_invalid() {
            self.clear();
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            // SAFETY: a memory DC plus a top-down 32bpp DIB of the checked size; `bits` stays valid while the DIB lives.
            unsafe {
                self.dc = CreateCompatibleDC(None);
                match CreateDIBSection(Some(self.dc), &info, DIB_RGB_COLORS, &mut self.bits, None, 0) {
                    Ok(bitmap) if !self.bits.is_null() => {
                        self.bitmap = bitmap;
                        self.previous = SelectObject(self.dc, bitmap.into());
                    }
                    _ => {
                        self.clear();
                        return false;
                    }
                }
            }
            self.frame.width = w;
            self.frame.height = h;
        }
        self.frame.bounds = next;
        // SAFETY: the DIB selected into `dc` holds exactly `w * h` u32 pixels, flushed before it is read.
        unsafe {
            if !PrintWindow(window, self.dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool() {
                return false;
            }
            let _ = GdiFlush();
            let len = (w as usize) * (h as usize);
            let bits = std::slice::from_raw_parts(self.bits.cast::<u32>(), len);
            self.frame.pixels.clear();
            self.frame.pixels.extend_from_slice(bits);
        }
        true
    }
}

impl Drop for FrameCapture {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_with_icon() -> (PixelFrame, RECT) {
        // 40x40 taskbar slice at screen (100, 200), grey background with a solid red 10x10 square in the middle.
        let (w, h) = (40, 40);
        let mut pixels = vec![0x0020_2020u32; (w * h) as usize];
        for y in 15..25 {
            for x in 15..25 {
                pixels[(y * w + x) as usize] = 0x00FF_0000;
            }
        }
        let frame = PixelFrame { bounds: RECT { left: 100, top: 200, right: 140, bottom: 240 }, width: w, height: h, pixels };
        let button = RECT { left: 104, top: 204, right: 136, bottom: 236 };
        (frame, button)
    }

    #[test]
    fn extract_removes_background_and_crops_to_icon() {
        let (frame, button) = frame_with_icon();
        let image = frame.extract(&button);
        assert_eq!((image.width, image.height), (10, 10));
        assert!(image.pixels.iter().all(|&p| p == 0xFFFF_0000));
    }

    #[test]
    fn hash_tracks_icon_pixels_and_rejects_out_of_frame_buttons() {
        let (mut frame, button) = frame_with_icon();
        let before = frame.hash(&button);
        assert_ne!(before, 0);
        frame.pixels[(20 * 40 + 20) as usize] = 0x0000_FF00;
        assert_ne!(frame.hash(&button), before);
        let outside = RECT { left: 130, top: 204, right: 162, bottom: 236 };
        assert_eq!(frame.hash(&outside), 0);
        assert_eq!(frame.extract(&outside), TrayIconImage::default());
    }

    #[test]
    fn blank_button_yields_no_picture() {
        let (mut frame, button) = frame_with_icon();
        frame.pixels.iter_mut().for_each(|p| *p = 0x0020_2020);
        assert_eq!(frame.extract(&button).width, 0);
    }
}
