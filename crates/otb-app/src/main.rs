//! OneTaskBar main shell executable (kept as OneTaskBarNative until Phase 8). The minimal owner: one dock beside the
//! Windows taskbar (no replace mode yet), its services, the guard, and the thread's message loop.
//!
//! `OneTaskBarNative [--start-key] [--stop]`
//! - Single instance through `Local\OneTaskBar.Native` (`main.cpp:814`); with `ONETASKBAR_DATA_FOLDER` set (an
//!   isolated test copy) the mutex and the control window carry a suffix, so a test copy never meets the real app.
//! - The guard (`OneTaskBarGuard.exe` beside this file) starts first; if it cannot, nothing is shown (fail closed).
//! - `--start-key` installs the keyboard hook only to notice input-language switches (Win, search, switcher and task
//!   view stay Windows' own, as the C++ app beside the taskbar); without it no hook is installed.
//! - `--stop` closes the running copy (its control window).

mod control;

use std::sync::Arc;
use std::time::Duration;

use otb_dock::dock::Dock;
use otb_dock::feeds::DockServices;
use otb_dock::input::{DockAction, MotionStyle};
use otb_dock::layout::{ClockMode, DockInputs, PowerSlot};
use otb_dock::pins::load_dock_pins;
use otb_dock::state::DockSettings;
use otb_dock::surfaces::DockMetrics;
use otb_gfx::{ComApartment, FramePacer, GraphicsDevice, WinComp};
use otb_storage::{DataStore, PinRow, control_class_name, instance_mutex_name};
use otb_system::{AudioService, PinnedTraySource, WifiService};
use otb_theme::ThemeStyle;
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, FILETIME, GetLastError, POINT, WAIT_OBJECT_0};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
use windows::Win32::System::Threading::{
    INFINITE,
    CREATE_NO_WINDOW, CreateEventW, CreateMutexW, CreateProcessW, GetCurrentProcess, GetCurrentProcessId, GetProcessTimes,
    PROCESS_INFORMATION, STARTUPINFOW, WaitForMultipleObjects,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, FindWindowW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE,
    PeekMessageW, PostMessageW, QS_ALLINPUT, TranslateMessage, WM_CLOSE, WM_QUIT,
};
use windows::core::{HSTRING, PWSTR};

fn main() {
    let _ = tracing_subscriber::fmt().with_writer(std::io::stderr).try_init();
    std::process::exit(run());
}

fn run() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--stop") {
        return stop();
    }
    let instance = instance_mutex_name();
    // SAFETY: the mutex lives until the process ends; its existence is the single-instance test.
    let _single = unsafe {
        let handle = CreateMutexW(None, true, &HSTRING::from(instance.as_str()));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            tracing::info!("already running");
            return 0;
        }
        handle
    };
    // SAFETY: process-wide setting made before any window exists.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    // The lease the guard restores from if this process ends without giving the taskbar back.
    let lease = DataStore::from_env().native_path_for("takeover-lease.json");
    if let Err(error) = start_guard(&instance, &lease) {
        tracing::error!(%error, "guard not started: nothing is shown");
        return 1;
    }
    let Ok(_com) = ComApartment::sta() else {
        tracing::error!("COM init failed");
        return 1;
    };
    // Replace mode only when the C# app is not the taskbar already (`main.cpp:826`).
    let replace = args.iter().any(|a| a == "--replace") && !otb_storage::csharp_running();
    match run_dock(args.iter().any(|a| a == "--start-key"), replace.then_some(lease)) {
        Ok(()) => 0,
        Err(error) => {
            tracing::error!(%error, "dock failed");
            1
        }
    }
}

/// Closes the running copy through its control window (`main.cpp:338`).
fn stop() -> i32 {
    // SAFETY: a lookup and a post to a window of the same name family.
    unsafe {
        if let Ok(control) = FindWindowW(&HSTRING::from(control_class_name()), None) {
            let _ = PostMessageW(Some(control), WM_CLOSE, Default::default(), Default::default());
        }
    }
    0
}

