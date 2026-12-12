//! The desktop widgets (`DesktopWidgets.cpp`, `WidgetPresent.cpp`; C# DesktopWidgets / DesktopWidgetView): the rows
//! of desktop-widgets.json on their monitors, each a layered child window of the desktop's icon view (never a top-level
//! window), drawn whole on its own canvas: the blurred wallpaper (made once per widget), the card, the tile. A tile
//! redraws only when it changes (`next_change`). A widget whose monitor a maximized or full-screen window covers has no
//! timer at all (plan §5.3; C++ kept the clocks ticking): the host hooks the foreground, minimize and move-size-end
//! events only while something is covered, and draws a widget again once its cover is gone. Windows only queue what happens to them; [`DesktopWidgets::pump`] handles it
//! on the owner's thread. Dropping the host destroys every window and frees every canvas and cache.
//!
//! Moving, sizes, colours, adding, tidying and removing live in `widgets_edit.rs`.
//!
//! Group selection (Ctrl+click, a drag across the empty desktop) lives in `selection.rs`. A widget not shown before
//! fades in, one after another, with the Fluid look and animations on (C++ grew it out of a ring: the window here is a
//! layered one, so its whole-window opacity is the cheap motion, with no redraw per frame).
//!
//! ponytail: no press spring (C++ scaled a pressed widget to 0.95).

use std::cell::RefCell;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use otb_core::settings::Settings;
use otb_theme::ThemeStyle;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use crate::card::{Backdrop, CardLook};
use crate::host::Canvas;
use crate::layout::Row;
use crate::picture::{Kit, Look};
use crate::scheme::TileScheme;
use crate::screens::WidgetScreen;
use crate::tile_paint::Spot;
use crate::tiles::WidgetTile;
use crate::wallpaper::Wallpaper;

const CLASS: windows::core::PCWSTR = w!("OneTaskBar.Rust.DesktopWidget");
const TIMER: usize = 1;
/// While something is covered: a backstop look at the cover every minute (a maximized window restored down raises
/// only location changes, which are not hooked).
const RECHECK: usize = 2;
/// A worker's result is in (the photo, the icons, the weather).
const ARRIVED: u32 = WM_APP + 41;
/// A widget arriving: its opacity steps.
const FADE: usize = 3;
const ARRIVAL_SECONDS: f32 = 0.62;
const ARRIVAL_STAGGER: f32 = 0.07;

/// What happened to a widget window, queued by its window procedure.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Event {
    Timer,
    Recheck,
    Down(POINT),
    Move,
    Up(POINT),
    Menu,
    Wheel(i32),
    Arrived,
    Fade,
}

thread_local! {
    static EVENTS: RefCell<Vec<(HWND, Event)>> = const { RefCell::new(Vec::new()) };
    /// A window came to the front, was minimized or restored, or the front one was moved or sized.
    static COVER_MAY_CHANGE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

unsafe extern "system" fn cover_event(_hook: windows::Win32::UI::Accessibility::HWINEVENTHOOK, event: u32, window: HWND, object: i32, _child: i32, _thread: u32, _time: u32) {
    // Only a window itself (OBJID_WINDOW), and a move or size only of the front one.
    // SAFETY: a plain foreground read.
    if object == 0 && (event != EVENT_SYSTEM_MOVESIZEEND || unsafe { GetForegroundWindow() } == window) {
        COVER_MAY_CHANGE.with(|c| c.set(true));
    }
}

fn queue(window: HWND, event: Event) {
    EVENTS.with(|e| e.borrow_mut().push((window, event)));
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let at = || POINT { x: (l.0 & 0xFFFF) as i16 as i32, y: ((l.0 >> 16) & 0xFFFF) as i16 as i32 };
    // SAFETY: plain window calls on this window from its own thread.
    unsafe {
        match message {
            WM_TIMER if w.0 == TIMER => {
                let _ = KillTimer(Some(window), TIMER);
                queue(window, Event::Timer);
                LRESULT(0)
            }
            WM_TIMER if w.0 == FADE => {
                queue(window, Event::Fade);
                LRESULT(0)
            }
            WM_TIMER if w.0 == RECHECK => {
                queue(window, Event::Recheck);
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_LBUTTONDOWN => {
                windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(window);
                queue(window, Event::Down(at()));
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
                queue(window, Event::Up(at()));
                LRESULT(0)
            }
            WM_MOUSEMOVE if windows::Win32::UI::Input::KeyboardAndMouse::GetCapture() == window => {
                // One move a turn is enough: the pointer is read when it is handled.
                EVENTS.with(|e| {
                    let mut e = e.borrow_mut();
                    if e.last() != Some(&(window, Event::Move)) {
                        e.push((window, Event::Move));
                    }
                });
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                queue(window, Event::Up(POINT { x: i32::MIN, y: i32::MIN }));
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                queue(window, Event::Menu);
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                queue(window, Event::Wheel(i32::from((w.0 >> 16) as i16) / 120));
                LRESULT(0)
            }
            ARRIVED => {
                queue(window, Event::Arrived);
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, w, l),
        }
    }
}

/// A monitor with its wallpaper (half detail) and the tiles' colours there.
pub(crate) struct Screen {
    pub(crate) screen: WidgetScreen,
    wallpaper: Wallpaper,
    scheme: TileScheme,
}

pub(crate) struct Widget {
    pub(crate) row: Row,
    pub(crate) window: HWND,
    pub(crate) tile: WidgetTile,
    pub(crate) screen: usize,
    /// DIPs from the monitor's work area corner, and the same in screen pixels.
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) px: i32,
    pub(crate) py: i32,
    pub(crate) pw: i32,
    pub(crate) ph: i32,
    /// Where the window sits in the desktop view's client area.
    pub(crate) at: POINT,
    pub(crate) canvas: Option<Canvas>,
    /// The blur cache: the wallpaper behind the widget blurred, on its own canvas.
    pub(crate) blurred: Option<ID2D1Bitmap>,
    /// The bitmaps the tile draws (the cover, the icons, the photo), made on this canvas.
    made_cover: Option<usize>,
    /// Where the tile lies in the card (x, y, scale) and where a press lands.
    place: (f32, f32, f32),
    spots: Vec<Spot>,
    pressed_at: Option<POINT>,
    /// A press that may become a drag: where the pointer and the window were (screen pixels), and whether it moves.
    pub(crate) grabbed: Option<(POINT, POINT, bool)>,
    opened: Option<Instant>,
    painted: u32,
    /// Covered: no timer until the cover is gone.
    asleep: bool,
    /// Part of the selection, and where it stood when a group grab began.
    pub(crate) selected: bool,
    pub(crate) group_start: POINT,
    /// Arriving: when its fade begins.
    arrives: Option<Instant>,
}

impl Widget {
    pub(crate) fn area(&self) -> crate::editing::Area {
        crate::editing::Area { x: self.x, y: self.y, w: self.width, h: self.height }
    }

    /// Drops the drawing (a lost target, a move to a monitor of another scale, or the end).
    pub(crate) fn release(&mut self) {
        self.tile.apps.iter_mut().for_each(|a| *a = None);
        self.tile.photo = None;
        if let Some(m) = self.tile.media.as_mut() {
            m.cover = None;
        }
        self.made_cover = None;
        self.blurred = None;
        self.canvas = None;
    }
}

impl Drop for Widget {
    fn drop(&mut self) {
        self.release();
        // SAFETY: the window this widget made, destroyed once on its thread.
        unsafe {
            let _ = DestroyWindow(self.window);
        }
    }
}

/// What the owner does for a widget: the media keys, the search panel, bringing the playing app forward.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Media(otb_winrt::MediaCommand),
    OpenSearch,
    OpenApp(String),
    /// "위젯 추가": the gallery, opened where the menu was.
    Gallery(POINT),
    /// "다른 앱 고르기" for the widget with this id: the owner opens the app picker and answers with
    /// [`WidgetHost::set_open_app`].
    PickApp(String),
}

