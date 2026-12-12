//! The running dock: owns the three surfaces, the row, the status values and the pointer motion, routes its windows'
//! pointer messages, carries out clicks and keeps the clock (`native/src/dock/Dock.cpp`, the owner half).
//!
//! The thread's loop drives it: pump messages, call [`Dock::frame`], then wait one frame while it [`animates`]
//! (`Dock::animating`) or, otherwise, for messages or [`Dock::next_wake`] (the clock's next minute; none while hidden).
//! Nothing runs between: no idle polling.
//!
//! [`animates`]: Dock::animating

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use otb_gfx::{GraphicsDevice, Tween, WinComp};
use otb_theme::ThemeStyle;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{HMONITOR, ScreenToClient};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_NOREPEAT, RegisterHotKey, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, UnregisterHotKey, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DeregisterShellHookWindow, GetClientRect, GetCursorPos, GetSystemMetrics, RegisterShellHookWindow, RegisterWindowMessageW, SM_CXDRAG, SM_CYDRAG, WM_CANCELMODE, WM_HOTKEY, WM_POWERBROADCAST, WM_CAPTURECHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_RBUTTONUP,
};
use windows::core::{Result as WinResult, w};

use otb_system::PINNED_TRAY_CHANGED;

use crate::actions::{click_item, launch_file};
use crate::input::{DockAction, DockMotion, MotionStyle};
use crate::layout::{DockInputs, DockLayout, ItemHit, StatusHit};
use crate::paint::{DockScene, DragView, StartGlyph};
use crate::app_windows::{AppWindowCache, list_app_windows_cached};
use crate::state::{DockItem, Pin, merge_items};
use crate::drag::{DockDrop, DockReorder, arranged, drop_at, pinned_count, reorder, slide_targets};
use crate::feeds::{DockServices, Feeds};
use crate::status::{StatusScene, clock_text};
use crate::tray_view::{TrayPointer, TrayView};
use crate::surfaces::{DockMetrics, DockSurfaces, Piece};

const WM_MOUSELEAVE: u32 = 0x02A3;
const PIECES: [Piece; 3] = [Piece::Start, Piece::Apps, Piece::Status];

/// One pointer message for a piece, queued by its window handler and handled in [`Dock::frame`].
type Queue = Rc<RefCell<Vec<(Piece, u32, i32, i32)>>>;

fn slot(piece: Piece) -> usize {
    match piece {
        Piece::Start => 0,
        Piece::Apps => 1,
        Piece::Status => 2,
    }
}

/// Where each app window shown on the dock minimises to: its app's icon on screen (pixels).
/// (window, the shell's answer, the icon): while the dock is away the answer lies on the edge it comes back from.
type MinRects = Rc<RefCell<Vec<(isize, RECT, RECT)>>>;

/// `HSHELL_GETMINRECT`: the shell asks where a window minimises to (`lParam` a `SHELLHOOKINFO`).
const HSHELL_GETMINRECT: usize = 4;

/// The icon square inside a slot of the apps pill (`paint.rs`: 30 DIPs, its middle 20 DIPs into the pill's
/// thickness and at the slot's middle along the row), in the same pixels as `slot`.
pub(crate) fn icon_square(slot: RECT, scale: f32, vertical: bool) -> RECT {
    let half = (15.0 * scale).round() as i32;
    let into = (20.0 * scale).round() as i32;
    let (cx, cy) = if vertical { (slot.left + into, (slot.top + slot.bottom) / 2) } else { ((slot.left + slot.right) / 2, slot.top + into) };
    RECT { left: cx - half, top: cy - half, right: cx + half, bottom: cy + half }
}

/// `rect` (physical pixels, as this per-monitor aware process sees the screen) in `window`'s own coordinates: the
/// shell reads the answer in the minimising window's DPI context, so for a DPI-unaware window at 200 % a physical
/// rectangle would land twice as far.
fn for_window(window: HWND, rect: RECT) -> RECT {
    use windows::Win32::UI::HiDpi::PhysicalToLogicalPointForPerMonitorDPI;
    let (mut a, mut b) = (POINT { x: rect.left, y: rect.top }, POINT { x: rect.right, y: rect.bottom });
    // SAFETY: converts two local points for a window handle (a stale one makes the call fail; then they stay).
    unsafe {
        let _ = PhysicalToLogicalPointForPerMonitorDPI(Some(window), &mut a);
        let _ = PhysicalToLogicalPointForPerMonitorDPI(Some(window), &mut b);
    }
    RECT { left: a.x, top: a.y, right: b.x, bottom: b.y }
}

/// Answers `HSHELL_GETMINRECT` with the window's dock icon; false (left to the taskbar) when the window is not on the
/// dock or the record cannot be written here.
fn answer_min_rect(info: isize, rects: &MinRects) -> bool {
    use windows::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_READWRITE, VirtualQuery};
    use windows::Win32::UI::WindowsAndMessaging::SHELLHOOKINFO;
    if info == 0 {
        return false;
    }
    // The record must be writable memory of this process (a registered message carries no marshalling guarantee).
    let mut region = MEMORY_BASIC_INFORMATION::default();
    // SAFETY: a query about an address; nothing is read from it.
    let queried = unsafe { VirtualQuery(Some(info as *const _), &mut region, size_of::<MEMORY_BASIC_INFORMATION>()) };
    let end = region.BaseAddress as usize + region.RegionSize;
    if queried == 0 || region.State != MEM_COMMIT || (region.Protect != PAGE_READWRITE && region.Protect != PAGE_EXECUTE_READWRITE) || (info as usize) + size_of::<SHELLHOOKINFO>() > end {
        return false;
    }
    // SAFETY: committed, writable memory of this process large enough for the record (checked above).
    unsafe {
        let record = &mut *(info as *mut SHELLHOOKINFO);
        match rects.borrow().iter().find(|(w, ..)| *w == record.hwnd.0 as isize) {
            Some((_, rect, _)) => {
                record.rc = for_window(record.hwnd, *rect);
                true
            }
            None => false,
        }
    }
}

/// Routes a piece's pointer messages into `queue` (and asks for its leave notice).
fn route(surfaces: &mut DockSurfaces, piece: Piece, queue: &Queue, shell_hook: u32, min_rects: &MinRects) {
    let queue = Rc::clone(queue);
    let min_rects = Rc::clone(min_rects);
    let hwnd = surfaces.surface(piece).hwnd();
    let mut tracking = false;
    surfaces.set_message_handler(
        piece,
        Some(Box::new(move |msg, _w: WPARAM, l: LPARAM| {
            let (x, y) = ((l.0 & 0xFFFF) as i16 as i32, ((l.0 >> 16) & 0xFFFF) as i16 as i32);
            // Window created / destroyed / activated / retitled / flashing (`RegisterShellHookWindow`).
            if msg == shell_hook && shell_hook != 0 {
                // Answered now: a window minimising flies into its dock icon.
                if _w.0 == HSHELL_GETMINRECT {
                    return Some(LRESULT(isize::from(answer_min_rect(l.0, &min_rects))));
                }
                queue.borrow_mut().push((piece, msg, _w.0 as i32, 0));
                return Some(LRESULT(0));
            }
            match msg {
                WM_MOUSEMOVE if !tracking => {
                    let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    // SAFETY: leave tracking for this piece's own window.
                    tracking = unsafe { TrackMouseEvent(&mut track) }.is_ok();
                }
                WM_MOUSELEAVE => tracking = false,
                // Power source and battery notices (registered by the feeds on the status window).
                // Esc during a drag (registered only while dragging).
                crate::auto_hide::REVEAL => {
                    queue.borrow_mut().push((piece, msg, 0, 0));
                    return Some(LRESULT(0));
                }
                WM_HOTKEY => {
                    queue.borrow_mut().push((piece, msg, 0, 0));
                    return Some(LRESULT(0));
                }
                PINNED_TRAY_CHANGED => {
                    queue.borrow_mut().push((piece, msg, 0, 0));
                    return Some(LRESULT(0));
                }
                WM_POWERBROADCAST => {
                    queue.borrow_mut().push((piece, msg, 0, 0));
                    return Some(LRESULT(1));
                }
                WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONUP | WM_CAPTURECHANGED | WM_CANCELMODE => {}
                _ => return None,
            }
            queue.borrow_mut().push((piece, msg, x, y));
            Some(LRESULT(0))
        })),
    );
}

fn inside(hwnd: HWND, x: i32, y: i32) -> bool {
    let mut client = Default::default();
    // SAFETY: client rectangle of a live window.
    let _ = unsafe { GetClientRect(hwnd, &mut client) };
    x >= client.left && x < client.right && y >= client.top && y < client.bottom
}

/// When the clock next changes: just after the next second with seconds shown, else the next minute.
fn clock_wait(seconds: bool) -> Duration {
    // SAFETY: plain local-time read.
    let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let mut ms = 1000 - u64::from(now.wMilliseconds) + 15;
    if !seconds {
        ms += (59 - u64::from(now.wSecond.min(59))) * 1000;
    }
    Duration::from_millis(ms)
}

