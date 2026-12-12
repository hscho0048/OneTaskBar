//! The desktop overview (`native/src/launcher/Overview.cpp`, C# DesktopOverview / VirtualDesktops): a glass sheet
//! over the pointer's monitor with a strip of virtual desktops at the top (each its last picture, else its apps'
//! icons), the chosen desktop's windows packed by their shapes with live DWM thumbnails, and 데스크톱 닫기 /
//! 이 데스크톱으로 전환 / 닫기 below. Switching, adding and closing desktops use Windows' own shortcuts, sent from a
//! worker once the modifiers are up.
//!
//! What it holds while hidden: the desktop pictures (360 px wide, about 290 KB each, uploaded to the GPU once each);
//! the thumbnails end when it hides, and the pictures, their bitmaps and the icons go with the panel's surfaces 30 s
//! later (`released`).

use std::time::Duration;

use otb_core::{Color, Point, Rect};
use otb_dock::state::AppWindow;
use otb_widgets::text::TextAlign;
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_PROPERTIES1, ID2D1Bitmap};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE, DwmQueryThumbnailSourceSize,
    DwmRegisterThumbnail, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_CONTROL, VK_LEFT, VK_LWIN, VK_MENU, VK_RETURN, VK_RIGHT, VK_RWIN, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW, WM_CLOSE};
use windows::core::{GUID, Interface, Result as WinResult};

use crate::panel::{Painter, PanelContent, Placing};

const BACK: i32 = 1;
const ADD: i32 = 2;
const PREVIOUS: i32 = 3;
const NEXT: i32 = 4;
const DISMISS: i32 = 5;
const SWITCH: i32 = 6;
const REMOVE: i32 = 7;
const DESKTOP: i32 = 100;
const CARD: i32 = 400;
const CLOSE: i32 = 600;
/// Windows on one page of cards.
const PER_PAGE: usize = 12;
/// The shell hook's message (`RegisterShellHookWindow`): window created (1) and destroyed (2) arrive through it.
pub(crate) fn shell_message() -> u32 {
    use std::sync::OnceLock;
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    // SAFETY: registers (or finds) a named window message.
    *MESSAGE.get_or_init(|| unsafe { windows::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW(windows::core::w!("SHELLHOOK")) })
}

const ROOT: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops";

#[derive(Debug, Clone, Default)]
struct Desktop {
    id: GUID,
    name: String,
    windows: Vec<AppWindow>,
}

/// A desktop's last picture (BGRA, opaque) and its bitmap once uploaded.
struct Picture {
    id: GUID,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    bitmap: Option<(otb_gfx::DeviceGeneration, ID2D1Bitmap)>,
}

/// A window's card: its box, the thumbnail's place, the close key and the window's index on the desktop.
struct Card {
    thumbnail: isize,
    rect: Rect,
    image: Rect,
    close: Rect,
    window: usize,
}

/// What the overview asks of the owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverviewRequest {}

/// A placed card (`DesktopPacking`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Slot {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

/// Rows of cards that keep their windows' shapes, at the biggest row height that fits; a nearly full row is
/// stretched so its edges line up; the whole is centred in the height.
fn pack(aspects: &[f32], width: f32, height: f32) -> Vec<Slot> {
    const SIDE: f32 = 18.0;
    const VERTICAL: f32 = 48.0;
    const GAP: f32 = 18.0;
    const STRETCH: f32 = 1.35;
    let mut slots = vec![Slot { x: 0.0, y: 0.0, w: 0.0, h: 0.0 }; aspects.len()];
    if aspects.is_empty() {
        return slots;
    }
    let widest = aspects.iter().copied().fold(0.0f32, f32::max);
    let ceiling = 560.0f32.min(((width - SIDE) / widest.max(0.3)).max(40.0));
    let mut row = ceiling;
    while row >= 40.0 {
        let mut rows: Vec<Vec<usize>> = vec![Vec::new()];
        let mut used = 0.0;
        for (i, aspect) in aspects.iter().enumerate() {
            let w = row * aspect + SIDE;
            if rows.last().is_some_and(|r| !r.is_empty()) && used + GAP + w > width {
                rows.push(Vec::new());
                used = 0.0;
            }
            let last = rows.last_mut().expect("a row");
            used += if last.is_empty() { 0.0 } else { GAP } + w;
            last.push(i);
        }
        let mut y = 0.0;
        for (r, items) in rows.iter().enumerate() {
            let gaps = GAP * (items.len() - 1) as f32;
            let preview: f32 = items.iter().map(|&i| row * aspects[i]).sum();
            let sum = gaps + preview + SIDE * items.len() as f32;
            let scale = if rows.len() > 1 && (r + 1 < rows.len() || sum >= width * 0.6) {
                ((width - gaps - SIDE * items.len() as f32) / preview).clamp(1.0, STRETCH)
            } else {
                1.0
            };
            let mut x = ((width - (preview * scale + SIDE * items.len() as f32 + gaps)) / 2.0).max(0.0);
            let tall = row * scale + VERTICAL;
            for &i in items {
                let w = row * aspects[i] * scale + SIDE;
                slots[i] = Slot { x, y, w, h: tall };
                x += w + GAP;
            }
            y += tall + GAP;
        }
        if y - GAP <= height {
            break;
        }
        row -= 4.0;
    }
    let bottom = slots.iter().map(|s| s.y + s.h).fold(0.0f32, f32::max);
    let shift = ((height - bottom) / 2.0).max(0.0);
    for slot in &mut slots {
        slot.y += shift;
    }
    slots
}