/// What plays, as the owner reads it.
#[derive(Debug, Clone, Default)]
pub struct Media {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub app_id: String,
    pub cover: Option<otb_winrt::media_cover::CoverImage>,
}

/// Work for the widgets' worker (COM, off the owner's thread).
enum Job {
    Icons(Vec<(usize, String, u32)>),
    Photo { widget: usize, width: u32, height: u32, seed: u64 },
}

enum Done {
    Icon { slot: usize, icon: Option<Arc<otb_shell::DecodedIcon>> },
    Photo { widget: usize, picture: Option<crate::photos::Picture> },
}

/// The worker: decodes icons and photos; ends when the host drops its sender.
struct Worker {
    jobs: Option<mpsc::Sender<(Job, isize)>>,
    done: Arc<Mutex<Vec<Done>>>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    fn start() -> Self {
        let (jobs, queue) = mpsc::channel::<(Job, isize)>();
        let done = Arc::new(Mutex::new(Vec::new()));
        let out = Arc::clone(&done);
        let thread = std::thread::Builder::new()
            .name("otb-widgets".into())
            .spawn(move || {
                let _com = otb_gfx::ComApartment::sta();
                let mut icons = otb_shell::IconCache::with_capacity(32, otb_shell::FAILED_ICON_RETRY_TTL);
                while let Ok((job, wake)) = queue.recv() {
                    let results: Vec<Done> = match job {
                        Job::Icons(list) => list
                            .into_iter()
                            .map(|(slot, source, pixels)| {
                                let key = otb_shell::IconKey { theme: otb_shell::icon_theme::theme_key(&source), source, requested_pixels: pixels, badged: false };
                                Done::Icon { slot, icon: icons.get_or_load(key, Instant::now(), &otb_shell::ShellIconDecoder) }
                            })
                            .collect(),
                        Job::Photo { widget, width, height, seed } => vec![Done::Photo { widget, picture: crate::photos::pick(width, height, seed) }],
                    };
                    out.lock().unwrap_or_else(std::sync::PoisonError::into_inner).extend(results);
                    // SAFETY: a stale window only makes the post fail.
                    unsafe {
                        let _ = PostMessageW(Some(HWND(wake as *mut _)), ARRIVED, WPARAM(0), LPARAM(0));
                    }
                }
            })
            .ok();
        Self { jobs: thread.is_some().then_some(jobs), done, thread }
    }

    fn send(&self, job: Job, wake: HWND) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send((job, wake.0 as isize));
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A maximized or full-screen window of another process in front, on `widget`'s monitor (`CoveredBy`).
fn covered(widget: HWND) -> bool {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow};
    // SAFETY: reads about the foreground window and the monitors.
    unsafe {
        let front = GetForegroundWindow();
        if front.0.is_null() || IsIconic(front).as_bool() {
            return false;
        }
        let mut process = 0;
        GetWindowThreadProcessId(front, Some(&mut process));
        if process == windows::Win32::System::Threading::GetCurrentProcessId() {
            return false;
        }
        let mut kind = [0u16; 80];
        let n = GetClassNameW(front, &mut kind) as usize;
        let kind = String::from_utf16_lossy(&kind[..n]);
        if kind == "Progman" || kind == "WorkerW" {
            return false;
        }
        let monitor = MonitorFromWindow(front, MONITOR_DEFAULTTONULL);
        if monitor.is_invalid() || monitor != MonitorFromWindow(widget, MONITOR_DEFAULTTONEAREST) {
            return false;
        }
        if IsZoomed(front).as_bool() {
            return true;
        }
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let mut area = windows::Win32::Foundation::RECT::default();
        GetMonitorInfoW(monitor, &mut info).as_bool()
            && GetWindowRect(front, &mut area).is_ok()
            && area.left <= info.rcMonitor.left
            && area.top <= info.rcMonitor.top
            && area.right >= info.rcMonitor.right
            && area.bottom >= info.rcMonitor.bottom
    }
}

