//! Replace mode's genie uses the same flight for every app window on the dock: [`FlightHooks::target_for`] gives such a
//! window its dock icon instead of the capsule, so the window folds into its icon and opens out of it again.
//!
//! The playing app's window folding into the media capsule (`MediaFlight.cpp`, C# MediaWindowMotion), drawn with the
//! window's own picture: while it is in front a DWM thumbnail of it is kept on a hidden plane; minimising it takes one
//! picture of that thumbnail and bends it, with a smooth outline, into the capsule; restoring it from this app opens it
//! out again. Windows' own minimise animation is switched off for that one window meanwhile (`DWMWA_TRANSITIONS_
//! FORCEDISABLED`), only after the guard's lease records it (no lease, no flight), and switched back as the flight
//! lands, is cancelled or the window is let go; a window that had it off already is left alone.
//!
//! Unlike C++ the picture lives on the GPU: the captured pixels are only held until the first frame uploads them, and
//! strongly squeezed rows are drawn with Direct2D's high-quality cubic downscale instead of four CPU mip levels (up to
//! ~44 MB for a 4K window kept until the window came back). While the window is minimised a half-size GPU copy (a
//! quarter of the whole) is kept for the way back; it goes when the window opens or is let go.
//!
//! Opening the minimised window from this app (the dock, the switcher, the overview, a widget's player) goes through
//! [`MediaFlight::prepare_restore`]: the owner hands [`MediaFlight::kept`] to `otb_dock::actions`, which queues such a
//! window instead of restoring it.
//!
//! ponytail: the capsule does not bump as the window arrives (C++'s `receive` hook).

use std::cell::RefCell;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use otb_gfx::WinComp;
use otb_gfx::surface::Surface;
use otb_guard::{GuardLeaseRegistry, LeaseKind, LeaseStore, WindowLeaseEntry, query_process_info};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::{ID2D1Bitmap, ID2D1DeviceContext};
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromRect};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::Result as WinResult;

fn smooth(value: f64) -> f64 {
    let t = value.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// The flying window as a soft sheet: shrinking a little with rounded corners, then bending towards the capsule with
/// the near edge leading, until it is the capsule. `along` runs 0..1 down the window (across it for a capsule to the
/// side).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlightShape {
    /// The capsule lies to the side: rows are columns.
    pub sideways: bool,
    pub corner: f32,
    pub opacity: f32,
    window: [f64; 4],
    capsule: [f64; 4],
    travel: f64,
    forward: bool,
}

/// Where a part of the sheet lies along the way, and its two ends across, in screen pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Row {
    pub at: f32,
    pub from: f32,
    pub to: f32,
}

impl FlightShape {
    /// `time` 0 the window .. 1 the capsule.
    pub fn new(from: RECT, to: RECT, time: f64) -> Self {
        let t = time.clamp(0.0, 1.0);
        let dx = f64::from(to.left + to.right) / 2.0 - f64::from(from.left + from.right) / 2.0;
        let dy = f64::from(to.top + to.bottom) / 2.0 - f64::from(from.top + from.bottom) / 2.0;
        let sideways = dx.abs() > 2.5 * dy.abs();
        let forward = if sideways { dx >= 0.0 } else { dy >= 0.0 };
        let mut a = [from.top, from.bottom, from.left, from.right].map(f64::from);
        let mut b = [to.top, to.bottom, to.left, to.right].map(f64::from);
        if sideways {
            a.swap(0, 2);
            a.swap(1, 3);
            b.swap(0, 2);
            b.swap(1, 3);
        }
        // First it draws back a little from its edges.
        let shrink = 1.0 - 0.12 * smooth(t / 0.34);
        let mut window = [0.0; 4];
        for i in [0, 2] {
            let (middle, half) = ((a[i] + a[i + 1]) / 2.0, (a[i + 1] - a[i]) / 2.0 * shrink);
            window[i] = middle - half;
            window[i + 1] = middle + half;
        }
        let travel = ((t - 0.16) / 0.84).clamp(0.0, 1.0);
        let pill = f64::from((to.bottom - to.top).min(to.right - to.left)) / 2.0;
        let round = f64::from((from.bottom - from.top).min(from.right - from.left)) * 0.055;
        let corner = mix(round * smooth(t / 0.22), pill, smooth((travel - 0.3) / 0.7)) as f32;
        let opacity = (1.0 - smooth((travel - 0.86) / 0.14)) as f32;
        Self { sideways, corner, opacity, window, capsule: b, travel, forward }
    }

    pub fn at(&self, along: f64) -> Row {
        // The edge nearest the capsule leaves first, so the sheet bends towards it.
        const DELAY: f64 = 0.46;
        let lead = if self.forward { along } else { 1.0 - along };
        let q = smooth((self.travel - DELAY * (1.0 - lead)) / (1.0 - DELAY));
        let at = mix(mix(self.window[0], self.window[1], along), mix(self.capsule[0], self.capsule[1], along), q);
        let bend = smooth(q);
        let (from, to) = (mix(self.window[2], self.capsule[2], bend), mix(self.window[3], self.capsule[3], bend));
        // A soft belly while it travels, as a sheet filled with air.
        let belly = 0.07 * (std::f64::consts::PI * along).sin() * (std::f64::consts::PI * self.travel).sin() * (to - from) / 2.0;
        Row { at: at as f32, from: (from - belly) as f32, to: (to + belly) as f32 }
    }
}

