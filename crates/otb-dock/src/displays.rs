//! Which monitors get a dock (`native/src/dock/DockDisplays.cpp`, C# `DockDisplays`): the selection follows device
//! names, empty means every monitor, `@primary` the primary one, and a disconnected selection falls back to the
//! primary screen. A secondary dock can keep to the apps open on its own screen (`SecondaryDockOpenWindowsOnly`).

use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW};
use windows::core::BOOL;

use crate::state::DockItem;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Display {
    pub monitor: usize,
    pub device: String,
    pub primary: bool,
}

/// The connected monitors in the system's order.
pub fn screens() -> Vec<Display> {
    unsafe extern "system" fn each(monitor: HMONITOR, _dc: HDC, _area: *mut RECT, context: LPARAM) -> BOOL {
        // SAFETY: `context` is the vector passed below, alive for the call.
        let screens = unsafe { &mut *(context.0 as *mut Vec<Display>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: an extended info block of the stated size.
        if unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) }.as_bool() {
            let end = info.szDevice.iter().position(|c| *c == 0).unwrap_or(info.szDevice.len());
            screens.push(Display { monitor: monitor.0 as usize, device: String::from_utf16_lossy(&info.szDevice[..end]), primary: info.monitorInfo.dwFlags & 1 != 0 });
        }
        true.into()
    }
    let mut screens: Vec<Display> = Vec::new();
    // SAFETY: the callback only writes into `screens`, which outlives the call.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut screens as *mut _ as isize)) };
    screens
}

/// The monitors the `DockMonitor` selection asks for (`DockDisplays::Resolve`).
pub fn resolve(screens: &[Display], selection: &str) -> Vec<Display> {
    if selection.is_empty() {
        return screens.to_vec();
    }
    let Some(primary) = screens.iter().find(|s| s.primary).or_else(|| screens.first()) else { return Vec::new() };
    let device = if selection == "@primary" { primary.device.as_str() } else { selection };
    vec![screens.iter().find(|s| s.device.eq_ignore_ascii_case(device)).unwrap_or(primary).clone()]
}

/// The apps with a window on this screen (`DockDisplays::OpenOn`).
pub fn open_on(items: Vec<DockItem>, on_screen: impl Fn(usize) -> bool) -> Vec<DockItem> {
    items.into_iter().filter(|item| item.windows.iter().any(|w| on_screen(*w))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Pin;

    #[test]
    fn the_selection_follows_device_names_and_falls_back_to_the_primary() {
        let d = |device: &str, primary: bool| Display { monitor: 0, device: device.into(), primary };
        let mut screens = vec![d("one", false), d("two", true), d("three", false)];
        let names = |list: Vec<Display>| list.into_iter().map(|s| s.device).collect::<Vec<_>>();
        assert_eq!(resolve(&screens, "").len(), 3);
        assert_eq!(names(resolve(&screens, "@primary")), ["two"]);
        assert_eq!(names(resolve(&screens, "THREE")), ["three"]);
        assert_eq!(names(resolve(&screens, "disconnected")), ["two"]);
        assert!(resolve(&[], "@primary").is_empty());
        screens.reverse();
        assert_eq!((names(resolve(&screens, "@primary")), names(resolve(&screens, "one"))), (vec!["two".to_owned()], vec!["one".to_owned()]));
        // Open on this screen: the pinned app without windows goes, the one with a window here stays.
        let item = |key: &str, pinned: bool, windows: Vec<usize>| DockItem { windows, ..DockItem::new(Pin { key: key.into(), ..Default::default() }, pinned) };
        let kept = open_on(vec![item("pinned", true, vec![]), item("here", false, vec![1, 2]), item("there", false, vec![2])], |w| w == 1);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].windows, [1, 2]);
    }
}
