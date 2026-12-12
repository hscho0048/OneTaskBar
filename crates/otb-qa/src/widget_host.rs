//! `otb-qa widget-host FOLDER`: the desktop widgets' host on an isolated data folder (FOLDER/data, under .qa-data),
//! parented to a hidden window of its own, so nothing is put on the user's desktop or written to their data. Its
//! first run writes the default arrangement; the check pumps the windows for three seconds, then reports how many
//! widgets show, the drawings made, that every window is a child of the given parent, the pictures saved
//! (FOLDER/rust-widget-<kind>.png), and the memory before, while shown and after the host is dropped, then three more times (the last two must hold within 1 MiB).

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

fn memory() -> f64 {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2};
    let mut counters = PROCESS_MEMORY_COUNTERS_EX2 { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32, ..Default::default() };
    // SAFETY: fills the local counters for this process.
    let _ = unsafe { GetProcessMemoryInfo(windows::Win32::System::Threading::GetCurrentProcess(), (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX2).cast::<PROCESS_MEMORY_COUNTERS>(), counters.cb) };
    counters.PrivateWorkingSetSize as f64 / 1_048_576.0
}

unsafe extern "system" fn parent_procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: the default handling of this check's own window.
    unsafe { DefWindowProcW(window, message, w, l) }
}

/// Dispatches this thread's messages for `seconds`, letting the host handle what its windows queued.
fn pump(host: &mut otb_desktop::widgets::DesktopWidgets, seconds: f32) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs_f32(seconds);
    while std::time::Instant::now() < until {
        let mut msg = MSG::default();
        // SAFETY: this thread's message queue.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        host.pump();
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}

pub fn run(args: &[String]) -> i32 {
    let Some(folder) = args.first().map(std::path::PathBuf::from) else {
        eprintln!("usage: otb-qa widget-host FOLDER (under .qa-data)");
        return 2;
    };
    let data = folder.join("data");
    let _ = std::fs::create_dir_all(&data);
    // A fresh first run each time: no arrangement yet, the widgets on.
    let _ = std::fs::remove_file(data.join(otb_desktop::layout::FILE));
    let settings_json = serde_json::json!({ "DesktopWidgets": true, "UiVersion": 100 });
    let _ = std::fs::write(data.join("settings.json"), settings_json.to_string());
    // SAFETY: set before any other thread reads the environment.
    unsafe { std::env::set_var("ONETASKBAR_DATA_FOLDER", &data) };
    // SAFETY: COM for this thread.
    let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED) };
    let Ok(settings) = serde_json::from_value::<otb_core::settings::Settings>(settings_json) else { return 1 };
    // SAFETY: a hidden top-level window of this check, the widgets' parent; destroyed at the end.
    let parent = unsafe {
        let class = WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(parent_procedure), lpszClassName: w!("OneTaskBar.Qa.WidgetParent"), ..Default::default() };
        RegisterClassExW(&class);
        let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        let (cx, cy) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
        CreateWindowExW(WS_EX_TOOLWINDOW, w!("OneTaskBar.Qa.WidgetParent"), w!("widget host check"), WS_POPUP, x, y, cx, cy, None, None, None, None)
    };
    let Ok(parent) = parent else { return 1 };
    let before = memory();
    let style = otb_theme::ThemeStyle { version: 100, fluid: true, ..Default::default() };
    let Some(mut host) = otb_desktop::widgets::DesktopWidgets::start_in(parent, &settings, style, false) else {
        eprintln!("the host did not start");
        return 1;
    };
    pump(&mut host, 3.0);
    let (shown, painted) = host.counts();
    // SAFETY: plain window queries.
    let parented = host.windows().iter().all(|&window| unsafe { GetParent(window) }.ok() == Some(parent));
    let saved = host.save_pictures(&folder);
    let edits = host.edit_test();
    println!("edit steps (add, resize, drop, snap, arrange, remove): {edits}");
    let showing = memory();
    // Covered: the timers still due go to sleep within a minute's change at most (the system tile's 3 s here); then
    // ten seconds without a single wake-up; uncovered, each sleeping widget is drawn again.
    host.assume_covered(Some(true));
    pump(&mut host, 4.0);
    let (_, before_sleep) = host.counts();
    let wakes = host.wakes();
    pump(&mut host, 10.0);
    let covered_wakes = host.wakes() - wakes;
    let asleep = host.sleeping();
    host.assume_covered(Some(false));
    pump(&mut host, 0.5);
    let (_, after_wake) = host.counts();
    println!("covered: wake-ups in 10 s {covered_wakes}, asleep {asleep}; uncovered: drawn again {}", after_wake - before_sleep);
    let written = std::fs::read_to_string(data.join(otb_desktop::layout::FILE)).map(|t| t.matches("\"Key\"").count()).unwrap_or(0);
    drop(host);
    pump_plain(3.0);
    let after = memory();
    // A second start and drop: what the first left (the system's DLLs and font caches) stays, nothing more.
    let cycles: Vec<f64> = (0..3)
        .filter_map(|_| {
            otb_desktop::widgets::DesktopWidgets::start_in(parent, &settings, style, false).map(|mut host| {
                pump(&mut host, 2.0);
                drop(host);
                pump_plain(3.0);
                memory()
            })
        })
        .collect();
    println!("dropped after each further cycle: {cycles:.1?}");
    // The last two cycles must hold steady within 1 MiB (a first repeat may still fill system caches).
    let steady = cycles.len() == 3 && cycles[2] <= cycles[1] + 1.0;
    // SAFETY: the window made above.
    unsafe {
        let _ = DestroyWindow(parent);
    }
    println!("default arrangement rows: {written}");
    println!("widgets shown: {shown}, drawings: {painted}, children of the given parent: {parented}, pictures: {saved}");

    println!("private WS MiB: before {before:.1}, shown {showing:.1}, dropped {after:.1}");
    let ok = !edits.is_empty() && !edits.contains('0') && covered_wakes == 0 && steady && shown > 0 && shown == written && parented && saved == shown && painted as usize >= shown;
    println!("widget host: {}", if ok { "PASS" } else { "FAIL" });
    if ok { 0 } else { 1 }
}

fn pump_plain(seconds: f32) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs_f32(seconds);
    while std::time::Instant::now() < until {
        let mut msg = MSG::default();
        // SAFETY: this thread's message queue.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}
