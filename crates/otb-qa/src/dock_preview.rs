//! `otb-qa dock-preview [seconds]`: shows the dock's three glass plates on the primary monitor for a moment.

use std::time::{Duration, Instant};

use otb_dock::layout::{ClockMode, DockInputs, DockLayout, PowerSlot};
use otb_dock::paint::{DockScene, StartGlyph};
use otb_dock::state::{DockItem, Pin};
use otb_dock::status::{StatusScene, clock_text, wifi_bars};
use otb_theme::WifiMark;
use otb_dock::surfaces::{DockMetrics, DockSurfaces};
use otb_gfx::{ComApartment, GraphicsDevice, WinComp};
use otb_theme::ThemeStyle;
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage};

pub fn run(args: &[String]) -> i32 {
    let seconds: u64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(3);
    // The shipped app is per-monitor DPI aware through its manifest; this tool opts in at run time.
    // SAFETY: process-wide setting made before any window exists.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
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
        unpinned: vec![false, false, false, false, false, true],
        forced_capacity: None,
        media_space: 0.0,
        media_inside: 0.0,
        duo_status: false,
        power: PowerSlot::Battery,
        clock_mode: ClockMode::Both,
        clock_widest: 90.0,
        input_width: 24.0,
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
    // Pinned: two running (one in front), a missing program (placeholder) and a packaged app; one unpinned running.
    let app = |exe: &str, pinned: bool, windows: Vec<usize>| DockItem {
        pin: Pin { key: exe.to_lowercase(), executable: exe.into(), ..Default::default() },
        windows,
        pinned,
        started: 0,
    };
    let items = [
        app(r"C:\Windows\explorer.exe", true, vec![1]),
        app(r"C:\Windows\System32\notepad.exe", true, vec![2]),
        app(r"C:\Windows\System32\cmd.exe", true, vec![]),
        app(r"C:\Windows\System32\mspaint.exe", true, vec![]),
        DockItem {
            pin: Pin { key: "calculator".into(), app_id: "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into(), ..Default::default() },
            pinned: true,
            ..Default::default()
        },
        app(r"C:\Windows\System32\Taskmgr.exe", false, vec![3]),
    ];
    let (battery, charger) = otb_widgets::battery_pill::system_battery_level();
    let (time, date) = clock_text(false);
    let status = StatusScene {
        wifi: Some((true, WifiMark { bars: wifi_bars(Some(60)), generation: 6, traffic: 1 })),
        volume: 70,
        battery,
        charger,
        time,
        date,
        input_label: "\u{d55c}".into(),
        notices: 3,
        ..Default::default()
    };
    let scene = DockScene { items: &items, foreground: 1, running_dots: true, start: StartGlyph::Apps, dark_ink: [false; 3], status };
    match dock.show(&mut comp, &device, monitor, &metrics, &layout, &scene) {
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
    let mut repaints = 0u32;
    while Instant::now() < until {
        // SAFETY: standard non-blocking message pump.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if dock.icons_arrived() {
            repaints += 1;
            let _ = dock.show(&mut comp, &device, monitor, &metrics, &layout, &scene);
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    dock.hide();
    // Arrived pictures repaint the row a few times at most; a number near the frame count means a repaint loop.
    println!("icon repaints: {repaints}");
    0
}
