//! The monitors as the widgets see them (`native/src/desktop/WidgetScreens.cpp`, C# MonitorIdentity): saved places are
//! DIPs from the corner of a monitor's work area, and a monitor is named by its display interface path ("id:...",
//! which tells two identical monitors apart) or, in older saves, by its device name.

use windows::Win32::Foundation::{LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW};
use windows::core::BOOL;

/// One monitor.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WidgetScreen {
    /// "id:" and the display's interface path, as C# saves it.
    pub id: String,
    /// The display name, which saves from before identities hold.
    pub device: String,
    pub bounds: RECT,
    pub work: RECT,
    pub scale: f32,
    /// The work area in DIPs.
    pub width: f32,
    pub height: f32,
}

fn wide(text: &[u16]) -> String {
    let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..end])
}

/// The connected monitors, the primary one first.
pub fn read() -> Vec<WidgetScreen> {
    unsafe extern "system" fn each(monitor: HMONITOR, _dc: HDC, _area: *mut RECT, context: LPARAM) -> BOOL {
        use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
        // SAFETY: `context` is the vector passed below, alive for the call; the queries fill sized blocks.
        unsafe {
            let screens = &mut *(context.0 as *mut Vec<WidgetScreen>);
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if !GetMonitorInfoW(monitor, &mut info.monitorInfo).as_bool() {
                return true.into();
            }
            let device = wide(&info.szDevice);
            let mut id = format!("id:{device}");
            let mut display = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
            // The interface path includes the connector, so two identical monitors differ.
            let name = windows::core::HSTRING::from(device.as_str());
            if EnumDisplayDevicesW(&name, 0, &mut display, 1).as_bool() && display.DeviceID[0] != 0 {
                id = format!("id:{}", wide(&display.DeviceID));
            }
            let (mut x, mut y) = (96u32, 96u32);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
            let scale = x as f32 / 96.0;
            let work = info.monitorInfo.rcWork;
            let screen = WidgetScreen {
                id,
                device,
                bounds: info.monitorInfo.rcMonitor,
                work,
                scale,
                width: (work.right - work.left) as f32 / scale,
                height: (work.bottom - work.top) as f32 / scale,
            };
            if info.monitorInfo.dwFlags & 1 != 0 {
                screens.insert(0, screen);
            } else {
                screens.push(screen);
            }
        }
        true.into()
    }
    let mut screens: Vec<WidgetScreen> = Vec::new();
    // SAFETY: the callback only touches the vector, which outlives the call.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut screens as *mut _ as isize)) };
    screens
}

/// The monitor a saved "Monitor" value names (empty: the primary), `None` when it is not connected now.
pub fn find(screens: &[WidgetScreen], saved: &str) -> Option<usize> {
    if saved.is_empty() {
        return (!screens.is_empty()).then_some(0);
    }
    let identity = saved.starts_with("id:");
    screens.iter().position(|s| (if identity { &s.id } else { &s.device }).eq_ignore_ascii_case(saved))
}

/// The monitor at a screen point (the nearest one outside them all).
pub fn at(screens: &[WidgetScreen], point: POINT) -> usize {
    let distance = |r: &RECT| (r.left - point.x).max(0).max(point.x - (r.right - 1)) + (r.top - point.y).max(0).max(point.y - (r.bottom - 1));
    screens.iter().enumerate().min_by_key(|(_, s)| distance(&s.bounds)).map_or(0, |(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(id: &str, device: &str, left: i32) -> WidgetScreen {
        WidgetScreen { id: id.into(), device: device.into(), bounds: RECT { left, top: 0, right: left + 100, bottom: 100 }, scale: 1.0, ..Default::default() }
    }

    #[test]
    fn saved_monitors_are_found_by_identity_or_device() {
        let screens = vec![screen("id:A", "\\\\.\\DISPLAY1", 0), screen("id:B", "\\\\.\\DISPLAY2", 100)];
        assert_eq!(find(&screens, ""), Some(0));
        assert_eq!(find(&screens, "id:b"), Some(1));
        assert_eq!(find(&screens, "\\\\.\\DISPLAY2"), Some(1));
        assert_eq!(find(&screens, "id:C"), None);
        assert_eq!(at(&screens, POINT { x: 150, y: 50 }), 1);
        assert_eq!(at(&screens, POINT { x: 500, y: 50 }), 1, "the nearest outside");
        assert!(!read().is_empty(), "a desktop has a monitor");
    }
}