/// What the owner tells the flight.
pub trait FlightHooks {
    /// The option, the UI version, motion and something playing.
    fn enabled(&self) -> bool;
    /// Whether a window belongs to the playing app.
    fn media(&self, window: HWND) -> bool;
    /// The capsule on that monitor in screen pixels, and its window (the plane goes just under it).
    fn target(&self, monitor: HMONITOR) -> Option<(RECT, HWND)>;
    /// Whether the held `window` is followed every 250 ms while it is in front (the playing app's). Others are measured
    /// when they come to the front and again from their placement as they minimise: nothing wakes meanwhile.
    fn tracks(&self, _window: HWND) -> bool {
        true
    }
    /// Where `window` folds to on `monitor`: the capsule unless the hooks know a place of its own (its dock icon).
    fn target_for(&self, _window: HWND, monitor: HMONITOR) -> Option<(RECT, HWND)> {
        self.target(monitor)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Event {
    Foreground(isize),
    Minimizing(isize),
}

thread_local! {
    static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "system" fn event(_hook: HWINEVENTHOOK, kind: u32, window: HWND, object: i32, child: i32, _thread: u32, _time: u32) {
    if object != OBJID_WINDOW.0 || child != 0 || window.0.is_null() {
        return;
    }
    let e = if kind == EVENT_SYSTEM_FOREGROUND { Event::Foreground(window.0 as isize) } else { Event::Minimizing(window.0 as isize) };
    EVENTS.with(|q| q.borrow_mut().push(e));
}

fn bounds(window: HWND) -> Option<RECT> {
    let mut out = RECT::default();
    // SAFETY: plain window queries into a local.
    unsafe {
        // The frame as it is seen, without the invisible resize borders.
        if windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(window, windows::Win32::Graphics::Dwm::DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut out).cast(), size_of::<RECT>() as u32).is_err()
            && GetWindowRect(window, &mut out).is_err()
        {
            return None;
        }
    }
    (out.right > out.left && out.bottom > out.top).then_some(out)
}

fn transitions_off(window: HWND, off: bool) -> bool {
    let value: i32 = off.into();
    // SAFETY: a documented window attribute set on a live window.
    unsafe { windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(window, windows::Win32::Graphics::Dwm::DWMWA_TRANSITIONS_FORCEDISABLED, (&raw const value).cast(), 4) }.is_ok()
}

/// Whether the window had its transitions off already; `None` when Windows does not say (it is documented as set-only:
/// Windows' default, on, is assumed then). Limitation, as in C++: an app that switched its own window's transitions off
/// finds them on again after a flight lands when Windows does not report the value.
fn transitions_were_off(window: HWND) -> Option<bool> {
    let mut value: i32 = 0;
    // SAFETY: a read of a window attribute into a local.
    unsafe { windows::Win32::Graphics::Dwm::DwmGetWindowAttribute(window, windows::Win32::Graphics::Dwm::DWMWA_TRANSITIONS_FORCEDISABLED, (&raw mut value).cast(), 4) }.ok().map(|()| value != 0)
}

/// Where the held window was seen last while it was not minimised.
#[derive(Debug, Clone, Copy, Default)]
struct Seen {
    /// The frame as it is seen, in screen pixels.
    bounds: RECT,
    /// That frame inside the thumbnail's own pixels.
    source: RECT,
}

pub struct MediaFlight {
    lease: Option<PathBuf>,
    hooks: Vec<HWINEVENTHOOK>,
    held: Option<HWND>,
    armed: Option<HWND>,
    thumbnail: isize,
    plane: Option<Surface>,
    seen: Seen,
    /// The captured pixels until the first frame puts them on the GPU, then the picture there.
    pixels: Option<(Vec<u8>, u32, u32)>,
    picture: Option<ID2D1Bitmap>,
    host: RECT,
    window_bounds: RECT,
    capsule_bounds: RECT,
    flying: bool,
    restore: bool,
    opened: bool,
    elapsed: f64,
    settled: f64,
    waiting: u8,
    pulse: Option<Instant>,
    /// A flight landed since the owner last asked (it trims the device then).
    landed: bool,
    /// The last folded window, its half-size picture and frame, for the way back: kept apart from the held window,
    /// which moves on to the next window in front (Windows brings one forward as a window minimises).
    kept: Option<(HWND, ID2D1Bitmap, RECT)>,
    /// The window in front is looked at again once a flight lands: one opened by a restore came to the front while it
    /// flew (unheard then), and Windows' animation came back for it on landing. Without this every second minimise
    /// went by unflown.
    reobserve: bool,
    /// The longest frame of the last flight (ms), and frames drawn (checks).
    pub slowest: f64,
    pub frames: u32,
}

impl MediaFlight {
    /// `lease`: the guard's file (without one nothing is switched off, so nothing flies).
    pub fn new(lease: Option<PathBuf>) -> Self {
        let mut hooks = Vec::new();
        for (from, to) in [(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND), (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZESTART)] {
            // SAFETY: out-of-context hooks delivered through this thread's message loop; removed in `Drop`.
            let hook = unsafe { SetWinEventHook(from, to, None, Some(event), 0, 0, WINEVENT_OUTOFCONTEXT) };
            if !hook.is_invalid() {
                hooks.push(hook);
            }
        }
        Self {
            lease,
            hooks,
            held: None,
            armed: None,
            thumbnail: 0,
            plane: None,
            seen: Seen::default(),
            pixels: None,
            picture: None,
            host: RECT::default(),
            window_bounds: RECT::default(),
            capsule_bounds: RECT::default(),
            flying: false,
            restore: false,
            opened: false,
            elapsed: 0.0,
            settled: 0.0,
            waiting: 0,
            pulse: None,
            landed: false,
            kept: None,
            reobserve: false,
            slowest: 0.0,
            frames: 0,
        }
    }

    /// A flight landed: the owner trims the device (Direct2D's layer textures of the sheet go).
    pub fn take_landed(&mut self) -> bool {
        std::mem::take(&mut self.landed)
    }

    /// Checks: the held window's size as seen, in pixels.
    pub fn held_size(&self) -> (i32, i32) {
        (self.seen.bounds.right - self.seen.bounds.left, self.seen.bounds.bottom - self.seen.bounds.top)
    }

    pub fn flying(&self) -> bool {
        self.flying
    }

    /// The window whose picture is kept for the way back (it is minimised, folded into the capsule or its icon).
    pub fn kept(&self) -> Option<HWND> {
        self.kept.as_ref().map(|(w, ..)| *w)
    }

    pub fn holds(&self, window: HWND) -> bool {
        self.held == Some(window) && self.armed == Some(window)
    }

    /// When it wants to be woken (the 250 ms pulse that follows the held window while it is in front, or at once to
    /// look at the window in front after a landing).
    pub fn next_wake(&self) -> Option<Duration> {
        // Events the hooks queued after this turn's look (a callback can run inside any later message pump).
        if self.reobserve || EVENTS.with(|q| !q.borrow().is_empty()) {
            return Some(Duration::ZERO);
        }
        self.pulse.map(|at| at.saturating_duration_since(Instant::now()))
    }

    /// The window held now (the one that flies, or would).
    pub fn held(&self) -> Option<HWND> {
        self.held
    }

    /// What the hooks saw; call after dispatching messages.
    pub fn pump(&mut self, comp: &WinComp, hooks: &dyn FlightHooks) {
        let events = EVENTS.with(|q| std::mem::take(&mut *q.borrow_mut()));
        for e in events {
            match e {
                Event::Foreground(w) => self.observe(comp, hooks, HWND(w as *mut _)),
                Event::Minimizing(w) => {
                    let window = HWND(w as *mut _);
                    tracing::info!(target: "flight", "minimise seen");
                    if self.flying {
                        tracing::info!(target: "flight", "minimise not flown: a flight is under way");
                        continue;
                    }
                    if self.held != Some(window) || self.armed != Some(window) || !hooks.enabled() {
                        tracing::info!(target: "flight", held = self.held == Some(window), armed = self.armed == Some(window), "minimise not flown");
                        continue;
                    }
                    self.fold(comp, hooks, window);
                }
            }
        }
        if !self.flying && std::mem::take(&mut self.reobserve) {
            // SAFETY: a plain foreground query.
            self.observe(comp, hooks, unsafe { GetForegroundWindow() });
        }
        if self.pulse.is_some_and(|at| Instant::now() >= at) {
            // SAFETY: plain window queries.
            let (front, iconic) = unsafe {
                let front = GetForegroundWindow();
                (front, IsIconic(front).as_bool())
            };
            if !self.flying && self.held == Some(front) && !iconic {
                self.measure();
                self.pulse = Some(Instant::now() + Duration::from_millis(250));
            } else {
                self.pulse = None;
            }
        }
    }

    /// What plays, or a setting, changed.
    pub fn refresh(&mut self, comp: &WinComp, hooks: &dyn FlightHooks) {
        if !hooks.enabled() {
            // A session can report nothing for a moment as its app minimises: a flight under way finishes.
            if !self.flying {
                self.let_go();
            }
            return;
        }
        if !self.flying {
            // SAFETY: a plain foreground query.
            self.observe(comp, hooks, unsafe { GetForegroundWindow() });
        }
    }

    fn observe(&mut self, comp: &WinComp, hooks: &dyn FlightHooks, window: HWND) {
        if self.flying {
            return;
        }
        // The held window went minimised without its minimise event reaching here (seen with the title bar's button):
        // Windows' animation was off for it, so nothing has shown; it folds now, as the next window comes forward.
        if let Some(held) = self.held
            && held != window
            && self.armed == Some(held)
            && hooks.enabled()
            // SAFETY: a plain window query.
            && unsafe { IsIconic(held) }.as_bool()
        {
            tracing::info!(target: "flight", "minimise caught as the next window came forward");
            if self.fold(comp, hooks, held) {
                // The window now in front is looked at once this flight lands.
                return;
            }
        }
        if !hooks.enabled() {
            self.let_go();
            return;
        }
        // SAFETY: a plain window query.
        let gone = self.held.is_some_and(|held| !unsafe { IsWindow(Some(held)) }.as_bool());
        if let Some(held) = self.held
            && (gone || !hooks.media(held))
        {
            self.let_go();
        }
        // The kept window back in front some other way: its picture is not needed any more.
        // SAFETY: a plain window query.
        if self.kept.as_ref().is_some_and(|(w, ..)| *w == window) && !unsafe { IsIconic(window) }.as_bool() {
            self.kept = None;
        }
        // SAFETY: as above.
        if window.0.is_null() || unsafe { IsIconic(window) }.as_bool() || !hooks.media(window) {
            // Another window in front: the held one stays for the minimise that may follow, the pulse stops.
            self.pulse = None;
            return;
        }
        if self.hold(comp, window) {
            self.pulse = hooks.tracks(window).then(|| Instant::now() + Duration::from_millis(250));
        }
    }

    /// The held `window` minimises: measured where it was, then folded into its target. False when it did not start.
    fn fold(&mut self, comp: &WinComp, hooks: &dyn FlightHooks, window: HWND) -> bool {
        // Where it was as it went (it may have moved since it came to the front).
        // SAFETY: a plain window query.
        if unsafe { IsIconic(window) }.as_bool() {
            self.measure_placed();
        } else {
            self.measure();
        }
        // SAFETY: a plain monitor query.
        let monitor = unsafe { MonitorFromRect(&self.seen.bounds, MONITOR_DEFAULTTONEAREST) };
        match hooks.target_for(window, monitor) {
            Some((capsule, recipient)) => self.begin(comp, false, capsule, recipient),
            None => {
                // Already minimised: Windows' own animation cannot be had back for this one; it is put back on for the
                // next time (the window stays held, unarmed).
                tracing::info!(target: "flight", "minimise not flown: no target for this window");
                self.disarm();
                false
            }
        }
    }

    /// Checks: holds `window` now, without it having to be in front.
    pub fn watch(&mut self, comp: &WinComp, window: HWND) -> bool {
        self.hold(comp, window)
    }

    fn measure(&mut self) {
        let Some(held) = self.held else { return };
        let mut outer = RECT::default();
        // SAFETY: plain window and thumbnail queries.
        let size = unsafe {
            if self.thumbnail == 0 || IsIconic(held).as_bool() || GetWindowRect(held, &mut outer).is_err() {
                return;
            }
            windows::Win32::Graphics::Dwm::DwmQueryThumbnailSourceSize(self.thumbnail)
        };
        let (Some(seen), Ok(size)) = (bounds(held), size) else { return };
        if size.cx <= 0 || size.cy <= 0 {
            return;
        }
        // The thumbnail's pixels start at the window's rectangle, whose invisible borders lie outside the seen frame.
        let whole = (size.cx - (outer.right - outer.left)).abs() <= 2 && (size.cy - (outer.bottom - outer.top)).abs() <= 2;
        let (left, top) = if whole { (seen.left - outer.left, seen.top - outer.top) } else { (0, 0) };
        self.seen = Seen { bounds: seen, source: RECT { left, top, right: left + (size.cx - left).min(seen.right - seen.left), bottom: top + (size.cy - top).min(seen.bottom - seen.top) } };
    }

    /// The held window's frame from its placement, once it is minimised: the restored rectangle (workspace
    /// coordinates, made screen ones), or the work area for one that was maximised.
    fn measure_placed(&mut self) {
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
        let Some(held) = self.held else { return };
        let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: plain window, monitor and thumbnail queries into locals.
        let size = unsafe {
            if self.thumbnail == 0 || GetWindowPlacement(held, &mut placement).is_err() {
                return;
            }
            let monitor = MonitorFromRect(&placement.rcNormalPosition, MONITOR_DEFAULTTONEAREST);
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return;
            }
            windows::Win32::Graphics::Dwm::DwmQueryThumbnailSourceSize(self.thumbnail)
        };
        let Ok(size) = size else { return };
        let (dx, dy) = (info.rcWork.left - info.rcMonitor.left, info.rcWork.top - info.rcMonitor.top);
        let normal = placement.rcNormalPosition;
        let bounds = if placement.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0 {
            info.rcWork
        } else {
            RECT { left: normal.left + dx, top: normal.top + dy, right: normal.right + dx, bottom: normal.bottom + dy }
        };
        if size.cx <= 0 || size.cy <= 0 || bounds.right <= bounds.left || bounds.bottom <= bounds.top {
            return;
        }
        self.seen = Seen { bounds, source: RECT { left: 0, top: 0, right: size.cx.min(bounds.right - bounds.left), bottom: size.cy.min(bounds.bottom - bounds.top) } };
    }

    fn hold(&mut self, comp: &WinComp, window: HWND) -> bool {
        if self.held == Some(window) && self.thumbnail != 0 {
            self.measure();
            // Back in front after a flight landed (which put Windows' animation back): off again for the next one.
            return self.arm(window);
        }
        self.let_go();
        let Ok(plane) = Surface::new(comp, "One TaskBar \u{b7} 미디어 전환", true, false) else {
            tracing::info!(target: "flight", "no window for the flight");
            return false;
        };
        // SAFETY: a thumbnail of `window` on this app's own plane, unregistered in `let_go`.
        match unsafe { windows::Win32::Graphics::Dwm::DwmRegisterThumbnail(plane.hwnd(), window) } {
            Ok(thumbnail) => self.thumbnail = thumbnail,
            Err(_) => return false,
        }
        self.plane = Some(plane);
        self.held = Some(window);
        self.measure();
        // SAFETY: a plain rectangle test.
        if unsafe { windows::Win32::Graphics::Gdi::IsRectEmpty(&self.seen.bounds) }.as_bool() || !self.arm(window) {
            self.let_go();
            return false;
        }
        true
    }

    /// The lease with this flight's window as held now (everyone else's entries kept).
    fn save_lease(&self, entry: Option<WindowLeaseEntry>) -> bool {
        let Some(path) = &self.lease else { return false };
        let store = LeaseStore::new(path);
        let me = std::process::id();
        let mut registry = store.load().ok().flatten().unwrap_or_else(|| GuardLeaseRegistry {
            owner_pid: me,
            owner_start_time_100ns: query_process_info(me).map_or(0, |i| i.2),
            ..GuardLeaseRegistry::default()
        });
        registry.windows.retain(|w| w.kind != LeaseKind::MediaFlightTarget);
        registry.windows.extend(entry);
        if registry.is_empty() {
            return std::fs::remove_file(path).is_ok() || !path.exists();
        }
        store.save_atomic(&registry).inspect_err(|e| tracing::warn!(target: "flight", %e, "flight lease not written")).is_ok()
    }

    /// Windows' minimise animation off for `window`: recorded first; a window that had it off already, or that does not
    /// take the change (one running at a higher level), is not flown.
    fn arm(&mut self, window: HWND) -> bool {
        if self.armed == Some(window) {
            return true;
        }
        self.disarm();
        if transitions_were_off(window) == Some(true) {
            tracing::info!(target: "flight", "not armed: the window keeps its own animation off");
            return false;
        }
        let mut pid = 0;
        // SAFETY: a plain window query.
        if unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) } == 0 {
            return false;
        }
        let entry = WindowLeaseEntry {
            kind: LeaseKind::MediaFlightTarget,
            hwnd: window.0 as usize,
            pid,
            start_time_100ns: query_process_info(pid).map_or(0, |i| i.2),
            ex_style: 0,
            style: None,
            color_ref: 0,
            layered_flags: 0,
            alpha: 0,
            dwm_border: None,
            dwm_corner: None,
        };
        if !self.save_lease(Some(entry)) {
            return false;
        }
        if !transitions_off(window, true) {
            tracing::info!(target: "flight", "not armed: Windows' animation could not be switched off");
            self.save_lease(None);
            return false;
        }
        self.armed = Some(window);
        tracing::info!(target: "flight", "arm");
        true
    }

    /// The animation back on, and out of the lease.
    fn disarm(&mut self) {
        let Some(window) = self.armed.take() else { return };
        // SAFETY: a plain window query.
        if unsafe { IsWindow(Some(window)) }.as_bool() {
            transitions_off(window, false);
        }
        self.save_lease(None);
    }

    /// Lets the held window go: the animation back on, the thumbnail and the picture gone.
    pub fn let_go(&mut self) {
        if self.flying {
            self.land();
        }
        self.pulse = None;
        self.disarm();
        if self.thumbnail != 0 {
            // SAFETY: the thumbnail registered in `hold`, unregistered once.
            let _ = unsafe { windows::Win32::Graphics::Dwm::DwmUnregisterThumbnail(self.thumbnail) };
            self.thumbnail = 0;
        }
        (self.pixels, self.picture) = (None, None);
        self.held = None;
        self.seen = Seen::default();
        self.plane = None;
    }

    /// Before this app restores a minimised window: true when the flight opens it out and restores it itself.
    pub fn prepare_restore(&mut self, comp: &WinComp, hooks: &dyn FlightHooks, window: HWND) -> bool {
        if self.flying && self.restore && self.held == Some(window) {
            return true;
        }
        let Some((_, picture, bounds)) = self.kept.clone().filter(|(w, ..)| *w == window) else {
            tracing::info!(target: "flight", "restore-prepare: no picture kept for this window");
            return false;
        };
        // SAFETY: plain window queries.
        if !unsafe { IsWindow(Some(window)) }.as_bool() {
            self.kept = None;
            return false;
        }
        // SAFETY: as above.
        if !unsafe { IsIconic(window) }.as_bool() || !hooks.enabled() {
            return false;
        }
        // The flight takes the kept window up again (the one held meanwhile is let go), with its picture.
        if self.held != Some(window) {
            self.let_go();
            let Ok(plane) = Surface::new(comp, "One TaskBar \u{b7} 미디어 전환", true, false) else { return false };
            self.plane = Some(plane);
            self.held = Some(window);
        }
        (self.picture, self.seen.bounds) = (Some(picture), bounds);
        self.kept = None;
        // Windows' animation off before the window is restored (`open` restores it as the flight ends).
        if !self.arm(window) {
            tracing::info!(target: "flight", "restore-prepare: transitions not switched off");
            return false;
        }
        tracing::info!(target: "flight", "restore-prepare");
        // SAFETY: a plain monitor query.
        let monitor = unsafe { MonitorFromRect(&self.seen.bounds, MONITOR_DEFAULTTONEAREST) };
        match hooks.target_for(window, monitor) {
            Some((capsule, recipient)) => self.begin(comp, true, capsule, recipient),
            None => {
                self.disarm();
                false
            }
        }
    }

    fn begin(&mut self, comp: &WinComp, restoring: bool, capsule: RECT, recipient: HWND) -> bool {
        if self.flying {
            self.land();
        }
        // A restore draws its kept picture only: no live thumbnail is needed.
        if self.plane.is_none() || (!restoring && self.thumbnail == 0) || (restoring && self.picture.is_none()) {
            tracing::info!(target: "flight", restoring, "start refused");
            return false;
        }
        tracing::info!(target: "flight", restoring, ?capsule, "start");
        self.pulse = None;
        self.restore = restoring;
        self.window_bounds = self.seen.bounds;
        self.capsule_bounds = capsule;
        (self.elapsed, self.settled, self.waiting, self.opened, self.slowest, self.frames) = (0.0, 0.0, 1, false, 0.0, 0);
        let w = &self.window_bounds;
        let room = ((w.right - w.left).max(w.bottom - w.top) / 12).min(96);
        let mut host = RECT { left: w.left.min(capsule.left) - room, top: w.top.min(capsule.top) - room, right: w.right.max(capsule.right) + room, bottom: w.bottom.max(capsule.bottom) + room };
        // SAFETY: plain metrics.
        unsafe {
            let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
            host = RECT { left: host.left.max(x), top: host.top.max(y), right: host.right.min(x + GetSystemMetrics(SM_CXVIRTUALSCREEN)), bottom: host.bottom.min(y + GetSystemMetrics(SM_CYVIRTUALSCREEN)) };
        }
        self.host = host;
        if let Some(plane) = &mut self.plane {
            let _ = plane.place(comp, host.left, host.top, host.right - host.left, host.bottom - host.top);
        }
        if !restoring && !self.capture(comp) {
            tracing::info!(target: "flight", "start refused: the window's picture was not read");
            self.hide();
            return false;
        }
        self.flying = true;
        self.frame(comp, 0.0);
        if let Some(plane) = &mut self.plane {
            let _ = plane.show(comp);
            // SAFETY: plain window placement: below the capsule, so the window slides in under it.
            unsafe {
                let _ = windows::Win32::Graphics::Dwm::DwmFlush();
                let after = if recipient.0.is_null() { HWND_TOPMOST } else { recipient };
                let _ = SetWindowPos(plane.hwnd(), Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
        self.show_thumbnail(false);
        true
    }

    fn show_thumbnail(&self, visible: bool) {
        if self.thumbnail == 0 {
            return;
        }
        use windows::Win32::Graphics::Dwm::*;
        let b = self.seen.bounds;
        let properties = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_OPACITY | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: RECT { left: b.left - self.host.left, top: b.top - self.host.top, right: b.right - self.host.left, bottom: b.bottom - self.host.top },
            rcSource: self.seen.source,
            opacity: 255,
            fVisible: visible.into(),
            fSourceClientAreaOnly: false.into(),
        };
        // SAFETY: the registered thumbnail's properties.
        let _ = unsafe { DwmUpdateThumbnailProperties(self.thumbnail, &properties) };
    }

    /// Shows the thumbnail where the window was, topmost over everything, and reads that picture back (held only until
    /// the first frame puts it on the GPU). A large window is read at half size: the read-back and its copy were the
    /// hitch at a flight's start (millions of pixels at 200 %), and the sheet shrinks at once anyway.
    fn capture(&mut self, comp: &WinComp) -> bool {
        use windows::Win32::Graphics::Gdi::*;
        (self.pixels, self.picture) = (None, None);
        let b = self.seen.bounds;
        let (width, height) = (b.right - b.left, b.bottom - b.top);
        if width < 16 || height < 16 {
            return false;
        }
        self.show_thumbnail(true);
        let Some(plane) = &mut self.plane else { return false };
        let _ = plane.draw(comp, |_| {});
        let _ = plane.show(comp);
        // SAFETY: the plane topmost while it is read; a DIB of the window's size from the screen, freed below.
        unsafe {
            let _ = SetWindowPos(plane.hwnd(), Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            let _ = windows::Win32::Graphics::Dwm::DwmFlush();
            let _ = windows::Win32::Graphics::Dwm::DwmFlush();
            let half = width * height > 1_200_000;
            let (out_w, out_h) = if half { (width / 2, height / 2) } else { (width, height) };
            let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: out_w, biHeight: -out_h, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
            let screen = GetDC(None);
            let memory = CreateCompatibleDC(Some(screen));
            let mut bits = std::ptr::null_mut();
            let read = match CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) => {
                    let old = SelectObject(memory, bitmap.into());
                    let read = if half {
                        SetStretchBltMode(memory, COLORONCOLOR);
                        StretchBlt(memory, 0, 0, out_w, out_h, Some(screen), b.left, b.top, width, height, SRCCOPY).as_bool()
                    } else {
                        BitBlt(memory, 0, 0, width, height, Some(screen), b.left, b.top, SRCCOPY).is_ok()
                    };
                    let _ = GdiFlush();
                    if read {
                        let mut pixels = std::slice::from_raw_parts(bits.cast::<u8>(), (out_w * out_h * 4) as usize).to_vec();
                        pixels.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
                        self.pixels = Some((pixels, out_w as u32, out_h as u32));
                    }
                    SelectObject(memory, old);
                    let _ = DeleteObject(bitmap.into());
                    read
                }
                Err(_) => false,
            };
            let _ = DeleteDC(memory);
            ReleaseDC(None, screen);
            read
        }
    }

    /// One frame at `progress` (the share of the flight's time).
    /// One frame at `progress` (the share of the flight's time); `last` on a fold's final frame, which also leaves a
    /// half-size copy of the picture for the way back in place of the whole one.
    fn frame(&mut self, comp: &WinComp, progress: f64) {
        self.frame_with(comp, progress, false);
    }

    fn frame_with(&mut self, comp: &WinComp, progress: f64, last: bool) {
        let started = Instant::now();
        let time = if self.restore { 1.0 - progress.clamp(0.0, 1.0) } else { progress.clamp(0.0, 1.0) };
        let shape = FlightShape::new(self.window_bounds, self.capsule_bounds, time);
        const SAMPLES: usize = 96;
        let rows: Vec<Row> = (0..=SAMPLES).map(|k| shape.at(k as f64 / SAMPLES as f64)).collect();
        let host = self.host;
        let (along0, across0) = if shape.sideways { (host.left as f32, host.top as f32) } else { (host.top as f32, host.left as f32) };
        let point = |along: f32, across: f32| -> windows_numerics::Vector2 {
            if shape.sideways {
                windows_numerics::Vector2 { X: along - along0, Y: across - across0 }
            } else {
                windows_numerics::Vector2 { X: across - across0, Y: along - along0 }
            }
        };
        let Some(plane) = &mut self.plane else { return };
        let scale = plane.scale();
        let pixels = &mut self.pixels;
        let picture = &mut self.picture;
        let drew = plane.draw(comp, |ctx: &ID2D1DeviceContext| {
            let _ = draw_sheet(ctx, &shape, &rows, &point, pixels, picture, scale);
            if last {
                halve(ctx, picture);
            }
        });
        if drew.is_ok() {
            self.frames += 1;
        }
        self.slowest = self.slowest.max(started.elapsed().as_secs_f64() * 1000.0);
    }

    fn hide(&mut self) {
        self.show_thumbnail(false);
        if let Some(plane) = &mut self.plane {
            // ponytail: the plane keeps its surfaces while a window is held (made again for every flight they were not
            // given back quickly enough: VRAM grew flight by flight); they go with the plane when the window is let go.
            plane.hide();
        }
        // Only the picture for the way back stays (on the GPU), and only after a fold.
        self.pixels = None;
        if self.restore {
            self.picture = None;
        }
    }

    /// Each frame while it flies: true while it still moves.
    pub fn step(&mut self, comp: &WinComp, seconds: f64) -> bool {
        if !self.flying {
            return false;
        }
        // The clock starts once the plane has been composed, so no part of the flight is spent building it.
        if self.waiting > 0 {
            self.waiting -= 1;
            return true;
        }
        let duration = if self.restore { 0.4 } else { 0.46 };
        self.elapsed += seconds;
        let progress = (self.elapsed / duration).min(1.0);
        if !self.opened {
            self.frame_with(comp, progress, progress >= 1.0 && !self.restore);
        }
        if progress < 1.0 {
            return true;
        }
        if self.restore {
            // The window comes back under its own picture, which stays until it has drawn.
            self.open();
            self.settled += seconds;
            if self.settled < 0.12 {
                return true;
            }
        }
        self.land();
        false
    }

    fn open(&mut self) {
        if self.opened || !self.restore {
            return;
        }
        self.opened = true;
        if let Some(window) = self.held {
            // SAFETY: plain window calls on a window that may have gone.
            unsafe {
                if IsWindow(Some(window)).as_bool() {
                    let _ = ShowWindow(window, SW_RESTORE);
                    let _ = SetForegroundWindow(window);
                }
            }
        }
    }

    fn land(&mut self) {
        // A restore that is cut short still opens its window.
        self.open();
        self.flying = false;
        self.hide();
        // Windows' own animation comes back at once (the way back switches it off again).
        self.disarm();
        self.landed = true;
        self.reobserve = true;
        // A fold's picture (halved on its last frame) waits for the way back apart from the held window.
        if !self.restore
            && let (Some(window), Some(picture)) = (self.held, self.picture.take())
        {
            self.kept = Some((window, picture, self.window_bounds));
        }
        tracing::info!(target: "flight", "land: {}, slowest frame {:.1} ms, {} frames", if self.restore { "opened" } else { "folded" }, self.slowest, self.frames);
    }
}

