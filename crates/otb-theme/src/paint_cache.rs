//! Device-generation-scoped paint resource cache (brushes + text layouts).
//!
//! Replaces `native/src/settings/SettingsCache.h` and `native/src/settings/SettingsCache.cpp`:
//! - Brush LRU cap `64`, text layout LRU cap `256` (`SettingsCache.cpp:12`).
//! - Invalidates cached brushes when `DeviceGeneration` changes (`Graphics.cpp` / §6.3), avoiding
//!   raw `IUnknown*` pointer equality (`SettingsCache.cpp:55-63`).

use otb_core::Color;
use otb_gfx::DeviceGeneration;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Direct2D::{ID2D1DeviceContext, ID2D1LinearGradientBrush, ID2D1SolidColorBrush};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_LINE_SPACING_METHOD_UNIFORM, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
};
use windows::core::Result as WinResult;

use crate::lru::LruCache;

pub const DEFAULT_LAYOUT_CACHE_CAP: usize = 256;
pub const DEFAULT_BRUSH_CACHE_CAP: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct BrushKey {
    rgba_bits: [u32; 4],
}

impl BrushKey {
    #[inline]
    fn from_color(c: Color) -> Self {
        Self {
            rgba_bits: [
                c.r.to_bits(),
                c.g.to_bits(),
                c.b.to_bits(),
                c.a.to_bits(),
            ],
        }
    }
}

/// Key identifying a cached `IDWriteTextLayout` (`SettingsCache.cpp:14-23`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TextLayoutKey {
    pub text: String,
    pub family: String,
    /// Size quantized to 0.5 pt (`size * 2` rounded) matching `Text` format quantization.
    pub size_half_pt: i32,
    pub width_q: i32,
    pub height_q: i32,
    pub line_q: i32,
    pub weight: u32,
    pub align: u8,
    pub wrap: bool,
    pub top: bool,
    pub trim: bool,
}

/// Layout styling descriptor matching `SettingsCache.h`'s `TextStyle`.
#[derive(Debug, Clone, Copy)]
pub struct TextStyleDesc<'a> {
    pub family: &'a str,
    pub size: f32,
    pub width: f32,
    pub height: f32,
    pub line_spacing: f32,
    pub weight: u32,
    pub align: u8,
    pub wrap: bool,
    pub top: bool,
    pub trim: bool,
}

impl TextLayoutKey {
    #[inline]
    pub fn from_style(text: impl Into<String>, style: &TextStyleDesc<'_>) -> Self {
        Self {
            text: text.into(),
            family: style.family.to_owned(),
            size_half_pt: (style.size * 2.0).round() as i32,
            width_q: (style.width * 16.0).round() as i32,
            height_q: (style.height * 16.0).round() as i32,
            line_q: (style.line_spacing * 16.0).round() as i32,
            weight: style.weight,
            align: style.align,
            wrap: style.wrap,
            top: style.top,
            trim: style.trim,
        }
    }
}

#[inline]
pub fn to_d2d_color(c: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
}

/// Owned LRU cache for D2D solid brushes and DirectWrite text layouts.
pub struct PaintCache {
    generation: DeviceGeneration,
    brushes: LruCache<BrushKey, ID2D1SolidColorBrush>,
    /// One linear gradient brush per set of stops, re-aimed for each draw (`material::linear_gradient`).
    gradients: LruCache<u64, ID2D1LinearGradientBrush>,
    layouts: LruCache<TextLayoutKey, IDWriteTextLayout>,
}

impl Default for PaintCache {
    fn default() -> Self {
        Self::new(DEFAULT_BRUSH_CACHE_CAP, DEFAULT_LAYOUT_CACHE_CAP)
    }
}

impl PaintCache {
    pub fn new(brush_cap: usize, layout_cap: usize) -> Self {
        Self {
            generation: DeviceGeneration::default(),
            brushes: LruCache::new(brush_cap),
            layouts: LruCache::new(layout_cap),
            gradients: LruCache::new(16),
        }
    }

    /// The cached gradient brush for the stops hashed as `key`, made by `make` the first time.
    pub fn gradient(&mut self, generation: DeviceGeneration, key: u64, make: impl FnOnce() -> WinResult<ID2D1LinearGradientBrush>) -> WinResult<ID2D1LinearGradientBrush> {
        self.bind_generation(generation);
        if let Some(cached) = self.gradients.get(&key) {
            return Ok(cached.clone());
        }
        let created = make()?;
        self.gradients.insert(key, created.clone());
        Ok(created)
    }

    #[inline]
    pub fn generation(&self) -> DeviceGeneration {
        self.generation
    }

