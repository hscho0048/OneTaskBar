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
mod settings_host;

use std::cell::RefCell;
use std::rc::Rc;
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
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, FILETIME, GetLastError, POINT, WAIT_OBJECT_0};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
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
    // Info and above go to native.log in the data folder, always: an installed copy is started with its console
    // hidden, so stderr is a console nobody sees (the log stayed empty when it went there instead). Appended (a second
    // start, as --settings or --stop, must not cut the running copy's log), begun again past 4 MiB. A console on
    // screen (a run from a terminal) gets the same lines.
    use tracing_subscriber::prelude::*;
    let log = DataStore::from_env().data_dir().join("native.log");
    if std::fs::metadata(&log).is_ok_and(|m| m.len() > 4 * 1024 * 1024) {
        let _ = std::fs::remove_file(&log);
    }
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&log).ok();
    // SAFETY: plain console window queries.
    let console_shown = unsafe {
        let console = windows::Win32::System::Console::GetConsoleWindow();
        !console.is_invalid() && windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(console).as_bool()
    };
    let _ = tracing_subscriber::registry()
        .with(tracing_subscriber::filter::LevelFilter::INFO)
        .with(file.map(|f| tracing_subscriber::fmt::layer().with_ansi(false).with_writer(std::sync::Mutex::new(f))))
        .with(console_shown.then(|| tracing_subscriber::fmt::layer().with_writer(std::io::stderr)))
        .try_init();
    std::process::exit(run());
}

fn run() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--stop") {
        return stop();
    }
    // --restore (the uninstaller, after --stop): what a run left held in the guard's lease is given back now
    // (`main.cpp:273`): the taskbars, the gates' windows, a flight's animation setting.
    if args.iter().any(|a| a == "--restore") {
        let store = otb_guard::LeaseStore::new(DataStore::from_env().native_path_for("takeover-lease.json"));
        return match otb_guard::recover_leases(&store, &mut otb_guard::Win32GuardSystem) {
            Ok(_) => 0,
            Err(error) => {
                tracing::warn!(%error, "lease not restored");
                1
            }
        };
    }
    // --after <process>: started by the settings to take its place (the taskbar replacement switched).
    if let Some(old) = otb_shell::outside::word(&args, "--after").and_then(|p| p.parse::<u32>().ok()) {
        // SAFETY: waits on the old process (if it is still there) and closes the handle.
        unsafe {
            if let Ok(process) = windows::Win32::System::Threading::OpenProcess(windows::Win32::System::Threading::PROCESS_SYNCHRONIZE, false, old) {
                let _ = windows::Win32::System::Threading::WaitForSingleObject(process, 20_000);
                let _ = windows::Win32::Foundation::CloseHandle(process);
            }
        }
    }
    // The plain copy outside the package that writes the desktop's right-click entry (`main.cpp:296`).
    if let Some(on) = otb_shell::outside::word(&args, "--desktop-menu") {
        let done = otb_shell::menu_entry::apply(on == "on");
        otb_shell::outside::finish(&args, if done { otb_shell::outside::Outcome::Done } else { otb_shell::outside::Outcome::Failed });
        return i32::from(!done);
    }
    // Administrator-window support (`admin::RunElevate` / `RunRegister`): the copy outside the package asks for the
    // elevated run, which copies the helper and registers its task.
    if otb_shell::outside::word(&args, "--admin-elevate").is_some() {
        let Ok(_com) = ComApartment::sta() else { return 1 };
        otb_shell::admin::run_elevate(&args);
        return 0;
    }
    if args.iter().any(|a| a == "--admin-register") {
        let Ok(_com) = ComApartment::sta() else { return 1 };
        return otb_shell::admin::run_register(&args);
    }
    // `--open-panel widgets` (the desktop's right-click entry) and `--settings` ask the running app (`main.cpp:320-335`);
    // with none running, `--settings` starts it with its settings window open.
    // `--open-panel <name>` names any panel in `control::PANELS` (they toggle), for the measurements as well.
    // `--icon-editor` is the icon editor's own name for it; with none running it starts the app with the editor open.
    let icon_editor_arg = args.iter().any(|a| a == "--icon-editor");
    let panel = otb_shell::outside::word(&args, "--open-panel")
        .and_then(|name| control::PANELS.iter().position(|p| *p == name))
        .or_else(|| icon_editor_arg.then(|| control::PANELS.iter().position(|p| *p == "icon-editor")).flatten());
    let open_settings = args.iter().any(|a| a == "--settings");
    if panel.is_some() || open_settings {
        // SAFETY: a lookup and a post to a window of the same name family.
        unsafe {
            if let Ok(control) = FindWindowW(&HSTRING::from(control_class_name()), None) {
                let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(windows::Win32::UI::WindowsAndMessaging::ASFW_ANY);
                let (message, which) = match panel {
                    Some(0) => (control::WIDGETS_MESSAGE, 0),
                    Some(i) => (control::PANEL_MESSAGE, i),
                    None => (control::SETTINGS_MESSAGE, 0),
                };
                let _ = PostMessageW(Some(control), message, windows::Win32::Foundation::WPARAM(which), Default::default());
                return 0;
            }
        }
        if panel.is_some() && !icon_editor_arg {
            return 0;
        }
    }
    // Maintenance paths (`main.cpp:305-318`), each run once without a window: 0 done, 2 an administrator needed, 1 not done.
    let word = |name: &str| args.iter().position(|a| a == name).map(|i| args.get(i + 1).cloned().unwrap_or_default());
    let code = |outcome| match outcome {
        otb_shell::maintenance::Outcome::Done => 0,
        otb_shell::maintenance::Outcome::NeedsAdministrator => 2,
        otb_shell::maintenance::Outcome::Failed => 1,
    };
    if let Some(digest) = word("--install-update") {
        return code(otb_shell::maintenance::install_update(&digest));
    }
    if word("--remove-classic").is_some() {
        return code(otb_shell::maintenance::remove_classic());
    }
    if word("--link-notifications").is_some() {
        let Ok(_com) = ComApartment::sta() else { return 1 };
        return code(otb_shell::maintenance::link_notifications(&DataStore::from_env().data_dir().join("notification-identity")));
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
    if let Ok(core) = DataStore::from_env().load_settings() {
        otb_shell::icon_theme::set_squircle(core.squircle_icons);
    }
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

/// Where a dock sits on `monitor` and what its pills are laid out for: the monitor's width, or for a side dock its
/// height (the work area's unless replacing).
fn dock_place(settings: &DockSettings, monitor: HMONITOR, replace: bool) -> (DockMetrics, DockInputs) {
    // SAFETY: monitor queries with initialised locals.
    let (info, scale) = unsafe {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut x, mut y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        (info, x as f32 / 96.0)
    };
    let metrics = DockMetrics { monitor: info.rcMonitor, work: info.rcWork, replace, edge: settings.edge, spacing: settings.spacing, auto_hide: false };
    let along = if !settings.edge.vertical() {
        info.rcMonitor.right - info.rcMonitor.left
    } else if replace {
        info.rcMonitor.bottom - info.rcMonitor.top
    } else {
        info.rcWork.bottom - info.rcWork.top
    };
    (metrics, inputs_from(settings, along as f32 / scale))
}

/// The monitors other than the main dock's that get a dock of their own (`DockDisplays::Rebuild`).
fn secondary_displays(settings: &DockSettings, main: HMONITOR) -> Vec<otb_dock::displays::Display> {
    let mut wanted = otb_dock::displays::resolve(&otb_dock::displays::screens(), &settings.monitor_selection);
    wanted.retain(|d| d.monitor != main.0 as usize);
    wanted
}

/// A panel asked for this loop turn (the dock's keys, the panels' own keys).
enum PanelIntent {
    Quick,
    Notices,
    Start,
    Drawer,
    /// The desktop overview (toggles).
    Overview,
    /// Alt+Tab (Shift: back): opens the strip or steps it.
    SwitchCycle(bool),
    /// An arrow, Home or End while the strip shows.
    SwitchNavigate(u16),
    /// Alt let go (true: switch) or the session broken off.
    SwitchFinish(bool),
    /// A quick settings page in place of quick settings.
    Page(otb_launcher::detail::Page),
    /// The search window with this question typed.
    Search(String),
    /// The calendar beside this window.
    Calendar(isize),
    /// The full-screen media sheet on the pointer's monitor (the settings' "전체화면 미디어").
    Fullscreen,
    /// The settings window.
    Settings,
    /// The icon editor (the settings' "아이콘 편집기").
    IconEditor,
}

/// What the window flight asks of the app. The media flight: something plays (the Now Bar's track), the option and
/// motion are on; a window is the playing app's when its AppUserModelID or executable is the session's; the capsule is
/// the Now Bar's. The genie (`MinimizeGenie`, replace mode, animations on): any other window on a dock folds into its
/// app's icon there.
struct FlightFeed<'a> {
    bar: Option<&'a otb_launcher::now_bar::NowBar>,
    on: bool,
    genie: bool,
    docks: Vec<&'a Dock>,
}

impl FlightFeed<'_> {
    fn playing(&self, window: windows::Win32::Foundation::HWND) -> bool {
        self.on && self.bar.is_some_and(|b| !b.playing_app().is_empty()) && self.media_window(window)
    }

    fn icon(&self, window: windows::Win32::Foundation::HWND) -> Option<(windows::Win32::Foundation::RECT, windows::Win32::Foundation::HWND)> {
        if !self.genie {
            return None;
        }
        self.docks.iter().find_map(|d| d.minimise_target(window).map(|r| (r, d.hwnd(otb_dock::surfaces::Piece::Apps))))
    }

    /// The playing app's window. Windows does not say which of an app's windows plays, so with several (a browser's)
    /// only the one whose title carries the track's title counts; the others fold into their dock icon.
    fn media_window(&self, window: windows::Win32::Foundation::HWND) -> bool {
        let Some(bar) = self.bar else { return false };
        let app = bar.playing_app().to_lowercase();
        if app.is_empty() {
            return false;
        }
        let windows = otb_dock::app_windows::list_app_windows(false);
        let mine: Vec<usize> = windows
            .iter()
            .filter(|w| {
                let exe = std::path::Path::new(&w.executable).file_name().map(|f| f.to_string_lossy().to_lowercase()).unwrap_or_default();
                w.app_id.to_lowercase() == app || exe == app
            })
            .map(|w| w.handle)
            .collect();
        if !mine.contains(&(window.0 as usize)) {
            return false;
        }
        mine.len() == 1 || title_carries(&window_title(window), bar.playing_title())
    }
}

/// A window's title (`GetWindowTextW`), empty when it has none.
fn window_title(window: windows::Win32::Foundation::HWND) -> String {
    let mut buffer = [0u16; 512];
    // SAFETY: fills a local buffer with at most its length.
    let length = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(window, &mut buffer) };
    String::from_utf16_lossy(&buffer[..length.max(0) as usize])
}

/// True when `title` contains the track's title (case ignored); never for an empty track title.
fn title_carries(title: &str, track: &str) -> bool {
    let track = track.trim();
    !track.is_empty() && title.to_lowercase().contains(&track.to_lowercase())
}