/// Replaces `picture` with a half-size copy (made on the GPU, within the frame being drawn): what a minimised window
/// keeps for its way back, a quarter of the whole.
fn halve(ctx: &ID2D1DeviceContext, picture: &mut Option<ID2D1Bitmap>) {
    use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT};
    use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::core::Interface;
    let Some(whole) = picture.as_ref() else { return };
    // SAFETY: a target bitmap drawn by a context of its own on the same device.
    unsafe {
        let size = whole.GetPixelSize();
        let half = D2D_SIZE_U { width: (size.width / 2).max(1), height: (size.height / 2).max(1) };
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        // Its own context on the same device: the frame's composition surface stays the target of the one drawing it.
        let Ok(device) = ctx.GetDevice() else { return };
        let Ok(own) = device.CreateDeviceContext(windows::Win32::Graphics::Direct2D::D2D1_DEVICE_CONTEXT_OPTIONS_NONE) else { return };
        let Ok(copy) = own.CreateBitmap(half, None, 0, &props) else { return };
        own.SetTarget(&copy);
        own.BeginDraw();
        let all = D2D_RECT_F { left: 0.0, top: 0.0, right: half.width as f32, bottom: half.height as f32 };
        own.DrawBitmap(whole, Some(&all), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None);
        if own.EndDraw(None, None).is_err() {
            return;
        }
        own.SetTarget(None);
        if let Ok(bitmap) = copy.cast() {
            *picture = Some(bitmap);
        }
    }
}