/// Starts `OneTaskBarGuard.exe --guard <pid> --watched-start <t> --instance <mutex>` and waits (3 s at most) for its
/// `GuardReady` event, set once its emergency chord is live (`Takeover.cpp:252`).
fn start_guard(instance: &str, lease: &std::path::Path) -> std::io::Result<()> {
    let guard = std::env::current_exe()?.with_file_name("OneTaskBarGuard.exe");
    // SAFETY: process queries and creation with owned buffers; every handle is closed.
    unsafe {
        let (mut created, mut exited, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user)?;
        let started = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        // Made first, so the guard can only find it, never create a stale one.
        let ready = CreateEventW(None, true, false, &HSTRING::from(otb_guard::guard_ready_event_name(instance)))?;
        let command = format!("\"{}\" --guard {} --watched-start {started} --instance {instance} --lease \"{}\"", guard.display(), GetCurrentProcessId(), lease.display());
        let mut line: Vec<u16> = command.encode_utf16().chain(Some(0)).collect();
        let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut process = PROCESS_INFORMATION::default();
        CreateProcessW(&HSTRING::from(guard.as_os_str()), Some(PWSTR(line.as_mut_ptr())), None, None, false, CREATE_NO_WINDOW, None, None, &startup, &mut process)?;
        // Ready (the event), or gone (the process) or silent (the timeout): only the first lets anything show.
        let waited = WaitForMultipleObjects(&[ready, process.hProcess], false, 3000);
        let _ = CloseHandle(process.hThread);
        let _ = CloseHandle(process.hProcess);
        let _ = CloseHandle(ready);
        if waited != WAIT_OBJECT_0 {
            return Err(std::io::Error::other("the guard did not report ready"));
        }
        tracing::info!(pid = process.dwProcessId, "guard started");
    }
    Ok(())
}

fn inputs_from(settings: &DockSettings, screen_width: f32) -> DockInputs {
    let (battery, _) = otb_widgets::battery_pill::system_battery_level();
    DockInputs {
        screen_width,
        edge: settings.edge,
        dex: settings.dex,
        edge_gap: settings.edge_gap,
        start_gap: settings.start_gap,
        search_button: settings.search_button,
        desktops_button: settings.desktops_button,
        apps_left: settings.apps_left,
        unpinned: Vec::new(),
        forced_capacity: None,
        media_space: 0.0,
        media_inside: 0.0,
        duo_status: settings.duo_status,
        power: if battery.is_some() { PowerSlot::Battery } else { PowerSlot::None },
        clock_mode: match settings.clock_mode {
            1 => ClockMode::TimeOnly,
            2 => ClockMode::DateOnly,
            _ => ClockMode::Both,
        },
        clock_widest: 90.0,
        input_width: 0.0,
        desktop_strip: settings.desktop_strip,
        extras: settings.extras.len(),
    }
}

/// Windows' app colour mode (`WindowsDark`): dark unless `AppsUseLightTheme` says light.
fn windows_dark() -> bool {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    let mut value = 1u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: reads one DWORD into a local of the stated size.
    let read = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, windows::core::w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), windows::core::w!("AppsUseLightTheme"), RRF_RT_REG_DWORD, None, Some((&mut value as *mut u32).cast()), Some(&mut size))
    };
    read.is_ok() && value == 0
}

/// The dock's material style from `settings.json` (`style::Reload`): UI version, Fluid, the app colour mode
/// (`UITheme`: 0 follow Windows, 1 light, 2 dark) and `DockOutline`. The dock stays the pale frosted glass in dark
/// mode too; it turns dark only when chosen on its own (`SeparateDockTheme` with `DockTheme` 2, or 0 following a
/// dark Windows). C++ followed the app's mode (plan §9.1).
fn theme_style(store: &DataStore) -> ThemeStyle {
    let value = store.load_value("settings.json").ok().flatten().filter(|v| v.is_object()).unwrap_or_else(|| serde_json::json!({}));
    let Ok(s) = serde_json::from_value::<otb_core::Settings>(value) else { return ThemeStyle::default() };
    let follow = |mode: i32| mode == 2 || (mode != 1 && windows_dark());
    let version = s.effective_ui_version(true);
    let dark = follow(s.ui_theme);
    ThemeStyle {
        version,
        fluid: version >= 100,
        dark,
        dock_dark: s.separate_dock_theme && follow(s.dock_theme),
        dock_outline: s.dock_outline,
        ..ThemeStyle::default()
    }
}

