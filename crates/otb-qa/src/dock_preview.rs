//! `otb-qa dock-preview [seconds] [--self-test]`: runs a [`Dock`] on the primary monitor with sample apps and live
//! pointer input, driven the way the app's loop will (frames only while something moves, otherwise asleep until a
//! message or the clock). Actions are printed. `--self-test` posts a synthetic hover, press and release on the first
//! app and the clock and exits 0 only if both clicks come back.

use std::time::{Duration, Instant};

use otb_dock::dock::Dock;
use otb_dock::input::{DockAction, MotionStyle};
use otb_dock::layout::{ClockMode, DockInputs, ItemHit, PowerSlot, StatusHit};
use otb_dock::state::{DockItem, Pin};
use std::sync::Arc;

use otb_dock::feeds::DockServices;
use otb_dock::status::StatusScene;
use otb_system::{AudioCommand, AudioService, WifiService};
use otb_dock::surfaces::{DockMetrics, Piece};
use otb_gfx::{ComApartment, FramePacer, GraphicsDevice, WinComp};
use otb_theme::ThemeStyle;
use windows::Win32::Foundation::{LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, PostMessageW,
    QS_ALLINPUT, TranslateMessage, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
};

fn sample_items() -> Vec<DockItem> {
    // Pinned: two "running" (fake window ids, so a click only tries to activate them), a missing program
    // (placeholder) and a packaged app; one unpinned running.
    let app = |exe: &str, pinned: bool, windows: Vec<usize>| DockItem {
        windows,
        ..DockItem::new(Pin { key: exe.into(), name: exe.rsplit('\\').next().unwrap_or(exe).trim_end_matches(".exe").into(), executable: exe.into(), ..Default::default() }, pinned)
    };
    vec![
        app(r"C:\Windows\explorer.exe", true, vec![1]),
        app(r"C:\Windows\System32\notepad.exe", true, vec![2]),
        app(r"C:\Windows\System32\cmd.exe", true, vec![]),
        app(r"C:\Windows\System32\mspaint.exe", true, vec![]),
        DockItem::new(Pin { key: "calculator".into(), app_id: "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into(), ..Default::default() }, true),
        app(r"C:\Windows\System32\Taskmgr.exe", false, vec![3]),
    ]
}

/// A one-colour ring (painted in the ink) and a coloured square (kept as it is), 16x16.
fn sample_tray() -> Vec<otb_system::PinnedTrayItem> {
    use otb_system::tray_pixels::TrayIconImage;
    let ring: Vec<u32> = (0..256)
        .map(|i| {
            let (x, y) = ((i % 16) as f32 - 7.5, (i / 16) as f32 - 7.5);
            let d = (x * x + y * y).sqrt();
            if (4.0..7.0).contains(&d) { 0xFFFF_FFFF } else { 0 }
        })
        .collect();
    let square: Vec<u32> = (0..256).map(|i| if (i % 16) < 8 { 0xFFE0_3020 } else { 0xFF20_80E0 }).collect();
    vec![
        otb_system::PinnedTrayItem { key: "sample-ring".into(), name: "Ring".into(), image: TrayIconImage { width: 16, height: 16, pixels: ring } },
        otb_system::PinnedTrayItem { key: "sample-square".into(), name: "Square".into(), image: TrayIconImage { width: 16, height: 16, pixels: square } },
    ]
}

pub fn run(args: &[String]) -> i32 {
    let self_test = args.iter().any(|a| a == "--self-test");
    // The squircle icon option, as the app reads it.
    if let Ok(core) = otb_storage::DataStore::from_env().load_settings() {
        otb_shell::icon_theme::set_squircle(core.squircle_icons);
    }
    let auto_hide = args.iter().any(|a| a == "--auto-hide");
    // `--more`: two apps on the pill, the rest behind "more", whose panel is clicked open after a second.
    let more = args.iter().any(|a| a == "--more");
    // `--tip`: rests on the app with no windows; its name tooltip must show after 400 ms.
    let tip = args.iter().any(|a| a == "--tip");
    let mut tip_state = 0u8;
    // `--dex`: the Dex bar (always at the bottom).
    let dex = args.iter().any(|a| a == "--dex");
    // `--edge N`: DockEdge 0 left, 1 top, 2 right, 3 bottom (default).
    let edge = args.iter().position(|a| a == "--edge").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).map_or(otb_dock::layout::Edge::Bottom, otb_dock::layout::Edge::from_setting);
    let seconds: u64 = args
        .iter()
        .enumerate()
        .filter(|(i, _)| *i == 0 || args[i - 1] != "--edge")
        .find_map(|(_, s)| s.parse().ok())
        .unwrap_or(if self_test { 3 } else { 5 });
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
        screen_width: if edge.vertical() { (info.rcWork.bottom - info.rcWork.top) as f32 } else { (info.rcMonitor.right - info.rcMonitor.left) as f32 } / scale,
        edge,
        dex,
        edge_gap: 12.0,
        start_gap: 12.0,
        search_button: true,
        desktops_button: true,
        apps_left: false,
        unpinned: Vec::new(),
        forced_capacity: more.then_some(3),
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
    let metrics = DockMetrics { monitor: info.rcMonitor, work: info.rcWork, replace: false, edge, spacing: 12.0, auto_hide: false };
    let mut dock = match Dock::new(&comp, ThemeStyle::default(), monitor, metrics, inputs, MotionStyle::default()) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("dock failed: {e}");
            return 1;
        }
    };
    // Real audio, Wi-Fi, battery and input letter; the notices are a sample value.
    let audio = Arc::new(AudioService::new_win32());
    let services = DockServices { audio: Some(Arc::clone(&audio)), wifi: Some(Arc::new(WifiService::new_win32())) };
    dock.set_services(services);
    dock.set_tray_source(Some(Arc::new(otb_system::PinnedTraySource::start())));
    dock.set_status(StatusScene { notices: 3, ..Default::default() });
    // `--previews`: the first app owns the window in front now (and one more top-level window), so resting on it
    // shows real thumbnails.
    let previews = args.iter().any(|a| a == "--previews");
    let mut items = sample_items();
    if previews {
        // SAFETY: plain window reads.
        let front = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        items[0].windows = vec![front.0 as usize];
        items[0].pin.name = "Preview test".into();
    }
    let mut preview_state = 0u8;
    // `--island`: the island at the top centre; a volume moment at 1 s, a charge at 2.5 s.
    // `--island-record`: a video held open for writing in a scratch recordings folder, as a recorder does.
    let _recording = if args.iter().any(|a| a == "--island-record") {
        use std::os::windows::fs::OpenOptionsExt;
        let folder = std::env::temp_dir().join("otb-island-record");
        let _ = std::fs::create_dir_all(&folder);
        // SAFETY: set before any thread reads the environment (the island's watcher starts below).
        unsafe { std::env::set_var("ONETASKBAR_RECORDINGS_FOLDER", &folder) };
        std::fs::OpenOptions::new().create(true).truncate(true).write(true).share_mode(1).open(folder.join("2026-12-11 14-03-22.mp4")).ok()
    } else {
        None
    };
    let mut island = if args.iter().any(|a| a == "--island" || a == "--island-card" || a == "--island-record" || a == "--island-notice") {
        let services = otb_island::host::IslandServices { audio: Some(Arc::clone(&audio)), media: Some(Arc::new(otb_winrt::media_session::MediaSessionService::new_winrt())) };
        let mut island = otb_island::host::Island::new(&comp, monitor, &services, true).ok();
        if let Some(island) = &mut island {
            // `--squircle`: the squircle style.
            island.set_squircle(args.iter().any(|a| a == "--squircle"));
        }
        if let Some(island) = &mut island
            && let Err(e) = island.show(&mut comp, &device)
        {
            eprintln!("island failed: {e}");
        }
        island
    } else {
        None
    };
    let mut island_step = 0u8;
    let mut activity_watch: Option<otb_activity::watch::ActivityWatcher> = None;
    // `--island-card`: a sample track, its pill pressed open into the card at 2 s, folded at 4.5 s.
    let card = args.iter().any(|a| a == "--island-card");
    // `--island-notice`: a sample Windows notification on the island at 1 s.
    let notice = args.iter().any(|a| a == "--island-notice");
    // Paints at 7 s, when the island has come to rest: none may follow.
    let mut island_rest = 0u64;
    let mut island_resizes = 0u64;
    // `--calendar`: the calendar panel opens at 1 s (under the top bar's clock with `--topbar`), steps a month at
    // 2.5 s; its paints at rest are counted from 4 s. With `--calendar-release` it closes at 4 s and the process's
    // memory is read at 5 s (hidden, surfaces kept) and after the release (`RELEASE_AFTER` later).
    let release_check = args.iter().any(|a| a == "--calendar-release");
    let calendar_on = release_check || args.iter().any(|a| a == "--calendar");
    let mut calendar = calendar_on.then(|| otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} calendar", 30.0, otb_launcher::PanelStyle::Rise, otb_launcher::Calendar::default()).ok()).flatten();
    let dock_side = otb_launcher::DockSide { monitor, edge: 3, band: 44.0 + 2.0 * 12.0 };
    let mut calendar_step = 0u8;
    // `--quick`: quick settings opens at 1 s (real audio, Wi-Fi, brightness and media); its paints at rest are counted
    // from 3 s (the clock's second ticks only).
    let mut quick = args.iter().any(|a| a == "--quick").then(|| {
        let services = otb_launcher::QuickServices {
            audio: Some(Arc::clone(&audio)),
            wifi: Some(Arc::new(WifiService::new_win32())),
            brightness: Some(Arc::new(otb_system::BrightnessService::new_wmi())),
            media: Some(Arc::new(otb_winrt::media_session::MediaSessionService::new_winrt())),
            dnd: Some(Arc::new(otb_system::DndService::new_quiet_hours())),
            radios: Some(Arc::new(otb_winrt::radios::RadiosService::new_winrt())),
        };
        otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} quick settings", otb_launcher::quick::RADIUS, otb_launcher::PanelStyle::Appear, otb_launcher::Quick::new(otb_storage::DataStore::from_env(), services)).ok()
    }).flatten();
    let mut quick_step = 0u8;
    // `--notices` (`--notices-open`: its group unfolded): the notification centre at 1 s with four sample
    // notifications, never Windows' own (no feed is given, so nothing can be removed from Windows).
    let notices_open = args.iter().any(|a| a == "--notices-open");
    let mut notice_panel = (notices_open || args.iter().any(|a| a == "--notices")).then(|| {
        let mut notices = otb_launcher::Notices::new(otb_launcher::NoticeServices::default());
        notices.probe_sample(notices_open);
        otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} notifications", otb_launcher::notice::RADIUS, otb_launcher::PanelStyle::Rise, notices).ok()
    }).flatten();
    let mut notice_step = 0u8;
    // `--now-bar`: the sample track in the Now Bar beside the dock's start piece at 1 s, opened at 3 s, folded at 6 s.
    let mut now_bar = args.iter().any(|a| a == "--now-bar").then(|| otb_launcher::now_bar::NowBar::new(&comp, None, None).ok()).flatten();
    let mut now_step = 0u8;
    // `--chips`: sample activities (a timer, a stopwatch, a recording) beside the Now Bar at 1 s; the first opens
    // into its card at 4 s.
    let mut chips = args.iter().any(|a| a == "--chips").then(|| otb_launcher::activity_chips::ActivityChips::new(&comp).ok()).flatten();
    let mut chips_step = 0u8;
    // `--start`: the Start menu at 1 s with the data folder's pinned apps; its first folder opens at 3.5 s.
    let mut start_panel = args.iter().any(|a| a == "--start").then(|| {
        otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} start", otb_launcher::start::RADIUS, otb_launcher::PanelStyle::Launcher, otb_launcher::start::Start::new(otb_storage::DataStore::from_env())).ok()
    }).flatten();
    let mut start_step = 0u8;
    // `--search TEXT`: the search window at 1 s with that question typed.
    let search_query = args.iter().position(|a| a == "--search").map(|i| args.get(i + 1).cloned().unwrap_or_default());
    let mut search_panel = search_query.is_some().then(|| {
        otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} search", otb_launcher::search::RADIUS, otb_launcher::PanelStyle::Launcher, otb_launcher::search::Search::new(otb_storage::DataStore::from_env())).ok()
    }).flatten();
    let mut search_step = 0u8;
    // `--sound` / `--wifi`: the page at 1 s with sample outputs and networks (nothing reaches Windows).
    let wifi_page = args.iter().any(|a| a == "--wifi" || a == "--wifi-ask");
    let bluetooth_page = args.iter().any(|a| a == "--bluetooth");
    let power_page = args.iter().any(|a| a == "--power");
    let mut sound_page = args.iter().any(|a| a == "--sound" || a == "--wifi" || a == "--wifi-ask" || a == "--bluetooth" || a == "--power").then(|| {
        let mut page = otb_launcher::detail::Detail::new(otb_launcher::QuickServices::default());
        if wifi_page {
            page.set_page(otb_launcher::detail::Page::Wifi);
        }
        if bluetooth_page {
            page.set_page(otb_launcher::detail::Page::Bluetooth);
        }
        // The power page reads this PC's battery, mode and plans (read-only; nothing is set).
        if power_page {
            page.set_page(otb_launcher::detail::Page::Power);
        }
        let net = |name: &str, signal, generation, secure, connected| otb_system::wifi::WifiNetwork { name: name.into(), signal, generation, secure, connected, ..Default::default() };
        let wifi = otb_system::wifi::WifiState {
            available: true,
            networks: vec![net("Office", 92, 6, true, true), net("Galaxy S24 Ultra", 70, 6, true, false), net("Cafe Guest", 45, 5, false, false), net("Home&5G", 20, 7, true, false)],
            ..Default::default()
        };
        page.probe(otb_system::audio::AudioState {
            available: true,
            volume: 46,
            can_switch: true,
            endpoints: vec![
                otb_system::audio::AudioEndpointInfo { id: "a".into(), name: "Speakers (Realtek(R) Audio)".into(), is_default: true },
                otb_system::audio::AudioEndpointInfo { id: "b".into(), name: "Galaxy Buds2 Pro".into(), is_default: false },
            ],
            ..Default::default()
        }, wifi, otb_launcher::detail::BluetoothOps {
            // Sample devices; nothing is linked or paired.
            scan: |_| {
                let peer = |name: &str, address, paired, connected, icon| otb_system::bluetooth::BluetoothPeer { name: name.into(), address, paired, connected, icon };
                (vec![peer("Galaxy Buds2 Pro", 1, true, true, "earbuds"), peer("Galaxy Watch6", 2, true, false, "watch"), peer("Keyboard K380", 3, true, false, "keyboard"), peer("JBL Flip 6", 4, false, false, "volume")], String::new())
            },
            link: |_, _| String::new(),
            pair: |_, _, _| otb_system::bluetooth::PairOutcome::Canceled,
        });
        otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} page", otb_launcher::detail::RADIUS, otb_launcher::PanelStyle::Rise, page).ok()
    }).flatten();
    let mut sound_step = 0u8;
    // `--overview`: the desktop overview at 1 s over this PC's windows (commands only close it). With
    // `--overview-release` the memory is read before, open, hidden and after the release, and once dropped.
    let overview_release = args.iter().any(|a| a == "--overview-release");
    let mut overview = (overview_release || args.iter().any(|a| a == "--overview")).then(|| {
        let mut sheet = otb_launcher::overview::Overview::new();
        sheet.set_probing(true);
        otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} overview", 0.0, otb_launcher::PanelStyle::Appear, sheet).ok()
    }).flatten();
    let mut overview_step = 0u8;
    // `--switcher`: the Alt+Tab strip at 1 s over this PC's windows (no keys; nothing is switched).
    let mut switcher = args.iter().any(|a| a == "--switcher").then(|| {
        let mut strip = otb_launcher::switcher::Switcher::new(otb_storage::DataStore::from_env());
        strip.set_probing(true);
        otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} switcher", otb_launcher::switcher::RADIUS, otb_launcher::PanelStyle::Appear, strip).ok()
    }).flatten();
    let mut switcher_shown = false;
    let mut release_table = args.iter().any(|a| a == "--release-table").then(release_table::Table::new);
    // `--banner`: two sample notifications pop up at 1 s (one a Galaxy Connect phone notice); nothing is read from or
    // removed in Windows.
    let mut banners = args.iter().any(|a| a == "--banner").then(otb_launcher::banners::Banners::new);
    let mut banner_shown = false;
    // `--buds`: the Galaxy Buds card at 1 s with a sample connection (the model's picture when Samsung Settings has it).
    let mut buds = args.iter().any(|a| a == "--buds").then(|| {
        otb_launcher::Panel::new(&comp, "One TaskBar \u{b7} Galaxy Buds", otb_launcher::buds_popup::RADIUS, otb_launcher::PanelStyle::Rise, otb_launcher::buds_popup::BudsPopup::new()).ok()
    }).flatten();
    let mut buds_shown = false;
    let mut quick_rest = 0u64;
    let mut calendar_rest = 0u64;
    // `--topbar`: the top status bar along the top as well.
    let mut topbar = if args.iter().any(|a| a == "--topbar") {
        let services = DockServices { audio: Some(Arc::clone(&audio)), wifi: Some(Arc::new(WifiService::new_win32())) };
        let mut bar = otb_dock::topbar::TopBar::new(&comp, monitor, services).ok();
        if let Some(bar) = &mut bar
            && let Err(e) = bar.show(&mut comp, &device)
        {
            eprintln!("top bar failed: {e}");
        }
        bar
    } else {
        None
    };
    if let Err(e) = dock.set_items(&mut comp, &device, items).and_then(|()| dock.show(&mut comp, &device)) {
        eprintln!("show failed: {e}");
        return 1;
    }

    if self_test {
        // Hover, press and release on the first app, then on the clock (client pixels).
        let layout = dock.layout();
        let at = |dip: f32| LPARAM(((dip * scale) as isize) | ((20.0 * scale) as isize) << 16);
        let targets = [(dock.hwnd(Piece::Apps), layout.item_x(0) + 23.0), (dock.hwnd(Piece::Status), layout.clock_x + layout.clock_width / 2.0)];
        // SAFETY: posts to this process's own windows.
        unsafe {
            for (window, x) in targets {
                let _ = PostMessageW(Some(window), WM_MOUSEMOVE, WPARAM(0), at(x));
                let _ = PostMessageW(Some(window), WM_LBUTTONDOWN, WPARAM(1), at(x));
                let _ = PostMessageW(Some(window), WM_LBUTTONUP, WPARAM(0), at(x));
            }
        }
    }

    if dock.tray_count() == 0 {
        // The taskbar gave no pinned tray icons (hidden or auto-hidden taskbar): two samples, so the drawing shows.
        println!("tray: none from the taskbar, showing two sample icons");
        dock.set_tray_source(None);
        dock.show_tray_items(sample_tray());
    }

    if auto_hide {
        dock.set_auto_hide(&comp, true);
    }
    let mut away_reported = false;
    let mut revealed_reported = false;
    let mut more_clicked = false;
    let mut more_reported = false;

    // The app's loop in small: pump, frame, then one paced frame while animating, else sleep until a message
    // or the clock (or the end of the preview).
    let pacer = FramePacer::new();
    // Self-test, second part: once the click motion has settled, 50 moves inside the first app must repaint nothing.
    let started = Instant::now();
    let mut wiggle: Option<u64> = None;
    // Third part: with the loop asleep, a volume change (1 %, put back) must wake it and repaint the status pill.
    let mut nudge: Option<(u64, i32, Instant)> = None;
    let mut nudge_seen = false;
    let mut still: Option<u64> = None;
    // Fourth part: drag the first app past the third and drop it; the row must come back reordered.
    let mut dragged = false;
    let mut reordered: Option<Vec<String>> = None;
    let mut actions = Vec::new();
    let (mut frames, mut wakes) = (0u32, 0u32);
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
        if self_test && wiggle.is_none() && started.elapsed() > Duration::from_millis(1500) {
            // Onto the app first and let that settle, then 50 moves within it.
            let x0 = dock.layout().item_x(0) + 12.0;
            dock.inject(Piece::Apps, WM_MOUSEMOVE, (x0 * scale) as i32, (20.0 * scale) as i32);
            while dock.frame(&mut comp, &device) {
                pacer.wait_frame();
            }
            wiggle = Some(dock.repaints());
            for i in 0..50 {
                dock.inject(Piece::Apps, WM_MOUSEMOVE, ((x0 + (i % 20) as f32) * scale) as i32, (20.0 * scale) as i32);
            }
        }
        if self_test && wiggle.is_some() && nudge.is_none() && started.elapsed() > Duration::from_millis(2000) {
            // The second part ends here, before the volume change repaints anything.
            still = wiggle.map(|before| dock.repaints() - before);
            let volume = dock.status().volume;
            let nudged = if volume > 50 { volume - 1 } else { volume + 1 };
            nudge = Some((dock.repaints(), volume, Instant::now()));
            audio.send(AudioCommand::SetVolume(nudged as u8));
        }
        if self_test && nudge_seen && !dragged && started.elapsed() > Duration::from_millis(2600) {
            dragged = true;
            let (x0, x2) = (dock.layout().item_x(0) + 23.0, dock.layout().item_x(2) + 33.0);
            let px = |dip: f32| (dip * scale) as i32;
            let y = px(20.0);
            dock.inject(Piece::Apps, WM_MOUSEMOVE, px(x0), y);
            dock.inject(Piece::Apps, WM_LBUTTONDOWN, px(x0), y);
            dock.inject(Piece::Apps, WM_MOUSEMOVE, px((x0 + x2) / 2.0), y);
            dock.inject(Piece::Apps, WM_MOUSEMOVE, px(x2), y);
            dock.inject(Piece::Apps, WM_LBUTTONUP, px(x2), y);
        }
        let animating = dock.frame(&mut comp, &device);
        // The activities (the Clock's timer and stopwatch, a recording) are watched once, for the island and the dock's
        // chips alike, and only while one of them shows (19a6a4a).
        let shows_activities = island.as_ref().is_some_and(|i| i.visible());
        if shows_activities && activity_watch.is_none() {
            let target = dock.hwnd(Piece::Apps).0 as isize;
            activity_watch = otb_activity::watch::ActivityWatcher::start(Arc::new(move || {
                // SAFETY: a stale window only makes the post fail.
                let _ = unsafe { PostMessageW(Some(windows::Win32::Foundation::HWND(target as *mut _)), windows::Win32::UI::WindowsAndMessaging::WM_NULL, WPARAM(0), LPARAM(0)) };
            }));
        } else if !shows_activities {
            activity_watch = None;
        }
        if let (Some(watch), Some(island)) = (&activity_watch, &mut island) {
            island.set_activities(watch.found());
        }
        if let Some(island) = &mut island
            && card
        {
            let at = started.elapsed();
            if island_step == 0 && at >= Duration::from_secs(1) {
                island_step = 1;
                island.probe_media(otb_winrt::media_session::MediaState {
                    active: true,
                    playing: true,
                    can_seek: true,
                    title: "Sample track".into(),
                    artist: "One TaskBar".into(),
                    app_id: "Spotify.exe".into(),
                    duration: 214.0,
                    position: 61.0,
                    ..Default::default()
                });
            } else if island_step == 1 && at >= Duration::from_secs(2) {
                island_step = 2;
                let pill = island.state.to;
                island.press(otb_core::Point::new((pill.left + pill.right) / 2.0, 12.0), Instant::now());
                println!("island card open: {:?}", island.state.content.kind);
            } else if island_step == 2 && at >= Duration::from_millis(4500) {
                island_step = 3;
                let head = island.state.to;
                island.press(otb_core::Point::new(head.left + 20.0, head.top + 20.0), Instant::now());
                println!("island after a press on the card's head: {:?}", island.state.content.kind);
            }
            island.frame(&mut comp, &device);
        } else if let Some(island) = &mut island
            && notice
        {
            if island_step == 0 && started.elapsed() >= Duration::from_secs(1) {
                island_step = 3;
                let shown = island.show_notice(otb_winrt::notification_feed::NotificationItem {
                    app_name: "Messages".into(),
                    title: "Sample notice".into(),
                    body: "A Windows notification shown on the island in place of its popup, for seven seconds.".into(),
                    ..Default::default()
                });
                println!("island notice shown: {shown}");
            }
            island.frame(&mut comp, &device);
        } else if let Some(island) = &mut island {
            let at = started.elapsed();
            if island_step == 0 && at >= Duration::from_secs(1) {
                island_step = 1;
                island_resizes = island.resizes();
                island.state.show_volume(62, false, Instant::now());
                island.wake();
            } else if island_step == 1 && at >= Duration::from_millis(2500) {
                island_step = 2;
                println!("island window resizes for one volume moment: {}", island.resizes() - island_resizes);
                island.state.show_charge(71, Instant::now());
                island.wake();
                println!("island paints by 2.5 s: {}", island.painted());
            } else if island_step == 2 && at >= Duration::from_secs(7) {
                island_step = 3;
                island_rest = island.painted();
                println!("island at 7 s: {:?}, wake {:?}", island.state.content.kind, island.next_wake());
            }
            island.frame(&mut comp, &device);
        }
        if let Some(bar) = &mut topbar {
            bar.frame(&mut comp, &device);
            for action in bar.take_actions() {
                println!("top bar: {action:?}");
                if action == otb_dock::topbar::TopAction::Open(otb_dock::topbar::TopHit::Clock)
                    && let Some(panel) = &mut calendar
                {
                    panel.from_top(1);
                    let _ = panel.toggle(&mut comp, &device, dock_side);
                }
            }
        }
        if let Some(bar) = &mut now_bar {
            let at = started.elapsed();
            if now_step == 0 && at >= Duration::from_secs(1) {
                now_step = 1;
                let mut start = windows::Win32::Foundation::RECT::default();
                // SAFETY: plain window read.
                let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(dock.hwnd(Piece::Start), &mut start) };
                bar.set_settings(&serde_json::json!({}), ThemeStyle::default(), true);
                bar.set_dock(Some(otb_launcher::now_bar::NowBarDock { monitor, start }));
                bar.probe(otb_launcher::media_card::sample());
                println!("now bar shown: {}", bar.shown());
            } else if now_step == 1 && at >= Duration::from_secs(3) {
                now_step = 2;
                bar.press_capsule();
                println!("now bar opened: {}", bar.expanded());
            } else if now_step == 2 && at >= Duration::from_secs(6) {
                now_step = 3;
                bar.press_capsule();
                println!("now bar folded: {}, paints so far: {}", !bar.expanded(), bar.painted());
            }
            if let Some(row) = &chips {
                bar.set_waiting(row.waiting());
            }
            bar.frame(&mut comp, &device);
        }
        if let Some(row) = &mut chips {
            let at = started.elapsed();
            if chips_step == 0 && at >= Duration::from_millis(1200) {
                chips_step = 1;
                use otb_activity::recordings::{ActivityItem, ActivityKind};
                row.probe(vec![
                    ActivityItem { kind: ActivityKind::Timer, running: true, seconds: 45.0, total: 180.0, ..Default::default() },
                    ActivityItem { kind: ActivityKind::Stopwatch, running: true, seconds: 83.4, ..Default::default() },
                    ActivityItem { kind: ActivityKind::Recording, running: true, seconds: 34.0, file: "C:\\Videos\\Captures\\clip.mp4".into(), ..Default::default() },
                ]);
            } else if chips_step == 1 && at >= Duration::from_secs(4) {
                chips_step = 2;
                row.press_chip(0);
                println!("activity chip opened: {}", row.opened());
            }
            let mut start = windows::Win32::Foundation::RECT::default();
            // SAFETY: plain window read.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(dock.hwnd(Piece::Start), &mut start) };
            row.set_line(Some(otb_launcher::now_bar::NowBarDock { monitor, start }), now_bar.as_ref().and_then(|b| b.capsule_right()));
            row.frame(&mut comp, &device);
        }
        if let Some(panel) = &mut buds {
            if !buds_shown && started.elapsed() >= Duration::from_secs(1) {
                buds_shown = true;
                let info = otb_launcher::buds_popup::BudsInfo { name: "Galaxy Buds3 Pro".into(), detail: "연결됨 · 배터리 80%".into(), source: None };
                panel.content.accept(info, true, false);
                let _ = panel.open(&mut comp, &device, dock_side);
                println!("buds popup open: {}", panel.visible());
            }
            panel.frame(&mut comp, &device);
        }
        if let Some(popups) = &mut banners {
            if !banner_shown && started.elapsed() >= Duration::from_secs(1) {
                banner_shown = true;
                use otb_winrt::notification_feed::NotificationItem;
                // SAFETY: plain clock read.
                let now = unsafe { windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime() };
                let ticks = ((now.dwHighDateTime as i64) << 32) | now.dwLowDateTime as i64;
                let items = vec![
                    NotificationItem { id: 1, app_name: "Messages".into(), title: "Jiwoo".into(), body: "회의 자료 올려 두었어요. 확인 부탁드려요!".into(), created_ticks: ticks, ..Default::default() },
                    NotificationItem { id: 2, app_id: "SAMSUNGELECTRONICSCoLtd.SamsungContinuityService_sample!App".into(), app_name: "Galaxy Connect".into(), title: "Galaxy S24 Ultra".into(), body: "카메라 공유가 연결되었습니다".into(), created_ticks: ticks, ..Default::default() },
                ];
                popups.probe(&mut comp, &device, dock_side, items);
                println!("banners shown");
            }
            popups.frame(&mut comp, &device, dock_side);
        }
        if let Some(table) = &mut release_table
            && started.elapsed() >= Duration::from_secs(1)
        {
            table.tick(&mut comp, &device, dock_side, &memory);
        }
        if let Some(panel) = &mut switcher {
            if !switcher_shown && started.elapsed() >= Duration::from_secs(1) {
                switcher_shown = true;
                // SAFETY: plain window query.
                let front = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
                if panel.content.begin(false, front) {
                    let side = otb_launcher::DockSide { monitor: panel.content.monitor(), ..dock_side };
                    let _ = panel.open(&mut comp, &device, side);
                }
                println!("switcher open: {}", panel.visible());
            }
            panel.frame(&mut comp, &device);
        }
        if let Some(panel) = &mut overview {
            let at = started.elapsed();
            if overview_step == 0 && at >= Duration::from_secs(1) {
                overview_step = 1;
                if overview_release {
                    println!("before the overview: {}", memory(&device));
                }
                let _ = panel.open(&mut comp, &device, dock_side);
                println!("overview open: {}", panel.visible());
            } else if overview_step == 1 && at >= Duration::from_millis(2500) {
                overview_step = 2;
                if overview_release {
                    println!("overview open: {}", memory(&device));
                    panel.close();
                }
            } else if overview_release && overview_step == 2 && at >= Duration::from_secs(4) {
                overview_step = 3;
                println!("hidden, surfaces kept ({}): {}", panel.holds_surfaces(), memory(&device));
            } else if overview_release && overview_step == 3 && at >= Duration::from_secs(5) + otb_launcher::panel::RELEASE_AFTER {
                overview_step = 4;
                println!("released ({}): {}", !panel.holds_surfaces(), memory(&device));
            }
            panel.frame(&mut comp, &device);
        }
        if overview_release && overview_step == 4 && started.elapsed() >= Duration::from_secs(8) + otb_launcher::panel::RELEASE_AFTER {
            overview_step = 5;
            println!("released, 3 s later: {}", memory(&device));
        }
        if overview_release && overview_step == 5 && overview.is_some() && started.elapsed() >= Duration::from_secs(9) + otb_launcher::panel::RELEASE_AFTER {
            overview = None;
            println!("overview dropped: {}", memory(&device));
        }
        if overview_release && overview_step == 5 && overview.is_none() && started.elapsed() >= Duration::from_secs(12) + otb_launcher::panel::RELEASE_AFTER {
            overview_step = 6;
            println!("dropped, 3 s later: {}", memory(&device));
        }
        if let Some(panel) = &mut sound_page {
            if sound_step == 0 && started.elapsed() >= Duration::from_secs(1) {
                sound_step = 1;
                let _ = panel.open(&mut comp, &device, dock_side);
                if args.iter().any(|a| a == "--wifi-ask") {
                    panel.content.press_network(3);
                    panel.time_changed();
                }
                println!("sound page open: {}", panel.visible());
            }
            panel.frame(&mut comp, &device);
        }
        if let Some(panel) = &mut search_panel {
            if search_step == 0 && started.elapsed() >= Duration::from_secs(1) {
                search_step = 1;
                if let Err(e) = panel.open(&mut comp, &device, dock_side) {
                    eprintln!("search failed: {e}");
                }
                panel.content.set_query(search_query.as_deref().unwrap_or_default());
                panel.repaint();
                println!("search open: {}, apps: {}", panel.visible(), panel.content.app_count());
            }
            panel.frame(&mut comp, &device);
        }
        if let Some(panel) = &mut start_panel {
            let at = started.elapsed();
            if start_step == 0 && at >= Duration::from_secs(1) {
                start_step = 1;
                if let Err(e) = panel.open(&mut comp, &device, dock_side) {
                    eprintln!("start failed: {e}");
                }
                println!("start open: {}, pinned: {}", panel.visible(), panel.content.count());
            }
            panel.frame(&mut comp, &device);
            for request in panel.content.take_requests() {
                println!("start: {request:?}");
            }
        }
        if let Some(panel) = &mut notice_panel {
            if notice_step == 0 && started.elapsed() >= Duration::from_secs(1) {
                notice_step = 1;
                if let Err(e) = panel.open(&mut comp, &device, dock_side) {
                    eprintln!("notification centre failed: {e}");
                }
                println!("notification centre open: {}, sample notifications: {}", panel.visible(), panel.content.count());
            }
            panel.frame(&mut comp, &device);
            for request in panel.content.take_requests() {
                println!("notification centre: {request:?}");
            }
        }
        if let Some(panel) = &mut quick {
            let at = started.elapsed();
            if quick_step == 0 && at >= Duration::from_secs(1) {
                quick_step = 1;
                if let Err(e) = panel.open(&mut comp, &device, dock_side) {
                    eprintln!("quick settings failed: {e}");
                }
                println!("quick settings open: {}", panel.visible());
                // `--quick-media`: the sample track (the 4 x 2 player shows the media card).
                if args.iter().any(|a| a == "--quick-media") {
                    panel.content.probe_media();
                    panel.repaint();
                }
                // `--quick-edit N`: edit mode (1), the group's contents (2), the list of hidden items (3).
                if let Some(stage) = args.iter().position(|a| a == "--quick-edit").and_then(|i| args.get(i + 1)).and_then(|n| n.parse().ok()) {
                    panel.content.probe_edit(stage);
                    panel.repaint();
                }
                // `--quick-power`: the power key's menu over the panel (it waits for a press elsewhere or Escape).
                if args.iter().any(|a| a == "--quick-power") {
                    let r = panel.window_rect();
                    panel.content.probe_power_menu(windows::Win32::Foundation::POINT { x: r.right - 60, y: r.bottom - 40 });
                }
            } else if quick_step == 1 && at >= Duration::from_secs(3) {
                quick_step = 2;
                quick_rest = panel.painted();
                println!("quick settings do-not-disturb (available, on): {:?}, radios (known, wifi, bluetooth): {:?}", panel.content.dnd(), panel.content.radios());
            } else if quick_step == 2 && at >= Duration::from_secs(6) {
                quick_step = 3;
                println!("quick settings paints in 3 s at rest: {} (one a second for the clock)", panel.painted() - quick_rest);
            }
            panel.frame(&mut comp, &device);
            for request in panel.content.take_requests() {
                println!("quick settings: {request:?}");
            }
        }
        if let Some(panel) = &mut calendar {
            let at = started.elapsed();
            if calendar_step == 0 && at >= Duration::from_secs(1) {
                calendar_step = 1;
                if release_check {
                    println!("before the calendar: {}", memory(&device));
                }
                if topbar.is_some() {
                    panel.from_top(1);
                }
                if let Err(e) = panel.open(&mut comp, &device, dock_side) {
                    eprintln!("calendar failed: {e}");
                }
                println!("calendar open: {}", panel.visible());
            } else if calendar_step == 1 && at >= Duration::from_millis(2500) {
                calendar_step = 2;
                use otb_launcher::PanelContent;
                panel.content.pressed(2);
                panel.repaint();
                println!("calendar paints by 2.5 s: {}", panel.painted());
            } else if calendar_step == 2 && at >= Duration::from_secs(4) {
                calendar_step = 3;
                calendar_rest = panel.painted();
                println!("calendar at 4 s: animating {}", panel.animating());
                if release_check {
                    panel.close();
                }
            } else if release_check && calendar_step == 3 && at >= Duration::from_secs(5) {
                calendar_step = 4;
                println!("hidden, surfaces kept ({}): {}", panel.holds_surfaces(), memory(&device));
            } else if release_check && calendar_step == 4 && at >= Duration::from_secs(6) + otb_launcher::panel::RELEASE_AFTER {
                calendar_step = 5;
                let hook = otb_launcher::panel::release_hook(Instant::now());
                println!("released ({}), hook kept {}: {}", !panel.holds_surfaces(), hook.is_some(), memory(&device));
            }
            panel.frame(&mut comp, &device);
        }
        if release_check && calendar_step == 5 && calendar.is_some() && started.elapsed() >= Duration::from_secs(8) + otb_launcher::panel::RELEASE_AFTER {
            calendar = None;
            println!("panel dropped: {}", memory(&device));
        }
        if auto_hide && !away_reported && started.elapsed() >= Duration::from_secs(3) {
            away_reported = true;
            // SAFETY: a plain window lookup.
            let edge = unsafe { windows::Win32::UI::WindowsAndMessaging::FindWindowW(windows::core::w!("OneTaskBar.Native.RevealEdge"), None) };
            // SAFETY: plain visibility read of the strip found above.
            let edge_visible = edge.is_ok_and(|e| unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(e) }.as_bool());
            println!("auto-hide after 3 s: away={}, reveal strip shown={}", dock.away(), edge_visible);
            // What the strip sends when the pointer touches it.
            // SAFETY: posts to this process's own window.
            let _ = unsafe { PostMessageW(Some(dock.hwnd(Piece::Apps)), otb_dock::auto_hide::REVEAL, WPARAM(0), LPARAM(0)) };
        }
        if more && !more_clicked && started.elapsed() >= Duration::from_secs(1) {
            more_clicked = true;
            let layout = dock.layout();
            let at = (((layout.more_x + 23.0) * scale) as i32, (20.0 * scale) as i32);
            for message in [windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONDOWN, windows::Win32::UI::WindowsAndMessaging::WM_LBUTTONUP] {
                dock.inject(Piece::Apps, message, at.0, at.1);
            }
            println!("more: {} hidden, clicked the key", layout.hidden);
        }
        if more && more_clicked && started.elapsed() >= Duration::from_millis(1600) && !more_reported {
            more_reported = true;
            println!("more panel open: {}", dock.overflow_open());
        }
        if previews && preview_state == 0 && started.elapsed() >= Duration::from_secs(1) {
            preview_state = 1;
            let at = (((dock.layout().item_x(0) + 23.0) * scale) as i32, (20.0 * scale) as i32);
            dock.inject(Piece::Apps, windows::Win32::UI::WindowsAndMessaging::WM_MOUSEMOVE, at.0, at.1);
        }
        if previews && preview_state == 1 && started.elapsed() >= Duration::from_millis(1200) {
            preview_state = 2;
            println!("previews after 200 ms: {}", dock.previews_shown());
        }
        if previews && preview_state == 2 && started.elapsed() >= Duration::from_millis(1500) {
            preview_state = 3;
            println!("previews after 500 ms: {}", dock.previews_shown());
        }
        if tip && tip_state == 0 && started.elapsed() >= Duration::from_secs(1) {
            tip_state = 1;
            let at = (((dock.layout().item_x(2) + 23.0) * scale) as i32, (20.0 * scale) as i32);
            dock.inject(Piece::Apps, windows::Win32::UI::WindowsAndMessaging::WM_MOUSEMOVE, at.0, at.1);
            println!("tip: rested on app 2 (no windows)");
        }
        if tip && tip_state == 1 && started.elapsed() >= Duration::from_millis(1300) {
            tip_state = 2;
            println!("tip after 300 ms: {}", dock.tip_shown());
        }
        if tip && tip_state == 2 && started.elapsed() >= Duration::from_millis(1600) {
            tip_state = 3;
            println!("tip after 600 ms: {}", dock.tip_shown());
        }
        if auto_hide && away_reported && !revealed_reported && started.elapsed() >= Duration::from_millis(3500) {
            revealed_reported = true;
            println!("after the strip's notice: away={}", dock.away());
        }
        for change in dock.take_reorders() {
            println!("reorder: {} pinned={:?} -> {:?}", change.key, change.pinned, change.order);
            // The owner's part: save, then give the dock its new row.
            let mut row = sample_items();
            row.sort_by_key(|i| change.order.iter().position(|k| *k == i.key).unwrap_or(usize::MAX));
            let _ = dock.set_items(&mut comp, &device, row);
            reordered = Some(change.order);
        }
        if let Some((before, volume, at)) = nudge
            && before != u64::MAX
            && (dock.repaints() > before || at.elapsed() > Duration::from_secs(1))
        {
            nudge_seen = dock.repaints() > before;
            println!("volume change woke the dock: {} after {} ms", nudge_seen, at.elapsed().as_millis());
            audio.send(AudioCommand::SetVolume(volume as u8));
            nudge = Some((u64::MAX, volume, at));
        }
        for action in dock.take_actions() {
            println!("action: {action:?}");
            actions.push(action);
        }
        // The island moves in step with the display, as in the app's loop.
        if animating || island.as_ref().is_some_and(|i| i.animating()) || calendar.as_ref().is_some_and(|c| c.animating()) || quick.as_ref().is_some_and(|q| q.animating()) || notice_panel.as_ref().is_some_and(|n| n.animating()) || now_bar.as_ref().is_some_and(|b| b.animating()) || start_panel.as_ref().is_some_and(|s| s.animating()) || search_panel.as_ref().is_some_and(|s| s.animating()) || sound_page.as_ref().is_some_and(|s| s.animating()) || overview.as_ref().is_some_and(|s| s.animating()) {
            frames += 1;
            pacer.wait_frame();
            continue;
        }
        wakes += 1;
        let left = until.saturating_duration_since(Instant::now());
        let mut wait = dock.next_wake().map_or(left, |w| w.min(left));
        if let Some(w) = topbar.as_ref().and_then(|b| b.next_wake()) {
            wait = wait.min(w);
        }
        if let Some(island) = &island {
            if let Some(w) = island.next_wake() {
                wait = wait.min(w);
            }
            if island_step < 3 {
                // The checks run on their own clock (the island itself does not wake while resting).
                wait = wait.min(Duration::from_millis(100));
            }
            if island.animating() || island_step < 2 {
                wait = wait.min(Duration::from_millis(16));
            }
        }
        if let Some(w) = quick.as_ref().and_then(|q| q.next_wake()) {
            wait = wait.min(w);
        }
        if let Some(w) = notice_panel.as_ref().and_then(|n| n.next_wake()) {
            wait = wait.min(w);
        }
        if let Some(w) = now_bar.as_ref().and_then(|b| b.next_wake()) {
            wait = wait.min(w);
        }
        if let Some(w) = chips.as_ref().and_then(|r| r.next_wake()) {
            wait = wait.min(w);
        }
        if chips.is_some() && chips_step < 2 {
            wait = wait.min(Duration::from_millis(50));
        }
        if let Some(w) = start_panel.as_ref().and_then(|s| s.next_wake()) {
            wait = wait.min(w);
        }
        if let Some(w) = search_panel.as_ref().and_then(|s| s.next_wake()) {
            wait = wait.min(w);
        }
        if (overview_release && overview_step < 6) || (overview.is_some() && overview_step < 2) {
            wait = wait.min(Duration::from_millis(50));
        }
        if buds.is_some() && !buds_shown {
            wait = wait.min(Duration::from_millis(50));
        }
        if banners.is_some() && !banner_shown {
            wait = wait.min(Duration::from_millis(50));
        }
        if release_table.as_ref().is_some_and(|t| !t.done()) {
            wait = wait.min(Duration::from_millis(100));
        }
        if switcher.is_some() && !switcher_shown {
            wait = wait.min(Duration::from_millis(50));
        }
        if sound_page.is_some() && sound_step < 1 {
            wait = wait.min(Duration::from_millis(50));
        }
        if search_panel.is_some() && search_step < 1 {
            wait = wait.min(Duration::from_millis(50));
        }
        if start_panel.is_some() && start_step < 1 {
            wait = wait.min(Duration::from_millis(50));
        }
        if now_bar.is_some() && now_step < 3 {
            wait = wait.min(Duration::from_millis(50));
        }
        if notice_panel.is_some() && notice_step < 1 {
            wait = wait.min(Duration::from_millis(50));
        }
        if quick.is_some() && quick_step < 3 {
            wait = wait.min(Duration::from_millis(50));
        }
        if calendar.is_some() && (calendar_step < 3 || (release_check && (calendar_step < 5 || calendar.is_some()))) {
            wait = wait.min(Duration::from_millis(50));
        }
        if (auto_hide && !revealed_reported) || (more && !more_reported) || (tip && tip_state < 3) || (previews && preview_state < 3) {
            // The checks below run on their own clock; the dock alone would sleep on.
            wait = wait.min(Duration::from_millis(100));
        }
        if self_test && (wiggle.is_none() || nudge.is_none() || !dragged) {
            // The test wakes itself to post its moves; the dock alone would sleep on.
            wait = wait.min(Duration::from_millis(100));
        }
        // SAFETY: waits for input or the timeout only.
        unsafe {
            let _ = MsgWaitForMultipleObjectsEx(None, wait.as_millis() as u32, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }
    otb_launcher::panel::shutdown_hook();
    dock.hide();
    // (With the card the pill plays on afterwards, its bars moving: not a resting island.)
    if let Some(island) = &island
        && island_step >= 3
        && !card
    {
        println!("island paints while resting: {}", island.painted() - island_rest);
    }
    if let Some(panel) = &calendar {
        println!("calendar paints while resting: {}", panel.painted() - calendar_rest);
        println!("activity watcher wakes in the whole run: {}", otb_activity::watch::WAKES.load(std::sync::atomic::Ordering::Relaxed));
    }
    println!("animation frames: {frames}, idle wakes: {wakes}, input letter: {:?}, tray icons: {}", dock.status().input_label, dock.tray_count());
    if self_test {
        let expected = [DockAction::Click(ItemHit::App(0)), DockAction::StatusClick(StatusHit::Clock)];
        println!("repaints from 50 moves inside one app: {still:?}");
        let explorer = r"c:\windows\explorer.exe";
        let drag_ok = reordered.as_ref().is_some_and(|o| o.len() == 6 && o[2] == explorer);
        println!("drag reorder: {}", if drag_ok { "ok" } else { "missing" });
        let ok = expected.iter().all(|e| actions.contains(e)) && still == Some(0) && nudge_seen && drag_ok;
        println!("self-test: {}", if ok { "PASS" } else { "FAIL" });
        return if ok { 0 } else { 1 };
    }
    0
}

