//! Bounded LRU icon bitmap cache with negative-lookup TTL cooldown (`native/src/shell/Icons.cpp`).

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
use windows::Win32::UI::WindowsAndMessaging::DestroyIcon;
use windows::core::PCWSTR;

pub const DEFAULT_ICON_CACHE_CAP: usize = 256;
pub const FAILED_ICON_RETRY_TTL: Duration = Duration::from_secs(30);
/// Maximum decode width used for UWP unplated package logos (`Icons.cpp:59-64`).
pub const MAX_PACKAGE_LOGO_DECODE_WIDTH: u32 = 160;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IconKey {
    pub source: String,
    pub requested_pixels: u32,
    pub theme: String,
    pub badged: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedIcon {
    pub width: u32,
    pub height: u32,
    /// Premultiplied BGRA bytes sized to the requested dimension (not bloated full-res).
    pub bgra: Vec<u8>,
}

/// Computes bounded target decode dimensions keeping aspect ratio and clamping **both** width
/// and height to `min(requested_pixels, MAX_PACKAGE_LOGO_DECODE_WIDTH)` (`Icons.cpp:59-64`, OOM guard).
pub fn compute_decode_dimensions(src_w: u32, src_h: u32, requested_pixels: u32) -> (u32, u32) {
    if src_w == 0 || src_h == 0 || requested_pixels == 0 {
        return (1, 1);
    }
    let cap = requested_pixels.min(MAX_PACKAGE_LOGO_DECODE_WIDTH);
    let max_dim = src_w.max(src_h);
    let scale = (f64::from(cap) / f64::from(max_dim)).min(1.0);
    let out_w = ((f64::from(src_w) * scale).round() as u32).clamp(1, cap);
    let out_h = ((f64::from(src_h) * scale).round() as u32).clamp(1, cap);
    (out_w, out_h)
}

pub trait IconDecoder {
    fn decode(&self, key: &IconKey) -> Option<DecodedIcon>;
}

/// Bounded LRU icon cache preventing unbounded map growth, repeated disk misses, and per-hit Vec copies.
pub struct IconCache {
    capacity: usize,
    fail_ttl: Duration,
    entries: HashMap<IconKey, CachedEntry>,
    lru_order: VecDeque<IconKey>,
}

enum CachedEntry {
    Hit(Arc<DecodedIcon>),
    MissUntil(Instant),
}

impl Default for IconCache {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_ICON_CACHE_CAP, FAILED_ICON_RETRY_TTL)
    }
}