pub struct Dock {
    surfaces: DockSurfaces,
    monitor: HMONITOR,
    metrics: DockMetrics,
    inputs: DockInputs,
    layout: DockLayout,
    items: Vec<DockItem>,
    status: StatusScene,
    motion: DockMotion,
    queue: Queue,
    /// The queue's events are swapped in here and handled after the borrow ends; kept to reuse its buffer.
    scratch: Vec<(Piece, u32, i32, i32)>,
    hwnds: [HWND; 3],
    start: StartGlyph,
    dark_ink: [bool; 3],
    running_dots: bool,
    foreground: usize,
    seconds: bool,
    visible: bool,
    clock_due: Option<Instant>,
    /// Only the clock's digits changed since the last paint (its strip alone is drawn again).
    clock_changed: bool,
    launching: HashMap<String, Instant>,
    dirty: [bool; 3],
    moving: [bool; 3],
    last_frame: Option<Instant>,
    /// Piece repaints so far (for measurements).
    painted: u64,
    services: DockServices,
    tray: TrayView,
    /// The pinned tray's icon count changed: re-lay and re-place the pieces on the next frame.
    relayout: bool,
    /// Live while shown (subscriptions, power notices, foreground hook); dropped while hidden.
    feeds: Option<Feeds>,
    /// Every action, for the owner: app, search and desktops clicks are already carried out; status clicks,
    /// menus, the overflow key and the start piece are the owner's to do.
    outbox: Vec<DockAction>,
    /// Where the left button went down on the apps pill (client pixels), until it comes up.
    press_at: Option<(i32, i32)>,
    drag: Option<Drag>,
    /// Each app's slide from its place while a drag previews the new row.
    slides: HashMap<String, Tween>,
    /// Finished drags for the owner to save.
    reorders: Vec<DockReorder>,
    /// With pins given (`set_pins`), the dock keeps its row itself: pins merged with the taskbar's windows.
    pins: Option<Vec<Pin>>,
    /// Saved dock order (lower-case keys), `layout.json` "dock.apps".
    ranks: HashMap<String, i32>,
    /// Slots running apps have taken, kept across refreshes.
    runtime_order: Vec<String>,
    /// A shell notice arrived: read the windows on the next frame (several notices, one read).
    windows_dirty: bool,
    shell_hook: u32,
    window_cache: AppWindowCache,
    min_rects: MinRects,
    /// The pieces' places when present (from the last show), for the slide in and out.
    boxes: Option<[(Piece, RECT); 3]>,
    /// The dock's own auto-hide (with the Windows taskbar set to hide).
    auto_hide: bool,
    /// Replace mode: the guard's lease the dock's own band is recorded in, and that band (`band.rs`).
    band_lease: Option<std::path::PathBuf>,
    band: Option<crate::band::DockBand>,
    /// Slid away (auto-hide): pieces hidden, the reveal strip shown; feeds and clock keep running.
    away: bool,
    presence: Tween,
    /// When to look whether the dock is still in use (auto-hide), else none.
    hide_at: Option<Instant>,
    edge: Option<crate::auto_hide::RevealEdge>,
    /// The reveal strip was touched: come back on the next frame.
    reveal_pending: bool,
    /// A secondary dock keeping to the apps open on its own screen (`SecondaryDockOpenWindowsOnly`).
    screen_only: bool,
    /// Live previews of a resting app's windows, made on first use.
    previews: Option<crate::preview::WindowPreviews>,
    /// The hidden apps panel, made on first use, and when resting on "more" opens it.
    overflow: Option<crate::overflow::OverflowPanel>,
    more_at: Option<Instant>,
    /// The resting app's name tooltip: the app under the pointer and when its tip shows.
    tip: Option<crate::tip::Tip>,
    tip_item: Option<usize>,
    tip_at: Option<Instant>,
    /// Away when a full-screen app concealed the dock (it returns the same way).
    was_away: bool,
}

/// A drag in progress: the app, where it would land and the previewed row's pinned count.
struct Drag {
    key: String,
    drop: DockDrop,
    pinned: usize,
    ghost_shown: bool,
}

const ESCAPE_HOTKEY: i32 = 0x6174;

impl Dock {
    pub fn new(comp: &WinComp, style: ThemeStyle, monitor: HMONITOR, metrics: DockMetrics, inputs: DockInputs, motion: MotionStyle) -> WinResult<Self> {
        let mut surfaces = DockSurfaces::new(comp, style)?;
        let queue: Queue = Rc::default();
        let min_rects: MinRects = Rc::default();
        // SAFETY: registers (or looks up) the shell hook message name.
        let shell_hook = unsafe { RegisterWindowMessageW(w!("SHELLHOOK")) };
        for piece in PIECES {
            route(&mut surfaces, piece, &queue, shell_hook, &min_rects);
        }
        let hwnds = PIECES.map(|p| surfaces.surface(p).hwnd());
        // SAFETY: the apps window gets the shell's window notices; deregistered in `Drop`.
        let _ = unsafe { RegisterShellHookWindow(hwnds[1]) };
        let layout = DockLayout::compute(&inputs, |_, _| 0.0);
        Ok(Self {
            surfaces,
            monitor,
            metrics,
            inputs,
            layout,
            items: Vec::new(),
            status: StatusScene::default(),
            motion: DockMotion::new(motion),
            queue,
            scratch: Vec::new(),
            hwnds,
            start: StartGlyph::Apps,
            // `Glass95.DockForeground` until the backdrop is read (`ReadSettings`): dark words on the pale dock,
            // white on the dark one; Fluid by day or night.
            dark_ink: [if style.fluid { style.day } else { !style.dock_dark }; 3],
            running_dots: true,
            foreground: 0,
            seconds: false,
            visible: false,
            clock_due: None,
            clock_changed: false,
            launching: HashMap::new(),
            dirty: [false; 3],
            moving: [false; 3],
            last_frame: None,
            painted: 0,
            services: DockServices::default(),
            tray: TrayView::default(),
            relayout: false,
            feeds: None,
            outbox: Vec::new(),
            press_at: None,
            drag: None,
            slides: HashMap::new(),
            reorders: Vec::new(),
            pins: None,
            ranks: HashMap::new(),
            runtime_order: Vec::new(),
            windows_dirty: false,
            shell_hook,
            min_rects,
            window_cache: AppWindowCache::default(),
            boxes: None,
            auto_hide: false,
            band_lease: None,
            band: None,
            away: false,
            presence: Tween::default(),
            hide_at: None,
            edge: None,
            reveal_pending: false,
            screen_only: false,
            // One hidden window with the dock; a failure only means no previews.
            previews: crate::preview::WindowPreviews::new(comp).ok(),
            overflow: None,
            more_at: None,
            tip: None,
            tip_item: None,
            tip_at: None,
            was_away: false,
        })
    }

    pub fn layout(&self) -> &DockLayout {
        &self.layout
    }

    pub fn hwnd(&self, piece: Piece) -> HWND {
        self.hwnds[slot(piece)]
    }

    fn lay_out(&mut self) {
        let tray = &mut self.tray;
        let vertical = self.inputs.edge.vertical();
        self.layout = DockLayout::compute(&self.inputs, |at, available| tray.layout(at, available, vertical));
    }

    /// The pinned tray to show in the status pill (followed only while shown).
    pub fn set_tray_source(&mut self, source: Option<Arc<otb_system::PinnedTraySource>>) {
        self.tray.set_source(source);
        if self.visible {
            self.tray.attach(self.hwnd(Piece::Status).0 as usize);
            self.relayout = true;
        }
    }

    /// Puts sample tray icons in (previews); the next change from the source replaces them.
    #[doc(hidden)]
    pub fn show_tray_items(&mut self, items: Vec<otb_system::PinnedTrayItem>) {
        self.tray.show_items(items);
        self.relayout = true;
    }

    /// With the taskbar hidden (auto-hide, masked), tray clicks need it revealed first: they are handed to the owner.
    /// The icon theme changed (the squircle option, an icon editor rule): every piece is drawn again.
    pub fn repaint_icons(&mut self) {
        self.dirty = [true; 3];
    }

    /// Windows' or the user's colour mode changed: the plates follow (repainted only on a change).
    pub fn set_style(&mut self, style: ThemeStyle) {
        if self.surfaces.set_style(style) {
            self.dirty = [true; 3];
        }
    }

    /// Dark or white words on all three pieces; repaints only on a change.
    pub fn set_dark_ink(&mut self, dark: bool) {
        if self.dark_ink != [dark; 3] {
            self.dark_ink = [dark; 3];
            self.dirty = [true; 3];
        }
    }

    pub fn set_tray_reveal(&mut self, needed: bool) {
        self.tray.set_defer(needed);
    }

    /// Tray clicks waiting for the owner to reveal the taskbar: `(key, context menu)`.
    pub fn take_tray_requests(&mut self) -> Vec<(String, bool)> {
        self.tray.take_requests()
    }

    pub fn tray_count(&self) -> usize {
        self.tray.count()
    }

    /// `TaskbarCreated` (Explorer restarted): the pinned tray is read anew.
    pub fn taskbar_created(&self) {
        self.tray.invalidate();
    }

    /// The audio and Wi-Fi services to follow while shown. With services set, their values replace the Wi-Fi and
    /// volume given to [`Dock::set_status`]; the battery is always the dock's own.
    pub fn set_services(&mut self, services: DockServices) {
        self.services = services;
        if self.feeds.is_some() {
            self.feeds = Some(Feeds::start(&self.services, self.hwnd(Piece::Status)));
        }
    }

    /// A key that may switch the input went up (the hook's `CMD_INPUT_CHANGED`) or `WM_INPUTLANGCHANGE` arrived:
    /// the letter is read again shortly (off this thread).
    pub fn input_changed(&self) {
        if let Some(feeds) = &self.feeds {
            feeds.input.request();
        }
    }