/// The registry's list of 16-byte desktop ids (`VirtualDesktops.Decode`).
fn decode(data: &[u8]) -> Vec<GUID> {
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Vec::new();
    }
    data.chunks_exact(16)
        .map(|c| GUID::from_values(u32::from_le_bytes([c[0], c[1], c[2], c[3]]), u16::from_le_bytes([c[4], c[5]]), u16::from_le_bytes([c[6], c[7]]), c[8..16].try_into().expect("8 bytes")))
        .filter(|id| *id != GUID::zeroed())
        .collect()
}

fn binary(key: &str, name: &str) -> Vec<u8> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RegGetValueW};
    let (key, name) = (windows::core::HSTRING::from(key), windows::core::HSTRING::from(name));
    let mut size = 0u32;
    // SAFETY: asks the size, then reads into a buffer of that size.
    unsafe {
        if RegGetValueW(HKEY_CURRENT_USER, &key, &name, RRF_RT_REG_BINARY, None, None, Some(&mut size)).is_err() || size == 0 || size > 16 * 256 {
            return Vec::new();
        }
        let mut data = vec![0u8; size as usize];
        if RegGetValueW(HKEY_CURRENT_USER, &key, &name, RRF_RT_REG_BINARY, None, Some(data.as_mut_ptr().cast()), Some(&mut size)).is_err() {
            return Vec::new();
        }
        data.truncate(size as usize);
        data
    }
}

fn current_desktop() -> GUID {
    let ids = decode(&binary(ROOT, "CurrentVirtualDesktop"));
    if ids.len() == 1 { ids[0] } else { GUID::zeroed() }
}

/// The desktop's own name, else "데스크톱 N".
fn desktop_name(id: GUID, number: usize) -> String {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    let key = windows::core::HSTRING::from(format!(r"{ROOT}\Desktops\{{{id:?}}}"));
    let mut name = [0u16; 128];
    let mut size = (name.len() * 2) as u32;
    // SAFETY: reads a string into a sized buffer.
    let read = unsafe { RegGetValueW(HKEY_CURRENT_USER, &key, windows::core::w!("Name"), RRF_RT_REG_SZ, None, Some(name.as_mut_ptr().cast()), Some(&mut size)) };
    let length = name.iter().position(|&c| c == 0).unwrap_or(0);
    if read.is_ok() && length > 0 {
        return String::from_utf16_lossy(&name[..length]);
    }
    otb_i18n::t(&format!("데스크톱 {number}"))
}

/// A card follows its window's client shape (`AspectOf`).
fn aspect_of(window: HWND) -> f32 {
    use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsIconic};
    let mut client = RECT::default();
    // SAFETY: plain window queries.
    let shaped = unsafe { !IsIconic(window).as_bool() && GetClientRect(window, &mut client).is_ok() };
    if shaped && client.right > 40 && client.bottom > 40 { (client.right as f32 / client.bottom as f32).clamp(0.45, 2.6) } else { 1.6 }
}

