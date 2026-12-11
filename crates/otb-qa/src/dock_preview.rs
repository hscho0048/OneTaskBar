//! `otb-qa dock-preview [seconds] [--self-test]`: shows the dock's three pieces on the primary monitor with live
//! pointer input (hover, press and click motion; actions are printed). `--self-test` posts a synthetic hover,
//! press and release on the first app and the clock and exits 0 only if both clicks come back.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use otb_dock::input::{DockAction, DockMotion, MotionStyle};
use otb_dock::layout::{ClockMode, DockInputs, DockLayout, PowerSlot, StatusHit};
use otb_dock::paint::{DockScene, StartGlyph};
use otb_dock::state::{DockItem, Pin};
use otb_dock::status::{StatusScene, clock_text, wifi_bars};
use otb_dock::surfaces::{DockMetrics, DockSurfaces, Piece};
use otb_gfx::{ComApartment, GraphicsDevice, WinComp};
use otb_theme::{ThemeStyle, WifiMark};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetClientRect, MSG, PM_REMOVE, PeekMessageW, PostMessageW, TranslateMessage, WM_CANCELMODE,
    WM_CAPTURECHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

/// One pointer message for a piece, queued by its window handler and handled in the loop.
type Queue = Rc<RefCell<Vec<(Piece, u32, i32, i32)>>>;

fn hook(dock: &mut DockSurfaces, piece: Piece, queue: &Queue) {
    let queue = Rc::clone(queue);
    let hwnd = dock.surface(piece).hwnd();
    let mut tracking = false;
    dock.set_message_handler(
        piece,
        Some(Box::new(move |msg, _w: WPARAM, l: LPARAM| {
            let (x, y) = ((l.0 & 0xFFFF) as i16 as i32, ((l.0 >> 16) & 0xFFFF) as i16 as i32);
            match msg {
                WM_MOUSEMOVE => {
                    if !tracking {
                        let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                        // SAFETY: leave tracking for this piece's own window.
                        tracking = unsafe { TrackMouseEvent(&mut track) }.is_ok();
                    }
                }
                WM_MOUSELEAVE => tracking = false,
                WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONUP | WM_CAPTURECHANGED | WM_CANCELMODE => {}
                _ => return None,
            }
            queue.borrow_mut().push((piece, msg, x, y));
            Some(LRESULT(0))
        })),
    );
}

/// The preview's scene, borrowed per frame (the real owner keeps one and swaps values).
fn scene<'a>(items: &'a [DockItem], status: &'a StatusScene, motion: &'a DockMotion) -> DockScene<'a> {
    DockScene { items, foreground: 1, running_dots: true, start: StartGlyph::Apps, dark_ink: [false; 3], status, motion }
}

fn inside(hwnd: HWND, x: i32, y: i32) -> bool {
    let mut client = Default::default();
    // SAFETY: client rectangle of a live window.
    let _ = unsafe { GetClientRect(hwnd, &mut client) };
    x >= client.left && x < client.right && y >= client.top && y < client.bottom
}