    fn read_battery(&mut self) {
        let (battery, charger) = otb_widgets::battery_pill::system_battery_level();
        if (battery, charger) != (self.status.battery, self.status.charger) {
            self.status.battery = battery;
            self.status.charger = charger;
            self.dirty[2] = true;
        }
    }

    /// Places, paints and shows the pieces; starts the clock and the feeds.
    pub fn show(&mut self, comp: &mut WinComp, device: &GraphicsDevice) -> WinResult<()> {
        if !self.away {
            self.refresh_clock();
        }
        // Windows came and went while hidden: read them on the first frame.
        self.windows_dirty |= self.pins.is_some();
        // The letter's column shows with more than one layout or an IME language.
        let slot = crate::input_lang::input_slot();
        if slot != self.inputs.input_width {
            self.inputs.input_width = slot;
            self.lay_out();
        }
        if self.feeds.is_none() && !self.away {
            self.start_feeds();
            self.lay_out();
        }
        let scene = DockScene {
            items: &self.items,
            foreground: self.foreground,
            running_dots: self.running_dots,
            start: self.start,
            dark_ink: self.dark_ink,
            status: &self.status,
            motion: &self.motion,
            tray: Some(&self.tray),
                        drag: self.drag.as_ref().map(|d| DragView { key: &d.key, slides: &self.slides, pinned: d.pinned }),
        };
        // Laid out while away: placed and painted, never shown (nothing flashes).
        self.surfaces.set_keep_hidden(self.away);
        let boxes = self.surfaces.show(comp, device, self.monitor, &self.metrics, &self.layout, &scene)?;
        self.surfaces.set_keep_hidden(false);
        self.boxes = Some(boxes);
        self.reserve_band();
        self.refresh_min_rects();
        if !self.away && self.auto_hide {
            self.hide_at = Some(Instant::now() + Duration::from_millis(crate::auto_hide::HIDE_DELAY_MS));
        }
        self.visible = true;
        self.dirty = [false; 3];
        Ok(())
    }

    /// Hides the pieces; the clock and the feeds stop until the next [`Dock::show`].
    pub fn hide(&mut self) {
        // A drag cannot outlive the dock on screen: its Esc hotkey, capture and ghost go with it.
        self.drag_end(None);
        self.close_popups();
        if let Some(edge) = &self.edge {
            edge.hide();
        }
        self.away = false;
        self.refresh_min_rects();
        self.hide_at = None;
        self.presence = Tween::default();
        self.surfaces.hide();
        self.visible = false;
        self.stop_feeds();
    }

    /// Replaces the row (pins merged with windows). Re-lays the pills when the row's shape changed, drops pictures
    /// whose source changed, and moves the hover onto the app now under the pointer.
    pub fn set_items(&mut self, comp: &mut WinComp, device: &GraphicsDevice, items: Vec<DockItem>) -> WinResult<()> {
        // The hidden apps changed under an open panel: it closes (the key is there to open it again).
        if items != self.items {
            self.end_overflow();
            // An app's windows came or went under its previews: they follow (a gone one leaves its tile).
            if let Some(previews) = &mut self.previews {
                for item in &items {
                    previews.windows_changed(&item.key, &item.windows);
                }
            }
        }
        // A drag across a row change: cancelled if its app is gone, else previewed again from the new row.
        let mut redrag = false;
        if let Some(drag) = &mut self.drag {
            if items.iter().any(|i| i.key == drag.key) {
                drag.drop = DockDrop::default();
                self.slides.retain(|key, _| items.iter().any(|i| &i.key == key));
                redrag = true;
            } else {
                self.drag_end(None);
            }
        }
        for old in &self.items {
            if let Some(new) = items.iter().find(|i| i.key == old.key)
                && launch_file(new) != launch_file(old)
            {
                self.surfaces.forget_icon(&old.key);
            }
        }
        let unpinned: Vec<bool> = items.iter().map(|i| !i.pinned).collect();
        self.items = items;
        if unpinned != self.inputs.unpinned {
            self.inputs.unpinned = unpinned;
            self.lay_out();
            if self.visible {
                self.show(comp, device)?;
            }
        }
        let mut cursor = POINT::default();
        let scale = self.surfaces.surface(Piece::Apps).scale();
        // SAFETY: cursor position mapped into the apps window.
        let mapped = unsafe { GetCursorPos(&mut cursor).is_ok() && ScreenToClient(self.hwnd(Piece::Apps), &mut cursor).as_bool() };
        if redrag {
            if mapped {
                let (along, across) = self.along(cursor.x, cursor.y, scale);
                self.drag_move(along, across);
            }
        } else {
            let hit = if mapped && inside(self.hwnd(Piece::Apps), cursor.x, cursor.y) { self.layout.hit_item(self.along(cursor.x, cursor.y, scale).0) } else { ItemHit::None };
            if let Some(action) = self.motion.apps_move(hit, &self.items) {
                self.outbox.push(action);
            }
        }
        self.dirty[1] = true;
        self.refresh_min_rects();
        Ok(())
    }

    /// New status values (Wi-Fi, volume, battery, input letter, notices); the clock text is the dock's own.
    pub fn set_status(&mut self, mut status: StatusScene) {
        status.time = std::mem::take(&mut self.status.time);
        status.date = std::mem::take(&mut self.status.date);
        if status != self.status {
            self.status = status;
            self.dirty[2] = true;
        } else {
            self.status.time = status.time;
            self.status.date = status.date;
        }
    }

    pub fn set_foreground(&mut self, window: usize) {
        if window != self.foreground {
            self.foreground = window;
            self.dirty[1] = true;
        }
    }

    /// Whether the clock shows seconds (it then wakes every second instead of every minute).
    pub fn set_seconds(&mut self, seconds: bool) {
        self.seconds = seconds;
        self.refresh_clock();
    }

    fn refresh_clock(&mut self) {
        let (time, date) = clock_text(self.seconds);
        if date != self.status.date {
            self.status.date = date;
            self.dirty[2] = true;
        }
        if time != self.status.time {
            self.status.time = time;
            self.clock_changed = true;
        }
        self.clock_due = Some(Instant::now() + clock_wait(self.seconds));
    }

    /// `WM_TIMECHANGE`, `WM_SETTINGCHANGE("intl")` and `WM_POWERBROADCAST(PBT_APMRESUMEAUTOMATIC)`: the time or its
    /// format changed under the dock (after sleep the monotonic `clock_due` no longer matches the wall clock).
    pub fn time_changed(&mut self) {
        if self.visible {
            self.refresh_clock();
        }
    }

    /// Starts what keeps the pills current (subscriptions, power, foreground, input, pinned tray) and takes their
    /// snapshots before the first paint.
    fn start_feeds(&mut self) {
        self.tray.attach(self.hwnd(Piece::Status).0 as usize);
        let feeds = Feeds::start(&self.services, self.hwnd(Piece::Status));
        feeds.poll(&mut self.status);
        if let Some(window) = feeds.take_foreground() {
            self.foreground = window;
        }
        self.feeds = Some(feeds);
        self.read_battery();
    }

    /// Stops all of it while nothing of the dock is on screen (hidden or slid away).
    fn stop_feeds(&mut self) {
        self.feeds = None;
        self.tray.detach();
        self.clock_due = None;
    }

    /// A full-screen app came or went (`Dock::Conceal`): hidden while it is in front; afterwards back as it was —
    /// slid away (only the reveal strip) if auto-hide had it away, so a video ending does not pop the dock up.
    pub fn conceal(&mut self, comp: &mut WinComp, device: &GraphicsDevice, concealed: bool) -> WinResult<()> {
        if concealed {
            if self.visible {
                self.was_away = self.away;
                self.hide();
            }
            return Ok(());
        }
        if self.visible {
            return Ok(());
        }
        let away = std::mem::take(&mut self.was_away) && self.auto_hide;
        if away {
            // Back where it was: placed, not shown, nothing running, only the strip.
            self.away = true;
            self.refresh_min_rects();
        }
        self.show(comp, device)?;
        if away {
            self.stop_feeds();
            // Faded out, so the next reveal slides in as usual.
            self.presence = Tween { from: 0.0, to: 0.0, value: 0.0, ..Tween::default() };
            if let Some(boxes) = &self.boxes {
                self.surfaces.apply_presence(boxes, 0.0, self.metrics.edge);
                self.surfaces.set_backdrop_presence(0.0);
            }
            if let Some(edge) = &self.edge {
                edge.show(&self.metrics.monitor, self.metrics.edge);
            }
        }
        Ok(())
    }

    /// Replace mode: the dock keeps maximised windows clear of itself and its gaps with a band of its own, recorded in
    /// the guard's `lease` (`Dock::Reserve`). `None` gives the band back.
    pub fn set_band_lease(&mut self, lease: Option<std::path::PathBuf>) {
        self.band_lease = lease;
        if self.band_lease.is_none() {
            self.band = None;
        }
    }

