//! External monitors' own brightness over DDC/CI (the "외장 모니터 밝기 조절" setting, `MonitorBrightnessMode`: 0 auto —
//! only when there is no built-in panel, 1 always, 2 off). A monitor that does not answer is left out; with none
//! answering nothing is reported and Windows' own bar stays in charge.

use windows::Win32::Devices::Display::{
    DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR, GetPhysicalMonitorsFromHMONITOR,
    PHYSICAL_MONITOR, SetMonitorBrightness,
};
use windows::Win32::Foundation::{HANDLE, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
use windows::core::BOOL;

/// The setting's value now (read from settings.json).
pub fn mode() -> i32 {
    otb_storage::DataStore::from_env()
        .load_value("settings.json")
        .ok()
        .flatten()
        .and_then(|v| v.get("MonitorBrightnessMode").and_then(serde_json::Value::as_i64))
        .map_or(0, |m| m.clamp(0, 2) as i32)
}

/// Whether external monitors are adjusted, given whether a built-in panel answers (WMI).
pub fn applies(mode: i32, built_in: bool) -> bool {
    match mode {
        1 => true,
        2 => false,
        _ => !built_in,
    }
}

/// Runs `each` on every physical monitor, then lets them go.
fn each_physical(mut each: impl FnMut(HANDLE)) {
    unsafe extern "system" fn collect(monitor: HMONITOR, _dc: HDC, _rect: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the Vec passed below, alive for the enumeration.
        unsafe { (*(data.0 as *mut Vec<HMONITOR>)).push(monitor) };
        BOOL(1)
    }
    let mut monitors: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback only pushes into `monitors`, which outlives the call.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(collect), LPARAM((&raw mut monitors) as isize)) };
    for monitor in monitors {
        let mut count = 0u32;
        // SAFETY: plain queries; the physical handles are destroyed before the next monitor.
        unsafe {
            if GetNumberOfPhysicalMonitorsFromHMONITOR(monitor, &mut count).is_err() || count == 0 {
                continue;
            }
            let mut physical = vec![PHYSICAL_MONITOR::default(); count as usize];
            if GetPhysicalMonitorsFromHMONITOR(monitor, &mut physical).is_err() {
                continue;
            }
            for one in &physical {
                each(one.hPhysicalMonitor);
            }
            let _ = DestroyPhysicalMonitors(&physical);
        }
    }
}

/// The first answering monitor's brightness as 0..100.
pub fn read() -> Option<u8> {
    let mut found = None;
    each_physical(|handle| {
        if found.is_some() {
            return;
        }
        let (mut low, mut now, mut high) = (0u32, 0u32, 0u32);
        // SAFETY: a DDC/CI read on a live physical monitor handle.
        if unsafe { GetMonitorBrightness(handle, &mut low, &mut now, &mut high) } != 0 {
            found = Some(percent(low, now, high));
        }
    });
    found
}

/// Sets every answering monitor to `level` (0..100 of its own range); true when one took it.
pub fn set(level: u8) -> bool {
    let mut any = false;
    each_physical(|handle| {
        let (mut low, mut now, mut high) = (0u32, 0u32, 0u32);
        // SAFETY: DDC/CI calls on a live physical monitor handle.
        unsafe {
            if GetMonitorBrightness(handle, &mut low, &mut now, &mut high) != 0 && SetMonitorBrightness(handle, value(low, high, level)) != 0 {
                any = true;
            }
        }
    });
    any
}

fn percent(low: u32, now: u32, high: u32) -> u8 {
    if high <= low {
        return 0;
    }
    ((now.clamp(low, high) - low) * 100 / (high - low)) as u8
}

fn value(low: u32, high: u32, level: u8) -> u32 {
    low + (high.saturating_sub(low)) * u32::from(level.min(100)) / 100
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_map_both_ways_and_modes_choose() {
        assert_eq!(percent(0, 50, 100), 50);
        assert_eq!(percent(10, 10, 110), 0);
        assert_eq!(percent(5, 5, 5), 0);
        assert_eq!(value(0, 100, 30), 30);
        assert_eq!(value(20, 120, 100), 120);
        assert!(applies(0, false) && !applies(0, true));
        assert!(applies(1, true) && !applies(2, false));
    }
}