impl IconCache {
    pub fn with_capacity(capacity: usize, fail_ttl: Duration) -> Self {
        Self {
            capacity: capacity.max(1),
            fail_ttl,
            entries: HashMap::new(),
            lru_order: VecDeque::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get_or_load(
        &mut self,
        key: IconKey,
        now: Instant,
        decoder: &dyn IconDecoder,
    ) -> Option<Arc<DecodedIcon>> {
        if let Some(existing) = self.entries.get(&key) {
            match existing {
                CachedEntry::Hit(icon) => {
                    let cloned = Arc::clone(icon);
                    self.touch(&key);
                    return Some(cloned);
                }
                CachedEntry::MissUntil(until) => {
                    if now < *until {
                        return None;
                    }
                }
            }
        }

        let loaded = decoder.decode(&key).map(Arc::new);
        let value = match loaded.as_ref() {
            Some(icon) => CachedEntry::Hit(Arc::clone(icon)),
            None => CachedEntry::MissUntil(now + self.fail_ttl),
        };
        self.insert_evicting(key, value);
        loaded
    }

    fn touch(&mut self, key: &IconKey) {
        if let Some(pos) = self.lru_order.iter().position(|k| k == key) {
            self.lru_order.remove(pos);
        }
        self.lru_order.push_back(key.clone());
    }

    fn insert_evicting(&mut self, key: IconKey, entry: CachedEntry) {
        if self.entries.contains_key(&key) {
            self.entries.insert(key.clone(), entry);
            self.touch(&key);
            return;
        }
        while self.entries.len() >= self.capacity {
            if let Some(oldest) = self.lru_order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        self.lru_order.push_back(key.clone());
        self.entries.insert(key, entry);
    }
}

/// Read-only Win32 `SHGetFileInfoW` probe helper (for `#[ignore]` integration verification).
pub fn probe_shell_icon_readonly(path: &Path) -> bool {
    let wide = otb_core::text::to_wide_null(&path.to_string_lossy());
    let mut info = SHFILEINFOW::default();
    // SAFETY: queries shell icon read-only and destroys returned `HICON` handle immediately.
    unsafe {
        let res = SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut info),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if !info.hIcon.is_invalid() {
            let _ = DestroyIcon(info.hIcon);
            return res != 0;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    struct CountingDecoder {
        calls: Cell<usize>,
        succeed: Cell<bool>,
    }

    impl IconDecoder for CountingDecoder {
        fn decode(&self, key: &IconKey) -> Option<DecodedIcon> {
            self.calls.set(self.calls.get() + 1);
            if !self.succeed.get() {
                return None;
            }
            let (w, h) = compute_decode_dimensions(512, 512, key.requested_pixels);
            Some(DecodedIcon {
                width: w,
                height: h,
                bgra: vec![0u8; (w * h * 4) as usize],
            })
        }
    }

    #[test]
    fn lru_evicts_oldest_negative_ttl_suppresses_retries_and_tall_images_stay_bounded() {
        assert_eq!(compute_decode_dimensions(512, 512, 48), (48, 48));
        assert_eq!(compute_decode_dimensions(1024, 512, 256), (160, 80));
        let (tw, th) = compute_decode_dimensions(10, 100_000, 48);
        assert!(tw <= 48 && th <= 48);

        let mut cache = IconCache::with_capacity(2, Duration::from_secs(30));
        let dec = CountingDecoder {
            calls: Cell::new(0),
            succeed: Cell::new(true),
        };
        let t0 = Instant::now();

        let k1 = IconKey {
            source: "app1".into(),
            requested_pixels: 48,
            theme: "dark".into(),
            badged: false,
        };
        let k2 = IconKey {
            source: "app2".into(),
            ..k1.clone()
        };
        let k3 = IconKey {
            source: "app3".into(),
            ..k1.clone()
        };

        assert!(cache.get_or_load(k1.clone(), t0, &dec).is_some());
        assert!(cache.get_or_load(k2.clone(), t0, &dec).is_some());
        // Touch k1 so k2 becomes LRU.
        assert!(cache.get_or_load(k1.clone(), t0, &dec).is_some());
        assert_eq!(dec.calls.get(), 2);

        // Insert k3 -> evicts k2.
        assert!(cache.get_or_load(k3.clone(), t0, &dec).is_some());
        assert_eq!(cache.len(), 2);
        assert!(cache.get_or_load(k2.clone(), t0, &dec).is_some());
        assert_eq!(dec.calls.get(), 4);

        // Failed load caches miss during TTL.
        dec.succeed.set(false);
        let k_miss = IconKey {
            source: "missing".into(),
            ..k1
        };
        assert!(cache.get_or_load(k_miss.clone(), t0, &dec).is_none());
        assert!(cache.get_or_load(k_miss.clone(), t0 + Duration::from_secs(5), &dec).is_none());
        assert_eq!(dec.calls.get(), 5);
        assert!(cache.get_or_load(k_miss, t0 + Duration::from_secs(31), &dec).is_none());
        assert_eq!(dec.calls.get(), 6);
    }

    #[test]
    #[ignore = "read-only Windows Shell icon extraction"]
    fn live_extract_explorer_icon_readonly() {
        assert!(probe_shell_icon_readonly(Path::new(r"C:\Windows\explorer.exe")));
    }
}

/// Shell icon decoder: `IShellItemImageFactory::GetImage` (icon only, bigger size allowed) converted to premultiplied
/// BGRA through WIC (`Icons.cpp:69-77`). Needs COM on the calling thread.
// ponytail: no UWP TaskbarLogo, PrivateExtractIcons fallback or TrimIconPadding yet; add with the launcher's icon port.
pub struct ShellIconDecoder;

impl IconDecoder for ShellIconDecoder {
    fn decode(&self, key: &IconKey) -> Option<DecodedIcon> {
        use windows::Win32::Foundation::SIZE;
        use windows::Win32::Graphics::Gdi::DeleteObject;
        use windows::Win32::UI::Shell::{
            IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
        };
        let px = key.requested_pixels.clamp(1, 256) as i32;
        let source = windows::core::HSTRING::from(key.source.as_str());
        // SAFETY: COM calls on owned interfaces; the HBITMAP is deleted after its pixels are copied.
        unsafe {
            let factory: IShellItemImageFactory = SHCreateItemFromParsingName(&source, None).ok()?;
            let bitmap = factory.GetImage(SIZE { cx: px, cy: px }, SIIGBF_BIGGERSIZEOK | SIIGBF_ICONONLY).ok()?;
            let pixels = hbitmap_pixels(bitmap);
            let _ = DeleteObject(bitmap.into());
            // The squircle theme and the icon editor's rules, when the asker wants them (`Icons::Get`).
            pixels.map(|icon| if key.theme.is_empty() { icon } else { crate::icon_theme::themed(icon, px as u32, &key.theme) })
        }
    }
}

/// Premultiplied BGRA copy of a 32-bit `HBITMAP` with alpha (WIC `WICBitmapUseAlpha`).
fn hbitmap_pixels(bitmap: windows::Win32::Graphics::Gdi::HBITMAP) -> Option<DecodedIcon> {
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapDitherTypeNone,
        WICBitmapPaletteTypeCustom, WICBitmapUseAlpha,
    };
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    // SAFETY: WIC factory and converter on the caller's COM apartment; the buffer is sized to stride * height.
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let source = wic.CreateBitmapFromHBITMAP(bitmap, Default::default(), WICBitmapUseAlpha).ok()?;
        let converter = wic.CreateFormatConverter().ok()?;
        converter
            .Initialize(&source, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)
            .ok()?;
        let (mut width, mut height) = (0u32, 0u32);
        converter.GetSize(&mut width, &mut height).ok()?;
        if width == 0 || height == 0 || width > 1024 || height > 1024 {
            return None;
        }
        let mut bgra = vec![0u8; (width * height * 4) as usize];
        converter.CopyPixels(std::ptr::null(), width * 4, &mut bgra).ok()?;
        Some(DecodedIcon { width, height, bgra })
    }
}

#[cfg(test)]
mod shell_decoder_tests {
    use super::*;

    #[test]
    fn decodes_a_system_executable_icon() {
        // SAFETY: STA for the shell call on this test thread.
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED) };
        let key = IconKey { source: r"C:\Windows\explorer.exe".into(), requested_pixels: 32, theme: String::new(), badged: false };
        let icon = ShellIconDecoder.decode(&key).expect("explorer icon");
        assert!(icon.width >= 32 && icon.height >= 32);
        assert_eq!(icon.bgra.len(), (icon.width * icon.height * 4) as usize);
        assert!(icon.bgra.chunks(4).any(|p| p[3] > 0), "icon has visible pixels");
        let missing = IconKey { source: r"C:\definitely\not\here.exe".into(), ..key };
        assert!(ShellIconDecoder.decode(&missing).is_none());
    }
}