impl otb_desktop::flight::FlightHooks for FlightFeed<'_> {
    fn enabled(&self) -> bool {
        self.genie || (self.on && self.bar.is_some_and(|b| !b.playing_app().is_empty()))
    }

    /// Only the playing app's window is followed while in front; the genie's are measured when needed.
    fn tracks(&self, window: windows::Win32::Foundation::HWND) -> bool {
        self.playing(window)
    }

    /// A window flies when it is the playing app's (to the capsule) or, with the genie, on a dock (to its icon).
    fn media(&self, window: windows::Win32::Foundation::HWND) -> bool {
        self.playing(window) || self.icon(window).is_some()
    }

    fn target(&self, monitor: windows::Win32::Graphics::Gdi::HMONITOR) -> Option<(windows::Win32::Foundation::RECT, windows::Win32::Foundation::HWND)> {
        let bar = self.bar?;
        bar.flight_target(monitor).map(|r| (r, bar.hwnd()))
    }

    fn target_for(&self, window: windows::Win32::Foundation::HWND, monitor: windows::Win32::Graphics::Gdi::HMONITOR) -> Option<(windows::Win32::Foundation::RECT, windows::Win32::Foundation::HWND)> {
        if self.playing(window) {
            // The capsule (also while hidden with the dock), else the app's icon on a dock.
            if let Some(capsule) = self.target(monitor) {
                return Some(capsule);
            }
            tracing::info!(target: "flight", bar = self.bar.is_some(), shown = self.bar.is_some_and(|b| b.shown()), monitor = monitor.0 as usize, "no capsule for the playing window: its dock icon instead");
        }
        let found = self.icon(window);
        if found.is_none() {
            // Which window has no place, and what the docks hold, for the log.
            let seen = otb_dock::app_windows::list_app_windows(false).into_iter().find(|w| w.handle == window.0 as usize);
            let title: String = seen.as_ref().map_or(String::new(), |w| w.title.chars().take(32).collect());
            let counts: Vec<(usize, usize)> = self.docks.iter().map(|d| d.target_counts()).collect();
            tracing::info!(
                target: "flight",
                hwnd = window.0 as usize,
                listed = seen.is_some(),
                exe = %seen.as_ref().map_or("", |w| w.executable.as_str()),
                app_id = %seen.as_ref().map_or("", |w| w.app_id.as_str()),
                %title,
                genie = self.genie,
                ?counts,
                "no target: (table, row) per dock"
            );
        }
        found
    }
}

/// Windows' own "animation effects" (`SPI_GETCLIENTAREAANIMATION`); motion runs only with them.
fn system_animations() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW};
    let mut on = windows::core::BOOL(1);
    // SAFETY: reads one BOOL into a local.
    let _ = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&mut on as *mut windows::core::BOOL).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    on.as_bool()
}

/// A dock on another monitor: the same pins, style and services; no pinned tray (`trayAction` goes to the main
/// one), and with `SecondaryDockOpenWindowsOnly` only the apps open on its screen.
fn secondary_dock(comp: &mut WinComp, device: &GraphicsDevice, settings: &DockSettings, display: &otb_dock::displays::Display, lease: Option<&std::path::Path>, store: &DataStore) -> windows::core::Result<Dock> {
    let monitor = HMONITOR(display.monitor as *mut _);
    let (metrics, inputs) = dock_place(settings, monitor, lease.is_some());
    let look = otb_theme::WindowsLook::read();
    let style = settings.theme_style(look);
    let motion = MotionStyle { hover_grow: settings.hover_grow, ..MotionStyle::default() };
    let mut dock = Dock::new(comp, style, monitor, metrics, inputs, motion)?;
    dock.set_dark_ink(DockSettings::dark_ink(style, look));
    dock.set_seconds(settings.seconds);
    dock.set_services(DockServices { audio: Some(Arc::new(AudioService::new_win32())), wifi: Some(Arc::new(WifiService::new_win32())) });
    dock.set_screen_only(settings.secondary_open_windows_only);
    dock.set_band_lease(lease.map(std::path::Path::to_path_buf));
    let loaded = load_dock_pins(store);
    dock.set_pins(loaded.pins, &loaded.order);
    dock.show(comp, device)?;
    Ok(dock)
}

/// The monitor a full-screen app took (the window in front), so only the docks and bar there go away.
fn fullscreen_monitor() -> usize {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
    // SAFETY: plain foreground and monitor lookups.
    unsafe { MonitorFromWindow(windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow(), MONITOR_DEFAULTTONEAREST) }.0 as usize
}

