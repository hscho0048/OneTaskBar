//! `otb-qa dock-preview [seconds]`: shows the dock's three glass plates on the primary monitor for a moment.

use std::time::{Duration, Instant};

use otb_dock::layout::{ClockMode, DockInputs, DockLayout, PowerSlot};
use otb_dock::surfaces::{DockMetrics, DockSurfaces};
use otb_gfx::{ComApartment, GraphicsDevice, WinComp};
use otb_theme::ThemeStyle;
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage};

pub fn run(args: &[String]) -> i32 {
    let seconds: u64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(3);
    let Ok(_com) = ComApartment::sta() else {
        eprintln!("COM init failed");
        return 1;
    };
    let Ok(device) = GraphicsDevice::new() else {
        eprintln!("graphics device failed");
        return 1;
    };
    let Ok(mut comp) = WinComp::new(&device) else {
        eprintln!("composition failed");
        return 1;
    };
    // SAFETY: monitor queries with initialised locals.
    let (monitor, info, scale) = unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut x, mut y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        (monitor, info, x as f32 / 96.0)
    };
    let inputs = DockInputs {
        screen_width: (info.rcMonitor.right - info.rcMonitor.left) as f32 / scale,
        edge_gap: 12.0,
        start_gap: 12.0,
        search_button: true,
        desktops_button: true,
        apps_left: false,
        unpinned: vec![false, false, false, false, true, true],
        forced_capacity: None,
        media_space: 0.0,
        media_inside: 0.0,
        duo_status: false,
        power: PowerSlot::Battery,
        clock_mode: ClockMode::Both,
        clock_widest: 90.0,
        input_width: 0.0,
        desktop_strip: false,
        extras: 0,
    };
    let layout = DockLayout::compute(&inputs, |_, _| 0.0);
    let metrics = DockMetrics { monitor: info.rcMonitor, work: info.rcWork, replace: false, at_top: false, spacing: 12.0 };
    let mut dock = match DockSurfaces::new(&comp, ThemeStyle::default()) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("surfaces failed: {e}");
            return 1;
        }
    };
    match dock.show(&mut comp, &device, monitor, &metrics, &layout) {
        Ok(boxes) => {
            for (piece, r) in boxes {
                println!("{piece:?}: {},{} {}x{}", r.left, r.top, r.right - r.left, r.bottom - r.top);
            }
        }
        Err(e) => {
            eprintln!("show failed: {e}");
            return 1;
        }
    }
    let until = Instant::now() + Duration::from_secs(seconds);
    let mut msg = MSG::default();
    while Instant::now() < until {
        // SAFETY: standard non-blocking message pump.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    dock.hide();
    0
}
