//! The Galaxy Buds connection popup (`native/src/launcher/BudsPopup.cpp`, C# BudsConnectionPopup): a 356 wide card of
//! the panel glass at the bottom middle above the dock with the model's picture from Samsung Settings (no artwork is
//! shipped), the name and "연결됨 · 배터리 N%". It rises while fading in, stays 7 s (the pointer holds it), and a
//! press elsewhere or its X puts it away; a click opens the Bluetooth page (Samsung's notice: its app).
//! Samsung's own "connected" notification about Buds shows in the same card instead of the usual popup and outranks
//! the plain one. With the Dynamic Island on, the island takes it.
//!
//! ponytail: the notification's wide artwork under the header and its action buttons are not shown (the feed does not
//! carry the picture yet); the Fluid UI's arrival comes with the Fluid look.

use std::time::{Duration, Instant};

use otb_core::{Point, Rect};
use otb_widgets::text::TextAlign;
use otb_winrt::notification_feed::NotificationItem;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::{D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, ID2D1Bitmap};
use windows::Win32::Graphics::Imaging::IWICBitmapSource;
use windows::core::{Interface, Result as WinResult};

use crate::panel::{Painter, PanelContent, Placing};

pub const RADIUS: f32 = 28.0;
const SHOWN_FOR: Duration = Duration::from_secs(7);
const CLOSE_KEY: i32 = 1;
const CARD: i32 = 2;

/// What the card shows: the device, its line, and Samsung's notice when it came from one.
#[derive(Debug, Clone, Default)]
pub struct BudsInfo {
    pub name: String,
    pub detail: String,
    pub source: Option<NotificationItem>,
}

/// What a click asks of the owner.
#[derive(Debug, Clone)]
pub enum BudsRequest {
    /// The Bluetooth page.
    Bluetooth,
    /// Samsung's notice: its app.
    Open(NotificationItem),
}

/// No spaces, no "LE" mark, upper case (`Normalize`).
fn normalize(name: &str) -> String {
    let name = ["LE ", "LE-", "LE_", "le ", "le-", "le_"].iter().find_map(|p| name.strip_prefix(p)).filter(|_| name.len() > 3).unwrap_or(name);
    name.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_uppercase).collect()
}

/// `BudsInfo.Toast`: Samsung's notice that Buds connected (not one about them disconnecting).
pub fn samsung_buds_notice(item: &NotificationItem) -> Option<BudsInfo> {
    let samsung = item.app_id.contains("SamsungSettings") || item.app_id.contains("GalaxyBuds") || item.app_name == "삼성 설정" || item.app_name.eq_ignore_ascii_case("Samsung Settings");
    let words = format!("{} {}", item.title, item.body);
    let lower = words.to_lowercase();
    let has = |parts: &[&str]| parts.iter().any(|p| lower.contains(p));
    if !samsung || !otb_system::buds_watcher::is_buds_name(&words) || has(&["disconnected", "not connected", "연결 해제", "연결 끊", "연결되지"]) {
        return None;
    }
    // "connected", 연결됨, the earbuds' "L · 80%", the case, or a percentage.
    let percent = lower.chars().zip(lower.chars().skip(1)).any(|(a, b)| a.is_ascii_digit() && b == '%') || lower.contains(" %");
    let connection = has(&["connected", "연결됨", "연결되었", "연결됐", "l ·", "l:", "l :", "케이스", "case"]) || percent;
    let bare_title = otb_system::buds_watcher::is_buds_name(&item.title) && item.body.is_empty();
    if !(connection || bare_title) {
        return None;
    }
    Some(BudsInfo { name: item.title.clone(), detail: if item.body.is_empty() { otb_i18n::t("연결됨") } else { item.body.clone() }, source: Some(item.clone()) })
}