/// A widget's opacity while it arrives (eased), 1 once it has.
fn arrival(begins: Option<Instant>) -> f32 {
    let Some(begins) = begins else { return 1.0 };
    let now = Instant::now();
    if now < begins {
        return 0.0;
    }
    let t = (now.duration_since(begins).as_secs_f32() / ARRIVAL_SECONDS).min(1.0);
    1.0 - (1.0 - t).powi(3)
}

/// The PC's battery as the gauges show it (none without one).
pub fn pc_level() -> Option<crate::tiles_clock::Level> {
    let mut power = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
    // SAFETY: a plain power status read.
    let read = unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut power) }.is_ok();
    (read && power.BatteryFlag & 128 == 0 && power.BatteryFlag != 255 && power.BatteryLifePercent <= 100).then(|| crate::tiles_clock::Level {
        icon: "laptop",
        level: i32::from(power.BatteryLifePercent),
        charging: power.ACLineStatus == 1,
        name: String::new(),
    })
}

/// The wallpaper around a widget (half detail, with a margin for the blur), and where it lies from the widget's corner
/// in monitor pixels.
fn wallpaper_piece(wallpaper: &Wallpaper, screen: &WidgetScreen, (px, py, pw, ph): (i32, i32, i32, i32), blur: f32) -> Option<(Vec<u8>, u32, u32, f32, f32)> {
    if wallpaper.width == 0 || wallpaper.height == 0 {
        return None;
    }
    let margin = (blur * 2.0).ceil() as i32;
    let (ox, oy) = (px - screen.bounds.left, py - screen.bounds.top);
    let left = (ox / 2 - margin).clamp(0, wallpaper.width as i32);
    let top = (oy / 2 - margin).clamp(0, wallpaper.height as i32);
    let right = ((ox + pw) / 2 + margin + 1).clamp(left + 1, wallpaper.width as i32);
    let bottom = ((oy + ph) / 2 + margin + 1).clamp(top + 1, wallpaper.height as i32);
    if right <= left || bottom <= top {
        return None;
    }
    let (w, h) = ((right - left) as usize, (bottom - top) as usize);
    let stride = wallpaper.width as usize * 4;
    let mut pixels = Vec::with_capacity(w * h * 4);
    for row in top as usize..bottom as usize {
        let start = row * stride + left as usize * 4;
        pixels.extend_from_slice(wallpaper.pixels.get(start..start + w * 4)?);
    }
    Some((pixels, w as u32, h as u32, (left * 2 - ox) as f32, (top * 2 - oy) as f32))
}

/// The mean colour of a cover (the player's own colours; C++ picked a dominant swatch).
fn cover_tone(cover: &otb_winrt::media_cover::CoverPixels) -> (u32, u32) {
    let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
    for px in cover.pixels.chunks_exact(4).step_by(7) {
        b += u64::from(px[0]);
        g += u64::from(px[1]);
        r += u64::from(px[2]);
        n += 1;
    }
    let n = n.max(1);
    let pack = |keep: f64| {
        let c = |v: u64| ((v / n) as f64 * keep).min(255.0) as u32;
        (c(r) << 16) | (c(g) << 8) | c(b)
    };
    (pack(0.82), pack(1.0))
}

/// The desktop widgets of one session.
pub struct DesktopWidgets {
    pub(crate) screens: Vec<Screen>,
    pub(crate) widgets: Vec<Widget>,
    /// The desktop's icon view the windows live in, and the rings' thickness for new tiles.
    pub(crate) view: HWND,
    ring: f32,
    /// The widgets are laid out from the file again at the end of this turn (after an edit).
    pub(crate) rebuild_pending: bool,
    /// A menu for the owner to run (its items, where, and for which widget), and the gallery's request.
    pub(crate) menu: Option<(Vec<otb_widgets::glass_menu::GlassMenuItem>, POINT, String)>,
    kit: Kit,
    look: CardLook,
    style: ThemeStyle,
    dark_card: bool,
    weather: otb_system::weather::Weather,
    media: Option<Media>,
    wifi: crate::tiles_extra::WifiView,
    zone: String,
    pins: Vec<(String, String)>,
    worker: Worker,
    pub(crate) actions: Vec<Action>,
    /// The cover hooks, held only while a widget sleeps.
    hooks: Vec<windows::Win32::UI::Accessibility::HWINEVENTHOOK>,
    /// The monitors and their pictures when the widgets were laid out.
    signature: String,
    /// Timer wake-ups handled (checks), and a check's stand-in for a covering window.
    wakes: u32,
    assume_covered: Option<bool>,
    /// The selected ids (kept over a rebuild), the raw-input watcher on the real desktop, the marquee's start and
    /// whether it moved.
    pub(crate) chosen: std::collections::HashSet<String>,
    pub(crate) watcher: Option<crate::selection::Watcher>,
    pub(crate) marquee: Option<(POINT, bool)>,
    /// The ids shown so far, and whether a new one arrives with the fade; the arrivals of this build so far.
    seen: std::collections::HashSet<String>,
    arrive: bool,
    arriving: u32,
}