/// The process's private working set and commit, and the video memory it uses (`QueryVideoMemoryInfo`), in MiB.
fn memory(device: &otb_gfx::GraphicsDevice) -> String {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2};
    let mut counters = PROCESS_MEMORY_COUNTERS_EX2 { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32, ..Default::default() };
    // SAFETY: fills the local counters for this process.
    let _ = unsafe { GetProcessMemoryInfo(windows::Win32::System::Threading::GetCurrentProcess(), (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX2).cast::<PROCESS_MEMORY_COUNTERS>(), counters.cb) };
    let vram = (|| -> windows::core::Result<u64> {
        use windows::core::Interface;
        // SAFETY: plain adapter queries on the live device.
        unsafe {
            let adapter: windows::Win32::Graphics::Dxgi::IDXGIAdapter3 = device.dxgi().GetAdapter()?.cast()?;
            let mut info = windows::Win32::Graphics::Dxgi::DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            adapter.QueryVideoMemoryInfo(0, windows::Win32::Graphics::Dxgi::DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)?;
            Ok(info.CurrentUsage)
        }
    })()
    .unwrap_or(0);
    let mib = |b: u64| b as f64 / 1048576.0;
    format!("private WS {:.1} MiB, commit {:.1} MiB, VRAM {:.1} MiB", mib(counters.PrivateWorkingSetSize as u64), mib(counters.PrivateUsage as u64), mib(vram))
}

