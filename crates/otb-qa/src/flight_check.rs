//! `otb-qa flight-check FOLDER`: the media window flight with windows of this check only (they show on screen for a
//! few seconds; no other app's window is touched), its lease in FOLDER/lease.json (not the guard's).
//! - Holding three windows in turn keeps at most one lease entry, the one held; letting go leaves none.
//! - Minimising the held window flies it into a capsule and lands; minimising all three at once (as Win+M) leaves the
//!   lease empty once it has landed.
//! - Restoring it flies it back out; the memory before, mid-flight, 3 s after landing, and after the way back.

use std::time::{Duration, Instant};

use otb_desktop::flight::{FlightHooks, MediaFlight};
use otb_gfx::{ComApartment, GraphicsDevice, WinComp};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, CreateSolidBrush, EndPaint, FillRect, HMONITOR, PAINTSTRUCT};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

fn vram(device: &GraphicsDevice) -> f64 {
    use windows::core::Interface;
    // SAFETY: plain adapter queries on the live device.
    unsafe {
        let Ok(adapter) = device.dxgi().GetAdapter().and_then(|a| a.cast::<windows::Win32::Graphics::Dxgi::IDXGIAdapter3>()) else { return 0.0 };
        let mut info = windows::Win32::Graphics::Dxgi::DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let _ = adapter.QueryVideoMemoryInfo(0, windows::Win32::Graphics::Dxgi::DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info);
        info.CurrentUsage as f64 / 1_048_576.0
    }
}

fn memory() -> f64 {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2};
    let mut counters = PROCESS_MEMORY_COUNTERS_EX2 { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32, ..Default::default() };
    // SAFETY: fills the local counters for this process.
    let _ = unsafe { GetProcessMemoryInfo(windows::Win32::System::Threading::GetCurrentProcess(), (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX2).cast::<PROCESS_MEMORY_COUNTERS>(), counters.cb) };
    counters.PrivateWorkingSetSize as f64 / 1_048_576.0
}

unsafe extern "system" fn paint(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: this check's own windows: a coloured fill on paint.
    unsafe {
        if message == WM_PAINT {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(window, &mut ps);
            let colour = (window.0 as usize as u32).wrapping_mul(2_654_435_761) & 0x00FF_FFFF;
            let brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(colour));
            FillRect(dc, &ps.rcPaint, brush);
            let _ = windows::Win32::Graphics::Gdi::DeleteObject(brush.into());
            let _ = EndPaint(window, &ps);
            return LRESULT(0);
        }
        DefWindowProcW(window, message, w, l)
    }
}

struct Hooks {
    windows: Vec<HWND>,
    /// Only the first window counts as playing (the others coming to the front would be held instead).
    only_first: std::cell::Cell<bool>,
    capsule: RECT,
}

impl FlightHooks for Hooks {
    fn enabled(&self) -> bool {
        true
    }
    fn media(&self, window: HWND) -> bool {
        if self.only_first.get() { self.windows.first() == Some(&window) } else { self.windows.contains(&window) }
    }
    fn target(&self, _monitor: HMONITOR) -> Option<(RECT, HWND)> {
        Some((self.capsule, HWND::default()))
    }
}

fn pump(flight: &mut MediaFlight, comp: &WinComp, device: &GraphicsDevice, hooks: &Hooks, seconds: f64) {
    let until = Instant::now() + Duration::from_secs_f64(seconds);
    let mut last = Instant::now();
    while Instant::now() < until {
        let mut msg = MSG::default();
        // SAFETY: this thread's message queue.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        flight.pump(comp, hooks);
        let now = Instant::now();
        flight.step(comp, now.duration_since(last).as_secs_f64());
        if flight.take_landed() {
            device.trim();
            comp.trim();
        }
        last = now;
        std::thread::sleep(Duration::from_millis(8));
    }
}

fn lease_entries(path: &std::path::Path) -> usize {
    std::fs::read_to_string(path).map(|t| t.matches("MediaFlightTarget").count()).unwrap_or(0)
}