    /// Reserves (or moves, or gives back) the band the dock needs beyond what is clear on its edge already.
    fn reserve_band(&mut self) {
        let Some(lease) = self.band_lease.clone().filter(|_| self.metrics.replace) else { return };
        let scale = self.surfaces.surface(Piece::Apps).scale();
        let needed = DockSurfaces::needed_band(&self.layout, &self.metrics, scale);
        let edge = if self.layout.dex_left.is_some() { crate::layout::Edge::Bottom } else { self.metrics.edge };
        let own = self.band.as_ref().filter(|b| b.edge == edge && b.monitor == self.metrics.monitor).map_or(0, |b| b.band);
        let clear = crate::band::clear_on(edge, &self.metrics.monitor, &self.metrics.work);
        let want = crate::band::own_band(needed, clear, own, self.auto_hide);
        match &mut self.band {
            _ if want == 0 => self.band = None,
            Some(band) if band.edge == edge && band.monitor == self.metrics.monitor => {
                if band.band != want {
                    band.set(edge, self.metrics.monitor, want);
                }
            }
            _ => {
                // Another edge or monitor: the old band goes first.
                self.band = None;
                self.band = crate::band::DockBand::reserve(self.hwnd(Piece::Apps), &lease, edge, self.metrics.monitor, want);
            }
        }
    }

    /// The dock's own auto-hide (`Dock::SetAutoHide`): on with the Windows taskbar set to hide.
    pub fn set_auto_hide(&mut self, comp: &WinComp, on: bool) {
        if on == self.auto_hide {
            return;
        }
        self.auto_hide = on;
        // Hiding itself, the dock slides over the windows (no band) at its gap; back, it keeps them clear again.
        self.metrics.auto_hide = on;
        self.relayout = true;
        self.reserve_band();
        tracing::info!(on, "dock auto-hide");
        if on {
            if self.edge.is_none() {
                self.edge = crate::auto_hide::RevealEdge::create(self.hwnd(Piece::Apps)).ok();
            }
            if self.visible {
                self.hide_at = Some(Instant::now() + Duration::from_millis(crate::auto_hide::HIDE_DELAY_MS));
            }
        } else {
            self.edge = None;
            self.hide_at = None;
            self.present(comp, true);
        }
    }

    /// Slid away by auto-hide (the owner's slow checks can rest meanwhile).
    pub fn away(&self) -> bool {
        self.away
    }

    /// In use (`Dock::InUse`): a press, a drag, or the pointer near the dock.
    fn in_use(&self) -> bool {
        if self.drag.is_some() || self.motion.pressed_key().is_some() || self.overflow.as_ref().is_some_and(|o| o.open()) || self.previews.as_ref().is_some_and(|p| p.visible()) {
            return true;
        }
        let (Some(start), Some(status)) = (self.window_rect(Piece::Start), self.window_rect(Piece::Status)) else { return false };
        let mut pointer = POINT::default();
        // SAFETY: plain cursor read.
        unsafe { GetCursorPos(&mut pointer).is_ok() && crate::auto_hide::near(&start, &status, self.surfaces.surface(Piece::Apps).scale(), pointer, self.metrics.edge.vertical()) }
    }