/// `--release-table`: each launcher panel in turn is opened, closed, released (30 s later) and dropped, the process's
/// memory read at each point (3 s after the release and the drop, once the compositor and the driver have let go).
/// `dock-preview 400 --release-table`: each panel opened, closed, released and dropped in turn, the memory read at each
/// point. `OTB_QA_ONLY="widget gallery,search"` measures only those panels (the run still needs its seconds, about 40
/// a panel); `OTB_QA_HOLD_MS` keeps each open longer for a screen capture, but the release reading is timed from the
/// opening, so with a hold over 1.5 s it comes before the release: measure with the default.
mod release_table {
    use std::time::{Duration, Instant};

    use otb_gfx::{GraphicsDevice, WinComp};
    use otb_launcher::{DockSide, Panel, PanelContent};

    /// A panel being measured, whatever its content.
    pub trait Measured {
        fn open(&mut self, comp: &mut WinComp, device: &GraphicsDevice, side: DockSide);
        fn close(&mut self);
        fn frame(&mut self, comp: &mut WinComp, device: &GraphicsDevice);
        fn holds(&self) -> bool;
    }

    struct Entry<C: PanelContent> {
        panel: Panel<C>,
        before: fn(&mut C),
    }

    impl<C: PanelContent> Measured for Entry<C> {
        fn open(&mut self, comp: &mut WinComp, device: &GraphicsDevice, side: DockSide) {
            (self.before)(&mut self.panel.content);
            if let Err(e) = self.panel.open(comp, device, side) {
                eprintln!("open failed: {e}");
            }
        }
        fn close(&mut self) {
            self.panel.close();
        }
        fn frame(&mut self, comp: &mut WinComp, device: &GraphicsDevice) {
            self.panel.frame(comp, device);
        }
        fn holds(&self) -> bool {
            self.panel.holds_surfaces()
        }
    }