pub fn run(args: &[String]) -> i32 {
    let Some(folder) = args.first().map(std::path::PathBuf::from) else {
        eprintln!("usage: otb-qa flight-check FOLDER (under .qa-data)");
        return 2;
    };
    let _ = std::fs::create_dir_all(&folder);
    let lease = folder.join("lease.json");
    let _ = std::fs::remove_file(&lease);
    let Ok(_com) = ComApartment::sta() else { return 1 };
    let Ok(device) = GraphicsDevice::new() else { return 1 };
    let Ok(comp) = WinComp::new(&device) else { return 1 };
    // SAFETY: three plain windows of this check, destroyed at the end.
    let windows: Vec<HWND> = unsafe {
        let class = WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(paint), lpszClassName: w!("OneTaskBar.Qa.FlightWindow"), ..Default::default() };
        RegisterClassExW(&class);
        (0..3)
            .filter_map(|i| CreateWindowExW(WINDOW_EX_STYLE::default(), w!("OneTaskBar.Qa.FlightWindow"), w!("flight check"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 200 + i * 60, 150 + i * 40, 900, 600, None, None, None, None).ok())
            .collect()
    };
    if windows.len() != 3 {
        return 1;
    }
    // SAFETY: plain metrics.
    let (cx, cy) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let hooks = Hooks { windows: windows.clone(), capsule: RECT { left: cx / 2 - 120, top: cy - 140, right: cx / 2 + 120, bottom: cy - 84 }, only_first: std::cell::Cell::new(false) };
    let mut flight = MediaFlight::new(Some(lease.clone()));
    pump(&mut flight, &comp, &device, &hooks, 0.5);

    // (a) one entry for the window held, whichever it is; none once let go.
    let mut held_counts = Vec::new();
    for &w in &windows {
        flight.watch(&comp, w);
        held_counts.push(lease_entries(&lease));
    }
    let one_each = held_counts.iter().all(|&n| n == 1) && std::fs::read_to_string(&lease).is_ok_and(|t| t.contains(&format!("\"hwnd\": {}", windows[2].0 as usize)));
    flight.let_go();
    let none_after = lease_entries(&lease) == 0;
    println!("lease entries while holding each of three windows: {held_counts:?}; after letting go: {}", lease_entries(&lease));

    hooks.only_first.set(true);
    // (c) a fold and the way back, with the memory around them: a first round warms the system's caches (the
    // Direct3D driver, the composition), the second is measured.
    for _ in 0..std::env::var("OTB_QA_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(2) {
        flight.watch(&comp, windows[0]);
        // SAFETY: this check's own window.
        unsafe {
            let _ = ShowWindow(windows[0], SW_MINIMIZE);
        }
        pump(&mut flight, &comp, &device, &hooks, 1.0);
        flight.prepare_restore(&comp, &hooks, windows[0]);
        pump(&mut flight, &comp, &device, &hooks, 1.5);
    }
    let (before, before_vram) = (memory(), vram(&device));
    flight.watch(&comp, windows[0]);
    // SAFETY: this check's own window.
    unsafe {
        let _ = ShowWindow(windows[0], SW_MINIMIZE);
    }
    pump(&mut flight, &comp, &device, &hooks, 0.25);
    let (during, during_vram) = (memory(), vram(&device));
    let flew = flight.frames > 0;
    pump(&mut flight, &comp, &device, &hooks, 0.6);
    let landed_lease = lease_entries(&lease);
    let folded_frames = flight.frames;
    pump(&mut flight, &comp, &device, &hooks, 3.0);
    let (after, after_vram) = (memory(), vram(&device));
    let (w, h) = flight.held_size();
    // What C++ kept in memory for this window from its fold until it came back: the picture and three mip levels.
    let cpp = f64::from(w) * f64::from(h) * 4.0 * (1.0 + 0.25 + 0.0625 + 0.015625) / 1_048_576.0;
    let back = flight.prepare_restore(&comp, &hooks, windows[0]);
    pump(&mut flight, &comp, &device, &hooks, 1.0);
    let restored_frames = flight.frames;
    pump(&mut flight, &comp, &device, &hooks, 3.0);
    let (after_back, back_vram) = (memory(), vram(&device));
    let restored_lease = lease_entries(&lease);
    println!("fold: {folded_frames} frames (slowest {:.1} ms), lease entries after landing {landed_lease}", flight.slowest);
    println!("restore flight started: {back}, {restored_frames} frames, lease entries after {restored_lease}");
    println!("window {w} x {h}: C++ kept {cpp:.1} MiB of CPU pictures while it was minimised");
    println!("private WS / VRAM MiB: before {before:.1} / {before_vram:.1}, mid-flight {during:.1} / {during_vram:.1}, landed +3 s {after:.1} / {after_vram:.1}, back out +3 s {after_back:.1} / {back_vram:.1}");

    hooks.only_first.set(false);
    // (b) all three minimised at once (as Win+M) while one is held: the lease ends empty.
    flight.watch(&comp, windows[1]);
    // SAFETY: this check's own windows.
    unsafe {
        for &w in &windows {
            let _ = ShowWindow(w, SW_MINIMIZE);
        }
    }
    pump(&mut flight, &comp, &device, &hooks, 1.5);
    let all_lease = lease_entries(&lease);
    println!("all three minimised at once: lease entries after landing {all_lease}");
    drop(flight);
    // SAFETY: the windows made above.
    unsafe {
        for &w in &windows {
            let _ = DestroyWindow(w);
        }
    }
    let ok = one_each && none_after && flew && landed_lease == 0 && back && restored_lease == 0 && all_lease == 0 && after_vram <= before_vram + 3.0 && back_vram <= before_vram + 3.0;
    println!("flight check: {}", if ok { "PASS" } else { "FAIL" });
    if ok { 0 } else { 1 }
}