/// A 360 wide copy of the monitor, for the desktop in front.
fn capture(area: RECT) -> Option<(u32, u32, Vec<u8>)> {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, HALFTONE, ReleaseDC, SRCCOPY,
        SelectObject, SetStretchBltMode, StretchBlt,
    };
    const WIDTH: i32 = 360;
    let (w, h) = (area.right - area.left, area.bottom - area.top);
    if w < 64 || h < 64 {
        return None;
    }
    let tall = ((f64::from(WIDTH) * f64::from(h) / f64::from(w)).round() as i32).max(1);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: WIDTH, biHeight: -tall, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
        ..Default::default()
    };
    // SAFETY: a DIB section the size asked, selected into a memory DC; every GDI object is freed.
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut result = None;
        if let Ok(bitmap) = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(memory, bitmap.into());
            SetStretchBltMode(memory, HALFTONE);
            if StretchBlt(memory, 0, 0, WIDTH, tall, Some(screen), area.left, area.top, w, h, SRCCOPY).as_bool() && !bits.is_null() {
                let _ = GdiFlush();
                let mut pixels = std::slice::from_raw_parts(bits.cast::<u8>(), (WIDTH * tall * 4) as usize).to_vec();
                for alpha in pixels.iter_mut().skip(3).step_by(4) {
                    *alpha = 255;
                }
                result = Some((WIDTH as u32, tall as u32, pixels));
            }
            SelectObject(memory, old);
            let _ = DeleteObject(bitmap.into());
        }
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        result
    }
}

pub struct Overview {
    window: isize,
    desktops: Vec<Desktop>,
    pictures: Vec<Picture>,
    cards: Vec<Card>,
    icons: otb_dock::paint::DockIcons,
    selected: usize,
    page_start: usize,
    /// What the cards were last made for: (desktop, page, width, height).
    arranged: Option<(usize, usize, i32, i32)>,
    /// The shell hook is on (only while it shows: a hidden sheet takes no window news).
    hooked: bool,
    /// Previews: shows without giving commands or closing windows.
    probing: bool,
    close: bool,
}

impl Default for Overview {
    fn default() -> Self {
        Self::new()
    }
}

impl Overview {
    pub fn new() -> Self {
        Self {
            window: 0,
            desktops: Vec::new(),
            pictures: Vec::new(),
            cards: Vec::new(),
            icons: otb_dock::paint::DockIcons::with_capacity(48),
            selected: 0,
            page_start: 0,
            arranged: None,
            hooked: false,
            probing: false,
            close: false,
        }
    }

    /// Previews: commands only close the sheet.
    pub fn set_probing(&mut self, probing: bool) {
        self.probing = probing;
    }