impl Drop for DesktopWidgets {
    fn drop(&mut self) {
        self.unhook();
    }
}

impl DesktopWidgets {
    /// Shows the widgets when `DesktopWidgets` is on (and never while the C# app runs, which shows its own): reads the
    /// monitors, their wallpapers and desktop-widgets.json (writing the first run's arrangement when it is missing).
    pub fn start(settings: &Settings, style: ThemeStyle, apps_dark: bool) -> Option<Self> {
        if !settings.desktop_widgets || otb_storage::csharp_running() {
            return None;
        }
        let Some(view) = crate::host::desktop_view() else {
            tracing::info!(target: "widgets", "no desktop view");
            return None;
        };
        Self::start_in(view, settings, style, apps_dark)
    }

    /// The widgets as children of `view` (the desktop's icon view; checks give a window of their own, so nothing is
    /// put on the user's desktop). Places are still taken from the monitors.
    pub fn start_in(view: HWND, settings: &Settings, style: ThemeStyle, apps_dark: bool) -> Option<Self> {
        let screens = crate::screens::read();
        let first = screens.first()?.clone();
        let glass = style.glass95() && settings.widget_glass;
        let opacity = settings.widget_opacity.clamp(10, 100);
        let radius = settings.widget_blur.clamp(0, 40);
        let look = CardLook {
            glass,
            opacity: opacity as f32 / 100.0,
            blur: if glass { radius.max(26) } else { radius } as f32,
            outline: settings.widget_outline,
            dark: settings.widget_theme == 2 || (settings.widget_theme == 0 && apps_dark),
        };
        let tinted = glass || opacity < 60;
        let screens: Vec<Screen> = screens
            .into_iter()
            .map(|screen| {
                let wallpaper = crate::wallpaper::read(screen.bounds);
                let scheme = if tinted && settings.widget_theme == 0 { TileScheme::tinted(wallpaper.average) } else { TileScheme::plain(look.dark) };
                Screen { screen, wallpaper, scheme }
            })
            .collect();
        let store = otb_storage::DataStore::from_env();
        let file = store.load_value(crate::layout::FILE).ok().flatten();
        let file = match file {
            Some(file) => file,
            None if store.writable() => {
                let rows = crate::layout::default_rows(&first.id, first.width, first.height, crate::layout::has_battery(), otb_system::weather::Weather::configured(), &mut crate::layout::new_id);
                let file = serde_json::Value::Array(rows);
                if let Err(e) = store.save_json(crate::layout::FILE, &file) {
                    tracing::warn!(target: "widgets", "default arrangement not saved: {e}");
                }
                file
            }
            None => return None,
        };
        let kit = Kit::new().ok()?;
        register_class();
        let raw = store.load_value("settings.json").ok().flatten();
        let mut host = Self {
            screens,
            widgets: Vec::new(),
            view,
            ring: settings.widget_ring_thickness.clamp(2, 12) as f32,
            rebuild_pending: false,
            menu: None,
            kit,
            look,
            style,
            dark_card: look.dark,
            weather: otb_system::weather::Weather::default(),
            media: None,
            wifi: Default::default(),
            zone: raw.as_ref().and_then(|v| v.get("DualClockZone")).and_then(|v| v.as_str()).unwrap_or_default().to_owned(),
            pins: otb_dock::pins::load_dock_pins(&store)
                .pins
                .into_iter()
                .filter(|p| !p.hidden)
                .map(|p| {
                    let open = if !p.app_id.is_empty() { format!("app:{}", p.app_id) } else if !p.target.is_empty() { p.target.clone() } else { p.executable.clone() };
                    let source = if !p.app_id.is_empty() { format!("shell:AppsFolder\\{}", p.app_id) } else if !p.target.is_empty() { p.target } else { p.executable };
                    (open, source)
                })
                .collect(),
            worker: Worker::start(),
            actions: Vec::new(),
            hooks: Vec::new(),
            signature: Self::signature(),
            wakes: 0,
            assume_covered: None,
            chosen: Default::default(),
            watcher: None,
            marquee: None,
            seen: Default::default(),
            arrive: style.fluid && settings.animations && !settings.light_effects,
            arriving: 0,
        };
        for row in crate::layout::rows(&file) {
            host.add(row);
        }
        // Only on the real desktop: checks give the widgets a window of their own.
        if crate::host::desktop_view() == Some(view) {
            host.watcher = crate::selection::Watcher::start();
        }
        tracing::info!(target: "widgets", "shown {}", host.widgets.len());
        Some(host)
    }

    /// Lays the widgets out from the file again (after an edit); the monitors and wallpapers stay as read.
    pub(crate) fn rebuild(&mut self) {
        self.unhook();
        self.widgets.clear();
        self.arriving = 0;
        let file = otb_storage::DataStore::from_env().load_value(crate::layout::FILE).ok().flatten().unwrap_or_default();
        for row in crate::layout::rows(&file) {
            self.add(row);
        }
    }

