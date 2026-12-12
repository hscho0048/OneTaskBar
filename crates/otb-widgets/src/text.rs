//! Window-owned DirectWrite text format LRU cache with 0.5 pt quantization (`native/src/ui/Text.h`, `Text.cpp`).
//!
//! Replaces `Text.cpp:20-47`'s global static `std::map` (`size * 100` key) with an owned
//! `otb_theme::LruCache` keyed at 0.5 pt (`size * 2.0` rounded), cap 128 (`DEFAULT_TEXT_FORMAT_CAP`).

use otb_core::text::to_wide_null;
use otb_core::{Color, Rect};
use otb_theme::{LruCache, PaintCache, to_d2d_color};
use otb_gfx::DeviceGeneration;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{D2D1_DRAW_TEXT_OPTIONS_CLIP, ID2D1DeviceContext};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS,
    DWRITE_WORD_WRAPPING_NO_WRAP, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::UI::WindowsAndMessaging::{
    NONCLIENTMETRICSW, SPI_GETNONCLIENTMETRICS, SystemParametersInfoW,
};
use windows::core::{PCWSTR, Result as WinResult};
use windows_core::BOOL;

pub const DEFAULT_TEXT_FORMAT_CAP: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextAlign {
    Leading,
    Center,
    Trailing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontKind {
    Ui,
    Symbols,
    Message,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct FormatKey {
    kind: FontKind,
    half_pt: i32,
    weight: u32,
    align: TextAlign,
    top: bool,
}

/// Quantizes `size_pt` to the nearest 0.5 pt step (`(size * 2).round()` clamped >= 2 => 1.0 pt).
#[inline]
pub fn quantize_half_pt(size_pt: f32) -> i32 {
    if !size_pt.is_finite() {
        return 2;
    }
    (size_pt.max(1.0) * 2.0).round() as i32
}

#[inline]
pub fn quantized_pt(size_pt: f32) -> f32 {
    quantize_half_pt(size_pt) as f32 * 0.5
}

/// Owned, non-static DirectWrite format cache (`Text.cpp:20-67`).
pub struct TextFormatCache {
    ui_family: String,
    symbol_family: String,
    message_family: String,
    locale: Vec<u16>,
    lru: LruCache<FormatKey, IDWriteTextFormat>,
}

impl TextFormatCache {
    pub fn new(write_factory: &IDWriteFactory) -> Self {
        Self::with_capacity(write_factory, DEFAULT_TEXT_FORMAT_CAP)
    }

    pub fn with_capacity(write_factory: &IDWriteFactory, capacity: usize) -> Self {
        let locale = query_user_locale_w();
        Self::with_capacity_and_locale_w(write_factory, capacity, locale)
    }

    pub fn with_locale(write_factory: &IDWriteFactory, capacity: usize, locale: &str) -> Self {
        Self::with_capacity_and_locale_w(write_factory, capacity, to_wide_null(locale))
    }

    fn with_capacity_and_locale_w(
        write_factory: &IDWriteFactory,
        capacity: usize,
        locale: Vec<u16>,
    ) -> Self {
        let ui_family = if font_exists(write_factory, "Segoe UI Variable Text") {
            "Segoe UI Variable Text".to_owned()
        } else {
            "Segoe UI".to_owned()
        };
        let symbol_family = if font_exists(write_factory, "Segoe Fluent Icons") {
            "Segoe Fluent Icons".to_owned()
        } else {
            "Segoe MDL2 Assets".to_owned()
        };
        let message_family = query_message_font_family();
        Self {
            ui_family,
            symbol_family,
            message_family,
            locale,
            lru: LruCache::new(capacity),
        }
    }

    #[inline]
    pub fn clear(&mut self) {
        self.lru.clear();
    }

    #[inline]
    pub fn locale_name(&self) -> String {
        let end = self
            .locale
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(self.locale.len());
        String::from_utf16_lossy(&self.locale[..end])
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.lru.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.lru.is_empty()
    }

    #[inline]
    pub fn ui_family(&self) -> &str {
        &self.ui_family
    }

    #[inline]
    pub fn symbol_family(&self) -> &str {
        &self.symbol_family
    }

    #[inline]
    pub fn message_family(&self) -> &str {
        &self.message_family
    }

    pub fn format(
        &mut self,
        write_factory: &IDWriteFactory,
        kind: FontKind,
        size: f32,
        weight: u32,
        align: TextAlign,
        top: bool,
    ) -> WinResult<IDWriteTextFormat> {
        let half_pt = quantize_half_pt(size);
        let key = FormatKey {
            kind,
            half_pt,
            weight,
            align,
            top,
        };
        if let Some(hit) = self.lru.get(&key) {
            return Ok(hit.clone());
        }

        let family = match kind {
            FontKind::Ui => &self.ui_family,
            FontKind::Symbols => &self.symbol_family,
            FontKind::Message => &self.message_family,
        };
        let family_w = to_wide_null(family);
        let quantized_size = half_pt as f32 * 0.5;
        // SAFETY: `family_w` and `self.locale` are valid NUL-terminated UTF-16 buffers across `CreateTextFormat`.
        let fmt = unsafe {
            let fmt = write_factory.CreateTextFormat(
                PCWSTR(family_w.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT(weight as i32),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                quantized_size,
                PCWSTR(self.locale.as_ptr()),
            )?;
            fmt.SetTextAlignment(match align {
                TextAlign::Leading => DWRITE_TEXT_ALIGNMENT_LEADING,
                TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                TextAlign::Trailing => DWRITE_TEXT_ALIGNMENT_TRAILING,
            })?;
            fmt.SetParagraphAlignment(if top {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            })?;
            fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            fmt
        };
        self.lru.insert(key, fmt.clone());
        Ok(fmt)
    }

    #[inline]
    pub fn ui(
        &mut self,
        write_factory: &IDWriteFactory,
        size: f32,
        weight: u32,
        align: TextAlign,
    ) -> WinResult<IDWriteTextFormat> {
        self.format(write_factory, FontKind::Ui, size, weight, align, false)
    }

    #[inline]
    pub fn symbols(
        &mut self,
        write_factory: &IDWriteFactory,
        size: f32,
    ) -> WinResult<IDWriteTextFormat> {
        self.format(
            write_factory,
            FontKind::Symbols,
            size,
            400,
            TextAlign::Center,
            false,
        )
    }

    #[inline]
    pub fn message(
        &mut self,
        write_factory: &IDWriteFactory,
        size: f32,
        weight: u32,
        align: TextAlign,
        top: bool,
    ) -> WinResult<IDWriteTextFormat> {
        self.format(write_factory, FontKind::Message, size, weight, align, top)
    }
}

/// Measures single-line width including trailing whitespace (`BatteryPill.cpp:22-29`).
pub fn measure_text_width(
    write_factory: &IDWriteFactory,
    format: &IDWriteTextFormat,
    text: &str,
) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: `wide` slice and `metrics` out-pointer are valid for the DirectWrite calls.
    unsafe {
        let Ok(layout) = write_factory.CreateTextLayout(&wide, format, 10_000.0, 1_000.0) else {
            return 0.0;
        };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        if layout.GetMetrics(&mut metrics).is_ok() {
            metrics.widthIncludingTrailingWhitespace
        } else {
            0.0
        }
    }
}

/// Draws clipped DirectWrite text (`Text.cpp:69-74`).
pub fn draw_text(
    ctx: &ID2D1DeviceContext,
    paint_cache: &mut PaintCache,
    generation: DeviceGeneration,
    text: &str,
    format: &IDWriteTextFormat,
    rect: Rect,
    color: Color,
) -> WinResult<()> {
    if text.is_empty() {
        return Ok(());
    }
    let brush = paint_cache.brush(ctx, generation, color)?;
    let wide: Vec<u16> = text.encode_utf16().collect();
    let d2d_rect = D2D_RECT_F {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    };
    let _ = to_d2d_color(color);
    // SAFETY: `wide` slice, `format`, `d2d_rect`, and `brush` remain valid across `DrawText`.
    unsafe {
        ctx.DrawText(
            &wide,
            format,
            &d2d_rect,
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
    Ok(())
}

fn font_exists(write_factory: &IDWriteFactory, family: &str) -> bool {
    let wide = to_wide_null(family);
    let mut collection = None;
    // SAFETY: queries the system font collection and probes family existence.
    unsafe {
        if write_factory
            .GetSystemFontCollection(&mut collection, false)
            .is_err()
        {
            return false;
        }
        let Some(fonts) = collection else {
            return false;
        };
        let mut index = 0u32;
        let mut exists = BOOL::default();
        fonts
            .FindFamilyName(PCWSTR(wide.as_ptr()), &mut index, &mut exists)
            .is_ok()
            && exists.as_bool()
    }
}

fn query_user_locale_w() -> Vec<u16> {
    let mut buf = [0u16; 85];
    // SAFETY: `buf` is a 85-`u16` (`LOCALE_NAME_MAX_LENGTH`) mutable slice passed to `GetUserDefaultLocaleName`.
    let written = unsafe { windows::Win32::Globalization::GetUserDefaultLocaleName(&mut buf) };
    if written > 0 {
        let len = (written as usize).min(buf.len());
        let mut out = buf[..len].to_vec();
        if out.last() != Some(&0) {
            out.push(0);
        }
        out
    } else {
        vec![0]
    }
}

fn query_message_font_family() -> String {
    let mut metrics = NONCLIENTMETRICSW {
        cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32,
        ..Default::default()
    };
    // SAFETY: `NONCLIENTMETRICSW` is properly sized with `cbSize`.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            metrics.cbSize,
            Some(&mut metrics as *mut _ as *mut core::ffi::c_void),
            Default::default(),
        )
        .is_ok()
    };
    if ok {
        let face = &metrics.lfMessageFont.lfFaceName;
        let len = face.iter().position(|&c| c == 0).unwrap_or(face.len());
        if len > 0 {
            return String::from_utf16_lossy(&face[..len]);
        }
    }
    "Segoe UI".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use otb_gfx::GraphicsDevice;

    #[test]
    fn quantizes_sizes_to_half_point_and_evicts_lru() {
        assert_eq!(quantize_half_pt(12.24), 24);
        assert_eq!(quantized_pt(12.24), 12.0);
        assert_eq!(quantize_half_pt(12.26), 25);
        assert_eq!(quantized_pt(12.26), 12.5);

        let _com = otb_gfx::ComApartment::sta().expect("COM STA");
        let dev = GraphicsDevice::new().expect("graphics device");
        let mut cache = TextFormatCache::with_capacity(dev.write_factory(), 2);

        // 12.1 and 12.2 both quantize to 12.0 pt -> single cache entry!
        let _f1 = cache
            .ui(dev.write_factory(), 12.1, 400, TextAlign::Leading)
            .expect("fmt 12.1");
        let _f2 = cache
            .ui(dev.write_factory(), 12.2, 400, TextAlign::Leading)
            .expect("fmt 12.2");
        assert_eq!(cache.len(), 1);

        let _f3 = cache
            .ui(dev.write_factory(), 14.0, 400, TextAlign::Leading)
            .expect("fmt 14.0");
        assert_eq!(cache.len(), 2);

        // Inserting 3rd distinct quantized size evicts oldest.
        let _f4 = cache
            .ui(dev.write_factory(), 16.0, 400, TextAlign::Leading)
            .expect("fmt 16.0");
        assert_eq!(cache.len(), 2);

        cache.clear();
        assert!(cache.is_empty());

        let en = TextFormatCache::with_locale(dev.write_factory(), 4, "en-us");
        assert_eq!(en.locale_name(), "en-us");
    }
}