    fn window_rect(&self, piece: Piece) -> Option<RECT> {
        let mut rect = RECT::default();
        // SAFETY: this dock's own window.
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(self.hwnd(piece), &mut rect).ok()? };
        Some(rect)
    }

    /// The scheduled look (`CheckAutoHide`): still in use pushes it on, else the dock slides away (160 ms).
    fn look_in_use(&mut self) {
        if !self.auto_hide || self.away || !self.visible {
            self.hide_at = None;
            return;
        }
        if self.in_use() {
            self.hide_at = Some(Instant::now() + Duration::from_millis(crate::auto_hide::NEAR_RECHECK_MS));
            return;
        }
        self.hide_at = None;
        self.away = true;
        self.refresh_min_rects();
        self.close_popups();
        self.presence.start(0.0, 0.16, 1.0, true);
    }

    /// Slides in (`Present(true)`): the pieces show at once and fade in over 230 ms; the strip goes.
    fn present(&mut self, comp: &WinComp, show: bool) {
        if !show || !self.away {
            return;
        }
        self.away = false;
        self.refresh_min_rects();
        if let Some(edge) = &self.edge {
            edge.hide();
        }
        // Values first (snapshots, clock), within the 230 ms slide.
        self.start_feeds();
        self.refresh_clock();
        self.dirty = [true; 3];
        let _ = self.surfaces.show_pieces(comp);
        self.presence.start(1.0, 0.23, 1.0, true);
        self.hide_at = Some(Instant::now() + Duration::from_millis(crate::auto_hide::HIDE_DELAY_MS));
    }

    /// One frame of the slide; at the end of going away the pieces hide and the strip shows.
    fn step_presence(&mut self, dt: f64) {
        if !self.presence.moving() {
            return;
        }
        self.presence.step(dt);
        let value = self.presence.value;
        if let Some(boxes) = &self.boxes {
            self.surfaces.apply_presence(boxes, value, self.metrics.edge);
            self.surfaces.set_backdrop_presence(value);
        }
        if !self.presence.moving() && self.away {
            self.surfaces.hide();
            // Nothing of the dock is on screen: no subscriptions, hooks, tray reading or clock until it comes back.
            self.stop_feeds();
            if let Some(edge) = &self.edge {
                edge.show(&self.metrics.monitor, self.metrics.edge);
            }
        }
    }

    /// True while a button is still moving: the loop then calls [`Dock::frame`] every frame.
    pub fn animating(&self) -> bool {
        self.moving.iter().any(|m| *m) || self.presence.moving() || self.overflow.as_ref().is_some_and(|o| o.moving())
    }

    /// The "more" key on screen (pixels), where the hidden apps panel stands beside (`Dock::MoreKey`).
    /// Each app window's minimise target: its app's icon (the "more" key for a hidden app). While the dock is away,
    /// the same place flattened onto the screen edge it comes back from.
    fn refresh_min_rects(&self) {
        let mut table = Vec::new();
        for (i, item) in self.items.iter().enumerate() {
            let Some((rect, icon)) = self.icon_of(i) else { continue };
            table.extend(item.windows.iter().map(|&w| (w as isize, rect, icon)));
        }
        *self.min_rects.borrow_mut() = table;
    }

    /// App `index`'s minimise targets: the shell's answer (on the edge while the dock is away) and its icon as shown.
    fn icon_of(&self, index: usize) -> Option<(RECT, RECT)> {
        let scale = self.surfaces.surface(Piece::Apps).scale();
        let slot = if index < self.layout.visible { self.column(self.layout.item_x(index)) } else { self.more_key() }?;
        let icon = icon_square(slot, scale, self.layout.vertical);
        let mut rect = icon;
        if self.away {
            let m = self.metrics.monitor;
            match self.metrics.edge {
                crate::layout::Edge::Bottom => rect = RECT { top: m.bottom - 2, bottom: m.bottom, ..rect },
                crate::layout::Edge::Top => rect = RECT { top: m.top, bottom: m.top + 2, ..rect },
                crate::layout::Edge::Left => rect = RECT { left: m.left, right: m.left + 2, ..rect },
                crate::layout::Edge::Right => rect = RECT { left: m.right - 2, right: m.right, ..rect },
            }
        }
        Some((rect, icon))
    }

    /// Where `window` minimises to on this dock (its app's icon as shown, screen pixels), when its app is on the dock:
    /// from the table, else the item that lists it, else the item its app belongs to (a window the row has not read
    /// yet, or one whose app id came late). Every window of an app goes to that app's icon.
    pub fn minimise_target(&self, window: HWND) -> Option<RECT> {
        if let Some(icon) = self.min_rects.borrow().iter().find(|(w, ..)| *w == window.0 as isize).map(|(_, _, icon)| *icon) {
            return Some(icon);
        }
        let handle = window.0 as usize;
        let index = self.items.iter().position(|i| i.windows.contains(&handle)).or_else(|| {
            let seen = crate::app_windows::list_app_windows(false).into_iter().find(|w| w.handle == handle)?;
            self.items.iter().position(|i| crate::state::belongs(i, &seen))
        })?;
        let (_, icon) = self.icon_of(index)?;
        tracing::info!(target: "flight", key = %self.items[index].key, "minimise target found past the table");
        Some(icon)
    }

    /// The table's size and the row's (the flight's log when a window has no target).
    pub fn target_counts(&self) -> (usize, usize) {
        (self.min_rects.borrow().len(), self.items.len())
    }

    /// An auto-hidden dock comes out (a window flies into one of its icons); it slides away again as after a visit.
    pub fn reveal(&mut self) {
        tracing::info!(target: "flight", auto_hide = self.auto_hide, away = self.away, "dock reveal");
        if self.auto_hide && self.away {
            self.reveal_pending = true;
        }
    }

    fn more_key(&self) -> Option<RECT> {
        self.column(self.layout.more_x)
    }

    /// A cell of the apps pill on screen (pixels) from its DIP position along the row (`Dock::AppColumn`): from the
    /// pill's laid-out place, so a dock slid away (its window off at the edge) still answers where it shows.
    fn column(&self, along: f32) -> Option<RECT> {
        let laid = self.boxes.as_ref().and_then(|b| b.iter().find(|(p, _)| *p == Piece::Apps).map(|(_, r)| *r));
        let mut key = laid.or_else(|| self.window_rect(Piece::Apps))?;
        let scale = self.surfaces.surface(Piece::Apps).scale();
        let (at, length) = ((along * scale) as i32, (self.layout.pitch * scale) as i32);
        if self.layout.vertical {
            key.top += at;
            key.bottom = key.top + length;
        } else {
            key.left += at;
            key.right = key.left + length;
        }
        Some(key)
    }

    /// Opens the hidden apps panel beside the key, or closes it (`ToggleOverflow`).
    fn toggle_overflow(&mut self, comp: &mut WinComp, device: &GraphicsDevice) {
        self.more_at = None;
        let motion = self.motion.style();
        if let Some(panel) = &mut self.overflow
            && panel.open()
        {
            panel.close(motion);
            return;
        }
        let hidden: Vec<String> = self.items.iter().skip(self.layout.visible).map(|i| i.key.clone()).collect();
        let Some(anchor) = self.more_key().filter(|_| !hidden.is_empty()) else { return };
        if self.overflow.is_none() {
            self.overflow = crate::overflow::OverflowPanel::new(comp).ok();
        }
        let Some(panel) = &mut self.overflow else { return };
        if self.surfaces.place_overflow(comp, device, panel, hidden.len(), anchor, self.metrics.edge).is_err() {
            return;
        }
        panel.begin(hidden, anchor, motion);
        panel.dirty = true;
        self.paint_overflow(comp, device);
        let _ = self.overflow.as_mut().map(|p| p.surface.show(comp));
    }

    fn paint_overflow(&mut self, comp: &WinComp, device: &GraphicsDevice) {
        let Some(panel) = &mut self.overflow else { return };
        if !std::mem::take(&mut panel.dirty) {
            return;
        }
        let shown: Vec<&DockItem> = panel.keys.iter().filter_map(|k| self.items.iter().find(|i| &i.key == k)).collect();
        // The panel's ink is the dock's: dark words on the pale plate.
        let _ = self.surfaces.paint_overflow(comp, device, panel, &shown, self.dark_ink[1]);
    }

    /// The monitor's size, work area or scale changed (display settings, taskbar size): the dock lays out and
    /// places itself again on the next frame. Only the screen-derived parts are taken; the row's own inputs stay.
    pub fn set_place(&mut self, metrics: DockMetrics, screen_length: f32) {
        // Whether the dock hides itself is its own to know.
        let metrics = DockMetrics { auto_hide: self.auto_hide, ..metrics };
        let same = metrics.monitor == self.metrics.monitor && metrics.work == self.metrics.work && screen_length == self.inputs.screen_width;
        if same {
            return;
        }
        self.metrics = metrics;
        self.inputs.screen_width = screen_length;
        self.relayout = true;
        // What hangs off the old place goes with it: popups close (they open at the new place next time), and an
        // away dock's reveal strip moves now, or the dock could not be called back.
        self.close_popups();
        if self.away
            && let Some(edge) = &self.edge
        {
            edge.show(&self.metrics.monitor, self.metrics.edge);
        }
    }

    /// Keep to the apps open on this dock's screen (a secondary dock with `SecondaryDockOpenWindowsOnly`).
    pub fn set_screen_only(&mut self, on: bool) {
        if self.screen_only != on {
            self.screen_only = on;
            self.windows_dirty = true;
        }
    }

    /// The resting app's name tooltip is showing.
    pub fn tip_shown(&self) -> bool {
        self.tip.as_ref().is_some_and(crate::tip::Tip::shown)
    }

    /// The hidden apps panel is on screen.
    pub fn previews_shown(&self) -> bool {
        self.previews.as_ref().is_some_and(|p| p.visible())
    }

    pub fn overflow_open(&self) -> bool {
        self.overflow.as_ref().is_some_and(|o| o.open())
    }

    /// The pointer rests on `hit` (`PreviewHover`): a new app hides the tip and, if it has no windows, asks for
    /// one in 400 ms; anything else (another key, leaving, a press, a drag) just hides it.
    fn follow_tip(&mut self, hit: Option<ItemHit>) {
        let item = match hit {
            Some(ItemHit::App(i)) if self.drag.is_none() => Some(i),
            _ => None,
        };
        if item == self.tip_item && hit.is_some() {
            return;
        }
        self.tip_item = item;
        // Previews follow the same resting app: its windows after 280 ms, none closes; off the apps they let go.
        let app = item.and_then(|i| self.items.get(i).map(|it| (i, it.key.clone(), it.pin.name.clone(), it.windows.clone())));
        match app {
            Some((i, key, name, windows)) => {
                let button = self.column(self.layout.item_x(i));
                if let (Some(previews), Some(button)) = (&mut self.previews, button) {
                    previews.enter(&key, &name, &windows, button);
                }
            }
            None => {
                if let Some(previews) = &mut self.previews {
                    previews.leave();
                }
            }
        }
        self.tip_at = item.filter(|i| self.items.get(*i).is_some_and(|it| it.windows.is_empty())).map(|_| Instant::now() + crate::tip::DELAY);
        if let Some(tip) = &mut self.tip {
            tip.hide();
        }
    }

    fn show_tip(&mut self) {
        self.tip_at = None;
        let Some(name) = self.tip_item.and_then(|i| self.items.get(i)).map(|it| it.pin.name.clone()).filter(|n| !n.is_empty()) else { return };
        if self.tip.is_none() {
            self.tip = crate::tip::Tip::new(self.hwnd(Piece::Apps));
        }
        let mut pointer = POINT::default();
        // SAFETY: plain cursor read.
        let _ = unsafe { GetCursorPos(&mut pointer) };
        let below = self.metrics.edge == crate::layout::Edge::Top;
        if let Some(tip) = &mut self.tip {
            tip.show(&name, pointer, below);
        }
    }

    /// Everything that pops out of the dock goes (hidden, slid away).
    fn close_popups(&mut self) {
        self.end_overflow();
        self.follow_tip(None);
        if let Some(previews) = &mut self.previews {
            previews.close();
        }
    }

    fn end_overflow(&mut self) {
        self.more_at = None;
        if let Some(panel) = &mut self.overflow {
            panel.end();
        }
    }

    /// How long the loop may sleep without missing the clock; `None` while hidden (nothing to wake for).
    pub fn next_wake(&self) -> Option<Duration> {
        let now = Instant::now();
        let panel = self.overflow.as_ref().and_then(|o| o.deadline());
        let previews = self.previews.as_ref().and_then(|p| p.deadline());
        [self.clock_due, self.hide_at, self.more_at, panel, self.tip_at, previews].into_iter().flatten().min().map(|due| due.saturating_duration_since(now))
    }

    /// Queues a pointer message as if its window had received it (without the OS's leave tracking, which ends a
    /// synthetic hover at once while the real pointer is elsewhere). For measurements and tests.
    #[doc(hidden)]
    pub fn inject(&self, piece: Piece, message: u32, x: i32, y: i32) {
        self.queue.borrow_mut().push((piece, message, x, y));
    }

    pub fn status(&self) -> &StatusScene {
        &self.status
    }

    /// How many piece repaints the dock has made.
    pub fn repaints(&self) -> u64 {
        self.painted
    }

    /// Actions for the owner, oldest first.
    /// Hands the dock its pins and saved order; from then on it keeps the row itself from the taskbar's windows
    /// (`LoadDockPins` + `Refresh`). Read now if shown, else when it shows.
    pub fn set_pins(&mut self, pins: Vec<Pin>, order: &[String]) {
        self.ranks = order.iter().enumerate().map(|(i, k)| (k.to_lowercase(), i as i32)).collect();
        self.pins = Some(pins);
        self.windows_dirty = true;
    }

    /// Reads the taskbar's windows and merges them with the pins (`Dock::Refresh`).
    pub fn refresh_windows(&mut self, comp: &mut WinComp, device: &GraphicsDevice) -> WinResult<()> {
        self.windows_dirty = false;
        let Some(pins) = &self.pins else { return Ok(()) };
        let windows = list_app_windows_cached(false, &mut self.window_cache);
        let ranks = &self.ranks;
        let rank = |key: &str| ranks.get(&key.to_lowercase()).copied().unwrap_or(i32::MAX);
        let mut row = merge_items(pins, &windows, &rank, &mut self.runtime_order);
        if self.screen_only {
            let monitor = self.monitor;
            // SAFETY: plain monitor lookups of the row's windows.
            row = crate::displays::open_on(row, |w| unsafe {
                windows::Win32::Graphics::Gdi::MonitorFromWindow(HWND(w as *mut _), windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST) == monitor
            });
        }
        if row != self.items {
            self.set_items(comp, device, row)?;
        }
        Ok(())
    }

    /// Finished drags that changed the row (order, pinning), oldest first; the owner saves them and gives the new
    /// row back with [`Dock::set_items`].
    pub fn take_reorders(&mut self) -> Vec<DockReorder> {
        std::mem::take(&mut self.reorders)
    }

    pub fn take_actions(&mut self) -> Vec<DockAction> {
        std::mem::take(&mut self.outbox)
    }

    /// Handles queued pointer input, carries out clicks, advances motion and the clock, and repaints the pieces
    /// that changed. Call after pumping messages; returns [`Dock::animating`].
    pub fn frame(&mut self, comp: &mut WinComp, device: &GraphicsDevice) -> bool {
        std::mem::swap(&mut *self.queue.borrow_mut(), &mut self.scratch);
        let mut events = std::mem::take(&mut self.scratch);
        for &(piece, message, x, y) in &events {
            self.pointer(piece, message, x, y);
        }
        events.clear();
        self.scratch = events;
        if self.windows_dirty && self.visible {
            let _ = self.refresh_windows(comp, device);
        }
        if std::mem::take(&mut self.relayout) && self.visible {
            self.lay_out();
            let _ = self.show(comp, device);
        }
        if self.clock_due.is_some_and(|due| Instant::now() >= due) {
            self.refresh_clock();
        }
        if let Some(feeds) = &self.feeds {
            if feeds.poll(&mut self.status) {
                self.dirty[2] = true;
            }
            if let Some(window) = feeds.take_foreground() {
                feeds.input.request();
                self.set_foreground(window);
                // Focus went elsewhere (Alt+Tab): the panel does not stay open under a resting pointer. The panel
                // never takes the foreground itself (no-activate).
                if let Some(panel) = &mut self.overflow {
                    panel.close(self.motion.style());
                }
            }
        }
        let now = Instant::now();
        // The first frame after a rest steps one nominal frame, not the time spent resting.
        let dt = self.last_frame.map_or(1.0 / 60.0, |last| now.duration_since(last).as_secs_f64());
        self.moving = self.motion.step(dt);
        if std::mem::take(&mut self.reveal_pending) {
            self.present(comp, true);
        }
        self.step_presence(dt);
        if self.more_at.is_some_and(|at| Instant::now() >= at) {
            self.toggle_overflow(comp, device);
        }
        if self.tip_at.is_some_and(|at| Instant::now() >= at) {
            self.show_tip();
        }
        if let Some(mut previews) = self.previews.take() {
            if previews.frame() {
                let _ = self.surfaces.build_previews(comp, device, &mut previews, self.metrics.edge);
            } else if std::mem::take(&mut previews.dirty) && previews.visible() {
                let _ = self.surfaces.paint_previews(comp, device, &mut previews);
            }
            self.previews = Some(previews);
        }
        let motion = self.motion.style();
        if let Some(pick) = self.overflow.as_mut().and_then(|panel| panel.frame(dt, motion)) {
            let crate::overflow::OverflowPick::Chosen(i, menu) = pick;
            let index = self.layout.visible + i;
            self.act(if menu { DockAction::AppMenu(index) } else { DockAction::Click(ItemHit::App(index)) });
        }
        if self.hide_at.is_some_and(|at| Instant::now() >= at) {
            self.look_in_use();
        }
        let mut sliding = false;
        for slide in self.slides.values_mut() {
            slide.step(dt);
            sliding |= slide.moving();
        }
        self.moving[1] |= sliding;
        if let Some(drag) = &mut self.drag {
            let mut cursor = POINT::default();
            // SAFETY: plain cursor read.
            let _ = unsafe { GetCursorPos(&mut cursor) };
            if drag.ghost_shown {
                let _ = self.surfaces.move_ghost(comp, cursor);
            } else if let Some(item) = self.items.iter().find(|i| i.key == drag.key) {
                drag.ghost_shown = self.surfaces.show_ghost(comp, device, item, cursor).is_ok();
            }
        }
        self.last_frame = self.animating().then_some(now);
        if self.surfaces.icons_arrived() {
            self.dirty[1] = true;
            if let Some(panel) = &mut self.overflow {
                panel.dirty = true;
            }
        }
        self.paint_overflow(comp, device);
        if self.visible {
            for piece in PIECES {
                let i = slot(piece);
                let clock_only = piece == Piece::Status && self.clock_changed && !self.dirty[i] && !self.moving[i];
                if self.moving[i] || self.dirty[i] || clock_only {
                    let scene = DockScene {
                        items: &self.items,
                        foreground: self.foreground,
                        running_dots: self.running_dots,
                        start: self.start,
                        dark_ink: self.dark_ink,
                        status: &self.status,
                        motion: &self.motion,
                        tray: Some(&self.tray),
                        drag: self.drag.as_ref().map(|d| DragView { key: &d.key, slides: &self.slides, pinned: d.pinned }),
                    };
                    self.painted += 1;
                    // ponytail: a failed repaint keeps the last frame on screen; the next change paints again.
                    let _ = self.surfaces.repaint_part(comp, device, piece, &self.layout, &scene, clock_only);
                }
            }
        }
        self.dirty = [false; 3];
        self.clock_changed = false;
        self.animating()
    }

    /// A client pixel point as DIPs (along, across) the row: on a vertical dock the row runs down and across is
    /// mirrored, as it is painted (`Dock::Along`, `DropAt`).
    fn along(&self, x: i32, y: i32, scale: f32) -> (f32, f32) {
        let (x, y) = (x as f32 / scale, y as f32 / scale);
        if self.layout.vertical { (y, crate::layout::HEIGHT - x) } else { (x, y) }
    }

    fn pointer(&mut self, piece: Piece, message: u32, x: i32, y: i32) {
        let window = self.hwnd(piece);
        let scale = self.surfaces.surface(piece).scale();
        let dip = self.along(x, y, scale).0;
        if piece == Piece::Status {
            if message == PINNED_TRAY_CHANGED {
                let before = self.tray.count();
                if self.tray.update() {
                    if self.tray.count() != before {
                        self.relayout = true;
                    }
                    self.dirty[2] = true;
                }
                return;
            }
            match self.tray.pointer(message, x as f32 / scale, y as f32 / scale) {
                TrayPointer::Pass => {}
                TrayPointer::Repaint => self.dirty[2] = true,
                TrayPointer::Taken => {
                    self.dirty[2] = true;
                    // SAFETY: capture while a tray icon is held; released on its button-up.
                    unsafe {
                        if message == WM_LBUTTONDOWN {
                            SetCapture(window);
                        } else {
                            let _ = ReleaseCapture();
                        }
                    }
                    return;
                }
                TrayPointer::More => {
                    self.dirty[2] = true;
                    // SAFETY: releases this thread's capture.
                    let _ = unsafe { ReleaseCapture() };
                    self.act(DockAction::TrayMore);
                    return;
                }
            }
        }
        if message == crate::auto_hide::REVEAL {
            self.reveal_pending = true;
            return;
        }
        if self.auto_hide && !self.away {
            if message == WM_MOUSEMOVE {
                self.hide_at = None;
            } else if message == WM_MOUSELEAVE {
                self.hide_at = Some(Instant::now() + Duration::from_millis(crate::auto_hide::HIDE_DELAY_MS));
            }
        }
        if message == self.shell_hook && self.shell_hook != 0 {
            // A title change alone (`HSHELL_REDRAW`) changes nothing the row shows; the rest re-read the windows,
            // `HSHELL_MONITORCHANGED` (a window moved to another screen) included, which keeps a screen-only dock
            // current without a move hook.
            const HSHELL_REDRAW: i32 = 6;
            if x != HSHELL_REDRAW {
                self.windows_dirty = true;
            }
            return;
        }
        if piece == Piece::Apps && self.drag_pointer(message, x, y, scale) {
            return;
        }
        let action = match (piece, message) {
            (Piece::Apps, WM_MOUSEMOVE) => {
                let hit = self.layout.hit_item(dip);
                self.follow_tip(Some(hit));
                self.motion.apps_move(hit, &self.items)
            }
            (Piece::Apps, WM_MOUSELEAVE) => {
                self.follow_tip(None);
                self.motion.apps_leave(&self.items)
            }
            (Piece::Apps, WM_LBUTTONDOWN) => {
                self.follow_tip(None);
                // A press closes the previews (`previews.Close` on the button's press).
                if let Some(previews) = &mut self.previews {
                    previews.close();
                }
                if self.motion.apps_down(self.layout.hit_item(dip), &self.items) {
                    self.press_at = Some((x, y));
                    // SAFETY: captures to this dock's window while the button is held.
                    unsafe { SetCapture(window) };
                }
                None
            }
            (Piece::Apps, WM_LBUTTONUP) => {
                self.press_at = None;
                // SAFETY: releases this thread's capture.
                let _ = unsafe { ReleaseCapture() };
                self.motion.apps_up(self.layout.hit_item(dip), &self.items)
            }
            (Piece::Apps, WM_RBUTTONUP) => self.motion.apps_right_up(self.layout.hit_item(dip)),
            (Piece::Start, WM_MOUSEMOVE) => {
                self.motion.start_move();
                None
            }
            (Piece::Start, WM_MOUSELEAVE) => {
                self.motion.start_leave();
                None
            }
            (Piece::Start, WM_LBUTTONDOWN) => {
                self.motion.start_down();
                // SAFETY: captures to this dock's window while the button is held.
                unsafe { SetCapture(window) };
                None
            }
            (Piece::Start, WM_LBUTTONUP) => {
                let up = self.motion.start_up(inside(window, x, y));
                // SAFETY: releases this thread's capture.
                let _ = unsafe { ReleaseCapture() };
                up
            }
            (Piece::Start, WM_CAPTURECHANGED | WM_CANCELMODE) => {
                self.motion.start_cancel();
                None
            }
            (Piece::Status, WM_MOUSEMOVE) => {
                self.motion.status_move(self.layout.hit_status(dip));
                None
            }
            (Piece::Status, WM_MOUSELEAVE) => {
                self.motion.status_leave();
                None
            }
            (Piece::Status, WM_LBUTTONDOWN) => {
                if self.motion.status_down(self.layout.hit_status(dip)) {
                    // SAFETY: captures to this dock's window while the button is held.
                    unsafe { SetCapture(window) };
                }
                None
            }
            (Piece::Status, WM_LBUTTONUP) => {
                let hit = if inside(window, x, y) { self.layout.hit_status(dip) } else { StatusHit::None };
                let up = self.motion.status_up(hit);
                // SAFETY: releases this thread's capture.
                let _ = unsafe { ReleaseCapture() };
                up
            }
            (Piece::Status, WM_POWERBROADCAST) => {
                self.read_battery();
                None
            }
            (Piece::Status, WM_CAPTURECHANGED | WM_CANCELMODE) => {
                self.motion.status_cancel();
                None
            }
            _ => None,
        };
        // Only a change of hover or press repaints; motion in progress repaints through `moving`.
        if self.motion.take_changed() {
            self.dirty[slot(piece)] = true;
        }
        if let Some(action) = action {
            self.act(action);
        }
    }

    /// The drag's part of an apps-pill message (`DragStart`/`DragMove`/`DragEnd`); true when it took the message.
    fn drag_pointer(&mut self, message: u32, x: i32, y: i32, scale: f32) -> bool {
        let (along, across) = self.along(x, y, scale);
        if self.drag.is_some() {
            match message {
                WM_MOUSEMOVE => self.drag_move(along, across),
                WM_LBUTTONUP => self.drag_end(Some((along, across))),
                WM_CAPTURECHANGED | WM_CANCELMODE | WM_HOTKEY => self.drag_end(None),
                _ => return false,
            }
            return true;
        }
        // A held app moved past the system's drag distance (times the dock's scale): a drag, not a click.
        let Some((x0, y0)) = self.press_at else { return false };
        if message != WM_MOUSEMOVE {
            return false;
        }
        let Some(key) = self.motion.pressed_key().filter(|k| !k.starts_with('#')).map(str::to_owned) else { return false };
        // SAFETY: plain metric reads.
        let (dx, dy) = unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) };
        if ((x - x0).abs() as f32) < dx as f32 * scale && ((y - y0).abs() as f32) < dy as f32 * scale {
            return false;
        }
        self.press_at = None;
        self.motion.begin_drag();
        self.slides.clear();
        let pinned = self.items.iter().filter(|i| i.pinned).count();
        self.drag = Some(Drag { key, drop: DockDrop::default(), pinned, ghost_shown: false });
        // SAFETY: Esc cancels the drag; unregistered when it ends.
        let _ = unsafe { RegisterHotKey(Some(self.hwnd(Piece::Apps)), ESCAPE_HOTKEY, MOD_NOREPEAT, u32::from(VK_ESCAPE.0)) };
        self.drag_move(along, across);
        true
    }

    /// Previews the drop under `(x, y)` DIPs: the others slide to their new slots (160 ms).
    fn drag_move(&mut self, x: f32, y: f32) {
        let Some(drag) = &mut self.drag else { return };
        let drop = drop_at(&self.layout, &self.items, x, y);
        self.dirty[1] = true;
        if drop == drag.drop {
            return;
        }
        let order = arranged(&self.items, &drag.key, &drop);
        drag.pinned = pinned_count(&order);
        drag.drop = drop;
        for (key, target) in slide_targets(&self.layout, &self.items, &order) {
            let slide = self.slides.entry(key).or_insert(Tween { from: 0.0, to: 0.0, value: 0.0, ..Tween::default() });
            if slide.to != target {
                slide.start(target, 0.16, 1.0, true);
            }
        }
    }

    /// Ends the drag: dropped at `at` (DIPs) reorders, `None` (Esc, lost capture) leaves the row as it was.
    fn drag_end(&mut self, at: Option<(f32, f32)>) {
        // The drag is over before the capture goes: releasing it sends WM_CAPTURECHANGED at once.
        let Some(drag) = self.drag.take() else { return };
        // SAFETY: undoes what `drag_pointer` set up.
        unsafe {
            let _ = UnregisterHotKey(Some(self.hwnd(Piece::Apps)), ESCAPE_HOTKEY);
            let _ = ReleaseCapture();
        }
        self.surfaces.hide_ghost();
        let drop = at.map(|(x, y)| drop_at(&self.layout, &self.items, x, y)).unwrap_or_default();
        if let Some(change) = reorder(&self.items, &drag.key, &drop) {
            self.reorders.push(change);
        }
        self.slides.clear();
        self.dirty[1] = true;
    }

    /// Carries out what the dock does itself (`Dock::Click`) and reports every action to the owner.
    fn act(&mut self, action: DockAction) {
        self.outbox.push(action);
        use otb_shell::start_key_hook::system_chord;
        match action {
            DockAction::Click(ItemHit::App(i)) => {
                if let Some(item) = self.items.get(i) {
                    click_item(item, &mut self.launching);
                }
            }
            // The search key goes to the owner: this app's search, or Windows' with `NativeSearch`.
            // The key toggles the panel at once (next frame, where the composition is at hand).
            DockAction::Click(ItemHit::More) => self.more_at = Some(Instant::now()),
            // Resting on the key opens the panel after 220 ms and keeps an open one; leaving lets it close.
            DockAction::MoreHover(true) => {
                let open = self.overflow.as_ref().is_some_and(|o| o.open());
                if let Some(panel) = &mut self.overflow {
                    panel.keep_open();
                }
                self.more_at = (!open).then(|| Instant::now() + crate::overflow::OPEN_DELAY);
            }
            DockAction::MoreHover(false) => {
                self.more_at = None;
                if let Some(panel) = &mut self.overflow {
                    panel.schedule_close();
                }
            }
            // Dex bar keys (`Dock::Click`): the start key is the start piece's click (the owner opens Start); show
            // desktop is Win+D; the app list goes to the owner.
            DockAction::Click(ItemHit::DexStart) => self.outbox.push(DockAction::StartClick),
            DockAction::Click(ItemHit::ShowDesktop) => system_chord(u32::from(b'D')),
            _ => {}
        }
    }
}