/// The installed Samsung Settings app's picture of `model` (`EasyConnect2\Assets\Buds\<model>_IMG_Connect.png`),
/// scaled to at most 192 px and cut to its drawn part.
fn model_picture(model: &str) -> Option<IWICBitmapSource> {
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapCacheOnLoad, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
        WICBitmapPaletteTypeMedianCut, WICDecodeMetadataCacheOnDemand, WICRect,
    };
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    let file = ["SAMSUNGELECTRONICSCO.LTD.SamsungSettings1.5_3c1yjt4zspk6g", "SAMSUNGELECTRONICSCO.LTD.SamsungSettings_3c1yjt4zspk6g"]
        .iter()
        .filter_map(|family| package_folder(family))
        // Inside the package's own folder only (no link or junction out of it), and at most 8 MB, as the media covers.
        .filter_map(|folder| otb_winrt::notification_images::safe_within(std::path::Path::new(&folder), &format!(r"EasyConnect2\Assets\Buds\{model}_IMG_Connect.png")))
        .find(|path| std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= 8 * 1024 * 1024))?;
    // SAFETY: WIC objects on this (COM) thread; every buffer is sized as WIC asks.
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let decoder = wic.CreateDecoderFromFilename(&windows::core::HSTRING::from(file.as_os_str()), None, windows::Win32::Foundation::GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let fit = (192.0 / f64::from(w.max(h))).min(1.0);
        let scaler = wic.CreateBitmapScaler().ok()?;
        scaler.Initialize(&frame, ((f64::from(w) * fit) as u32).max(1), ((f64::from(h) * fit) as u32).max(1), WICBitmapInterpolationModeFant).ok()?;
        let converter = wic.CreateFormatConverter().ok()?;
        converter.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut).ok()?;
        let bitmap = wic.CreateBitmapFromSource(&converter, WICBitmapCacheOnLoad).ok()?;
        // Thin line art in a wide empty field: only the drawn part is kept, so it fills its place.
        let (mut width, mut height) = (0u32, 0u32);
        bitmap.GetSize(&mut width, &mut height).ok()?;
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        bitmap.CopyPixels(std::ptr::null(), width * 4, &mut pixels).ok()?;
        let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
        for y in 0..height {
            for x in 0..width {
                if pixels[((y * width + x) * 4 + 3) as usize] > 16 {
                    (left, right, top, bottom) = (left.min(x), right.max(x + 1), top.min(y), bottom.max(y + 1));
                }
            }
        }
        if right > left && bottom > top {
            let clipper = wic.CreateBitmapClipper().ok()?;
            clipper.Initialize(&bitmap, &WICRect { X: left as i32, Y: top as i32, Width: (right - left) as i32, Height: (bottom - top) as i32 }).ok()?;
            return clipper.cast().ok();
        }
        bitmap.cast().ok()
    }
}

/// An installed package's folder by its family name.
fn package_folder(family: &str) -> Option<String> {
    use windows::Win32::Storage::Packaging::Appx::{GetPackagePathByFullName, GetPackagesByPackageFamily};
    let family = windows::core::HSTRING::from(family);
    let (mut count, mut length) = (0u32, 0u32);
    // SAFETY: asks the sizes, then reads the names into buffers of those sizes; the path the same way.
    unsafe {
        let _ = GetPackagesByPackageFamily(&family, &mut count, None, &mut length, None);
        if count == 0 || length == 0 {
            return None;
        }
        let mut names = vec![windows::core::PWSTR::null(); count as usize];
        let mut buffer = vec![0u16; length as usize];
        if GetPackagesByPackageFamily(&family, &mut count, Some(names.as_mut_ptr()), &mut length, Some(windows::core::PWSTR(buffer.as_mut_ptr()))).is_err() {
            return None;
        }
        let full = names.first()?;
        let mut size = 0u32;
        let _ = GetPackagePathByFullName(windows::core::PCWSTR(full.0), &mut size, None);
        let mut path = vec![0u16; size as usize];
        GetPackagePathByFullName(windows::core::PCWSTR(full.0), &mut size, Some(windows::core::PWSTR(path.as_mut_ptr()))).ok().ok()?;
        let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
        Some(String::from_utf16_lossy(&path[..end]))
    }
}

/// The model for a card: its name tells, else its words.
fn model_for(info: &BudsInfo) -> Option<&'static str> {
    otb_system::buds_watcher::buds_model_name(&info.name).or_else(|| otb_system::buds_watcher::buds_model_name(&info.detail))
}

pub struct BudsPopup {
    current: BudsInfo,
    picture: Option<(String, IWICBitmapSource)>,
    bitmap: Option<(otb_gfx::DeviceGeneration, ID2D1Bitmap)>,
    last_name: String,
    last_native: bool,
    last_shown: Option<Instant>,
    expires: Instant,
    window: isize,
    requests: Vec<BudsRequest>,
    close: bool,
}