    fn add(&mut self, row: Row) {
        let (view, ring) = (self.view, self.ring);
        // A widget whose monitor is not connected is not shown (it keeps its saved place); with a single display it is
        // shown there instead, so a changed display does not empty the desktop.
        let screen = match crate::screens::find(&self.screens.iter().map(|s| s.screen.clone()).collect::<Vec<_>>(), &row.monitor) {
            Some(i) => i,
            None if self.screens.len() == 1 => 0,
            None => return,
        };
        let mut tile = WidgetTile::new(&row.family, row.columns, row.rows);
        if !tile.known() {
            return;
        }
        tile.ring = ring;
        tile.dual_zone = self.zone.clone();
        let s = &self.screens[screen].screen;
        let width = row.width.unwrap_or(tile.width());
        let height = row.height.unwrap_or(tile.height());
        let x = row.x.clamp(0.0, (s.width - width).max(0.0));
        let y = row.y.clamp(0.0, (s.height - height).max(0.0));
        let px = s.work.left + (x * s.scale).round() as i32;
        let py = s.work.top + (y * s.scale).round() as i32;
        let (pw, ph) = ((width * s.scale).round() as i32, (height * s.scale).round() as i32);
        let mut at = POINT { x: px, y: py };
        let title = windows::core::HSTRING::from(otb_i18n::t("One TaskBar · 바탕화면 위젯"));
        // SAFETY: a layered child window of the desktop's icon view, kept above the icon list (which would take its
        // presses); destroyed when its widget drops.
        let window = unsafe {
            windows::Win32::Graphics::Gdi::MapWindowPoints(None, Some(view), std::slice::from_mut(&mut at));
            let window = CreateWindowExW(
                WS_EX_LAYERED,
                CLASS,
                &title,
                WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
                at.x,
                at.y,
                pw,
                ph,
                Some(view),
                None,
                None,
                None,
            );
            match window {
                Ok(window) => {
                    let _ = SetWindowPos(window, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    window
                }
                Err(e) => {
                    tracing::warn!(target: "widgets", "window refused: {e}");
                    return;
                }
            }
        };
        let index = self.widgets.len();
        let selected = self.chosen.contains(&row.id);
        let arrives = (self.seen.insert(row.id.clone()) && self.arrive).then(|| {
            let delay = ARRIVAL_STAGGER * self.arriving as f32;
            self.arriving += 1;
            Instant::now() + std::time::Duration::from_secs_f32(delay)
        });
        self.widgets.push(Widget {
            row,
            window,
            tile,
            screen,
            x,
            y,
            width,
            height,
            px,
            py,
            pw,
            ph,
            at,
            canvas: None,
            blurred: None,
            made_cover: None,
            place: (0.0, 0.0, 1.0),
            spots: Vec::new(),
            pressed_at: None,
            grabbed: None,
            opened: None,
            painted: 0,
            asleep: false,
            selected,
            group_start: POINT::default(),
            arrives,
        });
        self.ask(index);
        self.paint(index);
        if arrives.is_some() {
            // SAFETY: a timer on this widget's own window.
            unsafe { SetTimer(Some(window), FADE, 16, None) };
        }
    }

    /// Asks the worker for what the widget shows from disk or the shell (the dock's icons, a photo).
    fn ask(&mut self, index: usize) {
        let widget = &self.widgets[index];
        let scale = self.screens[widget.screen].screen.scale;
        match widget.tile.family.as_str() {
            "apps" => {
                let room = crate::tiles_extra::apps_room(widget.tile.columns, widget.tile.rows);
                let side = if widget.tile.rows >= 2 { 52.0 } else { 44.0 };
                let pixels = ((side * scale).round() as u32).clamp(24, 256);
                let list: Vec<(usize, String, u32)> = self.pins.iter().take(room).enumerate().map(|(i, (_, source))| (i, source.clone(), pixels)).collect();
                let window = widget.window;
                self.widgets[index].tile.apps = vec![None; list.len()];
                self.worker.send(Job::Icons(list), window);
            }
            "photo" => {
                let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() / 600) + index as u64;
                self.worker.send(Job::Photo { widget: index, width: widget.pw as u32, height: widget.ph as u32, seed }, widget.window);
            }
            _ => {}
        }
    }

    /// The colours a widget's card takes: the one chosen for it, else (the Fluid glass) its kind's own; the weather
    /// and the player follow what they show.
    fn colours(&self, widget: &Widget) -> Option<(u32, u32)> {
        let picked = crate::catalog::find_colour(&widget.row.color);
        if let Some(c) = picked {
            return (c.top != 0).then_some((c.top, c.bottom));
        }
        if !(self.look.glass && self.style.fluid) {
            return None;
        }
        let kind = crate::catalog::find(&widget.tile.family)?;
        let mut colours = (kind.top, kind.bottom);
        if widget.tile.family == "weather"
            && let Some(r) = &widget.tile.weather.report
        {
            if r.code >= 51 {
                colours = (0x44648C, 0x5A6C8A);
            } else if !r.day {
                colours = (0x27315E, 0x4C4080);
            } else if r.code >= 3 {
                colours = (0x61789A, 0x8798AE);
            }
        }
        if widget.tile.family == "player"
            && let Some(cover) = self.media.as_ref().and_then(|m| m.cover.as_ref())
        {
            colours = cover_tone(&cover.0);
        }
        Some(colours)
    }