impl Drop for Dock {
    fn drop(&mut self) {
        // Ends a drag first (Esc hotkey, capture); the feeds, tray and surfaces then drop as fields.
        self.drag_end(None);
        // SAFETY: undoes the registration made in `new`.
        let _ = unsafe { DeregisterShellHookWindow(self.hwnd(Piece::Apps)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The minimise target is the icon itself: 30 DIPs about the slot middle, 20 DIPs into the pill (as painted).
    #[test]
    fn the_target_is_the_icon_square_at_its_centre() {
        // 200 %: a 56 px slot (28 DIPs) of the 88 px pill from y 1808.
        let slot = RECT { left: 600, top: 1808, right: 656, bottom: 1896 };
        let icon = icon_square(slot, 2.0, false);
        assert_eq!(((icon.left + icon.right) / 2, (icon.top + icon.bottom) / 2), (628, 1848));
        assert_eq!((icon.right - icon.left, icon.bottom - icon.top), (60, 60));
        let side = icon_square(RECT { left: 24, top: 300, right: 112, bottom: 356 }, 2.0, true);
        assert_eq!(((side.left + side.right) / 2, (side.top + side.bottom) / 2), (64, 328));
    }

    /// `HSHELL_GETMINRECT`: a window on the dock gets its icon, others and a bad record are left to the taskbar.
    #[test]
    fn a_minimising_window_is_given_its_dock_icon() {
        use windows::Win32::UI::WindowsAndMessaging::SHELLHOOKINFO;
        let icon = RECT { left: 600, top: 904, right: 650, bottom: 948 };
        let rects: MinRects = Rc::new(RefCell::new(vec![(0x1234, icon, icon)]));
        let mut info = Box::new(SHELLHOOKINFO { hwnd: HWND(0x1234 as *mut _), rc: RECT::default() });
        assert!(answer_min_rect(&raw mut *info as isize, &rects));
        assert_eq!(info.rc, icon);
        let mut other = Box::new(SHELLHOOKINFO { hwnd: HWND(0x9999 as *mut _), rc: RECT::default() });
        assert!(!answer_min_rect(&raw mut *other as isize, &rects));
        assert_eq!(other.rc, RECT::default());
        assert!(!answer_min_rect(0, &rects));
        assert!(!answer_min_rect(16, &rects), "an unmapped address is never written");
    }
    use crate::layout::{ClockMode, PowerSlot};
    use crate::state::Pin;
    use otb_gfx::ComApartment;

    fn row(keys: &[&str]) -> Vec<DockItem> {
        keys.iter().map(|k| DockItem::new(Pin { key: (*k).into(), ..Default::default() }, true)).collect()
    }

    fn inputs() -> DockInputs {
        DockInputs {
            screen_width: 1440.0,
            edge: crate::layout::Edge::Bottom,
            dex: false,
            edge_gap: 12.0,
            start_gap: 12.0,
            search_button: true,
            desktops_button: true,
            apps_left: false,
            unpinned: Vec::new(),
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
        }
    }

    #[test]
    fn a_screen_only_dock_keeps_the_apps_open_on_its_screen() {
        let _com = ComApartment::sta().expect("STA");
        let device = GraphicsDevice::new().expect("device");
        let mut comp = WinComp::new(&device).expect("comp");
        // SAFETY: the primary monitor's handle.
        let monitor = unsafe { windows::Win32::Graphics::Gdi::MonitorFromPoint(POINT { x: 0, y: 0 }, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY) };
        let metrics = DockMetrics { monitor: Default::default(), work: Default::default(), replace: false, edge: crate::layout::Edge::Bottom, spacing: 12.0, auto_hide: false };
        let pin = Pin { key: "pinned-tool".into(), executable: r"C:\nowhere\tool.exe".into(), ..Default::default() };
        let mut main = Dock::new(&comp, ThemeStyle::default(), monitor, metrics, inputs(), MotionStyle::default()).expect("dock");
        let mut other = Dock::new(&comp, ThemeStyle::default(), monitor, metrics, inputs(), MotionStyle::default()).expect("dock");
        for dock in [&mut main, &mut other] {
            dock.set_pins(vec![pin.clone()], &["pinned-tool".to_owned()]);
        }
        other.set_screen_only(true);
        main.refresh_windows(&mut comp, &device).expect("refresh");
        other.refresh_windows(&mut comp, &device).expect("refresh");
        assert!(main.items.iter().any(|i| i.key == "pinned-tool"), "the main dock keeps its pins");
        assert!(other.items.iter().all(|i| i.key != "pinned-tool" && !i.windows.is_empty()), "the screen-only dock shows open apps only");
        assert!(other.items.len() <= main.items.len());
        // A new work area or scale lays the dock out again; the same one does nothing.
        main.relayout = false;
        main.set_place(metrics, main.inputs.screen_width);
        assert!(!main.relayout);
        main.set_place(DockMetrics { work: RECT { bottom: 900, ..Default::default() }, ..metrics }, main.inputs.screen_width);
        assert!(main.relayout && main.metrics.work.bottom == 900);
    }

    #[test]
    fn pins_make_the_dock_keep_its_row_from_the_taskbar_windows() {
        let _com = ComApartment::sta().expect("STA");
        let device = GraphicsDevice::new().expect("device");
        let mut comp = WinComp::new(&device).expect("comp");
        let metrics = DockMetrics { monitor: Default::default(), work: Default::default(), replace: false, edge: crate::layout::Edge::Bottom, spacing: 12.0, auto_hide: false };
        let mut dock = Dock::new(&comp, ThemeStyle::default(), HMONITOR::default(), metrics, inputs(), MotionStyle::default()).expect("dock");
        let pin = Pin { key: "pinned-tool".into(), executable: r"C:\nowhere\tool.exe".into(), ..Default::default() };
        dock.set_pins(vec![pin], &["pinned-tool".to_owned()]);
        assert!(dock.windows_dirty);
        dock.refresh_windows(&mut comp, &device).expect("refresh");
        // The pin first; every taskbar window lands in some running item (an app's windows share one).
        let live = crate::app_windows::list_app_windows(false);
        let held: usize = dock.items.iter().map(|i| i.windows.len()).sum();
        assert_eq!(held, live.len());
        assert!(dock.items.len() > usize::from(!live.is_empty()));
        assert!(dock.items[0].pinned && dock.items[1..].iter().all(|i| !i.pinned && !i.windows.is_empty()));
        // A title change alone is ignored; other shell notices only mark the row for the next frame's read.
        assert!(!dock.windows_dirty);
        dock.inject(Piece::Apps, dock.shell_hook, 6, 0);
        dock.frame(&mut comp, &device);
        assert!(!dock.windows_dirty, "HSHELL_REDRAW reads nothing");
        dock.inject(Piece::Apps, dock.shell_hook, 1, 0);
        dock.frame(&mut comp, &device);
        assert!(dock.windows_dirty, "hidden dock: read when it shows");
    }

    #[test]
    fn sliding_away_stops_feeds_and_clock_and_coming_back_restarts_them() {
        let _com = ComApartment::sta().expect("STA");
        let device = GraphicsDevice::new().expect("device");
        let comp = WinComp::new(&device).expect("comp");
        let metrics = DockMetrics { monitor: Default::default(), work: Default::default(), replace: false, edge: crate::layout::Edge::Bottom, spacing: 12.0, auto_hide: false };
        let mut dock = Dock::new(&comp, ThemeStyle::default(), HMONITOR::default(), metrics, inputs(), MotionStyle::default()).expect("dock");
        // As if shown, with auto-hide on.
        dock.visible = true;
        dock.start_feeds();
        dock.refresh_clock();
        dock.set_auto_hide(&comp, true);
        assert!(dock.feeds.is_some() && dock.next_wake().is_some());
        // Slides away (the look found it unused): at the end nothing runs and nothing is scheduled.
        dock.away = true;
        dock.hide_at = None;
        dock.presence.start(0.0, 0.16, 1.0, true);
        dock.step_presence(1.0);
        assert!(dock.feeds.is_none(), "subscriptions, hooks and the input worker released");
        assert!(dock.next_wake().is_none(), "no clock, no auto-hide look");
        // The strip's notice brings it back with everything running again.
        dock.present(&comp, true);
        assert!(!dock.away && dock.feeds.is_some() && dock.next_wake().is_some());
        // Away again and the monitor changes: the strip moves to the new monitor's edge at once.
        dock.away = true;
        let monitor = RECT { left: 0, top: 0, right: 1600, bottom: 900 };
        dock.set_place(DockMetrics { monitor, work: monitor, ..metrics }, 1600.0);
        let strip = dock.edge.as_ref().expect("strip").rect();
        assert_eq!((strip.left, strip.top, strip.right, strip.bottom), (0, 898, 1600, 900));
    }

    #[test]
    fn a_full_screen_app_ending_brings_the_dock_back_as_it_was() {
        let _com = ComApartment::sta().expect("STA");
        let device = GraphicsDevice::new().expect("device");
        let mut comp = WinComp::new(&device).expect("comp");
        let metrics = DockMetrics { monitor: Default::default(), work: Default::default(), replace: false, edge: crate::layout::Edge::Bottom, spacing: 12.0, auto_hide: false };
        let mut dock = Dock::new(&comp, ThemeStyle::default(), HMONITOR::default(), metrics, inputs(), MotionStyle::default()).expect("dock");
        dock.set_auto_hide(&comp, true);
        // Away (slid out) when a full-screen app comes.
        dock.visible = true;
        dock.away = true;
        dock.conceal(&mut comp, &device, true).expect("conceal");
        assert!(!dock.visible && !dock.away, "hidden while it is in front");
        // It goes: back to away, nothing running, not popped up.
        dock.conceal(&mut comp, &device, false).expect("unconceal");
        assert!(dock.visible && dock.away);
        assert!(dock.feeds.is_none() && dock.next_wake().is_none());
        assert_eq!(dock.presence.value, 0.0, "the next reveal fades in");
    }

    /// Presses app `from` and drags it well past the drag distance onto slot `to` (not released).
    fn start_drag(dock: &mut Dock, comp: &mut WinComp, device: &GraphicsDevice, from: usize, to: usize) {
        let scale = dock.surfaces.surface(Piece::Apps).scale();
        let px = |dip: f32| (dip * scale) as i32;
        let (x0, x1) = (dock.layout.item_x(from) + 23.0, dock.layout.item_x(to) + 33.0);
        dock.inject(Piece::Apps, WM_MOUSEMOVE, px(x0), px(20.0));
        dock.inject(Piece::Apps, WM_LBUTTONDOWN, px(x0), px(20.0));
        dock.inject(Piece::Apps, WM_MOUSEMOVE, px(x1), px(20.0));
        dock.frame(comp, device);
    }

    #[test]
    fn hiding_or_dropping_the_dock_ends_a_drag_and_a_row_change_keeps_it_true() {
        let _com = ComApartment::sta().expect("STA");
        let device = GraphicsDevice::new().expect("device");
        let mut comp = WinComp::new(&device).expect("comp");
        let monitor = HMONITOR::default();
        let metrics = DockMetrics { monitor: Default::default(), work: Default::default(), replace: false, edge: crate::layout::Edge::Bottom, spacing: 12.0, auto_hide: false };
        let mut dock = Dock::new(&comp, ThemeStyle::default(), monitor, metrics, inputs(), MotionStyle::default()).expect("dock");
        dock.set_items(&mut comp, &device, row(&["a", "b", "c", "d"])).expect("items");

        // Hidden mid-drag: cancelled, nothing to save.
        start_drag(&mut dock, &mut comp, &device, 0, 2);
        assert!(dock.drag.is_some(), "drag started");
        dock.hide();
        assert!(dock.drag.is_none());
        assert!(dock.take_reorders().is_empty());

        // Another app goes away mid-drag: the drop is judged on the new row.
        start_drag(&mut dock, &mut comp, &device, 0, 2);
        dock.set_items(&mut comp, &device, row(&["a", "c", "d"])).expect("items");
        assert!(dock.drag.is_some(), "still dragging");
        let scale = dock.surfaces.surface(Piece::Apps).scale();
        let x = dock.layout.item_x(2) + 33.0;
        dock.inject(Piece::Apps, WM_LBUTTONUP, (x * scale) as i32, (20.0 * scale) as i32);
        dock.frame(&mut comp, &device);
        let saved = dock.take_reorders();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].order, ["c", "d", "a"], "after d in the three-app row");

        // The dragged app itself goes away: the drag is cancelled.
        dock.set_items(&mut comp, &device, row(&["a", "b", "c"])).expect("items");
        start_drag(&mut dock, &mut comp, &device, 0, 2);
        dock.set_items(&mut comp, &device, row(&["b", "c"])).expect("items");
        assert!(dock.drag.is_none());
        assert!(dock.take_reorders().is_empty());

        // Dropping the dock mid-drag releases the hotkey (the Drop runs the same cancel).
        start_drag(&mut dock, &mut comp, &device, 0, 1);
        assert!(dock.drag.is_some());
        drop(dock);
    }
}