impl Default for BudsPopup {
    fn default() -> Self {
        Self::new()
    }
}

impl BudsPopup {
    pub fn new() -> Self {
        Self {
            current: BudsInfo::default(),
            picture: None,
            bitmap: None,
            last_name: String::new(),
            last_native: false,
            last_shown: None,
            expires: Instant::now(),
            window: 0,
            requests: Vec::new(),
            close: false,
        }
    }

    /// Whether `info` is shown (`Show`): Samsung's own notice outranks the plain "connected" one for 30 s, and the
    /// plain one does not come back over a notice shown within 15 s.
    pub fn accept(&mut self, info: BudsInfo, connection: bool, visible: bool) -> bool {
        let name = normalize(&info.name);
        let since = self.last_shown.map(|t| t.elapsed());
        let within = |s: u64| since.is_some_and(|d| d < Duration::from_secs(s));
        let native = info.source.is_some();
        if connection && !native && self.last_native && name == self.last_name && within(30) {
            return false;
        }
        if !visible && !connection && name == self.last_name && self.last_native && within(15) {
            return false;
        }
        if native {
            self.last_native = true;
        } else if name != self.last_name || !within(30) {
            self.last_native = false;
        }
        self.last_name = name;
        self.last_shown = Some(Instant::now());
        let model = model_for(&info).map(str::to_owned);
        if self.picture.as_ref().map(|(m, _)| m) != model.as_ref() {
            self.picture = model.and_then(|m| model_picture(&m).map(|p| (m, p)));
            self.bitmap = None;
        }
        self.current = info;
        self.expires = Instant::now() + SHOWN_FOR;
        true
    }

    pub fn take_requests(&mut self) -> Vec<BudsRequest> {
        std::mem::take(&mut self.requests)
    }

    fn height(&self) -> f32 {
        if self.picture.is_some() { 94.0 } else { 82.0 }
    }

    fn hovered(&self) -> bool {
        use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect};
        let mut at = windows::Win32::Foundation::POINT::default();
        let mut rect = windows::Win32::Foundation::RECT::default();
        // SAFETY: plain cursor and window reads.
        unsafe { GetCursorPos(&mut at).is_ok() && GetWindowRect(HWND(self.window as *mut _), &mut rect).is_ok() && at.x >= rect.left && at.x < rect.right && at.y >= rect.top && at.y < rect.bottom }
    }
}

impl PanelContent for BudsPopup {
    fn bind(&mut self, window: HWND) {
        self.window = window.0 as isize;
    }

    fn activates(&self) -> bool {
        false
    }

    fn released(&mut self) {
        self.bitmap = None;
    }

    fn preferred(&self) -> (f32, f32) {
        (356.0, self.height())
    }

    /// The bottom middle, above the dock.
    fn position(&self, (w, h): (f32, f32), at: &Placing) -> Point {
        Point::new((at.screen.0 - w) / 2.0, at.work.bottom - 6.0 - h)
    }