    /// Draws a widget again and schedules its next redraw.
    pub(crate) fn paint(&mut self, index: usize) {
        // SAFETY: a plain clock read.
        let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        self.feed(index);
        let colours = self.colours(&self.widgets[index]);
        let Self { screens, widgets, kit, look, dark_card, .. } = self;
        let widget = &mut widgets[index];
        let screen = &screens[widget.screen];
        let scale = screen.screen.scale;
        widget.painted += 1;
        if widget.canvas.is_none() {
            widget.canvas = Canvas::new(&kit.factory, widget.pw, widget.ph, scale).ok();
        }
        let area = (widget.px, widget.py, widget.pw, widget.ph);
        let Some(canvas) = widget.canvas.as_mut() else { return };
        // The blur cache, made once.
        if widget.blurred.is_none() && look.blur > 0.0 && !widget.row.bare {
            let piece = wallpaper_piece(&screen.wallpaper, &screen.screen, area, look.blur * scale * 0.5);
            widget.blurred = piece.and_then(|(pixels, w, h, ox, oy)| {
                let bitmap = canvas.bitmap(&pixels, w, h).ok()?;
                canvas.blurred(&Backdrop { bitmap: &bitmap, offset_x: ox, offset_y: oy }, look.blur, scale).ok()
            });
        }
        let drawn = crate::picture::paint(
            kit,
            canvas,
            &mut widget.tile,
            Look { card: *look, tint: screen.scheme, colours, bare: widget.row.bare, dark_theme: *dark_card, backdrop: widget.blurred.as_ref(), selected: widget.selected },
            scale,
            &now,
        );
        let wait = match drawn {
            Ok((place, spots)) => {
                widget.place = place;
                widget.spots = spots;
                if let Err(e) = canvas.present(widget.window, widget.at, arrival(widget.arrives)) {
                    tracing::debug!(target: "widgets", "present: {e}");
                }
                widget.tile.next_change(&now)
            }
            Err(e) => {
                // A lost target: the next draw makes everything again.
                tracing::debug!(target: "widgets", "draw: {e}");
                widget.release();
                1000
            }
        };
        // SAFETY: a timer on this widget's own window.
        unsafe { SetTimer(Some(widget.window), TIMER, wait.max(100), None) };
    }

    /// Hands the widget what the host knows now (the weather, what plays, the Wi-Fi, the batteries).
    fn feed(&mut self, index: usize) {
        let family = self.widgets[index].tile.family.clone();
        match family.as_str() {
            "weather" | "rain" => {
                let wake = HWND(self.widgets[index].window.0);
                let wake = wake.0 as isize;
                self.weather.request(move || {
                    // SAFETY: a stale window only makes the post fail.
                    unsafe {
                        let _ = PostMessageW(Some(HWND(wake as *mut _)), ARRIVED, WPARAM(0), LPARAM(0));
                    }
                });
                self.widgets[index].tile.weather = crate::tiles_weather::WeatherView {
                    report: self.weather.current(),
                    problem: self.weather.problem(),
                    place: self.weather.place_name(),
                    configured: otb_system::weather::Weather::configured(),
                };
            }
            "network" => self.widgets[index].tile.live.wifi = self.wifi.clone(),
            "gauges" | "power-list" => self.widgets[index].tile.levels = pc_level().into_iter().collect(),
            "player" => {
                // The cover on this widget's canvas, made once per track.
                let widget = &mut self.widgets[index];
                let cover = self.media.as_ref().and_then(|m| m.cover.as_ref());
                let id = cover.map(|c| Arc::as_ptr(&c.0) as usize);
                let kept = widget.tile.media.as_ref().and_then(|m| m.cover.clone()).filter(|_| widget.made_cover == id && id.is_some());
                let canvas_cover = kept.or_else(|| cover.and_then(|c| widget.canvas.as_ref().and_then(|canvas| canvas.bitmap(&c.0.pixels, c.0.width, c.0.height).ok())));
                widget.made_cover = if canvas_cover.is_some() { id } else { None };
                widget.tile.media = self.media.as_ref().map(|m| crate::tiles_action::MediaView {
                    title: m.title.clone(),
                    artist: m.artist.clone(),
                    playing: m.playing,
                    app_id: m.app_id.clone(),
                    cover: canvas_cover,
                });
            }
            _ => {}
        }
    }

    /// Handles what the widgets' windows queued, and what the worker finished. Call after dispatching messages.
    pub fn pump(&mut self) {
        self.wake_uncovered();
        self.watch();
        let events = EVENTS.with(|e| std::mem::take(&mut *e.borrow_mut()));
        self.handle(events);
        if std::mem::take(&mut self.rebuild_pending) {
            self.rebuild();
        }
    }

    fn handle(&mut self, events: Vec<(HWND, Event)>) {
        for (window, event) in events {
            let Some(index) = self.widgets.iter().position(|w| w.window == window) else { continue };
            match event {
                Event::Timer => {
                    self.wakes += 1;
                    // Nobody sees a covered widget: it sleeps, with no timer, until its cover is gone.
                    if self.is_covered(window) {
                        self.sleep_covered();
                        continue;
                    }
                    if self.widgets[index].tile.family == "photo" {
                        self.ask(index);
                    }
                    self.paint(index);
                }
                Event::Recheck => {
                    self.wakes += 1;
                    COVER_MAY_CHANGE.with(|c| c.set(true));
                }
                Event::Down(at) => {
                    let widget = &mut self.widgets[index];
                    widget.pressed_at = Some(at);
                    let mut pointer = POINT::default();
                    // SAFETY: a plain pointer read.
                    let _ = unsafe { GetCursorPos(&mut pointer) };
                    widget.grabbed = Some((pointer, POINT { x: widget.px, y: widget.py }, false));
                }
                Event::Move => self.drag(index),
                Event::Up(at) => {
                    let dragged = self.widgets[index].grabbed.take().is_some_and(|(_, _, moving)| moving);
                    let down = self.widgets[index].pressed_at.take();
                    if dragged {
                        self.drop_widget(index);
                    } else if let Some(down) = down
                        && at.x != i32::MIN
                        && (at.x - down.x).abs() <= 6
                        && (at.y - down.y).abs() <= 6
                    {
                        self.click(index, at);
                    }
                }
                Event::Menu if self.widgets[index].selected && self.selection().len() > 1 => self.group_menu(),
                Event::Menu => self.open_menu(index),
                Event::Wheel(steps) => {
                    if crate::tiles_action::scroll(&mut self.widgets[index].tile, steps) {
                        self.paint(index);
                    }
                }
                Event::Arrived => {
                    self.take_done();
                    self.paint(index);
                }
                Event::Fade => {
                    let widget = &mut self.widgets[index];
                    let shown = arrival(widget.arrives);
                    if shown >= 1.0 {
                        widget.arrives = None;
                        // SAFETY: the widget's own window.
                        let _ = unsafe { KillTimer(Some(window), FADE) };
                    }
                    if let Some(canvas) = &widget.canvas {
                        let _ = canvas.present(widget.window, widget.at, shown);
                    }
                }
            }
        }
    }

