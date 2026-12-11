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

use otb_gfx::{GraphicsDevice, WinComp};
use otb_theme::ThemeStyle;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{HMONITOR, ScreenToClient};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetCursorPos, WM_CANCELMODE, WM_POWERBROADCAST, WM_CAPTURECHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_RBUTTONUP,
};
use windows::core::Result as WinResult;

use otb_system::PINNED_TRAY_CHANGED;

use crate::actions::{click_item, launch_file};
use crate::input::{DockAction, DockMotion, MotionStyle};
use crate::layout::{DockInputs, DockLayout, ItemHit, StatusHit};
use crate::paint::{DockScene, StartGlyph};
use crate::state::DockItem;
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

/// Routes a piece's pointer messages into `queue` (and asks for its leave notice).
fn route(surfaces: &mut DockSurfaces, piece: Piece, queue: &Queue) {
    let queue = Rc::clone(queue);
    let hwnd = surfaces.surface(piece).hwnd();
    let mut tracking = false;
    surfaces.set_message_handler(
        piece,
        Some(Box::new(move |msg, _w: WPARAM, l: LPARAM| {
            let (x, y) = ((l.0 & 0xFFFF) as i16 as i32, ((l.0 >> 16) & 0xFFFF) as i16 as i32);
            match msg {
                WM_MOUSEMOVE if !tracking => {
                    let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    // SAFETY: leave tracking for this piece's own window.
                    tracking = unsafe { TrackMouseEvent(&mut track) }.is_ok();
                }
                WM_MOUSELEAVE => tracking = false,
                // Power source and battery notices (registered by the feeds on the status window).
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
}

impl Dock {
    pub fn new(comp: &WinComp, style: ThemeStyle, monitor: HMONITOR, metrics: DockMetrics, inputs: DockInputs, motion: MotionStyle) -> WinResult<Self> {
        let mut surfaces = DockSurfaces::new(comp, style)?;
        let queue: Queue = Rc::default();
        for piece in PIECES {
            route(&mut surfaces, piece, &queue);
        }
        let hwnds = PIECES.map(|p| surfaces.surface(p).hwnd());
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
            dark_ink: [false; 3],
            running_dots: true,
            foreground: 0,
            seconds: false,
            visible: false,
            clock_due: None,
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
        self.layout = DockLayout::compute(&self.inputs, |at, available| tray.layout(at, available));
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
        self.refresh_clock();
        // The letter's column shows with more than one layout or an IME language.
        let slot = crate::input_lang::input_slot();
        if slot != self.inputs.input_width {
            self.inputs.input_width = slot;
            self.lay_out();
        }
        if self.feeds.is_none() {
            self.tray.attach(self.hwnd(Piece::Status).0 as usize);
            self.lay_out();
            let feeds = Feeds::start(&self.services, self.hwnd(Piece::Status));
            // The snapshots each subscription queued, before the first paint.
            feeds.poll(&mut self.status);
            if let Some(window) = feeds.take_foreground() {
                self.foreground = window;
            }
            self.feeds = Some(feeds);
            self.read_battery();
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
        };
        self.surfaces.show(comp, device, self.monitor, &self.metrics, &self.layout, &scene)?;
        self.visible = true;
        self.dirty = [false; 3];
        Ok(())
    }

    /// Hides the pieces; the clock and the feeds stop until the next [`Dock::show`].
    pub fn hide(&mut self) {
        self.surfaces.hide();
        self.visible = false;
        self.clock_due = None;
        self.feeds = None;
        self.tray.detach();
    }

    /// Replaces the row (pins merged with windows). Re-lays the pills when the row's shape changed, drops pictures
    /// whose source changed, and moves the hover onto the app now under the pointer.
    pub fn set_items(&mut self, comp: &mut WinComp, device: &GraphicsDevice, items: Vec<DockItem>) -> WinResult<()> {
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
        // SAFETY: cursor position mapped into the apps window.
        let hit = unsafe {
            if GetCursorPos(&mut cursor).is_ok() && ScreenToClient(self.hwnd(Piece::Apps), &mut cursor).as_bool() && inside(self.hwnd(Piece::Apps), cursor.x, cursor.y) {
                self.layout.hit_item(cursor.x as f32 / self.surfaces.surface(Piece::Apps).scale())
            } else {
                ItemHit::None
            }
        };
        if let Some(action) = self.motion.apps_move(hit, &self.items) {
            self.outbox.push(action);
        }
        self.dirty[1] = true;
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
        if time != self.status.time || date != self.status.date {
            self.status.time = time;
            self.status.date = date;
            self.dirty[2] = true;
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

    /// True while a button is still moving: the loop then calls [`Dock::frame`] every frame.
    pub fn animating(&self) -> bool {
        self.moving.iter().any(|m| *m)
    }

    /// How long the loop may sleep without missing the clock; `None` while hidden (nothing to wake for).
    pub fn next_wake(&self) -> Option<Duration> {
        self.clock_due.map(|due| due.saturating_duration_since(Instant::now()))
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
            }
        }
        let now = Instant::now();
        // The first frame after a rest steps one nominal frame, not the time spent resting.
        let dt = self.last_frame.map_or(1.0 / 60.0, |last| now.duration_since(last).as_secs_f64());
        self.moving = self.motion.step(dt);
        self.last_frame = self.animating().then_some(now);
        if self.surfaces.icons_arrived() {
            self.dirty[1] = true;
        }
        if self.visible {
            for piece in PIECES {
                let i = slot(piece);
                if self.moving[i] || self.dirty[i] {
                    let scene = DockScene {
                        items: &self.items,
                        foreground: self.foreground,
                        running_dots: self.running_dots,
                        start: self.start,
                        dark_ink: self.dark_ink,
                        status: &self.status,
                        motion: &self.motion,
                        tray: Some(&self.tray),
                    };
                    self.painted += 1;
                    // ponytail: a failed repaint keeps the last frame on screen; the next change paints again.
                    let _ = self.surfaces.repaint(comp, device, piece, &self.layout, &scene);
                }
            }
        }
        self.dirty = [false; 3];
        self.animating()
    }

    fn pointer(&mut self, piece: Piece, message: u32, x: i32, y: i32) {
        let window = self.hwnd(piece);
        let scale = self.surfaces.surface(piece).scale();
        let dip = x as f32 / scale;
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
            match self.tray.pointer(message, dip, y as f32 / scale) {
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
        let action = match (piece, message) {
            (Piece::Apps, WM_MOUSEMOVE) => self.motion.apps_move(self.layout.hit_item(dip), &self.items),
            (Piece::Apps, WM_MOUSELEAVE) => self.motion.apps_leave(&self.items),
            (Piece::Apps, WM_LBUTTONDOWN) => {
                if self.motion.apps_down(self.layout.hit_item(dip), &self.items) {
                    // SAFETY: captures to this dock's window while the button is held.
                    unsafe { SetCapture(window) };
                }
                None
            }
            (Piece::Apps, WM_LBUTTONUP) => {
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

    /// Carries out what the dock does itself (`Dock::Click`) and reports every action to the owner.
    fn act(&mut self, action: DockAction) {
        self.outbox.push(action);
        use otb_shell::start_key::VK_TAB;
        use otb_shell::start_key_hook::system_chord;
        match action {
            DockAction::Click(ItemHit::App(i)) => {
                if let Some(item) = self.items.get(i) {
                    click_item(item, &mut self.launching);
                }
            }
            DockAction::Click(ItemHit::Search) => system_chord(u32::from(b'S')),
            DockAction::Click(ItemHit::Desktops) => system_chord(VK_TAB),
            _ => {}
        }
    }
}