    /// The desktops and their windows (`Read`): the registry's list, each window placed by Windows' desktop manager
    /// (without it everything shown is on the one desktop).
    fn read(&mut self) {
        use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
        use windows::Win32::UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager};
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        self.desktops.clear();
        let mut current = current_desktop();
        for id in decode(&binary(ROOT, "VirtualDesktopIDs")) {
            let number = self.desktops.len() + 1;
            self.desktops.push(Desktop { id, name: desktop_name(id, number), windows: Vec::new() });
        }
        // SAFETY: the shell's documented desktop manager, made on this (COM) thread.
        let manager: Option<IVirtualDesktopManager> = unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_INPROC_SERVER) }.ok();
        let desktop_of = |window: HWND| {
            // SAFETY: a query on the manager.
            manager.as_ref().and_then(|m| unsafe { m.GetWindowDesktopId(window) }.ok()).filter(|id| *id != GUID::zeroed())
        };
        if current == GUID::zeroed() {
            // SAFETY: plain window query.
            current = desktop_of(unsafe { GetForegroundWindow() }).unwrap_or_default();
        }
        if self.desktops.is_empty() {
            self.desktops.push(Desktop { id: current, name: otb_i18n::t("데스크톱 1"), windows: Vec::new() });
        }
        for window in otb_dock::app_windows::list_app_windows(true) {
            let Some(id) = desktop_of(HWND(window.handle as *mut _)) else {
                if manager.is_none() && self.desktops.len() == 1 {
                    self.desktops[0].windows.push(window);
                }
                continue;
            };
            let at = match self.desktops.iter().position(|d| d.id == id) {
                Some(at) => at,
                None => {
                    let number = self.desktops.len() + 1;
                    self.desktops.push(Desktop { id, name: otb_i18n::t(&format!("데스크톱 {number}")), windows: Vec::new() });
                    self.desktops.len() - 1
                }
            };
            self.desktops[at].windows.push(window);
        }
        self.selected = self.desktops.iter().position(|d| d.id == current).unwrap_or(0);
        self.page_start = 0;
        // Pictures of desktops that are gone are dropped.
        let desktops = &self.desktops;
        self.pictures.retain(|p| desktops.iter().any(|d| d.id == p.id));
    }

    fn release_cards(&mut self) {
        for card in self.cards.drain(..) {
            if card.thumbnail != 0 {
                // SAFETY: a thumbnail registered by this sheet.
                let _ = unsafe { DwmUnregisterThumbnail(card.thumbnail) };
            }
        }
        self.arranged = None;
    }

    /// The cards of the chosen desktop's page and their thumbnails: the workspace under a 132 header, with margins
    /// 28/18/28/24, a 48 footer and a 30 caption.
    fn arrange(&mut self, width: f32, height: f32, scale: f32) {
        self.release_cards();
        let Some(desktop) = self.desktops.get_mut(self.selected) else { return };
        // SAFETY: plain window query.
        desktop.windows.retain(|w| unsafe { IsWindow(Some(HWND(w.handle as *mut _))) }.as_bool());
        if self.page_start >= desktop.windows.len() {
            self.page_start = desktop.windows.len().saturating_sub(1) / PER_PAGE * PER_PAGE;
        }
        self.arranged = Some((self.selected, self.page_start, width as i32, height as i32));
        let (left, top) = (28.0 + 16.0, 18.0 + 132.0 + 8.0 + 16.0);
        let (w, h) = (width - 56.0 - 32.0, height - 18.0 - 24.0 - 132.0 - 48.0 - 20.0 - 32.0 - 42.0);
        let shown: Vec<usize> = (self.page_start..desktop.windows.len().min(self.page_start + PER_PAGE)).collect();
        if w < 50.0 || h < 40.0 {
            return;
        }
        let aspects: Vec<f32> = shown.iter().map(|&i| aspect_of(HWND(desktop.windows[i].handle as *mut _))).collect();
        let host = HWND(self.window as *mut _);
        for (slot, &index) in pack(&aspects, w, h).iter().zip(&shown) {
            let rect = Rect::from_ltrb(left + slot.x, top + 30.0 + slot.y, left + slot.x + slot.w, top + 30.0 + slot.y + slot.h);
            let source = HWND(desktop.windows[index].handle as *mut _);
            // SAFETY: a thumbnail of a live window into this sheet's window; unregistered in `release_cards`.
            let thumbnail = unsafe { DwmRegisterThumbnail(host, source) }.unwrap_or(0);
            let image = Rect::from_ltrb(rect.left + 9.0, rect.top + 39.0, rect.right - 9.0, rect.bottom - 9.0);
            if thumbnail != 0 {
                place_thumbnail(thumbnail, image, scale);
            }
            let close = Rect::from_ltrb(rect.right - 33.0, rect.top + 12.0, rect.right - 9.0, rect.top + 36.0);
            self.cards.push(Card { thumbnail, rect, image, close, window: index });
        }
    }

    fn select(&mut self, index: usize) {
        if index < self.desktops.len() && index != self.selected {
            (self.selected, self.page_start) = (index, 0);
            self.arranged = None;
        }
    }

    fn change_page(&mut self, forward: bool) -> bool {
        let Some(desktop) = self.desktops.get(self.selected) else { return false };
        let last = desktop.windows.len().saturating_sub(1) / PER_PAGE * PER_PAGE;
        let next = if forward { (self.page_start + PER_PAGE).min(last) } else { self.page_start.saturating_sub(PER_PAGE) };
        let moved = next != self.page_start;
        if moved {
            self.page_start = next;
            self.arranged = None;
        }
        moved
    }

    /// `SystemPanels.DesktopCommand`: 0 switch (then bring `window` forward), 1 a new desktop, 2 close the chosen one.
    /// The sheet closes; a worker waits out held modifiers, steps to the desktop, then gives the command.
    fn execute(&mut self, operation: u8, window: Option<isize>) {
        let Some(target) = self.desktops.get(self.selected).map(|d| d.id) else { return };
        let single = self.desktops.len() == 1;
        self.close = true;
        if self.probing {
            return;
        }
        let spawned = std::thread::Builder::new().name("overview-command".into()).spawn(move || {
            use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
            use otb_shell::start_key_hook::desktop_chord;
            std::thread::sleep(Duration::from_millis(200));
            // SAFETY: plain key-state reads.
            let held = || [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN].iter().any(|k| unsafe { GetAsyncKeyState(i32::from(k.0)) } as u16 & 0x8000 != 0);
            for _ in 0..50 {
                if !held() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if held() {
                return;
            }
            if operation == 1 {
                desktop_chord(u32::from(b'D'));
                return;
            }
            let order = decode(&binary(ROOT, "VirtualDesktopIDs"));
            let now = current_desktop();
            let (mut a, mut b) = (order.iter().position(|id| *id == now), order.iter().position(|id| *id == target));
            if a.is_none() || b.is_none() {
                if !(operation == 0 && single) {
                    return;
                }
                (a, b) = (Some(0), Some(0));
            }
            let (a, b) = (a.unwrap_or(0), b.unwrap_or(0));
            for _ in 0..a.abs_diff(b) {
                if !desktop_chord(u32::from(if b < a { VK_LEFT.0 } else { VK_RIGHT.0 })) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(140));
            }
            if operation == 2 {
                desktop_chord(0x73); // F4
            } else if let Some(window) = window {
                otb_dock::actions::activate_window(HWND(window as *mut _));
            }
        });
        if let Err(e) = spawned {
            tracing::warn!("overview command thread: {e}");
        }
    }

    /// The picture's bitmap on this device, uploaded once.
    fn picture_bitmap(picture: &mut Picture, p: &Painter<'_, '_>) -> Option<ID2D1Bitmap> {
        if let Some((generation, bitmap)) = &picture.bitmap
            && *generation == p.dc.generation
        {
            return Some(bitmap.clone());
        }
        let properties = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        // SAFETY: the pixels hold width x height BGRA rows of width x 4 bytes.
        let bitmap = unsafe { p.dc.ctx.CreateBitmap(D2D_SIZE_U { width: picture.width, height: picture.height }, Some(picture.pixels.as_ptr().cast()), picture.width * 4, &properties) }.ok()?.cast::<ID2D1Bitmap>().ok()?;
        picture.bitmap = Some((p.dc.generation, bitmap.clone()));
        Some(bitmap)
    }

    fn icon(&mut self, p: &mut Painter<'_, '_>, window: &AppWindow, rect: Rect) {
        let source = if window.app_id.is_empty() { window.executable.clone() } else { format!("shell:AppsFolder\\{}", window.app_id) };
        let key = if window.app_id.is_empty() { window.executable.to_lowercase() } else { window.app_id.to_lowercase() };
        let pixels = (rect.width() * p.scale()).round() as u32;
        if let Some(bitmap) = self.icons.bitmap_for(&p.dc, &key, || source, pixels) {
            p.bitmap(&bitmap, rect);
        }
    }

    /// The strip of desktops between the back and add keys, scrolled to keep the chosen one in view.
    fn draw_strip(&mut self, p: &mut Painter<'_, '_>, middle: f32, ink: Color) -> WinResult<()> {
        let (strip_left, strip_right) = (28.0 + 64.0, p.width - 28.0 - 64.0);
        let widths: Vec<f32> = self
            .desktops
            .iter()
            .map(|d| self.pictures.iter().find(|pic| pic.id == d.id).map_or(152.0, |pic| (86.0 * pic.width as f32 / pic.height as f32).round()) + 14.0)
            .collect();
        let total: f32 = widths.iter().map(|w| w + 8.0).sum();
        let visible = strip_right - strip_left;
        let mut x = if total <= visible { strip_left + (visible - total) / 2.0 } else { strip_left };
        if total > visible {
            let before: f32 = widths[..self.selected].iter().map(|w| w + 8.0).sum();
            x -= (before + widths[self.selected] / 2.0 - visible / 2.0).clamp(0.0, total - visible);
        }
        let clip = Rect::from_ltrb(strip_left, 0.0, strip_right, 18.0 + 132.0 + 20.0);
        p.clipped(clip, |p| {
            for (i, &w) in widths.iter().enumerate() {
                let r = Rect::from_ltrb(x + 4.0, middle - 59.0, x + 4.0 + w, middle + 59.0);
                x += w + 8.0;
                if r.right < strip_left || r.left > strip_right {
                    continue;
                }
                let chosen = i == self.selected;
                let id = self.desktops[i].id;
                let windows: Vec<AppWindow> = self.desktops[i].windows.iter().take(3).cloned().collect();
                let name = self.desktops[i].name.clone();
                let bitmap = self.pictures.iter_mut().find(|pic| pic.id == id).and_then(|pic| Self::picture_bitmap(pic, p));
                p.press(DESKTOP + i as i32, r, |p| {
                    p.fill(r, 18.0, Color::from_rgba8(255, 255, 255, if chosen { 0x42 } else { 0x12 }))?;
                    if chosen {
                        p.outline(Rect::from_ltrb(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5), 17.5, 1.0, Color::from_rgba8(255, 255, 255, 0xB0))?;
                    }
                    let image = Rect::from_ltrb(r.left + 7.0, r.top + 7.0, r.right - 7.0, r.top + 93.0);
                    p.fill(image, 10.0, Color::from_rgba8(0x86, 0x97, 0x9C, 0x25))?;
                    if let Some(bitmap) = &bitmap {
                        p.cover(bitmap, image, 10.0)?;
                    }
                    p.label(&name, 10.0, 400, TextAlign::Center, Rect::from_ltrb(r.left, r.top + 97.0, r.right, r.top + 112.0), ink)
                })?;
                if bitmap.is_none() {
                    // A desktop not yet seen in front shows its apps instead.
                    let image = Rect::from_ltrb(r.left + 7.0, r.top + 7.0, r.right - 7.0, r.top + 93.0);
                    let start = (image.left + image.right) / 2.0 - windows.len() as f32 * 34.0 / 2.0;
                    let y = (image.top + image.bottom) / 2.0 - 13.0;
                    for (n, window) in windows.iter().enumerate() {
                        let at = start + n as f32 * 34.0 + 4.0;
                        self.icon(p, window, Rect::from_ltrb(at, y, at + 26.0, y + 26.0));
                    }
                }
            }
            Ok(())
        })
    }
}