    #[inline]
    pub fn brush_len(&self) -> usize {
        self.brushes.len()
    }

    #[inline]
    pub fn layout_len(&self) -> usize {
        self.layouts.len()
    }

    /// Binds `generation`, flushing device-dependent brushes when the GPU device recreated (`SettingsCache.cpp:55-63`).
    pub fn bind_generation(&mut self, generation: DeviceGeneration) {
        if self.generation != generation {
            self.brushes.clear();
            self.gradients.clear();
            self.generation = generation;
        }
    }

    pub fn clear(&mut self) {
        self.brushes.clear();
        self.gradients.clear();
        self.layouts.clear();
        self.generation = DeviceGeneration::default();
    }

    /// Returns an LRU-cached solid color brush for `context` and `generation`.
    pub fn brush(
        &mut self,
        context: &ID2D1DeviceContext,
        generation: DeviceGeneration,
        color: Color,
    ) -> WinResult<ID2D1SolidColorBrush> {
        self.bind_generation(generation);
        let key = BrushKey::from_color(color);
        if let Some(cached) = self.brushes.get(&key) {
            return Ok(cached.clone());
        }
        // SAFETY: `context` is an active `ID2D1DeviceContext`; solid color brush properties are trivial POD.
        let created = unsafe { context.CreateSolidColorBrush(&to_d2d_color(color), None)? };
        self.brushes.insert(key, created.clone());
        Ok(created)
    }

    /// Returns an LRU-cached `IDWriteTextLayout`, configuring wrapping, line spacing, and trimming (`SettingsCache.cpp:25-45`).
    pub fn layout(
        &mut self,
        write_factory: &IDWriteFactory,
        format: &IDWriteTextFormat,
        key: TextLayoutKey,
        max_width: f32,
        max_height: f32,
        line_spacing: f32,
    ) -> WinResult<IDWriteTextLayout> {
        if let Some(cached) = self.layouts.get(&key) {
            return Ok(cached.clone());
        }
        let wide: Vec<u16> = key.text.encode_utf16().collect();
        // SAFETY: `wide` slice and `format` pointer remain valid across `CreateTextLayout` and configuration calls.
        unsafe {
            let layout = write_factory.CreateTextLayout(&wide, format, max_width, max_height)?;
            let wrapping = if key.wrap {
                windows::Win32::Graphics::DirectWrite::DWRITE_WORD_WRAPPING_WRAP
            } else {
                windows::Win32::Graphics::DirectWrite::DWRITE_WORD_WRAPPING_NO_WRAP
            };
            layout.SetWordWrapping(wrapping)?;
            if line_spacing > 0.0 {
                layout.SetLineSpacing(
                    DWRITE_LINE_SPACING_METHOD_UNIFORM,
                    line_spacing,
                    line_spacing * 0.79,
                )?;
            }
            if key.trim {
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                };
                let ellipsis = write_factory.CreateEllipsisTrimmingSign(format)?;
                layout.SetTrimming(&trimming, &ellipsis)?;
            }
            self.layouts.insert(key, layout.clone());
            Ok(layout)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use otb_gfx::GraphicsDevice;

    #[test]
    fn paint_cache_reuses_brushes_and_flushes_on_generation_change() {
        let _com = otb_gfx::ComApartment::sta().expect("COM STA");
        let mut device = GraphicsDevice::new().expect("graphics device");
        let gen1 = device.generation();
        // SAFETY: creating a device context on valid `ID2D1Device`.
        let ctx = unsafe {
            device
                .d2d_device()
                .CreateDeviceContext(
                    windows::Win32::Graphics::Direct2D::D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
                )
                .expect("d2d device context")
        };

        let mut cache = PaintCache::new(2, 4);
        let _b1 = cache.brush(&ctx, gen1, Color::WHITE).expect("brush 1");
        let _b2 = cache.brush(&ctx, gen1, Color::BLACK).expect("brush 2");
        assert_eq!(cache.brush_len(), 2);

        // Third color evicts oldest while capacity stays 2.
        let _b3 = cache
            .brush(&ctx, gen1, Color::from_rgb(0x3D9BFF, 1.0))
            .expect("brush 3");
        assert_eq!(cache.brush_len(), 2);

        // Recreating device bumps generation -> brushes flush cleanly on next bind/lookup.
        device.recreate().expect("recreate device");
        let gen2 = device.generation();
        assert_ne!(gen1, gen2);
        cache.bind_generation(gen2);
        assert_eq!(cache.brush_len(), 0);
        assert_eq!(cache.generation(), gen2);
    }
}