    fn entry<C: PanelContent + 'static>(comp: &WinComp, title: &str, radius: f32, style: otb_launcher::PanelStyle, content: C, before: fn(&mut C)) -> Option<Box<dyn Measured>> {
        Panel::new(comp, title, radius, style, content).ok().map(|panel| Box::new(Entry { panel, before }) as Box<dyn Measured>)
    }

    type Make = fn(&WinComp) -> Option<Box<dyn Measured>>;

    fn store() -> otb_storage::DataStore {
        otb_storage::DataStore::from_env()
    }

    /// The panels measured, in order (`OTB_QA_ONLY`: only those named, comma separated).
    pub fn panels() -> Vec<(&'static str, Make)> {
        let only = std::env::var("OTB_QA_ONLY").unwrap_or_default();
        let mut all = every();
        if !only.is_empty() {
            all.retain(|(name, _)| only.split(',').any(|o| o == *name));
        }
        // `OTB_QA_REPEAT=n`: the list n times over (a second round shows what a first one left for good).
        let rounds = std::env::var("OTB_QA_REPEAT").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).max(1);
        all.iter().cycle().take(all.len() * rounds).copied().collect()
    }

    fn every() -> Vec<(&'static str, Make)> {
        use otb_launcher::PanelStyle::{Appear, Launcher, Rise};
        vec![
            ("icon editor", |c| entry(c, "icon editor", 28.0, Launcher, otb_settings::icon_studio::IconStudio::new(Box::new(|_| {})), |_| {})),
            ("settings", |c| {
                struct Quiet;
                impl otb_settings::model::Host for Quiet {
                    fn changed(&self, _key: &str) {}
                    fn action(&self, _name: &str, _value: i32) -> String {
                        String::new()
                    }
                    fn state(&self, _name: &str) -> bool {
                        false
                    }
                }
                impl otb_settings::pages_b::Ask for Quiet {
                    fn place(&self, _place: String, _reply: otb_settings::pages_b::Reply) {}
                    fn update(&self, _betas: bool, _reply: otb_settings::pages_b::Reply) {}
                }
                let services = otb_settings::window::SettingsServices { host: Box::new(Quiet), ask: std::rc::Rc::new(Quiet), classic: false };
                entry(c, "settings", 28.0, Launcher, otb_settings::window::Settings::new(services), |_| {})
            }),
            ("full-screen media", |c| {
                entry(c, "fullscreen", 0.0, Appear, otb_launcher::fullscreen::Fullscreen::new(otb_launcher::fullscreen::FullscreenServices::default()), |f| {
                    // SAFETY: plain monitor query.
                    let primary = unsafe { windows::Win32::Graphics::Gdi::MonitorFromPoint(windows::Win32::Foundation::POINT::default(), windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY) };
                    f.prepare(primary);
                    // The sample track; `OTB_QA_FOLDED` shows the folded screen with the board.
                    f.probe(std::env::var_os("OTB_QA_FOLDED").is_some());
                })
            }),
            ("widget gallery", |c| entry(c, "gallery", otb_launcher::gallery::RADIUS, Launcher, otb_launcher::gallery::Gallery::new(), |g| g.prepare(1, 0, None))),
            ("calendar", |c| entry(c, "calendar", 30.0, Rise, otb_launcher::Calendar::default(), |_| {})),
            ("quick settings", |c| entry(c, "quick", otb_launcher::quick::RADIUS, Appear, otb_launcher::Quick::new(store(), otb_launcher::QuickServices::default()), |_| {})),
            ("notification centre", |c| entry(c, "notices", otb_launcher::notice::RADIUS, Rise, otb_launcher::Notices::new(otb_launcher::NoticeServices::default()), |n| n.probe_sample(false))),
            ("start", |c| entry(c, "start", otb_launcher::start::RADIUS, Launcher, otb_launcher::start::Start::new(store()), |_| {})),
            ("all apps", |c| entry(c, "drawer", otb_launcher::drawer::RADIUS, Launcher, otb_launcher::drawer::Drawer::new(store()), |_| {})),
            ("search", |c| entry(c, "search", otb_launcher::search::RADIUS, Launcher, otb_launcher::search::Search::new(store()), |_| {})),
            ("overview", |c| entry(c, "overview", 0.0, Appear, otb_launcher::overview::Overview::new(), |o| o.set_probing(true))),
            ("switcher", |c| {
                entry(c, "switcher", otb_launcher::switcher::RADIUS, Appear, otb_launcher::switcher::Switcher::new(store()), |s| {
                    s.set_probing(true);
                    // SAFETY: plain window query.
                    let front = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
                    s.begin(false, front);
                })
            }),
        ]
    }

    /// The run through the panels.
    pub struct Table {
        panels: Vec<(&'static str, Make)>,
        index: usize,
        current: Option<Box<dyn Measured>>,
        step: u8,
        since: Instant,
        row: Vec<String>,
    }

    impl Table {
        pub fn new() -> Self {
            println!("panel | before | open | released (+3 s) | dropped (+3 s)");
            Self { panels: panels(), index: 0, current: None, step: 0, since: Instant::now(), row: Vec::new() }
        }

        pub fn done(&self) -> bool {
            self.index >= self.panels.len()
        }

        /// One look; true while it needs to be woken soon.
        pub fn tick(&mut self, comp: &mut WinComp, device: &GraphicsDevice, side: DockSide, memory: &dyn Fn(&GraphicsDevice) -> String) -> bool {
            if self.done() {
                return false;
            }
            let at = self.since.elapsed();
            let after_release = otb_launcher::panel::RELEASE_AFTER + Duration::from_millis(1500 + 3500);
            match self.step {
                0 => {
                    self.row = vec![memory(device)];
                    self.current = (self.panels[self.index].1)(comp);
                    if let Some(panel) = &mut self.current {
                        panel.open(comp, device, side);
                    }
                    (self.step, self.since) = (1, Instant::now());
                }
                1 if at >= Duration::from_millis(std::env::var("OTB_QA_HOLD_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(1500)) => {
                    self.row.push(memory(device));
                    if let Some(panel) = &mut self.current {
                        panel.close();
                    }
                    self.step = 2;
                }
                2 if at >= after_release => {
                    let held = self.current.as_ref().is_some_and(|p| p.holds());
                    self.row.push(format!("{}{}", memory(device), if held { " (surfaces kept!)" } else { "" }));
                    self.current = None;
                    self.step = 3;
                }
                3 if at >= after_release + Duration::from_secs(3) => {
                    self.row.push(memory(device));
                    println!("{} | {}", self.panels[self.index].0, self.row.join(" | "));
                    (self.index, self.step) = (self.index + 1, 0);
                }
                _ => {}
            }
            if let Some(panel) = &mut self.current {
                panel.frame(comp, device);
            }
            true
        }
    }
}