/// The thumbnail fitted into `image` (DIPs) in the sheet's pixels, from the source's client area.
pub(crate) fn place_thumbnail(thumbnail: isize, image: Rect, scale: f32) {
    // SAFETY: a live thumbnail; the properties are plain values.
    unsafe {
        let Ok(size) = DwmQueryThumbnailSourceSize(thumbnail) else { return };
        if size.cx <= 0 || size.cy <= 0 {
            return;
        }
        let (w, h) = (image.width(), image.height());
        let factor = (w / size.cx as f32).min(h / size.cy as f32);
        let (fw, fh) = (size.cx as f32 * factor, size.cy as f32 * factor);
        let px = |v: f32| (v * scale).round() as i32;
        let properties = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: RECT { left: px(image.left + (w - fw) / 2.0), top: px(image.top + (h - fh) / 2.0), right: px(image.left + (w + fw) / 2.0), bottom: px(image.top + (h + fh) / 2.0) },
            opacity: 255,
            fVisible: true.into(),
            fSourceClientAreaOnly: true.into(),
            ..Default::default()
        };
        let _ = DwmUpdateThumbnailProperties(thumbnail, &properties);
    }
}

impl PanelContent for Overview {
    fn bind(&mut self, window: HWND) {
        self.window = window.0 as isize;
        self.icons.set_wake(window);
    }