    /// Padding 21 14 35 14; the picture (56) in a 74 column in the words' ink; the name (15 semibold), and under it
    /// the orange Bluetooth badge (20) with the state (12); the X (11 in a 24 key).
    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let (width, header) = (p.width, p.height);
        let (ink, muted) = (p.ink(), p.muted());
        let mut left = 21.0;
        let right = width - 35.0;
        let ours = self.bitmap.as_ref().filter(|(g, _)| *g == p.dc.generation).map(|(_, b)| b.clone());
        let bitmap = match (ours, &self.picture) {
            (Some(b), _) => Some(b),
            // SAFETY: a bitmap from the WIC picture on the live context.
            (None, Some((_, source))) => unsafe { p.dc.ctx.CreateBitmapFromWicBitmap(source, None) }.ok().and_then(|b| b.cast::<ID2D1Bitmap>().ok()),
            (None, None) => None,
        };
        let card = Rect::from_ltrb(0.0, 0.0, width, header);
        let name = self.current.name.clone();
        let detail = self.current.detail.clone();
        p.press(CARD, card, |p| {
            if let Some(bitmap) = &bitmap {
                // Grey line art as shipped; drawn in the words' ink so it reads on light and dark glass.
                let brush = p.dc.paint_cache.brush(p.dc.ctx, p.dc.generation, ink)?;
                // SAFETY: an opacity mask from the picture on the live context (aliased, as the call requires).
                unsafe {
                    let size = bitmap.GetSize();
                    let fit = 56.0 / size.width.max(size.height);
                    let (w, h) = (size.width * fit, size.height * fit);
                    let (cx, cy) = (left + 31.0, header / 2.0);
                    let to = windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: cx - w / 2.0, top: cy - h / 2.0, right: cx + w / 2.0, bottom: cy + h / 2.0 };
                    let from = windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: 0.0, top: 0.0, right: size.width, bottom: size.height };
                    p.dc.ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
                    p.dc.ctx.FillOpacityMask(bitmap, &brush, Some(&to as *const _), Some(&from as *const _));
                    p.dc.ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                }
                left += 74.0;
            }
            let top = (header - 45.0) / 2.0;
            p.label(&name, 15.0, 600, TextAlign::Leading, Rect::from_ltrb(left, top, right, top + 20.0), ink)?;
            p.circle(Point::new(left + 10.0, top + 35.0), 10.0, otb_core::Color::from_rgba8(0xFF, 0xBC, 0x66, 255))?;
            p.named("bluetooth", Point::new(left + 10.0, top + 35.0), 13.0, otb_core::Color::from_rgba8(0x16, 0x18, 0x1C, 255), None)?;
            p.label(&detail, 12.0, 400, TextAlign::Leading, Rect::from_ltrb(left + 26.0, top + 25.0, right, top + 45.0), muted)
        })?;
        if let Some(b) = bitmap {
            self.bitmap = Some((p.dc.generation, b));
        }
        let close = Rect::from_ltrb(width - 31.0, 6.0, width - 7.0, 30.0);
        p.press(CLOSE_KEY, close, |p| p.named("close", Point::new(width - 19.0, 18.0), 11.0, muted, None))
    }

    fn pressed(&mut self, id: i32) {
        if id == CARD {
            self.requests.push(match &self.current.source {
                Some(item) => BudsRequest::Open(item.clone()),
                None => BudsRequest::Bluetooth,
            });
        }
        self.close = true;
    }

    fn wants_close(&mut self) -> bool {
        std::mem::take(&mut self.close)
    }

    fn due(&self) -> Option<Instant> {
        Some(self.expires)
    }

    /// The pointer holds it 2 s at a time.
    fn time_changed(&mut self) -> bool {
        let now = Instant::now();
        if now < self.expires {
            return false;
        }
        if self.hovered() {
            self.expires = now + Duration::from_secs(2);
        } else {
            self.close = true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(app: &str, title: &str, body: &str) -> NotificationItem {
        NotificationItem { id: 1, app_id: app.into(), app_name: "Samsung Settings".into(), title: title.into(), body: body.into(), ..Default::default() }
    }

    #[test]
    fn samsungs_connected_notice_is_taken_and_a_disconnect_is_not() {
        assert!(samsung_buds_notice(&notice("SAMSUNGELECTRONICSCO.LTD.SamsungSettings_x!App", "Galaxy Buds3 Pro", "L · 80%  R · 75%")).is_some());
        assert!(samsung_buds_notice(&notice("SAMSUNGELECTRONICSCO.LTD.SamsungSettings_x!App", "Galaxy Buds3 Pro", "")).is_some(), "a bare Buds title counts");
        assert!(samsung_buds_notice(&notice("SAMSUNGELECTRONICSCO.LTD.SamsungSettings_x!App", "Galaxy Buds3 Pro", "연결 해제됨")).is_none());
        let mut other = notice("Microsoft.Teams", "Galaxy Buds3 Pro", "connected");
        other.app_name = "Teams".into();
        assert!(samsung_buds_notice(&other).is_none());
    }

    #[test]
    fn samsungs_notice_outranks_the_plain_connection() {
        let mut popup = BudsPopup::new();
        let native = BudsInfo { name: "Galaxy Buds3 Pro".into(), detail: "L 80%".into(), source: Some(notice("SamsungSettings", "Galaxy Buds3 Pro", "L 80%")) };
        assert!(popup.accept(native, false, false));
        let plain = BudsInfo { name: "Galaxy Buds3 Pro".into(), detail: "연결됨".into(), source: None };
        assert!(!popup.accept(plain, true, true), "the plain one waits 30 s after Samsung's");
        assert_eq!(normalize("LE-Galaxy Buds Pro"), "GALAXYBUDSPRO");
    }
}