/// The dock and the loop: pump, frame, then one paced frame while something moves, else sleep until a message or
/// the clock.
fn run_dock(start_key: bool, replace: Option<std::path::PathBuf>) -> windows::core::Result<()> {
    let store = DataStore::from_env();
    let settings = DockSettings::from_json(&store.load_value("settings.json").ok().flatten().unwrap_or_default());
    let device = GraphicsDevice::new()?;
    let mut comp = WinComp::new(&device)?;
    // The main dock: on the primary monitor, or the one `DockMonitor` names (`style::DockMonitor`).
    // SAFETY: the primary monitor's handle.
    let primary = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    let monitor = if settings.monitor_selection.is_empty() {
        primary
    } else {
        otb_dock::displays::resolve(&otb_dock::displays::screens(), &settings.monitor_selection).first().map_or(primary, |d| HMONITOR(d.monitor as *mut _))
    };
    let (metrics, inputs) = dock_place(&settings, monitor, replace.is_some());
    let motion = MotionStyle { hover_grow: settings.hover_grow, ..MotionStyle::default() };

    let control = control::ControlWindow::create(&control_class_name())?;
    // With the support on, the administrator helper starts and learns where Alt+Tab goes.
    otb_shell::admin::connect(control.hwnd().0 as isize);
    // Order of teardown: the hook, then the dock (feeds, tray, surfaces), then the device.
    let mut hook = None;
    if start_key {
        hook = otb_shell::StartKeyHook::install(control.hwnd(), control::NOTICE);
        match hook {
            Some(_) => {
                // Notice input switches only; Windows keeps Win, search, the switcher and task view.
                otb_shell::start_key_hook::with_state(|s| {
                    s.take_start = false;
                    // Win+S opens this app's search in replace mode, unless the settings keep Windows' (NativeSearch).
                    s.take_search = replace.is_some() && !settings.native_search;
                    // Alt+Tab shows the strip in replace mode, unless the settings keep Windows' own (NativeAltTab).
                    s.switcher_enabled = replace.is_some() && !settings.native_alt_tab;
                    // Win+Tab opens the overview in replace mode, unless the settings keep Windows' task view.
                    s.task_view_enabled = replace.is_some() && !settings.native_task_view;
                });
            }
            None => tracing::warn!("start key hook not installed"),
        }
    }
    let windows_look = otb_theme::WindowsLook::read();
    let style = settings.theme_style(windows_look);
    let mut dock = Dock::new(&comp, style, monitor, metrics, inputs, motion)?;
    dock.set_dark_ink(DockSettings::dark_ink(style, windows_look));
    dock.set_seconds(settings.seconds);
    dock.set_services(DockServices { audio: Some(Arc::new(AudioService::new_win32())), wifi: Some(Arc::new(WifiService::new_win32())) });
    let tray_source = Arc::new(PinnedTraySource::start());
    // The pinned tray sits on the dock, or on the top bar while there is one (set below).
    if !settings.top_bar {
        dock.set_tray_source(Some(Arc::clone(&tray_source)));
    }
    let loaded = load_dock_pins(&store);
    dock.set_pins(loaded.pins.clone(), &loaded.order);
    // Replace mode: maximised windows keep clear of the dock and its gaps (its own band, `band.rs`).
    dock.set_band_lease(replace.clone());
    dock.show(&mut comp, &device)?;
    // A dock on each other monitor the selection asks for; remade only when that set changes.
    let replacing = replace.is_some();
    let band_lease = replace.clone();
    // (the monitors asked for, the docks made on them with their monitor)
    let make_others = |comp: &mut WinComp| -> (Vec<otb_dock::displays::Display>, Vec<(usize, Dock)>) {
        let displays = secondary_displays(&settings, monitor);
        let docks = displays
            .iter()
            .filter_map(|d| secondary_dock(comp, &device, &settings, d, band_lease.as_deref(), &store).inspect_err(|e| tracing::warn!(%e, device = %d.device, "secondary dock")).ok().map(|dock| (d.monitor, dock)))
            .collect();
        (displays, docks)
    };
    let (mut other_displays, mut others) = make_others(&mut comp);
    // The Dynamic Island at the top centre of the primary monitor (`DynamicIsland`).
    let mut island = if settings.island {
        let services = otb_island::host::IslandServices {
            audio: Some(Arc::new(AudioService::new_win32())),
            media: Some(Arc::new(otb_winrt::media_session::MediaSessionService::new_winrt())),
        };
        let mut island = otb_island::host::Island::new(&comp, primary, &services, true).inspect_err(|e| tracing::warn!(%e, "island")).ok();
        if let Some(island) = &mut island {
            island.set_squircle(settings.squircle_island);
            if let Err(e) = island.show(&mut comp, &device) {
                tracing::warn!(%e, "island not shown");
            }
        }
        island
    } else {
        None
    };
    // New Windows notifications go to the island in place of their popups (`ShowNotice`); the ones there at start
    // are not new. Reading needs the user's earlier consent; this never asks for it.
    // The popups (`NoticeBanners`) pick what is new; the island and (later) the Buds popup take theirs first. None in
    // replace mode with NativeNotifications, or with NotificationPopups off (`NoticeBanners::muted`), as C++.
    let popups_muted = (replace.is_some() && settings.native_notifications) || !settings.notification_popups;
    let mut banners = (!popups_muted).then(otb_launcher::banners::Banners::new);
    let mut cue_at: Option<std::time::Instant> = None;
    // The Galaxy Buds card (`BudsPopup`): a Buds device connecting (the watcher, replace mode only, as C++) or
    // Samsung's own notice about it; with NotificationPopups and BudsConnectionPopups on and the C# app not running.
    let buds_on = settings.notification_popups && settings.buds_popups;
    let buds_watcher = (replace.is_some() && buds_on).then(otb_system::buds_watcher::BudsWatcher::start).flatten();
    let mut buds_popup: Option<otb_launcher::Panel<otb_launcher::buds_popup::BudsPopup>> = None;
    let notices = (!popups_muted).then(|| Arc::new(otb_winrt::notification_feed::NotificationFeedService::new_winrt()));
    let notice_sub = notices.as_ref().map(|service| {
        let target = control.hwnd().0 as isize;
        service.subscribe_with_wake(Arc::new(move || {
            // SAFETY: a stale window only makes the post fail.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(windows::Win32::Foundation::HWND(target as *mut _)), windows::Win32::UI::WindowsAndMessaging::WM_NULL, windows::Win32::Foundation::WPARAM(0), windows::Win32::Foundation::LPARAM(0)) };
        }))
    });
    // The top status bar on the main dock's monitor (`TopStatusBar`, or Dex).
    let mut top_bar = if settings.top_bar {
        let services = DockServices { audio: Some(Arc::new(AudioService::new_win32())), wifi: Some(Arc::new(WifiService::new_win32())) };
        let mut bar = otb_dock::topbar::TopBar::new(&comp, monitor, services).inspect_err(|e| tracing::warn!(%e, "top bar")).ok();
        if let Some(bar) = &mut bar {
            bar.set_tray_source(Some(Arc::clone(&tray_source)));
            if let Err(e) = bar.show(&mut comp, &device) {
                tracing::warn!(%e, "top bar not shown");
            }
        }
        bar
    } else {
        None
    };
    // The calendar, made at its first opening (`CalendarPanel`): the top bar's clock opens it under the bar.
    let mut calendar: Option<otb_launcher::Panel<otb_launcher::Calendar>> = None;
    // Quick settings from the dock's status key (`QuickPanel`), made at its first opening; it watches its sources
    // only while open.
    let mut quick: Option<otb_launcher::Panel<otb_launcher::Quick>> = None;
    // The notification centre from the dock clock (`NoticePanel`); reads Windows' notifications while open, never
    // asks for access by itself.
    let mut notice_panel: Option<otb_launcher::Panel<otb_launcher::Notices>> = None;
    // The Start menu (`StartMenu`), made at its first opening.
    let mut start_panel: Option<otb_launcher::Panel<otb_launcher::start::Start>> = None;
    // The search window (`SearchPanel`): from Start's field, made at its first opening.
    let mut search_panel: Option<otb_launcher::Panel<otb_launcher::search::Search>> = None;
    // All apps (`AppDrawer`): from Start's "모든 앱" and the search window's "앱 화면".
    let mut drawer: Option<otb_launcher::Panel<otb_launcher::drawer::Drawer>> = None;
    // The desktop overview (`Overview`): made on first use, its surfaces released 30 s after it hides.
    let mut overview: Option<otb_launcher::Panel<otb_launcher::overview::Overview>> = None;
    // The Alt+Tab strip (`WindowSwitcher`), fed by the keyboard hook in replace mode unless NativeAltTab.
    let mut switcher: Option<otb_launcher::Panel<otb_launcher::switcher::Switcher>> = None;
    let mut intents_early: Vec<PanelIntent> = Vec::new();
    if std::env::args().any(|a| a == "--settings") {
        intents_early.push(PanelIntent::Settings);
    }
    if std::env::args().any(|a| a == "--icon-editor") {
        intents_early.push(PanelIntent::IconEditor);
    }
    let mut buds_infos: Vec<(otb_launcher::buds_popup::BudsInfo, bool)> = Vec::new();
    // The quick settings pages (`DetailPanel`): the sound page from the players' output keys.
    let mut detail: Option<otb_launcher::Panel<otb_launcher::detail::Detail>> = None;
    let quick_services = otb_launcher::QuickServices {
        audio: Some(Arc::new(AudioService::new_win32())),
        wifi: Some(Arc::new(WifiService::new_win32())),
        brightness: Some(Arc::new(otb_system::BrightnessService::new_wmi())),
        media: Some(Arc::new(otb_winrt::media_session::MediaSessionService::new_winrt())),
        dnd: Some(Arc::new(otb_system::DndService::new_quiet_hours())),
        radios: Some(Arc::new(otb_winrt::radios::RadiosService::new_winrt())),
    };
    // The Now Bar on the bottom dock's line while something plays (`ShowNowBar`): the same media service as the
    // panels', subscribed only while it may show.
    let mut now_bar = (settings.edge == otb_dock::layout::Edge::Bottom && !settings.dex)
        .then(|| otb_launcher::now_bar::NowBar::new(&comp, quick_services.media.clone(), quick_services.audio.clone()).inspect_err(|e| tracing::warn!(%e, "now bar")).ok())
        .flatten();
    if let Some(bar) = &mut now_bar {
        let look = otb_theme::WindowsLook::read();
        bar.set_settings(&store.load_value("settings.json").ok().flatten().unwrap_or_default(), settings.theme_style(look), settings.animations && system_animations());
    }
    let mut now_line: Option<(isize, i32, i32, bool)> = None;
    let mut activity_watch: Option<otb_activity::watch::ActivityWatcher> = None;
    // The live activities beside the Now Bar on the same line (`ActivityChips`).
    let mut chips = now_bar.is_some().then(|| otb_launcher::activity_chips::ActivityChips::new(&comp).inspect_err(|e| tracing::warn!(%e, "activity chips")).ok()).flatten();
    // A full-screen app on the dock's monitor (the Now Bar leaves with the dock).
    let mut now_concealed = false;
    let dock_side = |settings: &DockSettings| otb_launcher::DockSide {
        monitor,
        edge: match settings.edge {
            otb_dock::layout::Edge::Left => 0,
            otb_dock::layout::Edge::Top => 1,
            otb_dock::layout::Edge::Right => 2,
            otb_dock::layout::Edge::Bottom => 3,
        },
        band: if settings.dex { 42.0 } else { 44.0 + 2.0 * settings.spacing },
    };
    tracing::info!(secondary = others.len(), "dock displays");
    // The dock first, then the hold: a dock that failed to show never leaves the screen with no taskbar at all.
    // A side dock keeps Windows' auto-hide even with DockReplaceLiveTray: held off, the hidden bottom taskbar would
    // keep an empty band under the windows (the tray is reached through Reveal instead).
    let live_tray = settings.replace_live_tray && !settings.edge.vertical();
    if settings.replace_live_tray && !live_tray {
        tracing::info!("side dock: DockReplaceLiveTray ignored, auto-hide kept");
    }
    // Replace mode with the top bar: its band is reserved (lease first), so windows keep clear of it.
    let top_band = match (&replace, &top_bar) {
        (Some(lease), Some(bar)) => otb_dock::topbar::TopBand::reserve(bar, lease),
        _ => None,
    };
    // Replace mode with the island and no top bar: the island holds the band (`Island::holdsBand`).
    let island_band = match (&replace, &island, &top_bar) {
        (Some(lease), Some(island), None) => otb_dock::topbar::TopBand::reserve_window(island.hwnd(), primary, island.scale(), lease),
        _ => None,
    };
    let lease_path = replace.clone();
    let mut takeover = replace.map(|lease| otb_dock::takeover::Takeover::new(lease, live_tray));
    // Replace mode: the volume and brightness bar in place of Windows' own (`Hud` with `OsdGate`), and Windows'
    // notification popup kept out of sight while the popups here show (`ToastGate`, only while notifications can be
    // read and the popups are on), as C++. Both record in the guard's lease before touching a window.
    let control_wake = {
        let target = control.hwnd().0 as isize;
        let wake: otb_winrt::Waker = Arc::new(move || {
            // SAFETY: a stale window only makes the post fail.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(windows::Win32::Foundation::HWND(target as *mut _)), windows::Win32::UI::WindowsAndMessaging::WM_NULL, windows::Win32::Foundation::WPARAM(0), windows::Win32::Foundation::LPARAM(0)) };
        });
        wake
    };
    let mut hud = lease_path.as_ref().map(|_| otb_launcher::hud::Hud::new(quick_services.audio.as_deref(), Arc::clone(&control_wake)));
    let mut osd_gate = lease_path.clone().map(|lease| otb_dock::shell_gates::WindowGate::new(otb_dock::shell_gates::GateKind::Osd, lease, true));
    let mut toast_gate = lease_path.clone().filter(|_| !popups_muted).map(|lease| otb_dock::shell_gates::WindowGate::new(otb_dock::shell_gates::GateKind::Toast, lease, false));
    // The installed apps read again as C# does (`CatalogRefresh`): replace mode only, at the start and when all apps opens.
    let mut catalog = lease_path.as_ref().map(|_| otb_launcher::catalog_refresh::CatalogRefresh::new(DataStore::from_env(), Arc::clone(&control_wake)));
    if let Some(list) = &mut catalog {
        list.refresh();
    }
    // The desktop widgets (`DesktopWidgets`), when on: children of the desktop's icon view. What plays and the Wi-Fi
    // are read only while a widget shows them.
    let start_widgets = || {
        let look = otb_theme::WindowsLook::read();
        DataStore::from_env().load_settings().ok().and_then(|core| otb_desktop::widgets::DesktopWidgets::start(&core, settings.theme_style(look), look.apps_dark))
    };
    let mut widgets = start_widgets();
    type WidgetFeeds = (
        Option<otb_winrt::Subscription<otb_winrt::MediaState, otb_winrt::MediaCommand, otb_winrt::media_session::MediaWorkerDriver<otb_winrt::WinRtMediaBackend>>>,
        Option<otb_winrt::Subscription<otb_system::wifi::WifiState, otb_system::WifiCommand, otb_system::wifi::WifiWorkerDriver<otb_system::Win32WifiBackend>>>,
    );
    let widget_feeds = |host: &Option<otb_desktop::widgets::DesktopWidgets>| -> WidgetFeeds {
        let Some(host) = host else { return (None, None) };
        (
            host.wants_media().then(|| quick_services.media.as_ref().map(|m| m.subscribe_with_wake(Arc::clone(&control_wake)))).flatten(),
            host.wants_wifi().then(|| quick_services.wifi.as_ref().map(|w| w.subscribe_with_wake(Arc::clone(&control_wake)))).flatten(),
        )
    };
    let (mut widget_media, mut widget_wifi) = widget_feeds(&widgets);
    // The widget gallery (`WidgetGallery`), from a widget's "위젯 추가": made on first use, released after it hides.
    let mut gallery: Option<otb_launcher::Panel<otb_launcher::gallery::Gallery>> = None;
    // "다른 앱 고르기" and the widget it answers for.
    let mut app_picker: Option<otb_launcher::Panel<otb_launcher::app_picker::AppPicker>> = None;
    let mut picking_for: Option<String> = None;
    // The full-screen media sheet (`FullscreenMedia`): made on first use, everything large let go as it hides.
    let mut fullscreen: Option<otb_launcher::Panel<otb_launcher::fullscreen::Fullscreen>> = None;
    // The settings window (`SettingsWindow`): an ordinary window, made on first use; what its pages ask is queued here.
    let mut settings_window: Option<otb_launcher::Panel<otb_settings::window::Settings>> = None;
    let mut icon_editor: Option<otb_launcher::Panel<otb_settings::icon_studio::IconStudio>> = None;
    let settings_queue: settings_host::Queue = Rc::default();
    let settings_states: Rc<RefCell<std::collections::HashMap<&'static str, bool>>> = Rc::default();
    // The playing app's window folding into the Now Bar's capsule (`MediaFlight`): only with the guard's lease (which
    // gives Windows' minimise animation back after a crash) and the option on.
    // Every UI version (the Now Bar shows from 8.5 on; AGENTS.md: features do not depend on the version). C++ asked
    // for Glass 9.5 (plan §9.1).
    let flight_on = settings.animations && system_animations();
    // The genie: every window on a dock folds into its app's icon (replace mode only: it needs the lease too).
    let (media_flight, genie_flight) = DataStore::from_env().load_settings().map_or((false, false), |s| (s.media_window_animation, s.minimize_genie));
    let genie_on = genie_flight && settings.animations && system_animations();
    let mut flight = lease_path
        .clone()
        .filter(|_| (media_flight && now_bar.is_some()) || genie_on)
        .map(|lease| otb_desktop::flight::MediaFlight::new(Some(lease)));
    let mut flight_last = std::time::Instant::now();
    let mut flight_app = String::new();
    // The power menus act only in the real app (not under an isolated data folder).
    if std::env::var_os("ONETASKBAR_DATA_FOLDER").is_none() {
        otb_launcher::system_actions::allow();
    }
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
    if let Some(bar) = &mut top_bar {
        bar.set_tray_reveal(tray_needs_reveal(&takeover));
    }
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
    // Full screen at start goes through the same path as a notice (below).
    let mut fullscreen_pending = control::fullscreen_now().then_some(true);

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
        if let Some(fullscreen) = fullscreen_pending.take().or_else(control::take_fullscreen)
            && fullscreen != concealed
        {
            concealed = fullscreen;
            // Only what is on the full-screen app's monitor goes away; all comes back when it ends.
            let on = fullscreen.then(fullscreen_monitor);
            dock.conceal(&mut comp, &device, on == Some(monitor.0 as usize))?;
            now_concealed = on == Some(monitor.0 as usize);
            for (at, other) in &mut others {
                other.conceal(&mut comp, &device, on == Some(*at))?;
            }
            if let Some(island) = &mut island {
                if on == Some(primary.0 as usize) {
                    island.hide();
                } else if !island.visible() {
                    island.show(&mut comp, &device)?;
                }
            }
            if let Some(bar) = &mut top_bar {
                if on == Some(monitor.0 as usize) {
                    bar.hide();
                } else if !bar.visible() {
                    bar.show(&mut comp, &device)?;
                }
            }
            tracing::info!(fullscreen, "docks concealed on the full-screen app's monitor");
        }
        // The Now Bar follows the start piece (the dock lays out again as apps come and go) and leaves while the
        // dock is away or concealed.
        if let Some(bar) = &mut now_bar {
            let mut start = windows::Win32::Foundation::RECT::default();
            // SAFETY: plain window read.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(dock.hwnd(otb_dock::surfaces::Piece::Start), &mut start) };
            // The line is the dock pill's top (the start piece sits 2 DIPs lower): the capsule's foot on the dock's.
            let mut pill = windows::Win32::Foundation::RECT::default();
            // SAFETY: plain window read.
            if unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(dock.hwnd(otb_dock::surfaces::Piece::Apps), &mut pill) }.is_ok() && pill.bottom > pill.top {
                start.top = pill.top;
            }
            let hidden = dock.away() || now_concealed;
            let line = (monitor.0 as isize, start.left, start.top, hidden);
            if now_line != Some(line) {
                now_line = Some(line);
                bar.set_dock((!hidden).then_some(otb_launcher::now_bar::NowBarDock { monitor, start }));
            }
            if let Some(row) = &mut chips {
                row.set_line((!hidden).then_some(otb_launcher::now_bar::NowBarDock { monitor, start }), bar.capsule_right());
                bar.set_waiting(row.waiting());
            }
        }
        let events = control::take_events();
        if events & control::TASKBAR_CREATED != 0 {
            dock.taskbar_created();
            // Explorer restarted: the gates watch its new process (and a restarted popup host).
            osd_gate.iter_mut().chain(toast_gate.iter_mut()).for_each(|g| {
                g.rehook();
                g.refresh();
            });
        }
        if events & control::TIME_CHANGED != 0 {
            dock.time_changed();
            others.iter_mut().for_each(|(_, d)| d.time_changed());
            if let Some(bar) = &mut top_bar {
                bar.time_changed();
            }
            if let Some(panel) = &mut calendar {
                panel.time_changed();
            }
        }
        if events & control::SHELL_CHANGED != 0 {
            // Transparency effects or the colour mode may have changed (`ImmersiveColorSet`): plate and ink together.
            let look = otb_theme::WindowsLook::read();
            let style = settings.theme_style(look);
            dock.set_style(style);
            dock.set_dark_ink(DockSettings::dark_ink(style, look));
            dock.set_auto_hide(&comp, user_auto_hide(&takeover));
            for (_, other) in &mut others {
                other.set_style(style);
                other.set_dark_ink(DockSettings::dark_ink(style, look));
                other.set_auto_hide(&comp, user_auto_hide(&takeover));
            }
            // A monitor's size, scale or work area changed: each dock lays out again where it is.
            let (metrics, inputs) = dock_place(&settings, monitor, replacing);
            dock.set_place(metrics, inputs.screen_width);
            if let Some(bar) = &mut top_bar {
                bar.refresh();
            }
            for (on, other) in &mut others {
                let (metrics, inputs) = dock_place(&settings, HMONITOR(*on as *mut _), replacing);
                other.set_place(metrics, inputs.screen_width);
            }
            // Monitors came or went (`WM_DISPLAYCHANGE`): the secondary docks are remade, between frames.
            if secondary_displays(&settings, monitor) != other_displays {
                others.clear();
                (other_displays, others) = make_others(&mut comp);
                for (_, other) in &mut others {
                    other.set_auto_hide(&comp, user_auto_hide(&takeover));
                }
                tracing::info!(secondary = others.len(), "dock displays changed");
            }
            if takeover.as_ref().is_none_or(|h| !h.revealed()) {
                dock.set_tray_reveal(tray_needs_reveal(&takeover));
                if let Some(bar) = &mut top_bar {
                    bar.set_tray_reveal(tray_needs_reveal(&takeover));
                }
            }
        }
        // Tray clicks with the taskbar down (`AppControl::ShowTray`): reveal, wait for its buttons (a rescan, 1 s at
        // most), click, then hold it again once the tray's flyout or menu is done with.
        let mut tray_requests = dock.take_tray_requests();
        if let Some(bar) = &mut top_bar {
            tray_requests.extend(bar.take_tray_requests());
        }
        for (key, context) in tray_requests {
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
        if events & control::OPEN_PANEL != 0 {
            for which in control::take_panels() {
                intents_early.push(match control::PANELS[which] {
                    "quick" => PanelIntent::Quick,
                    "notices" => PanelIntent::Notices,
                    "start" => PanelIntent::Start,
                    "apps" => PanelIntent::Drawer,
                    "overview" => PanelIntent::Overview,
                    "calendar" => PanelIntent::Calendar(dock.hwnd(otb_dock::surfaces::Piece::Status).0 as isize),
                    "search" => PanelIntent::Search(String::new()),
                    "fullscreen" => PanelIntent::Fullscreen,
                    "icon-editor" => PanelIntent::IconEditor,
                    _ => PanelIntent::Settings,
                });
            }
        }
        if events & control::OPEN_SETTINGS != 0 {
            intents_early.push(PanelIntent::Settings);
        }
        if events & control::OPEN_WIDGETS != 0
            && let Some(host) = &mut widgets
        {
            let mut at = windows::Win32::Foundation::POINT::default();
            // SAFETY: a plain pointer read.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at) };
            host.request_gallery(at);
        }
        if events & control::OPEN_SEARCH != 0 {
            intents_early.push(PanelIntent::Search(String::new()));
        }
        if events & control::TASK_VIEW != 0 {
            for (command, value) in control::take_switch() {
                use otb_shell::start_key_hook::{CMD_SWITCH_CYCLE, CMD_SWITCH_FINISH};
                match command {
                    usize::MAX => intents_early.push(PanelIntent::Overview),
                    CMD_SWITCH_CYCLE => intents_early.push(PanelIntent::SwitchCycle(value != 0)),
                    CMD_SWITCH_FINISH => intents_early.push(PanelIntent::SwitchFinish(value != 0)),
                    _ => intents_early.push(PanelIntent::SwitchNavigate(value as u16)),
                }
            }
        }
        if events & control::INPUT_CHANGED != 0 {
            dock.input_changed();
            others.iter().for_each(|(_, d)| d.input_changed());
            if let Some(bar) = &top_bar {
                bar.input_changed();
            }
        }
        let mut animating = dock.frame(&mut comp, &device);
        let mut actions = dock.take_actions();
        let mut reorders = dock.take_reorders();
        for (_, other) in &mut others {
            animating |= other.frame(&mut comp, &device);
            actions.extend(other.take_actions());
            reorders.extend(other.take_reorders());
        }
        // The activities (the Clock's timer and stopwatch, a recording) are watched once, for the island and the dock's
        // chips alike, and only while one of them shows (19a6a4a).
        let shows_activities = island.as_ref().is_some_and(|i| i.visible()) || chips.as_ref().is_some_and(|c| c.wanted());
        if shows_activities && activity_watch.is_none() {
            let target = dock.hwnd(otb_dock::surfaces::Piece::Apps).0 as isize;
            activity_watch = otb_activity::watch::ActivityWatcher::start(Arc::new(move || {
                // SAFETY: a stale window only makes the post fail.
                let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(windows::Win32::Foundation::HWND(target as *mut _)), windows::Win32::UI::WindowsAndMessaging::WM_NULL, windows::Win32::Foundation::WPARAM(0), windows::Win32::Foundation::LPARAM(0)) };
            }));
        } else if !shows_activities {
            activity_watch = None;
        }
        if let Some(watch) = &activity_watch {
            let found = watch.found();
            if let Some(island) = &mut island {
                island.set_activities(found.clone());
            }
            if let Some(row) = &mut chips {
                row.set_activities(found);
            }
        }
        if let Some(row) = &mut chips {
            row.frame(&mut comp, &device);
        }
        if let Some(latest) = notice_sub.as_ref().and_then(|s| s.receiver().try_iter().last())
            && let Some(popups) = &mut banners
        {
            if let Some(gate) = &mut toast_gate {
                gate.set_active(latest.access == otb_winrt::notification_feed::NotificationAccess::Allowed);
                // The popup host may have started (or been made again) since: found when a notification comes.
                gate.ensure_watching();
            }
            let mut samsung: Vec<otb_launcher::buds_popup::BudsInfo> = Vec::new();
            let shown = popups.observe(&mut comp, &device, dock_side(&settings), &latest, |item| {
                // Samsung's Buds notice goes to the Buds card (`popups->buds`), then the island (`popups->island`).
                if buds_on && let Some(info) = otb_launcher::buds_popup::samsung_buds_notice(item) {
                    samsung.push(info);
                    return true;
                }
                island.as_mut().is_some_and(|i| i.show_notice(item.clone()))
            });
            buds_infos.extend(samsung.into_iter().map(|info| (info, false)));
            // `NotificationAudio.Notify`: one cue per burst (750 ms apart).
            if !shown.is_empty()
                && let Some(file) = &settings.notification_sound
                && cue_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(750))
            {
                cue_at = Some(std::time::Instant::now());
                otb_system::play_chosen_sound(true, Some(std::path::Path::new(file)), "notification", &otb_system::WaveSoundPlayer);
            }
        }
        if let Some(watcher) = &buds_watcher {
            buds_infos.extend(watcher.take_connected().into_iter().map(|n| (otb_launcher::buds_popup::BudsInfo { name: n.device_name, detail: otb_i18n::t(&n.detail), source: None }, true)));
        }
        for (info, connection) in std::mem::take(&mut buds_infos) {
            if otb_storage::csharp_running() {
                continue;
            }
            let shown = buds_popup.as_ref().is_some_and(|p| p.visible());
            // The island takes it in place of the card (`card->island`).
            if !shown
                && let Some(i) = &mut island
            {
                let item = otb_winrt::notification_feed::NotificationItem { id: u32::MAX - 7, app_id: "OneTaskBar.Buds".into(), app_name: "Bluetooth".into(), title: info.name.clone(), body: info.detail.clone(), ..Default::default() };
                if i.show_notice(item) {
                    continue;
                }
            }
            if buds_popup.is_none() {
                buds_popup = otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} Galaxy Buds", otb_launcher::buds_popup::RADIUS, otb_launcher::PanelStyle::Rise, otb_launcher::buds_popup::BudsPopup::new())
                    .inspect_err(|e| tracing::warn!(%e, "Buds popup"))
                    .ok();
            }
            if let Some(panel) = &mut buds_popup
                && panel.content.accept(info, connection, shown)
            {
                panel.set_look(settings.theme_style(otb_theme::WindowsLook::read()), settings.animations && system_animations());
                let result = if shown { panel.place_again(&mut comp, &device, dock_side(&settings)) } else { panel.open(&mut comp, &device, dock_side(&settings)) };
                if let Err(e) = result {
                    tracing::warn!(%e, "Buds popup not shown");
                }
                panel.repaint();
            }
        }
        if let Some(panel) = &mut buds_popup {
            panel.frame(&mut comp, &device);
            animating |= panel.animating();
            for request in panel.content.take_requests() {
                match request {
                    otb_launcher::buds_popup::BudsRequest::Bluetooth => intents_early.push(PanelIntent::Page(otb_launcher::detail::Page::Bluetooth)),
                    otb_launcher::buds_popup::BudsRequest::Open(item) => {
                        if !item.app_id.is_empty() {
                            let target = windows::core::HSTRING::from(format!("shell:AppsFolder\\{}", item.app_id));
                            // SAFETY: opens the app with the shell.
                            unsafe { windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), &target, None, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL) };
                        }
                    }
                }
            }
        }
        if let Some(gate) = &mut toast_gate {
            gate.take_events();
        }
        if let Some(list) = &mut catalog
            && list.take_applied(settings.group_by_start_menu, settings.auto_folders)
            && let Some(panel) = &mut drawer
        {
            panel.content.apps_changed();
            panel.repaint();
        }
        if let Some(bar) = &mut hud {
            let busy = quick.as_ref().is_some_and(|q| q.visible());
            let island_on = island.is_some();
            let mut light = |percent: i32| island.as_mut().is_some_and(|i| i.show_brightness(percent));
            let mut world = otb_launcher::hud::HudWorld { busy, island: island_on, island_light: &mut light };
            if let Some(gate) = &mut osd_gate {
                for shown in gate.take_events() {
                    // Windows' bar came up: this one shows instead (and Windows' is hidden), or Windows' stays.
                    if let Some(level) = bar.replace(&mut world) {
                        bar.show(&mut comp, &device, dock_side(&settings), &mut world, level);
                        otb_dock::shell_gates::hide_window(shown);
                    }
                }
            }
            animating |= bar.frame(&mut comp, &device, dock_side(&settings), &mut world);
        }
        if let Some(popups) = &mut banners {
            animating |= popups.frame(&mut comp, &device, dock_side(&settings));
            for opened in popups.take_opened() {
                // The sender comes forward (`popups->open`); the app's own notices (the timer) open nothing.
                if !opened.app_id.is_empty() {
                    let target = windows::core::HSTRING::from(format!("shell:AppsFolder\\{}", opened.app_id));
                    // SAFETY: opens the app with the shell.
                    unsafe { windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), &target, None, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL) };
                }
            }
        }
        if let Some(island) = &mut island {
            island.frame(&mut comp, &device);
            animating |= island.animating();
            if island.take_sound_request() {
                // ponytail: the sound page comes with the quick settings panels (Phase 4).
                tracing::debug!("island asked for the sound page");
            }
            for opened in island.take_opened() {
                // The sender comes forward (`popups->open`). ponytail: the toast's own launch arguments come with the
                // notification centre.
                if !opened.app_id.is_empty() {
                    let target = windows::core::HSTRING::from(format!("shell:AppsFolder\\{}", opened.app_id));
                    // SAFETY: opens the app with the shell.
                    unsafe { windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), &target, None, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL) };
                }
            }
        }
        if let Some(bar) = &mut top_bar {
            bar.frame(&mut comp, &device);
            for action in bar.take_actions() {
                match action {
                    otb_dock::topbar::TopAction::Open(otb_dock::topbar::TopHit::Clock) => {
                        if calendar.is_none() {
                            calendar = otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} calendar", 30.0, otb_launcher::PanelStyle::Rise, otb_launcher::Calendar::default())
                                .inspect_err(|e| tracing::warn!(%e, "calendar"))
                                .ok();
                        }
                        if let Some(panel) = &mut calendar {
                            let look = otb_theme::WindowsLook::read();
                            panel.set_look(settings.theme_style(look), settings.animations && system_animations());
                            panel.set_owned(bar.windows());
                            panel.content.anchor = None;
                            if !panel.visible() {
                                panel.from_top(1);
                            }
                            if let Err(e) = panel.toggle(&mut comp, &device, dock_side(&settings)) {
                                tracing::warn!(%e, "calendar not shown");
                            }
                        }
                    }
                    // ponytail: the notification centre, tray panel and quick settings come with the next panels.
                    other => tracing::debug!(?other, "top bar action"),
                }
            }
        }
        // The desktop widgets: laid out again when the monitors or a wallpaper changed; fed what plays and the Wi-Fi;
        // their keys done here.
        if events & control::SHELL_CHANGED != 0 && widgets.as_ref().is_some_and(|w| w.outdated()) {
            // The old windows and feeds go before the new ones come.
            drop((widget_media.take(), widget_wifi.take(), widgets.take()));
            widgets = start_widgets();
            (widget_media, widget_wifi) = widget_feeds(&widgets);
            tracing::info!("desktop widgets laid out again");
        }
        if let Some(host) = &mut widgets {
            if events & control::TIME_CHANGED != 0 {
                host.time_changed();
            }
            if let Some(state) = widget_media.as_ref().and_then(|s| s.receiver().try_iter().last()) {
                host.set_media(state.active.then_some(otb_desktop::widgets::Media { title: state.title, artist: state.artist, playing: state.playing, app_id: state.app_id, cover: state.cover }));
            }
            if let Some(state) = widget_wifi.as_ref().and_then(|s| s.receiver().try_iter().last()) {
                host.set_wifi(otb_desktop::tiles_extra::WifiView { present: state.available, connected: state.connected, name: state.ssid, quality: state.signal });
            }
            host.pump();
            // A widget's right-click menu: run here (it needs the composition), blocking as the panels' menus; the
            // choice goes back to the widgets, which may lay themselves out again.
            if let Some((items, at)) = host.take_menu() {
                let style = settings.theme_style(otb_theme::WindowsLook::read());
                let chosen = otb_widgets::glass_menu_host::GlassMenuHost::new(&device, style).run(&mut comp, &device, items, at);
                host.menu_chosen(chosen);
                host.pump();
            }
            for action in host.take_actions() {
                match action {
                    otb_desktop::widgets::Action::Media(command) => {
                        if let Some(media) = &quick_services.media {
                            media.send(command);
                        }
                    }
                    otb_desktop::widgets::Action::OpenSearch => intents_early.push(PanelIntent::Search(String::new())),
                    otb_desktop::widgets::Action::Gallery(at) => {
                        if gallery.is_none() {
                            gallery = otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} 바탕화면 위젯", otb_launcher::gallery::RADIUS, otb_launcher::PanelStyle::Launcher, otb_launcher::gallery::Gallery::new())
                                .inspect_err(|e| tracing::warn!(%e, "widget gallery"))
                                .ok();
                        }
                        if let Some(panel) = &mut gallery {
                            let look = otb_theme::WindowsLook::read();
                            let style = settings.theme_style(look);
                            panel.content.coloured = style.fluid;
                            panel.content.dark = look.apps_dark;
                            panel.content.prepare(host.screen_count(), host.screen_at(at), Some(at));
                            panel.set_look(style, settings.animations && system_animations());
                            // SAFETY: plain monitor query.
                            let under = unsafe { windows::Win32::Graphics::Gdi::MonitorFromPoint(at, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY) };
                            if !panel.visible()
                                && let Err(e) = panel.toggle(&mut comp, &device, otb_launcher::DockSide { monitor: under, ..dock_side(&settings) })
                            {
                                tracing::warn!(%e, "widget gallery not shown");
                            }
                        }
                    }
                    otb_desktop::widgets::Action::OpenApp(app) => otb_dock::actions::open_app(&app),
                    otb_desktop::widgets::Action::PickApp(id) => {
                        if app_picker.is_none() {
                            app_picker = otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} 앱 고르기", 28.0, otb_launcher::PanelStyle::Launcher, otb_launcher::app_picker::AppPicker::default())
                                .inspect_err(|e| tracing::warn!(%e, "app picker"))
                                .ok();
                        }
                        if let Some(panel) = &mut app_picker {
                            picking_for = Some(id);
                            panel.set_look(settings.theme_style(otb_theme::WindowsLook::read()), settings.animations && system_animations());
                            if !panel.visible()
                                && let Err(e) = panel.toggle(&mut comp, &device, dock_side(&settings))
                            {
                                tracing::warn!(%e, "app picker not shown");
                            }
                        }
                    }
                }
            }
        }
        let mut intents: Vec<PanelIntent> = std::mem::take(&mut intents_early);
        for action in actions {
            match action {
                // The start piece (`SetStartAction`): Windows' own Start with NativeStartButton, else this app's.
                DockAction::StartClick if settings.system_start => otb_shell::start_key_hook::system_start(),
                DockAction::StartClick => intents.push(PanelIntent::Start),
                // The desktops key (`desktopsAction`): the overview in replace mode, else (or with NativeTaskView) Windows'
                // task view, as C++.
                DockAction::Click(otb_dock::layout::ItemHit::Desktops) if replacing && !settings.native_task_view => intents.push(PanelIntent::Overview),
                DockAction::Click(otb_dock::layout::ItemHit::Desktops) => otb_shell::start_key_hook::system_chord(otb_shell::start_key::VK_TAB),
                // The search key: this app's search panel, or Windows' search with NativeSearch.
                DockAction::Click(otb_dock::layout::ItemHit::Search) if settings.native_search => otb_shell::start_key_hook::system_chord(u32::from(b'S')),
                DockAction::Click(otb_dock::layout::ItemHit::Search) => intents.push(PanelIntent::Search(String::new())),
                DockAction::StatusClick(otb_dock::layout::StatusHit::Quick) => intents.push(PanelIntent::Quick),
                // The clock: the notification centre (`ToggleNotifications`). As in C++ (`main.cpp`): the dock's clock opens
                // the notification centre, the top bar's clock the calendar (`top->openCalendar`).
                DockAction::StatusClick(otb_dock::layout::StatusHit::Clock) => intents.push(PanelIntent::Notices),
                // ponytail: status panels, menus and the overflow are not ported; the dock already did app clicks.
                other => tracing::debug!(?other, "dock action"),
            }
        }
        for change in reorders {
            save_reorder(&store, &change);
            let reloaded = load_dock_pins(&store);
            dock.set_pins(reloaded.pins.clone(), &reloaded.order);
            for (_, other) in &mut others {
                other.set_pins(reloaded.pins.clone(), &reloaded.order);
            }
        }
        if let Some(panel) = &mut quick {
            panel.frame(&mut comp, &device);
            animating |= panel.animating();
            for request in panel.content.take_requests() {
                match request {
                    // The clock: the calendar beside quick settings.
                    otb_launcher::QuickRequest::Calendar => intents.push(PanelIntent::Calendar(panel.hwnd().0 as isize)),
                    otb_launcher::QuickRequest::Notices => intents.push(PanelIntent::Notices),
                    otb_launcher::QuickRequest::Page(page) => intents.push(PanelIntent::Page(page)),
                    otb_launcher::QuickRequest::Settings => intents.push(PanelIntent::Settings),
                    // ponytail: the power menu comes with its panel.
                    other => tracing::debug!(?other, "quick settings request"),
                }
            }
        }
        if let Some(bar) = &mut now_bar {
            bar.frame(&mut comp, &device);
            animating |= bar.animating();
            for request in bar.take_requests() {
                match request {
                    // ponytail: the sound page comes with the detail pages; Windows' own opens meanwhile.
                    otb_launcher::now_bar::NowBarRequest::Sound => intents.push(PanelIntent::Page(otb_launcher::detail::Page::Sound)),
                }
            }
        }
        if let Some(panel) = &mut start_panel {
            panel.frame(&mut comp, &device);
            animating |= panel.animating();
            for request in panel.content.take_requests() {
                match request {
                    // ponytail: the app drawer and the search window come with their panels; Windows' own meanwhile.
                    otb_launcher::start::StartRequest::AllApps => intents.push(PanelIntent::Drawer),
                    otb_launcher::start::StartRequest::Search(text) => intents.push(PanelIntent::Search(text)),
                    other => tracing::debug!(?other, "start request"),
                }
            }
        }
        if let Some(panel) = &mut detail {
            panel.frame(&mut comp, &device);
            animating |= panel.animating();
            for request in panel.content.take_requests() {
                match request {
                    otb_launcher::detail::DetailRequest::Back => intents.push(PanelIntent::Quick),
                }
            }
        }
        if let Some(panel) = &mut overview {
            panel.frame(&mut comp, &device);
            animating |= panel.animating();
        }
        if let Some(flying) = &mut flight {
            let feed = FlightFeed {
                bar: now_bar.as_ref().filter(|_| media_flight),
                on: flight_on,
                genie: genie_on,
                docks: std::iter::once(&dock).chain(others.iter().map(|(_, d)| d)).collect(),
            };
            let was_flying = flying.flying();
            // Windows this app opened that the flight folded: out of the capsule again, or as usual.
            for window in otb_dock::actions::take_flight_restores() {
                let window = windows::Win32::Foundation::HWND(window as *mut _);
                if !flying.prepare_restore(&comp, &feed, window) {
                    otb_dock::actions::bring_forward(window);
                }
            }
            let app = now_bar.as_ref().map_or(String::new(), |b| b.playing_app().to_owned());
            if app != flight_app {
                flight_app = app;
                flying.refresh(&comp, &feed);
            }
            flying.pump(&comp, &feed);
            // A window flying into (or out of) a hidden dock's icon: the dock comes out for it, then slides away
            // again on its own as after any visit.
            if !was_flying
                && flying.flying()
                && let Some(window) = flying.held()
            {
                for d in std::iter::once(&mut dock).chain(others.iter_mut().map(|(_, d)| d)) {
                    if d.minimise_target(window).is_some() {
                        d.reveal();
                    }
                }
            }
            let now = std::time::Instant::now();
            if flying.flying() {
                flying.step(&comp, now.duration_since(flight_last).as_secs_f64());
                animating = true;
            }
            flight_last = now;
            if flying.take_landed() {
                device.trim();
                comp.trim();
            }
            otb_dock::actions::set_flight_kept(flying.kept());
        }
        if let Some(panel) = &mut settings_window {
            panel.frame(&mut comp, &device);
            animating |= panel.animating();
        }
        if let Some(panel) = &mut icon_editor {
            panel.frame(&mut comp, &device);
            animating |= panel.animating();
        }
        let asked: Vec<settings_host::SettingsEvent> = settings_queue.borrow_mut().drain(..).collect();
        let mut said: Vec<String> = Vec::new();
        for event in asked {
            let mut say = |line: &str| said.push(line.to_owned());
            match event {
                settings_host::SettingsEvent::Changed(key) => {
                    tracing::info!(%key, "setting changed");
                    if key == "Language"
                        && let Ok(core) = DataStore::from_env().load_settings()
                    {
                        otb_shell::i18n::reload_from_settings(&core);
                    }
                    if key == "SquircleIcons" || key == "icon-overrides" {
                        let core = DataStore::from_env().load_settings().ok();
                        otb_shell::icon_theme::set_squircle(core.is_some_and(|c| c.squircle_icons));
                        if key == "icon-overrides" {
                            otb_shell::icon_theme::reload_rules();
                        }
                        dock.repaint_icons();
                        for (_, other) in &mut others {
                            other.repaint_icons();
                        }
                    }
                    if key.starts_with("Widget") || key == "DesktopWidgets" || key == "DualClockZone" || key == "SquircleIcons" || key == "icon-overrides" {
                        drop((widget_media.take(), widget_wifi.take(), widgets.take()));
                        widgets = start_widgets();
                        (widget_media, widget_wifi) = widget_feeds(&widgets);
                    }
                }
                settings_host::SettingsEvent::Action(name, value) => match name.as_str() {
                    "quit" => {
                        // SAFETY: ends this thread's loop.
                        unsafe { windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0) };
                    }
                    "fullscreen-media" => intents_early.push(PanelIntent::Fullscreen),
                    "widgets-add" | "widgets-arrange" | "widgets-default" => match &mut widgets {
                        None => say(&otb_i18n::t("바탕화면 위젯이 꺼져 있습니다")),
                        Some(host) if name == "widgets-arrange" => say(&otb_i18n::t(if host.arrange() { "위젯을 정리했습니다" } else { "C# One TaskBar이 실행 중이라 저장하지 않습니다" })),
                        Some(host) if name == "widgets-default" => say(&otb_i18n::t(if host.reset_default() { "기본 배치로 바꿨습니다" } else { "C# One TaskBar이 실행 중이라 저장하지 않습니다" })),
                        Some(host) => {
                            let mut at = windows::Win32::Foundation::POINT::default();
                            // SAFETY: a plain pointer read.
                            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at) };
                            host.request_gallery(at);
                        }
                    },
                    "notification-access" => {
                        if settings_host::has_identity() {
                            // With the identity only Windows' consent is left: ask for it (only on this press), and show its page.
                            let feed = notices.clone().unwrap_or_else(|| Arc::new(otb_winrt::notification_feed::NotificationFeedService::new_winrt()));
                            feed.send(otb_winrt::notification_feed::NotificationCommand::RequestAccess);
                            otb_desktop::catalog::launch("ms-settings:privacy-notifications");
                        } else if !otb_shell::maintenance::can_link_notifications() {
                            say(&otb_i18n::t("설치 프로그램으로 설치한 One TaskBar에서만 Windows 알림을 연결할 수 있습니다"));
                        } else if let Some(panel) = &settings_window {
                            settings_host::link_notifications(panel.content.reply());
                            say(&otb_i18n::t("Windows 확인을 기다립니다"));
                        }
                    }
                    "remove-classic" => {
                        if let Some(panel) = &settings_window
                            && settings_host::confirm(panel.hwnd().0 as isize, "이전 C# 버전을 삭제할까요? 설정, 고정한 앱, 위젯 배치는 그대로 남습니다.")
                        {
                            settings_host::remove_classic(panel.content.reply());
                            say(&otb_i18n::t("이전 C# 버전을 삭제하는 중입니다"));
                        }
                    }
                    "sound-notification" | "sound-charge" => {
                        let key = if name == "sound-charge" { "ChargeSoundFile" } else { "NotificationSoundFile" };
                        let file = DataStore::from_env().load_value("settings.json").ok().flatten().and_then(|v| v.get(key).and_then(|f| f.as_str()).map(str::to_owned));
                        if !otb_system::sound_file::play_chosen_sound(true, file.as_deref().map(std::path::Path::new), key, &otb_system::sound_file::WaveSoundPlayer) {
                            say(&otb_i18n::t("재생할 소리 파일이 없습니다"));
                        }
                    }
                    // The settings card plays it itself.
                    "charge-preview" => {}
                    "icon-editor" => intents_early.push(PanelIntent::IconEditor),
                    "replace" if (value != 0) != replacing => {
                        // `RestartApp`: the sign-in task follows, then a new run takes this one's place with the settings open.
                        if settings_host::restart(value != 0) {
                            // SAFETY: ends this thread's loop.
                            unsafe { windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0) };
                        } else {
                            say(&otb_i18n::t("다시 시작하지 못했습니다"));
                        }
                    }
                    "replace" => {}
                    "autohide" => {
                        // `takeover::SetAutoHide`: only while this run holds the taskbar.
                        if let Some(hold) = &mut takeover
                            && hold.set_user_auto_hide(value != 0)
                        {
                            dock.set_auto_hide(&comp, value != 0);
                            for (_, other) in &mut others {
                                other.set_auto_hide(&comp, value != 0);
                            }
                        } else {
                            say(&otb_i18n::t("Windows 작업표시줄을 대체하는 동안에만 바꿀 수 있습니다"));
                        }
                    }
                    "startup" => {
                        if !otb_shell::logon::set(value != 0, replacing) {
                            say(&otb_i18n::t("자동 시작을 바꾸지 못했습니다"));
                        }
                    }
                    "desktop-menu" => {
                        if let Some(panel) = &settings_window {
                            settings_host::desktop_menu(value != 0, panel.content.reply());
                        }
                    }
                    "admin" => {
                        if let Some(panel) = &settings_window {
                            settings_host::admin(value != 0, control.hwnd().0 as isize, panel.content.reply());
                            say(&otb_i18n::t("Windows 확인을 기다립니다"));
                        }
                    }
                    "wallpaper-apply" => {
                        if let Some(panel) = &settings_window {
                            say(&otb_i18n::t(settings_host::apply_wallpaper(panel.content.reply())));
                        }
                    }
                    "releases" => {
                        otb_desktop::catalog::launch("https://github.com/Bundelldebug/OneTaskBar/releases");
                    }
                    "feedback" => {
                        otb_desktop::catalog::launch(&format!("https://github.com/Bundelldebug/OneTaskBar/issues/new?title=&body=One%20TaskBar%20{}%20(Rust,%20UI%20{value})", env!("CARGO_PKG_VERSION")));
                    }
                    other => {
                        tracing::debug!(other, value, "settings action not native yet");
                        say(&otb_i18n::t("이 버전에서 아직 동작하지 않는 설정입니다"));
                    }
                },
            }
        }
        if let Some(panel) = &mut settings_window
            && let Some(line) = said.last()
        {
            panel.content.say(line);
            panel.repaint();
        }
        if let Some(panel) = &mut fullscreen {
            panel.frame(&mut comp, &device);
            animating |= panel.animating();
            for request in panel.content.take_requests() {
                match request {
                    otb_launcher::fullscreen::FullscreenRequest::Sound => intents_early.push(PanelIntent::Page(otb_launcher::detail::Page::Sound)),
                    otb_launcher::fullscreen::FullscreenRequest::Search => intents_early.push(PanelIntent::Search(String::new())),
                }
            }
        }
        if let Some(panel) = &mut app_picker {
            panel.frame(&mut comp, &device);
            animating |= panel.animating();
            if let Some(app) = panel.content.take_chosen()
                && let (Some(id), Some(host)) = (picking_for.take(), &mut widgets)
            {
                host.set_open_app(&id, &app);
                host.pump();
            }
        }
        if let Some(panel) = &mut gallery {
            panel.frame(&mut comp, &device);
            animating |= panel.animating();
            for request in panel.content.take_requests() {
                let otb_launcher::gallery::GalleryRequest::Add { family, span, screen, at } = request;
                if let Some(host) = &mut widgets {
                    let status = host.add_widget(family, span, screen, at);
                    host.pump();
                    panel.content.set_status(status);
                    panel.repaint();
                }
            }
        }
        if let Some(panel) = &mut switcher {
            panel.frame(&mut comp, &device);
            animating |= panel.animating();
        }
        if let Some(panel) = &mut drawer {
            panel.frame(&mut comp, &device);
            animating |= panel.animating();
            for request in panel.content.take_requests() {
                match request {
                    otb_launcher::drawer::DrawerRequest::Search(text) => intents.push(PanelIntent::Search(text)),
                }
            }
        }
        if let Some(panel) = &mut search_panel {
            panel.frame(&mut comp, &device);
            animating |= panel.animating();
            for request in panel.content.take_requests() {
                match request {
                    // ponytail: the app drawer comes next; Windows' Start meanwhile.
                    otb_launcher::search::SearchRequest::AppScreen => intents.push(PanelIntent::Drawer),
                    other => tracing::debug!(?other, "search request"),
                }
            }
        }
        if let Some(panel) = &mut notice_panel {
            panel.frame(&mut comp, &device);
            animating |= panel.animating();
            for request in panel.content.take_requests() {
                match request {
                    otb_launcher::NoticeRequest::Quick => intents.push(PanelIntent::Quick),
                    // ponytail: the sound page comes with the detail pages; Windows' own opens meanwhile.
                    otb_launcher::NoticeRequest::Sound => intents.push(PanelIntent::Page(otb_launcher::detail::Page::Sound)),
                    otb_launcher::NoticeRequest::Calendar => intents.push(PanelIntent::Calendar(panel.hwnd().0 as isize)),
                    // The sender comes forward. ponytail: the toast's own launch arguments come with activation.
                    otb_launcher::NoticeRequest::Open(item) => {
                        if !item.app_id.is_empty() {
                            let target = windows::core::HSTRING::from(format!("shell:AppsFolder\\{}", item.app_id));
                            // SAFETY: opens the app with the shell.
                            unsafe { windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), &target, None, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL) };
                        }
                    }
                }
            }
        }
        // The panels open one at a time (`only`): the one asked for toggles, the others go at once.
        for intent in intents {
            let look = otb_theme::WindowsLook::read();
            let (style, motion) = (settings.theme_style(look), settings.animations && system_animations());
            let status = dock.hwnd(otb_dock::surfaces::Piece::Status);
            match intent {
                PanelIntent::Quick => {
                    if quick.is_none() {
                        quick = otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} quick settings", otb_launcher::quick::RADIUS, otb_launcher::PanelStyle::Appear, otb_launcher::Quick::new(DataStore::from_env(), quick_services.clone()))
                            .inspect_err(|e| tracing::warn!(%e, "quick settings"))
                            .ok();
                    }
                    if let Some(panel) = &mut quick {
                        if !panel.visible() {
                            notice_panel.iter_mut().for_each(|n| n.hide_now());
                            calendar.iter_mut().for_each(|d| d.hide_now());
                            start_panel.iter_mut().for_each(|p| p.hide_now());
                            detail.iter_mut().for_each(|d| d.hide_now());
                        }
                        panel.set_look(style, motion);
                        panel.content.set_motion(motion);
                        panel.set_owned(vec![status]);
                        if let Err(e) = panel.toggle(&mut comp, &device, dock_side(&settings)) {
                            tracing::warn!(%e, "quick settings not shown");
                        }
                    }
                }
                PanelIntent::Notices => {
                    if notice_panel.is_none() {
                        let feed = notices.clone().unwrap_or_else(|| Arc::new(otb_winrt::notification_feed::NotificationFeedService::new_winrt()));
                        let services = otb_launcher::NoticeServices { feed: Some(feed), dnd: quick_services.dnd.clone(), media: quick_services.media.clone(), audio: quick_services.audio.clone() };
                        notice_panel = otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} notifications", otb_launcher::notice::RADIUS, otb_launcher::PanelStyle::Rise, otb_launcher::Notices::new(services))
                            .inspect_err(|e| tracing::warn!(%e, "notification centre"))
                            .ok();
                    }
                    if let Some(panel) = &mut notice_panel {
                        if !panel.visible() {
                            quick.iter_mut().for_each(|q| q.hide_now());
                            calendar.iter_mut().for_each(|d| d.hide_now());
                            start_panel.iter_mut().for_each(|p| p.hide_now());
                        }
                        panel.set_look(style, motion);
                        panel.set_owned(vec![status]);
                        if let Err(e) = panel.toggle(&mut comp, &device, dock_side(&settings)) {
                            tracing::warn!(%e, "notification centre not shown");
                        }
                    }
                }
                PanelIntent::SwitchCycle(reverse) => {
                    if switcher.is_none() {
                        switcher = otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} 창 전환", otb_launcher::switcher::RADIUS, otb_launcher::PanelStyle::Appear, otb_launcher::switcher::Switcher::new(DataStore::from_env()))
                            .inspect_err(|e| tracing::warn!(%e, "switcher"))
                            .ok();
                    }
                    if let Some(panel) = &mut switcher {
                        if panel.content.active() {
                            panel.content.cycle(reverse);
                            panel.repaint();
                        } else {
                            // SAFETY: plain window query.
                            let front = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
                            if panel.content.begin(reverse, front) {
                                // Panels and popups close before the strip appears (`PrepareWindowSwitcher`).
                                overview.iter_mut().for_each(|p| p.hide_now());
                                quick.iter_mut().for_each(|q| q.hide_now());
                                notice_panel.iter_mut().for_each(|n| n.hide_now());
                                calendar.iter_mut().for_each(|d| d.hide_now());
                                start_panel.iter_mut().for_each(|p| p.hide_now());
                                search_panel.iter_mut().for_each(|p| p.hide_now());
                                drawer.iter_mut().for_each(|p| p.hide_now());
                                detail.iter_mut().for_each(|p| p.hide_now());
                                panel.set_look(style, motion);
                                let side = otb_launcher::DockSide { monitor: panel.content.monitor(), ..dock_side(&settings) };
                                if let Err(e) = panel.open(&mut comp, &device, side) {
                                    tracing::warn!(%e, "switcher not shown");
                                    panel.content.finish(false);
                                }
                            } else {
                                otb_shell::start_key_hook::with_state(|s| s.switch_ended());
                            }
                        }
                    }
                }
                PanelIntent::SwitchNavigate(vk) => {
                    if let Some(panel) = switcher.as_mut().filter(|p| p.content.active()) {
                        panel.content.navigate(vk);
                        panel.repaint();
                    }
                }
                PanelIntent::SwitchFinish(commit) => {
                    if let Some(panel) = &mut switcher {
                        panel.content.finish(commit);
                        panel.hide_now();
                    }
                }
                PanelIntent::Settings => {
                    if settings_window.is_none() {
                        let services = otb_settings::window::SettingsServices {
                            host: Box::new(settings_host::AppHost { queue: Rc::clone(&settings_queue), states: Rc::clone(&settings_states) }),
                            ask: Rc::new(settings_host::AppAsk::default()),
                            classic: otb_shell::maintenance::classic_present(),
                        };
                        settings_window = otb_launcher::Panel::new(&comp, "One TaskBar \u{c124}\u{c815}", 28.0, otb_launcher::PanelStyle::Launcher, otb_settings::window::Settings::new(services))
                            .inspect_err(|e| tracing::warn!(%e, "settings"))
                            .ok();
                    }
                    if let Some(panel) = &mut settings_window {
                        {
                            let mut states = settings_states.borrow_mut();
                            states.insert("replace", replacing);
                            states.insert("autohide", takeover.as_ref().map_or_else(otb_dock::takeover::windows_auto_hide, |h| h.user_auto_hide()));
                            states.insert("startup", otb_shell::logon::enabled());
                            states.insert("desktop-menu", otb_shell::menu_entry::present());
                            states.insert("admin", otb_shell::admin::registered());
                        }
                        let look = otb_theme::WindowsLook::read();
                        panel.content.set_dark(style.dark || look.apps_dark);
                        panel.set_look(style, motion);
                        panel.content.set_motion(motion);
                        if !panel.visible()
                            && let Err(e) = panel.toggle(&mut comp, &device, dock_side(&settings))
                        {
                            tracing::warn!(%e, "settings not shown");
                        }
                    }
                }
                PanelIntent::IconEditor => {
                    if icon_editor.is_none() {
                        // What it saves reaches the dock and the widgets as the settings' own writes do.
                        let queue = Rc::clone(&settings_queue);
                        let changed = Box::new(move |key: &str| queue.borrow_mut().push(settings_host::SettingsEvent::Changed(key.to_owned())));
                        icon_editor = otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} \u{c544}\u{c774}\u{cf58} \u{d3b8}\u{c9d1}\u{ae30}", 28.0, otb_launcher::PanelStyle::Launcher, otb_settings::icon_studio::IconStudio::new(changed))
                            .inspect_err(|e| tracing::warn!(%e, "icon editor"))
                            .ok();
                    }
                    if let Some(panel) = &mut icon_editor {
                        let look = otb_theme::WindowsLook::read();
                        panel.content.set_dark(style.dark || look.apps_dark);
                        panel.set_look(style, motion);
                        if !panel.visible()
                            && let Err(e) = panel.toggle(&mut comp, &device, dock_side(&settings))
                        {
                            tracing::warn!(%e, "icon editor not shown");
                        }
                    }
                }
                PanelIntent::Fullscreen => {
                    if fullscreen.is_none() {
                        let services = otb_launcher::fullscreen::FullscreenServices { media: quick_services.media.clone(), audio: quick_services.audio.clone(), dnd: quick_services.dnd.clone() };
                        fullscreen = otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} 전체화면 미디어", 0.0, otb_launcher::PanelStyle::Appear, otb_launcher::fullscreen::Fullscreen::new(services))
                            .inspect_err(|e| tracing::warn!(%e, "full-screen media"))
                            .ok();
                    }
                    if let Some(panel) = &mut fullscreen {
                        let mut cursor = windows::Win32::Foundation::POINT::default();
                        // SAFETY: plain cursor and monitor queries.
                        let under = unsafe {
                            let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut cursor);
                            windows::Win32::Graphics::Gdi::MonitorFromPoint(cursor, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY)
                        };
                        if !panel.visible() {
                            panel.content.prepare(under);
                        }
                        panel.set_look(style, motion);
                        if let Err(e) = panel.toggle(&mut comp, &device, otb_launcher::DockSide { monitor: under, ..dock_side(&settings) }) {
                            tracing::warn!(%e, "full-screen media not shown");
                        }
                    }
                }
                PanelIntent::Overview => {
                    if overview.is_none() {
                        overview = otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} 데스크톱 전환", 0.0, otb_launcher::PanelStyle::Appear, otb_launcher::overview::Overview::new())
                            .inspect_err(|e| tracing::warn!(%e, "overview"))
                            .ok();
                    }
                    if let Some(panel) = &mut overview {
                        if !panel.visible() {
                            // Panels and popups close before it appears (`prepare`).
                            quick.iter_mut().for_each(|q| q.hide_now());
                            notice_panel.iter_mut().for_each(|n| n.hide_now());
                            calendar.iter_mut().for_each(|d| d.hide_now());
                            start_panel.iter_mut().for_each(|p| p.hide_now());
                            search_panel.iter_mut().for_each(|p| p.hide_now());
                            drawer.iter_mut().for_each(|p| p.hide_now());
                            detail.iter_mut().for_each(|p| p.hide_now());
                        }
                        panel.set_look(style, motion);
                        // The pointer's monitor.
                        let mut cursor = windows::Win32::Foundation::POINT::default();
                        // SAFETY: plain cursor query.
                        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut cursor) };
                        // SAFETY: plain monitor query.
                        let under = unsafe { windows::Win32::Graphics::Gdi::MonitorFromPoint(cursor, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY) };
                        let side = otb_launcher::DockSide { monitor: under, ..dock_side(&settings) };
                        if let Err(e) = panel.toggle(&mut comp, &device, side) {
                            tracing::warn!(%e, "overview not shown");
                        }
                    }
                }
                PanelIntent::Start => {
                    if start_panel.is_none() {
                        start_panel = otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} start", otb_launcher::start::RADIUS, otb_launcher::PanelStyle::Launcher, otb_launcher::start::Start::new(DataStore::from_env()))
                            .inspect_err(|e| tracing::warn!(%e, "start menu"))
                            .ok();
                    }
                    if let Some(panel) = &mut start_panel {
                        if !panel.visible() {
                            quick.iter_mut().for_each(|q| q.hide_now());
                            notice_panel.iter_mut().for_each(|n| n.hide_now());
                            calendar.iter_mut().for_each(|d| d.hide_now());
                        }
                        panel.set_look(style, motion);
                        panel.set_owned(vec![dock.hwnd(otb_dock::surfaces::Piece::Start)]);
                        if let Err(e) = panel.toggle(&mut comp, &device, dock_side(&settings)) {
                            tracing::warn!(%e, "start menu not shown");
                        }
                    }
                }
                PanelIntent::Search(text) => {
                    if search_panel.is_none() {
                        search_panel = otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} search", otb_launcher::search::RADIUS, otb_launcher::PanelStyle::Launcher, otb_launcher::search::Search::new(DataStore::from_env()))
                            .inspect_err(|e| tracing::warn!(%e, "search"))
                            .ok();
                    }
                    if let Some(panel) = &mut search_panel {
                        start_panel.iter_mut().for_each(|p| p.hide_now());
                        quick.iter_mut().for_each(|q| q.hide_now());
                        notice_panel.iter_mut().for_each(|n| n.hide_now());
                        panel.set_look(style, motion);
                        panel.set_owned(vec![dock.hwnd(otb_dock::surfaces::Piece::Start)]);
                        if let Err(e) = panel.open(&mut comp, &device, dock_side(&settings)) {
                            tracing::warn!(%e, "search not shown");
                        }
                        drawer.iter_mut().for_each(|d| d.hide_now());
                        panel.content.set_query(&text);
                        panel.repaint();
                    }
                }
                PanelIntent::Drawer => {
                    if let Some(list) = &mut catalog {
                        list.refresh();
                    }
                    if drawer.is_none() {
                        drawer = otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} apps", otb_launcher::drawer::RADIUS, otb_launcher::PanelStyle::Launcher, otb_launcher::drawer::Drawer::new(DataStore::from_env()))
                            .inspect_err(|e| tracing::warn!(%e, "all apps"))
                            .ok();
                    }
                    if let Some(panel) = &mut drawer {
                        start_panel.iter_mut().for_each(|p| p.hide_now());
                        search_panel.iter_mut().for_each(|p| p.hide_now());
                        quick.iter_mut().for_each(|q| q.hide_now());
                        notice_panel.iter_mut().for_each(|n| n.hide_now());
                        panel.set_look(style, motion);
                        panel.set_owned(vec![dock.hwnd(otb_dock::surfaces::Piece::Start)]);
                        if let Err(e) = panel.toggle(&mut comp, &device, dock_side(&settings)) {
                            tracing::warn!(%e, "all apps not shown");
                        }
                    }
                }
                PanelIntent::Page(page) => {
                    if detail.is_none() {
                        detail = otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} page", otb_launcher::detail::RADIUS, otb_launcher::PanelStyle::Rise, otb_launcher::detail::Detail::new(quick_services.clone()))
                            .inspect_err(|e| tracing::warn!(%e, "quick settings page"))
                            .ok();
                    }
                    if let Some(panel) = &mut detail {
                        quick.iter_mut().for_each(|q| q.hide_now());
                        notice_panel.iter_mut().for_each(|n| n.hide_now());
                        panel.hide_now();
                        panel.content.set_page(page);
                        panel.set_look(style, motion);
                        panel.set_owned(vec![status]);
                        if let Err(e) = panel.open(&mut comp, &device, dock_side(&settings)) {
                            tracing::warn!(%e, "quick settings page not shown");
                        }
                    }
                }
                PanelIntent::Calendar(beside) => {
                    if calendar.is_none() {
                        calendar = otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} calendar", 30.0, otb_launcher::PanelStyle::Rise, otb_launcher::Calendar::default()).ok();
                    }
                    if let Some(days) = &mut calendar {
                        let beside = windows::Win32::Foundation::HWND(beside as *mut _);
                        let mut rect = windows::Win32::Foundation::RECT::default();
                        // SAFETY: plain window read.
                        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(beside, &mut rect) };
                        days.content.anchor = Some(rect);
                        days.set_look(style, motion);
                        days.set_owned(vec![beside]);
                        let _ = days.toggle(&mut comp, &device, dock_side(&settings));
                    }
                }
            }
        }
        if let Some(panel) = &mut calendar {
            panel.frame(&mut comp, &device);
            animating |= panel.animating();
        }
        let hook_due = otb_launcher::panel::release_hook(std::time::Instant::now());
        if animating {
            pacer.wait_frame();
            continue;
        }
        let next = std::iter::once(&dock).chain(others.iter().map(|(_, d)| d)).filter_map(Dock::next_wake).chain(top_bar.as_ref().and_then(|b| b.next_wake())).chain(island.as_ref().and_then(|i| i.next_wake())).chain(calendar.as_ref().and_then(|c| c.next_wake())).chain(quick.as_ref().and_then(|q| q.next_wake())).chain(notice_panel.as_ref().and_then(|n| n.next_wake())).chain(start_panel.as_ref().and_then(|p| p.next_wake())).chain(search_panel.as_ref().and_then(|p| p.next_wake())).chain(drawer.as_ref().and_then(|p| p.next_wake())).chain(detail.as_ref().and_then(|p| p.next_wake())).chain(overview.as_ref().and_then(|p| p.next_wake())).chain(gallery.as_ref().and_then(|p| p.next_wake())).chain(app_picker.as_ref().and_then(|p| p.next_wake())).chain(fullscreen.as_ref().and_then(|p| p.next_wake())).chain(settings_window.as_ref().and_then(|p| p.next_wake())).chain(icon_editor.as_ref().and_then(|p| p.next_wake())).chain(flight.as_ref().and_then(|f| f.next_wake())).chain(switcher.as_ref().and_then(|p| p.next_wake())).chain(banners.as_ref().and_then(|b| b.next_wake())).chain(buds_popup.as_ref().and_then(|p| p.next_wake())).chain(hud.as_ref().and_then(|h| h.next_wake())).chain(now_bar.as_ref().and_then(|b| b.next_wake())).chain(chips.as_ref().and_then(|c| c.next_wake())).chain(hook_due.map(|at| at.saturating_duration_since(std::time::Instant::now()))).chain(otb_dock::actions::flight_restores_pending().then_some(std::time::Duration::ZERO)).min();
        let mut wait = next.map_or(INFINITE, |w| w.min(Duration::from_secs(3600)).as_millis() as u32);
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
    // The bands first, so the taskbars' restore finds no band left and removes the lease.
    drop(top_band);
    drop(island_band);
    drop(takeover);
    drop(hook);
    drop(notice_sub);
    drop(island);
    drop(chips);
    drop(now_bar);
    drop(quick);
    drop(notice_panel);
    drop(start_panel);
    drop(search_panel);
    drop(drawer);
    drop(detail);
    drop(overview);
    drop(gallery);
    drop(app_picker);
    drop(fullscreen);
    drop(settings_window);
    drop(icon_editor);
    drop(flight);
    drop(switcher);
    drop(banners);
    drop(buds_popup);
    drop(buds_watcher);
    // Windows' bar and popup come back before the taskbar.
    drop(osd_gate);
    drop(toast_gate);
    drop(hud);
    drop(calendar);
    otb_launcher::panel::shutdown_hook();
    drop(top_bar);
    drop(others);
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

#[cfg(test)]
mod tests {
    use super::title_carries;

    #[test]
    fn only_the_window_titled_with_the_track_is_the_playing_one() {
        assert!(title_carries("Lofi Beats - YouTube - Chrome", "lofi beats"));
        assert!(!title_carries("Inbox - Gmail - Chrome", "Lofi Beats"));
        assert!(!title_carries("Anything", "  "), "no track title, no match");
    }
}