    fn covers_monitor(&self) -> bool {
        true
    }

    /// The current desktop's picture is taken before the sheet covers it.
    fn load(&mut self) {
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
        self.close = false;
        let mut cursor = windows::Win32::Foundation::POINT::default();
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: plain cursor and monitor queries.
        unsafe {
            let _ = GetCursorPos(&mut cursor);
            let _ = GetMonitorInfoW(MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY), &mut info);
        }
        // The desktop in front as `read` found it (the registry names none while there is only one).
        self.read();
        // Windows that open or close while it shows reach it as shell notices (C++ looked every 700 ms).
        // SAFETY: the sheet's own window; undone in `left`.
        self.hooked = unsafe { windows::Win32::UI::WindowsAndMessaging::RegisterShellHookWindow(HWND(self.window as *mut _)) }.as_bool();
        let front = self.desktops.get(self.selected).map(|d| d.id).unwrap_or_default();
        if front != GUID::zeroed()
            && let Some((width, height, pixels)) = capture(info.rcMonitor)
        {
            self.pictures.retain(|p| p.id != front);
            self.pictures.push(Picture { id: front, width, height, pixels, bitmap: None });
        }
    }

    fn left(&mut self) {
        self.release_cards();
        if std::mem::take(&mut self.hooked) {
            // SAFETY: undoes the registration made in `load`.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DeregisterShellHookWindow(HWND(self.window as *mut _)) };
        }
    }

    fn released(&mut self) {
        self.pictures.clear();
        self.desktops.clear();
        self.icons = otb_dock::paint::DockIcons::with_capacity(48);
    }

    fn preferred(&self) -> (f32, f32) {
        (f32::MAX, f32::MAX)
    }

    fn position(&self, _size: (f32, f32), _at: &Placing) -> Point {
        Point::new(0.0, 0.0)
    }

    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let (width, height, scale) = (p.width, p.height, p.scale());
        if self.arranged != Some((self.selected, self.page_start, width as i32, height as i32)) {
            self.arrange(width, height, scale);
        }
        let ink = p.ink();
        let dim = ink.with_alpha(0.4);
        let Some(page) = self.desktops.get(self.selected).cloned() else { return Ok(()) };
        // Header: previous, the desktops, a new desktop.
        let middle = 18.0 + 66.0;
        let back = Rect::from_ltrb(40.0, middle - 20.0, 80.0, middle + 20.0);
        let has_back = self.selected > 0;
        p.press(if has_back { BACK } else { -BACK }, back, |p| {
            p.circle(Point::new(60.0, middle), 20.0, otb_theme::wash_color(p.look, if has_back { 0.18 } else { 0.07 }))?;
            p.named("back", Point::new(60.0, middle), 18.0, if has_back { ink } else { dim }, None)
        })?;
        let add = Rect::from_ltrb(width - 80.0, middle - 20.0, width - 40.0, middle + 20.0);
        p.press(ADD, add, |p| {
            p.circle(Point::new(width - 60.0, middle), 20.0, otb_theme::wash_color(p.look, 0.18))?;
            p.label("+", 25.0, 400, TextAlign::Center, Rect::from_ltrb(add.left, add.top - 2.0, add.right, add.bottom - 2.0), ink)
        })?;
        self.draw_strip(p, middle, ink)?;
        // The workspace: caption, the window pages, the cards.
        let (left, top) = (28.0 + 16.0, 18.0 + 132.0 + 8.0 + 16.0);
        let count = page.windows.len();
        p.label(&otb_i18n::t(&format!("{} · {count}개 창", page.name)), 13.0, 400, TextAlign::Leading, Rect::from_ltrb(left, top, width / 2.0, top + 20.0), ink)?;
        if count > PER_PAGE {
            let previous = Rect::from_ltrb(width - left - 66.0, top - 4.0, width - left - 36.0, top + 26.0);
            let next = Rect::from_ltrb(width - left - 30.0, top - 4.0, width - left, top + 26.0);
            for (id, r, glyph, enabled) in [(PREVIOUS, previous, "back", self.page_start > 0), (NEXT, next, "chevron", self.page_start + PER_PAGE < count)] {
                p.press(if enabled { id } else { -id }, r, |p| {
                    p.circle(Point::new(r.left + 15.0, top + 11.0), 15.0, otb_theme::wash_color(p.look, if enabled { 0.18 } else { 0.07 }))?;
                    p.named(glyph, Point::new(r.left + 15.0, top + 11.0), 14.0, if enabled { ink } else { dim }, None)
                })?;
            }
        }
        if count == 0 {
            p.label(&otb_i18n::t("열려 있는 창이 없습니다"), 16.0, 400, TextAlign::Center, Rect::from_ltrb(0.0, height / 2.0 - 12.0, width, height / 2.0 + 30.0), ink)?;
        }
        let cards: Vec<(Rect, Rect, Rect, usize, bool)> = self.cards.iter().map(|c| (c.rect, c.image, c.close, c.window, c.thumbnail != 0)).collect();
        for (i, (rect, image, close, window, live)) in cards.into_iter().enumerate() {
            let Some(item) = page.windows.get(window) else { continue };
            p.press(CARD + i as i32, rect, |p| {
                p.film(rect, 18.0)?;
                p.label(&item.title, 11.0, 400, TextAlign::Leading, Rect::from_ltrb(rect.left + 33.0, rect.top + 9.0, rect.right - 37.0, rect.top + 39.0), ink)?;
                p.fill(image, 12.0, Color::from_rgba8(0, 0, 0, 0x23))
            })?;
            self.icon(p, item, Rect::from_ltrb(rect.left + 9.0, rect.top + 14.0, rect.left + 28.0, rect.top + 33.0));
            p.press(CLOSE + i as i32, close, |p| p.named("close", Point::new((close.left + close.right) / 2.0, (close.top + close.bottom) / 2.0), 12.0, ink, None))?;
            if !live {
                let (cx, cy) = ((image.left + image.right) / 2.0, (image.top + image.bottom) / 2.0);
                self.icon(p, item, Rect::from_ltrb(cx - 19.0, cy - 19.0, cx + 19.0, cy + 19.0));
            }
        }
        // Footer: close the desktop, switch, close.
        let low = height - 24.0 - 40.0;
        let actions = [(REMOVE, "데스크톱 닫기", self.desktops.len() > 1), (SWITCH, "이 데스크톱으로 전환", true), (DISMISS, "닫기", true)];
        for (id, text, enabled) in actions {
            let text = otb_i18n::t(text);
            let w = p.text_width(&text, 13.0, 400) + 36.0;
            let x0 = match id {
                REMOVE => 28.0,
                SWITCH => width / 2.0 - w / 2.0,
                _ => width - 28.0 - w,
            };
            let r = Rect::from_ltrb(x0, low, x0 + w, low + 36.0);
            p.press(if enabled { id } else { -id }, r, |p| {
                p.card(r, 18.0)?;
                p.label(&text, 13.0, 400, TextAlign::Center, r, if enabled { ink } else { dim })
            })?;
        }
        Ok(())
    }

    fn key(&mut self, vk: u16) -> bool {
        match vk {
            v if v == VK_LEFT.0 => self.select(self.selected.saturating_sub(1)),
            v if v == VK_RIGHT.0 => self.select(self.selected + 1),
            v if v == VK_RETURN.0 => self.execute(0, None),
            _ => return false,
        }
        true
    }

    fn wheel(&mut self, delta: i16, _at: Point) -> bool {
        self.change_page(delta < 0)
    }

    fn pressed(&mut self, id: i32) {
        match id {
            BACK => self.select(self.selected.saturating_sub(1)),
            ADD => self.execute(1, None),
            PREVIOUS => {
                self.change_page(false);
            }
            NEXT => {
                self.change_page(true);
            }
            DISMISS => self.close = true,
            SWITCH => self.execute(0, None),
            REMOVE => self.execute(2, None),
            CLOSE.. => {
                let Some(card) = self.cards.get((id - CLOSE) as usize) else { return };
                let window = card.window;
                if let Some(desktop) = self.desktops.get_mut(self.selected)
                    && window < desktop.windows.len()
                {
                    let handle = desktop.windows.remove(window).handle;
                    if !self.probing {
                        // ponytail: a plain WM_CLOSE (as the dock's preview); C++ asks the admin helper for an elevated window.
                        // SAFETY: a stale window only makes the post fail.
                        let _ = unsafe { PostMessageW(Some(HWND(handle as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                    }
                    self.arranged = None;
                }
            }
            CARD.. => {
                let handle = self.cards.get((id - CARD) as usize).and_then(|c| self.desktops.get(self.selected)?.windows.get(c.window)).map(|w| w.handle as isize);
                if let Some(handle) = handle {
                    self.execute(0, Some(handle));
                }
            }
            // A second click on the chosen desktop switches to it.
            DESKTOP.. => {
                let index = (id - DESKTOP) as usize;
                if index == self.selected {
                    self.execute(0, None);
                } else {
                    self.select(index);
                }
            }
            _ => {}
        }
    }

    fn wants_close(&mut self) -> bool {
        std::mem::take(&mut self.close)
    }

    fn extra_message(&self) -> u32 {
        shell_message()
    }

    /// A window opened (the desktops are read again, the chosen one kept) or closed (it leaves its card).
    fn extra(&mut self, w: usize, l: isize) -> bool {
        const CREATED: usize = 1;
        const DESTROYED: usize = 2;
        match w & 0x7FFF {
            DESTROYED => {
                let mut gone = false;
                for desktop in &mut self.desktops {
                    let before = desktop.windows.len();
                    desktop.windows.retain(|item| item.handle as isize != l);
                    gone |= desktop.windows.len() != before;
                }
                if gone {
                    self.arranged = None;
                }
                gone
            }
            CREATED => {
                let chosen = self.desktops.get(self.selected).map(|d| d.id);
                self.read();
                if let Some(at) = chosen.and_then(|id| self.desktops.iter().position(|d| d.id == id)) {
                    self.selected = at;
                }
                self.arranged = None;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_keep_their_shapes_and_fit() {
        let slots = pack(&[1.6, 1.6, 0.5, 2.6, 1.0], 1200.0, 600.0);
        assert!(slots.iter().all(|s| s.x >= 0.0 && s.x + s.w <= 1200.0 + 0.5 && s.y >= 0.0 && s.y + s.h <= 600.0 + 0.5));
        // Shapes survive: the preview width over its height follows the aspect.
        let preview = |s: &Slot| (s.w - 18.0) / (s.h - 48.0);
        assert!((preview(&slots[0]) / preview(&slots[3]) - 1.6 / 2.6).abs() < 0.05);
        assert!(pack(&[], 100.0, 100.0).is_empty());
        let one = pack(&[1.6], 1200.0, 600.0);
        assert!((one[0].x + one[0].w / 2.0 - 600.0).abs() < 1.0, "a single card is centred");
    }

    #[test]
    fn desktop_ids_decode_from_the_registry_bytes() {
        let id = GUID::from_u128(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&id.data1.to_le_bytes());
        bytes.extend_from_slice(&id.data2.to_le_bytes());
        bytes.extend_from_slice(&id.data3.to_le_bytes());
        bytes.extend_from_slice(&id.data4);
        bytes.extend_from_slice(&[0; 16]);
        assert_eq!(decode(&bytes), vec![id], "the empty id is left out");
        assert!(decode(&bytes[..20]).is_empty(), "a broken list reads as none");
    }
}