/// The dock and the loop: pump, frame, then one paced frame while something moves, else sleep until a message or
/// the clock.
fn run_dock(start_key: bool, replace: Option<std::path::PathBuf>) -> windows::core::Result<()> {
    let store = DataStore::from_env();
    let settings = DockSettings::from_json(&store.load_value("settings.json").ok().flatten().unwrap_or_default());
    let device = GraphicsDevice::new()?;
    let mut comp = WinComp::new(&device)?;
    // SAFETY: monitor queries with initialised locals.
    let (monitor, info, scale) = unsafe {
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut x, mut y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        (monitor, info, x as f32 / 96.0)
    };
    let metrics = DockMetrics { monitor: info.rcMonitor, work: info.rcWork, replace: replace.is_some(), edge: settings.edge, spacing: settings.spacing };
    // Length along the dock: the monitor's width, or for a side dock its height (the work area's unless replacing).
    let along = if !settings.edge.vertical() {
        info.rcMonitor.right - info.rcMonitor.left
    } else if replace.is_some() {
        info.rcMonitor.bottom - info.rcMonitor.top
    } else {
        info.rcWork.bottom - info.rcWork.top
    };
    let inputs = inputs_from(&settings, along as f32 / scale);
    let motion = MotionStyle { hover_grow: settings.hover_grow, ..MotionStyle::default() };

    let control = control::ControlWindow::create(&control_class_name())?;
    // Order of teardown: the hook, then the dock (feeds, tray, surfaces), then the device.
    let mut hook = None;
    if start_key {
        hook = otb_shell::StartKeyHook::install(control.hwnd(), control::NOTICE);
        match hook {
            Some(_) => {
                // Notice input switches only; Windows keeps Win, search, the switcher and task view.
                otb_shell::start_key_hook::with_state(|s| {
                    s.take_start = false;
                    s.take_search = false;
                    s.switcher_enabled = false;
                    s.task_view_enabled = false;
                });
            }
            None => tracing::warn!("start key hook not installed"),
        }
    }
    let mut dock = Dock::new(&comp, theme_style(&store), monitor, metrics, inputs, motion)?;
    dock.set_seconds(settings.seconds);
    dock.set_services(DockServices { audio: Some(Arc::new(AudioService::new_win32())), wifi: Some(Arc::new(WifiService::new_win32())) });
    let tray_source = Arc::new(PinnedTraySource::start());
    dock.set_tray_source(Some(Arc::clone(&tray_source)));
    let loaded = load_dock_pins(&store);
    dock.set_pins(loaded.pins.clone(), &loaded.order);
    dock.show(&mut comp, &device)?;
    // The dock first, then the hold: a dock that failed to show never leaves the screen with no taskbar at all.
    // A side dock keeps Windows' auto-hide even with DockReplaceLiveTray: held off, the hidden bottom taskbar would
    // keep an empty band under the windows (the tray is reached through Reveal instead).
    let live_tray = settings.replace_live_tray && !settings.edge.vertical();
    if settings.replace_live_tray && !live_tray {
        tracing::info!("side dock: DockReplaceLiveTray ignored, auto-hide kept");
    }
    let mut takeover = replace.map(|lease| otb_dock::takeover::Takeover::new(lease, live_tray));
    if let Some(hold) = &mut takeover
        && !hold.take()
    {
        tracing::warn!("replace mode: taskbars not held, the dock floats over them");
    }
    // The dock hides itself when the user has the taskbar hide automatically (held off by the replace mode or not).
    let user_auto_hide = |hold: &Option<otb_dock::takeover::Takeover>| hold.as_ref().map_or_else(otb_dock::takeover::windows_auto_hide, |h| h.user_auto_hide());
    dock.set_auto_hide(&comp, user_auto_hide(&takeover));
    // Replace mode keeping Windows' auto-hide: the taskbar is down, so a tray click reveals it first.
    let tray_needs_reveal = |hold: &Option<otb_dock::takeover::Takeover>| hold.is_some() && !live_tray && otb_dock::takeover::windows_auto_hide();
    dock.set_tray_reveal(tray_needs_reveal(&takeover));
    // A tray click waiting for the revealed taskbar's buttons: (key, context menu, scans before, since).
    let mut tray_pending: Option<(String, bool, u32, std::time::Instant)> = None;
    // While revealed: when to look whether the tray is still in use.
    let mut reveal_look: Option<std::time::Instant> = None;
    // Explorer's own windows showing or changing state: maybe a taskbar came back unmasked.
    let mut taskbar_events = takeover.as_ref().map(|_| control::TaskbarWatch::start());
    let mut last_check = std::time::Instant::now();
    let started = std::time::Instant::now();
    let mut tray_logged = false;
    // A full-screen app in front: the dock and its reveal strip go away (feeds stopped) until it leaves.
    let _fullscreen_watch = control::FullscreenWatch::start(control.hwnd());
    let mut concealed = false;
    if control::fullscreen_now() {
        dock.conceal(&mut comp, &device, true)?;
        concealed = true;
        tracing::info!("full screen at start: dock concealed");
    }

    let pacer = FramePacer::new();
    let mut msg = MSG::default();
    'running: loop {
        // SAFETY: standard non-blocking message pump.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'running;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if let Some(fullscreen) = control::take_fullscreen()
            && fullscreen != concealed
        {
            concealed = fullscreen;
            dock.conceal(&mut comp, &device, fullscreen)?;
            tracing::info!(fullscreen, "dock concealed for a full-screen app");
        }
        let events = control::take_events();
        if events & control::TASKBAR_CREATED != 0 {
            dock.taskbar_created();
        }
        if events & control::TIME_CHANGED != 0 {
            dock.time_changed();
        }
        if events & control::SHELL_CHANGED != 0 {
            dock.set_auto_hide(&comp, user_auto_hide(&takeover));
            if takeover.as_ref().is_none_or(|h| !h.revealed()) {
                dock.set_tray_reveal(tray_needs_reveal(&takeover));
            }
        }
        // Tray clicks with the taskbar down (`AppControl::ShowTray`): reveal, wait for its buttons (a rescan, 1 s at
        // most), click, then hold it again once the tray's flyout or menu is done with.
        for (key, context) in dock.take_tray_requests() {
            let revealed = takeover.as_mut().is_some_and(|hold| hold.reveal(true));
            if revealed {
                tray_pending = Some((key, context, tray_source.counts().scans, std::time::Instant::now()));
            } else {
                tray_source.invoke(&key, context);
            }
        }
        if let Some((key, context, scans, since)) = &tray_pending
            && (tray_source.counts().scans > *scans || since.elapsed() >= Duration::from_secs(1))
        {
            tray_source.invoke(key, *context);
            tray_pending = None;
            reveal_look = Some(std::time::Instant::now() + Duration::from_millis(400));
        }
        if reveal_look.is_some_and(|at| std::time::Instant::now() >= at) {
            if otb_dock::takeover::tray_in_use() {
                reveal_look = Some(std::time::Instant::now() + Duration::from_millis(400));
            } else {
                reveal_look = None;
                if let Some(hold) = &mut takeover {
                    hold.reveal(false);
                }
            }
        }
        // The 30 s safety check rests while the dock is away.
        if let Some(hold) = &mut takeover
            && (events & (control::TASKBAR_CREATED | control::SHELL_CHANGED) != 0 || (!dock.away() && last_check.elapsed() >= Duration::from_secs(30)))
        {
            if events & control::TASKBAR_CREATED != 0 {
                // Explorer restarted: watch its new process.
                taskbar_events = Some(control::TaskbarWatch::start());
            }
            hold.check();
            last_check = std::time::Instant::now();
        }
        if !tray_logged && started.elapsed() >= Duration::from_secs(5) {
            // What the tray reader sees from this process (DPI aware), for the replace-mode check.
            tray_logged = true;
            tracing::info!(tray_icons = dock.tray_count(), replace = takeover.is_some(), "tray after start");
        }
        if events & control::INPUT_CHANGED != 0 {
            dock.input_changed();
        }
        let animating = dock.frame(&mut comp, &device);
        for action in dock.take_actions() {
            match action {
                DockAction::StartClick => otb_shell::start_key_hook::system_start(),
                // ponytail: status panels, menus and the overflow are not ported; the dock already did app clicks.
                other => tracing::debug!(?other, "dock action"),
            }
        }
        for change in dock.take_reorders() {
            save_reorder(&store, &change);
            let reloaded = load_dock_pins(&store);
            dock.set_pins(reloaded.pins, &reloaded.order);
        }
        if animating {
            pacer.wait_frame();
            continue;
        }
        let mut wait = dock.next_wake().map_or(INFINITE, |w| w.min(Duration::from_secs(3600)).as_millis() as u32);
        if tray_pending.is_some() {
            // Waiting for the revealed taskbar's rescan.
            wait = wait.min(50);
        } else if reveal_look.is_some() {
            wait = wait.min(400);
        }
        if takeover.is_some() && !dock.away() {
            // The 30 s safety check of the hold (events do the real work).
            wait = wait.min(30_000);
        }
        // SAFETY: waits for input or the timeout only.
        unsafe {
            let _ = MsgWaitForMultipleObjectsEx(None, wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }
    // The taskbar comes back before the dock goes.
    drop(taskbar_events);
    drop(takeover);
    drop(hook);
    drop(dock);
    drop(control);
    Ok(())
}

/// Saves a drag's change: the group move (`SetDockPinned`) and the order (`SetDockOrder`).
fn save_reorder(store: &DataStore, change: &otb_dock::drag::DockReorder) {
    if let Some(pinned) = change.pinned {
        let pin = &change.pin;
        let row = PinRow {
            key: pin.key.clone(),
            name: Some(pin.name.clone()),
            app_id: Some(pin.app_id.clone()),
            target: Some(pin.target.clone()),
            executable: Some(pin.executable.clone()),
            ..Default::default()
        };
        if let Err(error) = store.set_dock_pinned(&row, pinned) {
            tracing::warn!(%error, "dock pin not saved");
        }
    }
    match store.set_dock_order(&change.before, &change.order) {
        Ok(changed) => tracing::info!(changed, "dock order saved"),
        Err(error) => tracing::warn!(%error, "dock order not saved"),
    }
}