/// The sheet: its smooth outline, then the picture row by row, two pixels at a time.
fn draw_sheet(
    ctx: &ID2D1DeviceContext,
    shape: &FlightShape,
    rows: &[Row],
    point: &dyn Fn(f32, f32) -> windows_numerics::Vector2,
    pixels: &mut Option<(Vec<u8>, u32, u32)>,
    picture: &mut Option<ID2D1Bitmap>,
    scale: f32,
) -> WinResult<()> {
    use windows::Win32::Graphics::Direct2D::Common::*;
    use windows::Win32::Graphics::Direct2D::*;
    use windows::core::Interface;
    if picture.is_none()
        && let Some((data, w, h)) = pixels.take()
    {
        // Onto the GPU once; the pixels go at once.
        *picture = Some(crate::host::bitmap_on(ctx, &data, w, h)?);
    }
    let Some(bitmap) = picture.as_ref() else { return Ok(()) };
    if shape.opacity <= 0.0 {
        return Ok(());
    }
    let samples = rows.len() - 1;
    // SAFETY: geometry and drawing on the live context; the layer and transform are restored below.
    unsafe {
        let factory: ID2D1Factory = ctx.GetFactory()?;
        let outline = factory.CreatePathGeometry()?;
        let sink = outline.Open()?;
        const POINTS: usize = 72;
        let mut far = Vec::with_capacity(POINTS + 1);
        for i in 0..=POINTS {
            let v = 0.5 - 0.5 * (std::f64::consts::PI * i as f64 / POINTS as f64).cos();
            let row = shape.at(v);
            let radius = 0.0f64.max(f64::from(shape.corner).min(f64::from(rows[samples].at - rows[0].at) / 2.0).min(f64::from(row.to - row.from) / 2.0));
            let edge = f64::from((row.at - rows[0].at).min(rows[samples].at - row.at));
            let inset = if edge < radius { radius - (radius * radius - (radius - edge) * (radius - edge)).max(0.0).sqrt() } else { 0.0 };
            let near = point(row.at, (f64::from(row.from) + inset) as f32);
            far.push(point(row.at, (f64::from(row.to) - inset) as f32));
            if i == 0 {
                sink.BeginFigure(near, D2D1_FIGURE_BEGIN_FILLED);
            } else {
                sink.AddLine(near);
            }
        }
        for p in far.iter().rev() {
            sink.AddLine(*p);
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        let mut dips = windows_numerics::Matrix3x2::identity();
        ctx.GetTransform(&mut dips);
        // Work in the plane's pixels.
        ctx.SetTransform(&(windows_numerics::Matrix3x2 { M11: 1.0 / scale, M12: 0.0, M21: 0.0, M22: 1.0 / scale, M31: 0.0, M32: 0.0 } * dips));
        let params = D2D1_LAYER_PARAMETERS1 {
            contentBounds: D2D_RECT_F { left: f32::MIN, top: f32::MIN, right: f32::MAX, bottom: f32::MAX },
            geometricMask: std::mem::ManuallyDrop::new(Some(outline.cast()?)),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: windows_numerics::Matrix3x2::identity(),
            opacity: shape.opacity.clamp(0.0, 1.0),
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS1_NONE,
        };
        ctx.PushLayer(&params, None);
        drop(std::mem::ManuallyDrop::into_inner(params.geometricMask));
        ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        let size = bitmap.GetSize();
        let (length, breadth) = if shape.sideways { (size.width, size.height) } else { (size.height, size.width) };
        let mut k = 0;
        let mut at = rows[0].at.floor();
        while at < rows[samples].at {
            let middle = at + 1.0;
            while k < samples - 1 && rows[k + 1].at < middle {
                k += 1;
            }
            let span = (rows[k + 1].at - rows[k].at).max(0.001);
            let t = ((middle - rows[k].at) / span).clamp(0.0, 1.0);
            let from = rows[k].from + (rows[k + 1].from - rows[k].from) * t;
            let to = rows[k].to + (rows[k + 1].to - rows[k].to) * t;
            let v = (k as f64 + f64::from(t)) / samples as f64;
            let dv = 2.0 / f64::from(span) / samples as f64;
            let s0 = (v - dv / 2.0).max(0.0) as f32 * length;
            let s1 = (v + dv / 2.0).min(1.0) as f32 * length;
            let (a, b) = (point(at, from - 3.0), point(at + 2.0, to + 3.0));
            let destination = D2D_RECT_F { left: a.X, top: a.Y, right: b.X, bottom: b.Y };
            let source = if shape.sideways { D2D_RECT_F { left: s0, top: 0.0, right: s1, bottom: breadth } } else { D2D_RECT_F { left: 0.0, top: s0, right: breadth, bottom: s1 } };
            // A strongly squeezed row is downscaled with the high-quality cubic (no mip levels kept in memory).
            let squeeze = breadth / (to - from).max(1.0);
            let mode = if squeeze >= 1.5 { D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC } else { D2D1_INTERPOLATION_MODE_LINEAR };
            ctx.DrawBitmap(bitmap, Some(&destination), 1.0, mode, Some(&source), None);
            at += 2.0;
        }
        ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        ctx.PopLayer();
        ctx.SetTransform(&dips);
    }
    Ok(())
}

impl Drop for MediaFlight {
    fn drop(&mut self) {
        for hook in self.hooks.drain(..) {
            // SAFETY: hooks made in `new`, removed once.
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
        self.let_go();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sheet_runs_from_the_window_into_the_capsule() {
        let window = RECT { left: 100, top: 100, right: 1100, bottom: 700 };
        let capsule = RECT { left: 500, top: 1000, right: 700, bottom: 1044 };
        let start = FlightShape::new(window, capsule, 0.0);
        assert!(!start.sideways);
        let top = start.at(0.0);
        assert_eq!((top.at, top.from, top.to), (100.0, 100.0, 1100.0));
        let end = FlightShape::new(window, capsule, 1.0);
        let (first, last) = (end.at(0.0), end.at(1.0));
        assert_eq!((first.at, last.at, first.from, first.to), (1000.0, 1044.0, 500.0, 700.0));
        assert_eq!(end.opacity, 0.0);
        assert_eq!(end.corner, 22.0);
        // To the side: rows become columns.
        assert!(FlightShape::new(window, RECT { left: 3000, top: 380, right: 3040, bottom: 420 }, 0.5).sideways);
    }
}