pub fn run(args: &[String]) -> i32 {
    let self_test = args.iter().any(|a| a == "--self-test");
    let seconds: u64 = args.iter().find_map(|s| s.parse().ok()).unwrap_or(if self_test { 3 } else { 5 });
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
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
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
    let mut motion = DockMotion::new(MotionStyle::default());
    let pieces = [Piece::Start, Piece::Apps, Piece::Status];
    match dock.show(&mut comp, &device, monitor, &metrics, &layout, &scene(&items, &status, &motion)) {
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
    let queue: Queue = Rc::default();
    for piece in pieces {
        hook(&mut dock, piece, &queue);
    }
    let hwnd = |piece: Piece| dock.surface(piece).hwnd();
    let (start_hwnd, apps_hwnd, status_hwnd) = (hwnd(Piece::Start), hwnd(Piece::Apps), hwnd(Piece::Status));
    let piece_hwnd = |piece: Piece| match piece {
        Piece::Start => start_hwnd,
        Piece::Apps => apps_hwnd,
        Piece::Status => status_hwnd,
    };

    if self_test {
        // Hover, press and release on the first app, then on the clock (client pixels).
        let at = |dip: f32| LPARAM(((dip * scale) as isize) | ((20.0 * scale) as isize) << 16);
        let app_x = layout.item_x(0) + 23.0;
        let clock_x = layout.clock_x + layout.clock_width / 2.0;
        // SAFETY: posts to this process's own windows.
        unsafe {
            for (window, x) in [(apps_hwnd, app_x), (status_hwnd, clock_x)] {
                let _ = PostMessageW(Some(window), WM_MOUSEMOVE, WPARAM(0), at(x));
                let _ = PostMessageW(Some(window), WM_LBUTTONDOWN, WPARAM(1), at(x));
                let _ = PostMessageW(Some(window), WM_LBUTTONUP, WPARAM(0), at(x));
            }
        }
    }

    let mut actions = Vec::new();
    let mut repaints = 0u32;
    let mut frames = 0u32;
    let until = Instant::now() + Duration::from_secs(seconds);
    let mut last = Instant::now();
    let mut msg = MSG::default();
    while Instant::now() < until {
        // SAFETY: standard non-blocking message pump.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let mut dirty = [false; 3];
        let events: Vec<_> = queue.borrow_mut().drain(..).collect();
        for (piece, message, x, y) in events {
            let window = piece_hwnd(piece);
            let dip = x as f32 / scale;
            let action = match (piece, message) {
                (Piece::Apps, WM_MOUSEMOVE) => motion.apps_move(layout.hit_item(dip), &items),
                (Piece::Apps, WM_MOUSELEAVE) => motion.apps_leave(&items),
                (Piece::Apps, WM_LBUTTONDOWN) => {
                    if motion.apps_down(layout.hit_item(dip), &items) {
                        // SAFETY: captures to this process's window while the button is held.
                        unsafe { SetCapture(window) };
                    }
                    None
                }
                (Piece::Apps, WM_LBUTTONUP) => {
                    // SAFETY: releases this thread's capture.
                    let _ = unsafe { ReleaseCapture() };
                    motion.apps_up(layout.hit_item(dip), &items)
                }
                (Piece::Apps, WM_RBUTTONUP) => motion.apps_right_up(layout.hit_item(dip)),
                (Piece::Start, WM_MOUSEMOVE) => {
                    motion.start_move();
                    None
                }
                (Piece::Start, WM_MOUSELEAVE) => {
                    motion.start_leave();
                    None
                }
                (Piece::Start, WM_LBUTTONDOWN) => {
                    motion.start_down();
                    // SAFETY: captures to this process's window while the button is held.
                    unsafe { SetCapture(window) };
                    None
                }
                (Piece::Start, WM_LBUTTONUP) => {
                    let up = motion.start_up(inside(window, x, y));
                    // SAFETY: releases this thread's capture.
                    let _ = unsafe { ReleaseCapture() };
                    up
                }
                (Piece::Start, WM_CAPTURECHANGED | WM_CANCELMODE) => {
                    motion.start_cancel();
                    None
                }
                (Piece::Status, WM_MOUSEMOVE) => {
                    motion.status_move(layout.hit_status(dip));
                    None
                }
                (Piece::Status, WM_MOUSELEAVE) => {
                    motion.status_leave();
                    None
                }
                (Piece::Status, WM_LBUTTONDOWN) => {
                    if motion.status_down(layout.hit_status(dip)) {
                        // SAFETY: captures to this process's window while the button is held.
                        unsafe { SetCapture(window) };
                    }
                    None
                }
                (Piece::Status, WM_LBUTTONUP) => {
                    let hit = if inside(window, x, y) { layout.hit_status(dip) } else { StatusHit::None };
                    let up = motion.status_up(hit);
                    // SAFETY: releases this thread's capture.
                    let _ = unsafe { ReleaseCapture() };
                    up
                }
                (Piece::Status | Piece::Apps, WM_CAPTURECHANGED | WM_CANCELMODE) => {
                    if piece == Piece::Status {
                        motion.status_cancel();
                    }
                    None
                }
                _ => None,
            };
            dirty[pieces.iter().position(|p| *p == piece).unwrap_or(0)] = true;
            if let Some(action) = action {
                println!("action: {action:?}");
                actions.push(action);
            }
        }
        let now = Instant::now();
        let moving = motion.step(now.duration_since(last).as_secs_f64());
        last = now;
        if dock.icons_arrived() {
            dirty[1] = true;
            repaints += 1;
        }
        for (i, piece) in pieces.iter().enumerate() {
            if moving[i] || dirty[i] {
                frames += 1;
                let _ = dock.repaint(&comp, &device, *piece, &layout, &scene(&items, &status, &motion));
            }
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    dock.hide();
    // Arrived pictures repaint the row a few times at most; a number near the frame count means a repaint loop.
    println!("icon repaints: {repaints}, piece frames: {frames}");
    if self_test {
        let expected = [DockAction::Click(otb_dock::layout::ItemHit::App(0)), DockAction::StatusClick(StatusHit::Clock)];
        let ok = expected.iter().all(|e| actions.contains(e));
        println!("self-test: {}", if ok { "PASS" } else { "FAIL" });
        return if ok { 0 } else { 1 };
    }
    0
}