    fn is_covered(&self, window: HWND) -> bool {
        self.assume_covered.unwrap_or_else(|| covered(window))
    }

    /// Every widget under a cover sleeps now, its timer gone (not one by one as their timers come due).
    fn sleep_covered(&mut self) {
        for index in 0..self.widgets.len() {
            let window = self.widgets[index].window;
            if !self.widgets[index].asleep && self.is_covered(window) {
                self.widgets[index].asleep = true;
                // SAFETY: the widget's own window.
                unsafe {
                    let _ = KillTimer(Some(window), TIMER);
                }
            }
        }
        self.watch_cover();
    }

    /// Hooks what may lift a cover (once), and the minute's backstop on the first sleeping widget.
    fn watch_cover(&mut self) {
        use windows::Win32::UI::Accessibility::SetWinEventHook;
        if !self.hooks.is_empty() {
            return;
        }
        for (from, to) in [(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND), (EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZEEND), (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND)] {
            // SAFETY: out-of-context hooks delivered through this thread's message loop; removed in `unhook`.
            let hook = unsafe { SetWinEventHook(from, to, None, Some(cover_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS) };
            if !hook.is_invalid() {
                self.hooks.push(hook);
            }
        }
        if let Some(first) = self.widgets.iter().find(|w| w.asleep) {
            // SAFETY: a timer on the widget's own window.
            unsafe { SetTimer(Some(first.window), RECHECK, 60_000, None) };
        }
    }

    pub(crate) fn unhook(&mut self) {
        for hook in self.hooks.drain(..) {
            // SAFETY: a hook made in `watch_cover`, removed once.
            unsafe {
                let _ = windows::Win32::UI::Accessibility::UnhookWinEvent(hook);
            }
        }
        for widget in &self.widgets {
            // SAFETY: the widget's own window.
            unsafe {
                let _ = KillTimer(Some(widget.window), RECHECK);
            }
        }
    }

    /// Wakes the sleeping widgets whose cover is gone; with none left asleep, lets the hooks go.
    fn wake_uncovered(&mut self) {
        if !COVER_MAY_CHANGE.with(|c| c.replace(false)) {
            return;
        }
        for index in 0..self.widgets.len() {
            if self.widgets[index].asleep && !self.is_covered(self.widgets[index].window) {
                self.widgets[index].asleep = false;
                self.paint(index);
            }
        }
        if self.widgets.iter().all(|w| !w.asleep) {
            self.unhook();
        }
    }

    /// Checks: acts as if a maximized window covered every monitor (`Some(true)`), none (`Some(false)`), or looks
    /// (`None`).
    pub fn assume_covered(&mut self, on: Option<bool>) {
        self.assume_covered = on;
        COVER_MAY_CHANGE.with(|c| c.set(true));
    }

    /// The monitors (place, work area, scale) and the picture on each, as one string.
    pub fn signature() -> String {
        crate::screens::read()
            .iter()
            .map(|s| format!("{}:{:?}:{:?}:{}:{}", s.id, s.bounds, s.work, s.scale, crate::wallpaper::identity(s.bounds)))
            .collect::<Vec<_>>()
            .join(";")
    }

    /// The monitors or a wallpaper changed since the widgets were laid out (they start again).
    pub fn outdated(&self) -> bool {
        Self::signature() != self.signature
    }

    /// How many widgets sleep under a cover (checks).
    pub fn sleeping(&self) -> usize {
        self.widgets.iter().filter(|w| w.asleep).count()
    }

    /// Timer wake-ups handled so far (checks).
    pub fn wakes(&self) -> u32 {
        self.wakes
    }

    /// Puts what the worker finished on the widgets' canvases.
    fn take_done(&mut self) {
        let done = std::mem::take(&mut *self.worker.done.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        for item in done {
            match item {
                Done::Icon { slot, icon } => {
                    for widget in self.widgets.iter_mut().filter(|w| w.tile.family == "apps") {
                        let (Some(icon), Some(canvas)) = (&icon, widget.canvas.as_ref()) else { continue };
                        if let Some(place) = widget.tile.apps.get_mut(slot) {
                            *place = canvas.bitmap(&icon.bgra, icon.width, icon.height).ok();
                        }
                    }
                }
                Done::Photo { widget, picture } => {
                    let Some(w) = self.widgets.get_mut(widget) else { continue };
                    w.tile.photo = picture.and_then(|p| w.canvas.as_ref().and_then(|c| c.bitmap(&p.pixels, p.width, p.height).ok()));
                }
            }
        }
    }

    /// A click: a tile's own key does its job; anywhere else opens the widget's app (once per double click).
    fn click(&mut self, index: usize, at: POINT) {
        // Ctrl adds to the selection or takes from it; a click while widgets are selected only lets them go.
        if crate::selection::ctrl_down() {
            let on = !self.widgets[index].selected;
            self.select(index, on);
            return;
        }
        if !self.chosen.is_empty() || self.widgets.iter().any(|w| w.selected) {
            self.clear_selection();
            return;
        }
        let widget = &self.widgets[index];
        let scale = self.screens[widget.screen].screen.scale;
        let (tx, ty, k) = widget.place;
        let (x, y) = ((at.x as f32 / scale - tx) / k, (at.y as f32 / scale - ty) / k);
        let hit = widget.spots.iter().find(|s| x >= s.rect.left && x < s.rect.right && y >= s.rect.top && y < s.rect.bottom).map(|s| s.id);
        if let Some(id) = hit {
            self.press(index, id);
            return;
        }
        let widget = &mut self.widgets[index];
        // Favourite apps open from their icons, search from its tile; the space around them does nothing.
        if widget.tile.family == "apps" || widget.tile.family == "search" {
            return;
        }
        if widget.opened.is_some_and(|t| t.elapsed().as_millis() < 800) {
            return;
        }
        widget.opened = Some(Instant::now());
        // The player opens what is playing, unless another app was chosen for it.
        if widget.tile.family == "player"
            && widget.row.open.is_empty()
            && let Some(app) = self.media.as_ref().map(|m| m.app_id.clone()).filter(|a| !a.is_empty())
        {
            self.actions.push(Action::OpenApp(app));
            return;
        }
        crate::catalog::launch(&crate::catalog::target(&widget.tile.family, &widget.row.open));
    }

    fn press(&mut self, index: usize, id: i32) {
        use crate::tiles_action::{SPOT_COVER, SPOT_KEYS, SPOT_SEARCH, SPOT_TODO};
        let family = self.widgets[index].tile.family.clone();
        match (family.as_str(), id) {
            ("todo", i) if i >= SPOT_TODO => {
                let shown = self.widgets[index].tile.todo_shown((i - SPOT_TODO) as usize);
                if let Some(text) = shown {
                    crate::tiles_action::finish_todo((i - SPOT_TODO) as usize, &text);
                }
                self.paint(index);
            }
            (_, i) if (SPOT_KEYS..SPOT_KEYS + 3).contains(&i) => {
                let command = [otb_winrt::MediaCommand::Previous, otb_winrt::MediaCommand::PlayPause, otb_winrt::MediaCommand::Next][(i - SPOT_KEYS) as usize];
                self.actions.push(Action::Media(command));
            }
            (_, SPOT_COVER) => {
                if let Some(app) = self.media.as_ref().map(|m| m.app_id.clone()).filter(|a| !a.is_empty()) {
                    self.actions.push(Action::OpenApp(app));
                }
            }
            (_, SPOT_SEARCH) => self.actions.push(Action::OpenSearch),
            ("apps", i) if i >= crate::tiles_extra::SPOT_APP => {
                if let Some((open, _)) = self.pins.get((i - crate::tiles_extra::SPOT_APP) as usize) {
                    crate::catalog::launch(open);
                }
            }
            ("care", crate::tiles_device::CARE_KEY) => {
                crate::catalog::launch("ms-settings:storagesense");
            }
            _ => {
                if self.widgets[index].tile.press(id) {
                    self.paint(index);
                }
            }
        }
    }

    /// What the owner should do for the widgets (taken once).
    pub fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }

    /// What plays now; the players draw again when what they show changed (the position is not shown).
    pub fn set_media(&mut self, media: Option<Media>) {
        let same = match (&self.media, &media) {
            (None, None) => true,
            (Some(a), Some(b)) => a.title == b.title && a.artist == b.artist && a.playing == b.playing && a.app_id == b.app_id && a.cover == b.cover,
            _ => false,
        };
        self.media = media;
        if !same {
            self.redraw("player");
        }
    }

    /// The Wi-Fi now; the network tiles take it at their next redraw.
    pub fn set_wifi(&mut self, wifi: crate::tiles_extra::WifiView) {
        self.wifi = wifi;
    }

    /// Whether a widget shows what plays (the owner keeps its media session only then).
    pub fn wants_media(&self) -> bool {
        self.widgets.iter().any(|w| w.tile.family == "player")
    }

    /// Whether a widget shows the Wi-Fi.
    pub fn wants_wifi(&self) -> bool {
        self.widgets.iter().any(|w| w.tile.family == "network")
    }

    /// The time or the zone changed (WM_TIMECHANGE, WM_SETTINGCHANGE "TimeZone"): the clocks look the zones up again.
    pub fn time_changed(&mut self) {
        crate::tiles_clock::forget_zones();
        for index in 0..self.widgets.len() {
            self.paint(index);
        }
    }

    fn redraw(&mut self, family: &str) {
        for index in 0..self.widgets.len() {
            if self.widgets[index].tile.family == family {
                self.paint(index);
            }
        }
    }

    /// Saves each widget's picture as `folder`/rust-widget-<kind>.png (checks); the count saved.
    pub fn save_pictures(&self, folder: &std::path::Path) -> usize {
        self.widgets
            .iter()
            .filter_map(|w| w.canvas.as_ref().map(|c| (w, c)))
            .filter(|(w, c)| crate::picture::save_png(&folder.join(format!("rust-widget-{}.png", w.tile.family)), c.pixels(), c.width as u32, c.height as u32).is_ok())
            .count()
    }

    /// How many widgets are shown, and the drawings made so far (checks).
    pub fn counts(&self) -> (usize, u32) {
        (self.widgets.len(), self.widgets.iter().map(|w| w.painted).sum())
    }

    /// The windows (checks: each must be a child of the desktop's icon view).
    pub fn windows(&self) -> Vec<HWND> {
        self.widgets.iter().map(|w| w.window).collect()
    }
}

fn register_class() {
    // SAFETY: registers this thread's window class once (a second registration fails harmlessly).
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(procedure),
            hInstance: windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default().into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&class);
    }
}
