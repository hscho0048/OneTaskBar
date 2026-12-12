//! The Now Bar (`native/src/launcher/NowBar.cpp`, C# NowBar, bottom dock, non-Fluid): while something plays, a
//! 44-high capsule on the dock's line, centred in the room before the start piece (`NowBarMediaWidth`, 220 by
//! default), with the cover in its progress ring, "title • artist" and small previous / play / next keys; a press
//! springs it open into the media card above it (400 wide, 130 high, its foot on the capsule's); a press elsewhere
//! folds it. It follows `ShowNowBar` and `NowBarOutline`, keeps its place through a pause between two tracks
//! (2.5 s), and wakes only while it moves, its wave runs, or its ring's second turns.
//!
//! The media and the output's name come from the owner's services (the island's too): subscribed only while the bar
//! is wanted. ponytail: side and top docks, the large cover, "inside the status capsule", the live chips beside it,
//! the window flights and the Fluid looks come in the next slices.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use otb_core::{Color, Point, Rect};
use otb_gfx::{GraphicsDevice, Surface, WinComp};
use otb_theme::{CornerShape, DrawCtx, GeometryCache, GlyphPathCache, PaintCache, ThemeStyle, build_contour, to_d2d_color};
use otb_widgets::text::{TextAlign, TextFormatCache};
use otb_winrt::media_session::{MediaCommand, MediaSessionService, MediaState};
use otb_winrt::service::Subscription;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Geometry;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, PostMessageW, WM_APP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL};
use windows::core::{Interface, Result as WinResult};

use crate::media_card::{MediaAction, MediaCard, MediaIds};
use crate::panel::Painter;

const COMPACT: f32 = 44.0;
const MARGIN: f32 = 12.0;
const RADIUS: f32 = 22.0;
const STATUS_WIDTH: f32 = 306.0;
const OMEGA: f64 = 36.0;
/// A press outside the open player (its hook thread posts it).
const FOLD: u32 = WM_APP + 53;

const CAPSULE: i32 = 1;
const IDS: MediaIds = MediaIds { output: 2, shuffle: 3, previous: 4, play: 5, next: 6, seek: 7 };
const MINI_PREVIOUS: i32 = 900;
const MINI_PLAY: i32 = 901;
const MINI_NEXT: i32 = 902;

type Queue = std::rc::Rc<std::cell::RefCell<Vec<(u32, isize)>>>;
type MediaSub = Subscription<MediaState, MediaCommand, otb_winrt::media_session::MediaWorkerDriver<otb_winrt::media_session::WinRtMediaBackend>>;
type AudioSub = Subscription<otb_system::audio::AudioState, otb_system::audio::AudioCommand, otb_system::audio::AudioWorkerDriver<otb_system::Win32AudioBackend>>;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Box2 {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Box2 {
    fn near(&self, o: &Box2) -> bool {
        (self.x - o.x).abs() < 0.1 && (self.y - o.y).abs() < 0.1 && (self.w - o.w).abs() < 0.1 && (self.h - o.h).abs() < 0.1
    }
}

/// What the Now Bar asks of its owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NowBarRequest {
    /// The card's output key: the sound page.
    Sound,
}

/// Where the dock's line is: its monitor and the start piece's window (screen pixels).
#[derive(Debug, Clone, Copy)]
pub struct NowBarDock {
    pub monitor: HMONITOR,
    pub start: RECT,
}

/// `NowBarLayout.Fit` (bottom dock): the capsule and the open player, monitor DIPs.
/// `waiting`: the activity chips after it, which take their room first (`reserve`). The capsule sits at the screen's
/// bottom left corner, 12 in (the dock's own gap) on the dock's line, the chips after it (C++ centred the two in the
/// room before the start piece: the capsule floated somewhere in the middle).
fn fit(screen_w: f32, start_left: f32, line_top: f32, media_width: f32, waiting: usize) -> (Box2, Box2) {
    let gap = (start_left - 24.0).max(1.0);
    let (_, _, media_room) = crate::activity_chips::plan(gap, true, waiting);
    let taken = gap - media_room;
    let limit = STATUS_WIDTH.min(gap - taken).max(1.0);
    let compact = if limit < 84.0 { COMPACT.min(limit) } else { limit.min(media_width) };
    let _ = taken;
    let capsule_x = MARGIN;
    let popup_w = 400.0f32.min(screen_w - 24.0).max(1.0);
    let popup_h = 130.0f32.min((line_top - 8.0 - 12.0).max(100.0));
    let open_x = (capsule_x + compact / 2.0 - popup_w / 2.0).clamp(12.0, (screen_w - popup_w - 12.0).max(12.0));
    let capsule = Box2 { x: capsule_x, y: line_top, w: compact, h: COMPACT };
    let open = Box2 { x: open_x, y: (line_top + COMPACT - popup_h).max(12.0), w: popup_w, h: popup_h };
    (capsule, open)
}

fn spring(t: f64, omega: f64) -> f64 {
    if t <= 0.0 { 0.0 } else { 1.0 - (1.0 + omega * t) * (-omega * t).exp() }
}

fn smooth(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

pub struct NowBar {
    surface: Surface,
    queue: Queue,
    media_service: Option<Arc<MediaSessionService>>,
    audio_service: Option<Arc<otb_system::AudioService>>,
    media_sub: Option<MediaSub>,
    audio_sub: Option<AudioSub>,
    media: MediaState,
    device: String,
    /// The last playing track, kept through a pause between two tracks.
    held: Option<(MediaState, Instant)>,
    dock: Option<NowBarDock>,
    /// The dock's line when it was last shown: where the capsule goes while the dock is away (a window flying in
    /// brings the dock, and the capsule with it, back).
    last_dock: Option<NowBarDock>,
    enabled: bool,
    outlined: bool,
    media_width: f32,
    waiting: usize,
    look: ThemeStyle,
    animations: bool,
    shown: bool,
    expanded: bool,
    current: Box2,
    from: Box2,
    target: Box2,
    host: Box2,
    spring_at: Option<Instant>,
    fade_at: Instant,
    last_frame: Option<Instant>,
    card: MediaCard,
    wave_due: Option<Instant>,
    ring_due: Option<Instant>,
    keep_until: Option<Instant>,
    spots: Vec<(Rect, i32)>,
    down: Option<i32>,
    outside: Option<otb_widgets::OutsidePress>,
    requests: Vec<NowBarRequest>,
    geom_cache: GeometryCache,
    paint_cache: PaintCache,
    glyphs: GlyphPathCache,
    formats: Option<TextFormatCache>,
    painted: u64,
}

impl NowBar {
    pub fn new(comp: &WinComp, media: Option<Arc<MediaSessionService>>, audio: Option<Arc<otb_system::AudioService>>) -> WinResult<Self> {
        let mut surface = Surface::new(comp, "One TaskBar \u{b7} now bar", false, true)?;
        let queue: Queue = Queue::default();
        let sink = Queue::clone(&queue);
        let hwnd = surface.hwnd();
        surface.set_message_handler(Some(Box::new(move |msg, _w: WPARAM, l: LPARAM| match msg {
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE | FOLD => {
                // SAFETY: a press keeps reaching this window until it is let go (the seek drag).
                unsafe {
                    if msg == WM_LBUTTONDOWN {
                        windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd);
                    } else if msg == WM_LBUTTONUP {
                        let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
                    }
                }
                sink.borrow_mut().push((msg, l.0));
                Some(LRESULT(0))
            }
            _ => None,
        })));
        let now = Instant::now();
        Ok(Self {
            surface,
            queue,
            media_service: media,
            audio_service: audio,
            media_sub: None,
            audio_sub: None,
            media: MediaState::default(),
            device: String::new(),
            held: None,
            dock: None,
            last_dock: None,
            enabled: true,
            outlined: true,
            media_width: 220.0,
            waiting: 0,
            look: ThemeStyle::default(),
            animations: true,
            shown: false,
            expanded: false,
            current: Box2::default(),
            from: Box2::default(),
            target: Box2::default(),
            host: Box2::default(),
            spring_at: None,
            fade_at: now,
            last_frame: None,
            card: MediaCard::new(IDS),
            wave_due: None,
            ring_due: None,
            keep_until: None,
            spots: Vec::new(),
            down: None,
            outside: None,
            requests: Vec::new(),
            geom_cache: GeometryCache::new(16),
            paint_cache: PaintCache::new(16, 8),
            glyphs: GlyphPathCache::new(24),
            formats: None,
            painted: 0,
        })
    }

    /// `ShowNowBar`, `NowBarOutline`, `NowBarMediaWidth` (160 to 360), the look and whether motion runs. Without
    /// `ShowNowBar` it watches nothing.
    pub fn set_settings(&mut self, settings: &serde_json::Value, look: ThemeStyle, animations: bool) {
        let flag = |k: &str, d: bool| settings.get(k).and_then(serde_json::Value::as_bool).unwrap_or(d);
        self.enabled = flag("ShowNowBar", true);
        self.outlined = flag("NowBarOutline", true);
        self.media_width = settings.get("NowBarMediaWidth").and_then(serde_json::Value::as_f64).unwrap_or(220.0).clamp(160.0, 360.0) as f32;
        (self.look, self.animations) = (look, animations);
        self.watch();
    }

    /// The dock's line moved or the dock went away (`None`: concealed, a side or top dock, the Dex bar).
    pub fn set_dock(&mut self, dock: Option<NowBarDock>) {
        self.dock = dock;
        if dock.is_some() {
            self.last_dock = dock;
        }
        self.watch();
        if self.shown {
            self.refresh(Instant::now());
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.surface.hwnd()
    }

    pub fn painted(&self) -> u64 {
        self.painted
    }

    pub fn expanded(&self) -> bool {
        self.expanded
    }

    pub fn shown(&self) -> bool {
        self.shown
    }

    /// The folded capsule's right edge (monitor DIPs) when it shows on the line: the activity chips start after it.
    /// The activity chips waiting beside it: the capsule leaves them room and moves over.
    pub fn set_waiting(&mut self, waiting: usize) {
        if waiting != self.waiting {
            self.waiting = waiting;
            if self.shown {
                self.refresh(Instant::now());
            }
        }
    }

    /// The app whose track plays (its AppUserModelID, or an older player's executable), empty when nothing plays.
    pub fn playing_app(&self) -> &str {
        if self.media.active { &self.media.app_id } else { "" }
    }

    /// The playing track's title, empty when nothing plays or the player gave none.
    pub fn playing_title(&self) -> &str {
        if self.media.active { &self.media.title } else { "" }
    }

    /// The capsule on `monitor` in screen pixels while it shows there: where a minimising media window flies to.
    /// Where a playing window folds to on `monitor`: the capsule's place, also while it is hidden with the dock (from
    /// the dock's last line; the dock and the capsule come back as the window flies in).
    pub fn flight_target(&self, monitor: HMONITOR) -> Option<RECT> {
        let dock = self.dock.or(self.last_dock)?;
        if dock.monitor != monitor {
            return None;
        }
        let (capsule, _) = Self::boxes_on(dock, self.surface.scale(), self.media_width, self.waiting);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: an initialised info block.
        let _ = unsafe { GetMonitorInfoW(dock.monitor, &mut info) };
        let (s, m) = (self.surface.scale(), info.rcMonitor);
        let px = |v: f32| (v * s).round() as i32;
        Some(RECT { left: m.left + px(capsule.x), top: m.top + px(capsule.y), right: m.left + px(capsule.x + capsule.w), bottom: m.top + px(capsule.y + capsule.h) })
    }

    pub fn capsule_right(&self) -> Option<f32> {
        let (capsule, _) = self.boxes()?;
        self.shown.then_some(capsule.x + capsule.w)
    }

    pub fn take_requests(&mut self) -> Vec<NowBarRequest> {
        std::mem::take(&mut self.requests)
    }

    /// Previews: a sample track in place of the system's session.
    pub fn probe(&mut self, media: MediaState) {
        self.media_service = None;
        self.media_sub = None;
        self.media = media;
        self.refresh(Instant::now());
    }

    /// Previews: opens or folds the player as a press would.
    pub fn press_capsule(&mut self) {
        let open = !self.expanded;
        self.set_expanded(open);
    }

    fn waker(&self) -> otb_winrt::Waker {
        let target = self.surface.hwnd().0 as isize;
        Arc::new(move || {
            // SAFETY: a stale window only makes the post fail.
            let _ = unsafe { PostMessageW(Some(HWND(target as *mut _)), WM_NULL, WPARAM(0), LPARAM(0)) };
        })
    }

    /// Subscribed while the bar may show (enabled with a bottom dock line), nothing otherwise.
    fn watch(&mut self) {
        let wanted = self.enabled && self.dock.is_some();
        if !wanted {
            (self.media_sub, self.audio_sub) = (None, None);
            if self.shown {
                self.hide();
            }
            return;
        }
        if self.media_sub.is_none()
            && let Some(service) = &self.media_service
        {
            self.media_sub = Some(service.subscribe_with_wake(self.waker()));
        }
        if self.audio_sub.is_none()
            && let Some(service) = &self.audio_service
        {
            self.audio_sub = Some(service.subscribe_with_wake(self.waker()));
        }
    }

    /// How often the folded ring moves a pixel: the track's length over the ring's length in pixels, a second at
    /// least.
    fn ring_every(&self) -> Duration {
        let pixels = std::f64::consts::TAU * 16.5 * f64::from(self.surface.scale());
        Duration::from_secs_f64((self.media.duration / pixels).max(1.0))
    }

    fn hide(&mut self) {
        self.set_expanded(false);
        self.shown = false;
        self.surface.hide();
        (self.wave_due, self.ring_due, self.last_frame, self.spring_at) = (None, None, None, None);
    }

    /// The boxes for the dock's line now.
    fn boxes(&self) -> Option<(Box2, Box2)> {
        Some(Self::boxes_on(self.dock?, self.surface.scale(), self.media_width, self.waiting))
    }

    fn boxes_on(dock: NowBarDock, s: f32, media_width: f32, waiting: usize) -> (Box2, Box2) {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: an initialised info block.
        let _ = unsafe { GetMonitorInfoW(dock.monitor, &mut info) };
        let m = info.rcMonitor;
        fit((m.right - m.left) as f32 / s, (dock.start.left - m.left) as f32 / s, (dock.start.top - m.top) as f32 / s, media_width, waiting)
    }

    /// Shows, moves or hides the bar for the track now (`Refresh`).
    fn refresh(&mut self, now: Instant) {
        let mut media = self.media.clone();
        // A player between two tracks reports itself stopped for a moment: the capsule keeps its place 2.5 s.
        if media.active {
            self.held = Some((media.clone(), now));
            self.keep_until = None;
        } else if let Some((held, since)) = &self.held
            && self.shown
        {
            if now.duration_since(*since) < Duration::from_millis(2500) {
                let mut keep = held.clone();
                keep.playing = false;
                media = keep;
                self.keep_until = Some(*since + Duration::from_millis(2500));
            } else {
                self.held = None;
                self.keep_until = None;
            }
        }
        let wanted = self.enabled && media.active && self.dock.is_some();
        self.media = media;
        if !wanted {
            if self.shown {
                self.hide();
            }
            return;
        }
        let Some((capsule, open)) = self.boxes() else { return };
        if !self.shown {
            self.shown = true;
            self.current = capsule;
            (self.from, self.target) = (capsule, capsule);
            self.card.reset();
        }
        self.retarget(if self.expanded { open } else { capsule });
        self.wave_due = self.card.next_frame(&self.media, self.expanded);
        self.ring_due = (!self.expanded && self.media.playing && self.media.duration > 1.0).then(|| now + self.ring_every());
        self.last_frame.get_or_insert(now);
    }

    fn retarget(&mut self, to: Box2) {
        if to.near(&self.target) && (self.spring_at.is_some() || to.near(&self.current)) {
            return;
        }
        (self.from, self.target) = (self.current, to);
        self.spring_at = Some(Instant::now());
        if !self.animations {
            self.current = to;
        }
    }

    fn set_expanded(&mut self, value: bool) {
        if !self.shown || self.expanded == value {
            return;
        }
        self.expanded = value;
        self.fade_at = Instant::now();
        self.outside = value.then(|| {
            let mut r = RECT::default();
            // SAFETY: plain window read.
            let _ = unsafe { GetWindowRect(self.surface.hwnd(), &mut r) };
            otb_widgets::OutsidePress::start(self.surface.hwnd(), FOLD, r)
        });
        if value {
            self.card.reset();
        }
        if let Some((capsule, open)) = self.boxes() {
            self.retarget(if value { open } else { capsule });
        }
        self.wave_due = self.card.next_frame(&self.media, self.expanded);
        self.last_frame.get_or_insert_with(Instant::now);
    }

    pub fn animating(&self) -> bool {
        self.last_frame.is_some()
    }

    pub fn next_wake(&self) -> Option<Duration> {
        let now = Instant::now();
        [self.wave_due, self.ring_due, self.keep_until].into_iter().flatten().min().map(|t| t.saturating_duration_since(now))
    }

    /// The spring's step (critically damped, omega 36) and the cross-fade; true while it moves.
    fn step(&mut self, now: Instant) -> bool {
        let t = self.spring_at.map_or(10.0, |at| now.duration_since(at).as_secs_f64());
        let k = if self.animations { spring(t, OMEGA) } else { 1.0 };
        let settled = k > 0.998;
        let k = if settled { 1.0 } else { k as f32 };
        let lerp = |a: f32, b: f32| a + (b - a) * k;
        self.current = Box2 { x: lerp(self.from.x, self.target.x), y: lerp(self.from.y, self.target.y), w: lerp(self.from.w, self.target.w), h: lerp(self.from.h, self.target.h) };
        let fading = now.duration_since(self.fade_at).as_secs_f64() < 0.26;
        if settled {
            self.spring_at = None;
        }
        !settled || fading
    }

    /// Handles its presses, its sources and its motion, and paints what changed. Call each loop turn.
    pub fn frame(&mut self, comp: &mut WinComp, device: &GraphicsDevice) {
        let now = Instant::now();
        let mut repaint = false;
        let events = std::mem::take(&mut *self.queue.borrow_mut());
        let scale = self.surface.scale();
        for (message, l) in events {
            let at = Point::new((l & 0xFFFF) as i16 as f32 / scale + self.host.x, ((l >> 16) & 0xFFFF) as i16 as f32 / scale + self.host.y);
            repaint |= self.pointer(message, at);
        }
        let mut changed = false;
        if let Some(s) = self.media_sub.as_ref().and_then(|s| s.receiver().try_iter().last()) {
            changed |= s != self.media;
            self.media = s;
        }
        if let Some(s) = self.audio_sub.as_ref().and_then(|s| s.receiver().try_iter().last()) {
            changed |= s.device_name != self.device;
            self.device = s.device_name;
        }
        if changed || self.keep_until.is_some_and(|t| now >= t) {
            self.refresh(now);
            repaint = true;
        }
        if self.wave_due.is_some_and(|t| now >= t) {
            self.wave_due = self.card.next_frame(&self.media, self.expanded);
            repaint = true;
        }
        if self.ring_due.is_some_and(|t| now >= t) {
            self.ring_due = (!self.expanded && self.media.playing).then(|| now + self.ring_every());
            repaint = true;
        }
        if self.last_frame.is_some() {
            let moving = self.step(now);
            self.last_frame = moving.then_some(now);
            repaint = true;
        }
        if repaint && self.shown {
            let _ = self.paint(comp, device);
        }
    }

    /// A press: the capsule opens, the small keys run, the card's keys and seek act; a press outside folds.
    fn pointer(&mut self, message: u32, at: Point) -> bool {
        if message == FOLD {
            let mut r = RECT::default();
            // SAFETY: plain cursor and window reads.
            let (mut pt, _) = (windows::Win32::Foundation::POINT::default(), unsafe { GetWindowRect(self.surface.hwnd(), &mut r) });
            // SAFETY: as above.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt) };
            if !(pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom) {
                self.set_expanded(false);
            }
            return true;
        }
        if self.expanded
            && let Some(action) = self.card.pointer(message, at, &self.media)
        {
            if let Some(MediaAction::Command(command)) = action {
                self.send(command);
            }
            return true;
        }
        let hit = self.spots.iter().rev().find(|(r, _)| at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom).map(|(_, id)| *id);
        match message {
            WM_LBUTTONDOWN => {
                self.down = hit;
                true
            }
            WM_LBUTTONUP => {
                let was = self.down.take();
                if was.is_some() && was == hit {
                    self.pressed(hit.unwrap_or(0));
                }
                true
            }
            _ => false,
        }
    }

    fn send(&self, command: MediaCommand) {
        if let Some(service) = &self.media_service {
            service.send(command);
        }
    }

    fn pressed(&mut self, id: i32) {
        match id {
            CAPSULE => self.set_expanded(true),
            MINI_PREVIOUS => self.send(MediaCommand::Previous),
            MINI_PLAY => self.send(MediaCommand::PlayPause),
            MINI_NEXT => self.send(MediaCommand::Next),
            _ => match self.card.pressed(id, &self.media) {
                Some(MediaAction::Command(command)) => self.send(command),
                Some(MediaAction::Output) => {
                    self.set_expanded(false);
                    self.requests.push(NowBarRequest::Sound);
                }
                None => {}
            },
        }
    }

    /// The window over both outlines (and the one between); the glass and the content in it.
    fn paint(&mut self, comp: &mut WinComp, device: &GraphicsDevice) -> WinResult<()> {
        let Some((capsule, open)) = self.boxes() else { return Ok(()) };
        let Some(dock) = self.dock else { return Ok(()) };
        let s = self.surface.scale();
        let cur = self.current;
        let left = capsule.x.min(open.x).min(cur.x);
        let top = capsule.y.min(open.y).min(cur.y);
        let right = (capsule.x + capsule.w).max(open.x + open.w).max(cur.x + cur.w);
        let bottom = (capsule.y + capsule.h).max(open.y + open.h).max(cur.y + cur.h);
        let host = Box2 { x: (left * s).floor() / s, y: (top * s).floor() / s, w: (right * s).ceil() / s - (left * s).floor() / s, h: (bottom * s).ceil() / s - (top * s).floor() / s };
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: an initialised info block.
        let _ = unsafe { GetMonitorInfoW(dock.monitor, &mut info) };
        if host != self.host {
            self.host = host;
            self.surface.use_monitor_dpi(dock.monitor);
            self.surface.place(comp, info.rcMonitor.left + (host.x * s + 0.5) as i32, info.rcMonitor.top + (host.y * s + 0.5) as i32, (host.w * s + 0.5) as i32, (host.h * s + 0.5) as i32)?;
        }
        let shape = Rect::from_ltrb(cur.x - host.x, cur.y - host.y, cur.x - host.x + cur.w, cur.y - host.y + cur.h);
        let corner = RADIUS.min(cur.h / 2.0);
        self.surface.set_input_area(shape);
        if let Ok(path) = build_contour(shape, CornerShape::g2(corner)).to_d2d_geometry(device.d2d_factory())
            && let Ok(geometry) = path.cast::<ID2D1Geometry>()
        {
            let _ = self.surface.set_glass_outline(comp, device, &geometry);
        }
        // The bar's own glass: the cover's tone at 220, fading to 78 % of it; the 1 px outline.
        let tone = self.card.glass();
        let dark = self.look.dock_dark || !self.look.day;
        let outlined = self.outlined;
        let (factory, generation, write) = (device.d2d_factory(), device.generation(), device.write_factory());
        {
            let Self { surface, geom_cache, paint_cache, .. } = self;
            surface.draw_plate(comp, None, |ctx| {
                // SAFETY: the plate layer's context, scaled to DIPs.
                unsafe { ctx.Clear(Some(&to_d2d_color(Color::from_rgba8(0, 0, 0, 0)))) };
                let mut dc = DrawCtx { ctx, factory, geom_cache, paint_cache, generation };
                let c = |k: f32, a: f32| Color::new(f32::from(tone[0]) / 255.0 * k, f32::from(tone[1]) / 255.0 * k, f32::from(tone[2]) / 255.0 * k, a);
                if let Ok(glass) = otb_theme::build_linear_gradient_brush(ctx, &[(0.0, c(1.0, 220.0 / 255.0)), (1.0, c(0.78, 220.0 / 255.0))], (0.0, shape.top), (0.0, shape.bottom))
                    && let Ok(path) = build_contour(shape, CornerShape::g2(corner)).to_d2d_geometry(factory)
                {
                    // SAFETY: fills the outline on the live context.
                    unsafe { ctx.FillGeometry(&path, &glass, None) };
                }
                if outlined {
                    let line = if dark { Color::new(1.0, 1.0, 1.0, 0x66 as f32 / 255.0) } else { Color::new(0.0, 0.0, 0.0, 0x48 as f32 / 255.0) };
                    let inner = Rect::from_ltrb(shape.left + 0.5, shape.top + 0.5, shape.right - 0.5, shape.bottom - 0.5);
                    let _ = otb_theme::stroke_shape(&mut dc, inner, CornerShape::g2((corner - 0.5).max(0.0)), line, 1.0);
                }
            })?;
        }
        let since = Instant::now().duration_since(self.fade_at).as_secs_f64();
        let compact_fade = if self.expanded { 1.0 - smooth((since - 0.03) / 0.12) } else { smooth((since - 0.04) / 0.16) } as f32;
        let player_fade = if self.expanded { smooth((since - 0.02) / 0.2) } else { 1.0 - smooth(since / 0.12) } as f32;
        let span = open.h - capsule.h;
        let openness = if span > 1.0 { ((cur.h - capsule.h) / span).clamp(0.0, 1.0) } else if self.expanded { 1.0 } else { 0.0 };
        let media = self.media.clone();
        let device_name = self.device.clone();
        let look = self.look;
        let empty = HashMap::new();
        let Self { surface, geom_cache, paint_cache, glyphs, formats, spots, card, down, .. } = self;
        let formats = formats.get_or_insert_with(|| TextFormatCache::new(write));
        spots.clear();
        let pressed = *down;
        surface.draw(comp, |ctx| {
            // SAFETY: valid device context scaled to DIPs by `Surface::draw`.
            unsafe { ctx.Clear(Some(&to_d2d_color(Color::from_rgba8(0, 0, 0, 0)))) };
            let dc = DrawCtx { ctx, factory, geom_cache, paint_cache, generation };
            let mut p = Painter::new(dc, look, (host.w, host.h), write, formats, glyphs, spots, &empty);
            let _ = draw(&mut p, card, &media, &device_name, shape, corner, openness, compact_fade, player_fade, pressed);
        })?;
        self.surface.show(comp)?;
        self.painted += 1;
        Ok(())
    }
}

/// The capsule's content (the cover in its ring, two lines, the small keys) fading out as the player fades in.
#[allow(clippy::too_many_arguments)]
fn draw(p: &mut Painter<'_, '_>, card: &mut MediaCard, media: &MediaState, device: &str, shape: Rect, corner: f32, openness: f32, compact_fade: f32, player_fade: f32, pressed: Option<i32>) -> WinResult<()> {
    let light = Color::from_rgba8(0xF4, 0xF8, 0xF5, 0xFF);
    if player_fade < 1.0 || openness < 1.0 {
        card.draw_surface(p, shape, corner, media, (0.2 + 0.8 * openness) * 0.94)?;
    }
    if player_fade < 1.0 && compact_fade > 0.0 {
        p.faded(compact_fade, |p| {
            p.spot(CAPSULE, shape);
            let cy = shape.bottom - COMPACT / 2.0;
            let ringed = media.duration > 1.0;
            let round = shape.width() < 84.0;
            let cover_x = if round { (shape.left + shape.right) / 2.0 } else { shape.left + COMPACT / 2.0 };
            let left = cover_x - 14.0;
            let cover_r = if ringed { 12.0 } else { 16.0 };
            if ringed {
                // The track's progress as a ring about the cover, in its tone (dim while paused).
                let played = (crate::media_card::current_position(media) / media.duration).clamp(0.0, 1.0) as f32;
                let tone = card.tone();
                ring(p, Point::new(cover_x, cy), 16.5, played, Color::new(tone.r, tone.g, tone.b, if media.playing { 1.0 } else { 0.45 }))?;
            }
            card.draw_round_cover(p, media, Point::new(cover_x, cy), cover_r)?;
            if round {
                return Ok(());
            }
            let mut title = if media.title.is_empty() { otb_i18n::t("미디어") } else { media.title.clone() };
            if !media.title.is_empty() && !media.artist.is_empty() {
                title = format!("{title} • {}", media.artist);
            }
            p.label(&title, 11.5, 600, TextAlign::Leading, Rect::from_ltrb(left + 38.0, cy - 19.0, shape.right - 14.0, cy - 3.0), light)?;
            let middle = (left + 38.0 + shape.right - 14.0) / 2.0;
            let marks = [(MINI_PREVIOUS, "previous", 14.0), (MINI_PLAY, if media.playing { "pause" } else { "play" }, 15.0), (MINI_NEXT, "next", 14.0)];
            for (i, (id, glyph, size)) in marks.into_iter().enumerate() {
                let at = Point::new(middle + (i as f32 - 1.0) * 34.0, cy + 9.0);
                if at.x + 10.0 > shape.right - 8.0 {
                    break;
                }
                let alpha = if pressed == Some(id) { 0.55 } else { 0.95 };
                p.named(glyph, at, size, Color::new(light.r, light.g, light.b, alpha), None)?;
                p.spot(id, Rect::from_ltrb(at.x - 16.0, at.y - 11.0, at.x + 16.0, at.y + 12.0));
            }
            Ok(())
        })?;
    }
    if player_fade > 0.0 {
        p.faded(player_fade, |p| card.draw(p, shape, corner, media, device))?;
    }
    Ok(())
}

/// A ring of radius `r` (2.2 wide): its track faint, the played part from the top, clockwise.
fn ring(p: &mut Painter<'_, '_>, centre: Point, r: f32, played: f32, tint: Color) -> WinResult<()> {
    use windows::Win32::Graphics::Direct2D::Common::{D2D_SIZE_F, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN};
    use windows::Win32::Graphics::Direct2D::{D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_ELLIPSE, D2D1_SWEEP_DIRECTION_CLOCKWISE};
    let dc = &mut p.dc;
    let v = |x: f32, y: f32| windows_numerics::Vector2 { X: x, Y: y };
    let track = dc.paint_cache.brush(dc.ctx, dc.generation, Color::new(1.0, 1.0, 1.0, 0.18))?;
    // SAFETY: draws on the live context; the path is built and dropped here.
    unsafe {
        dc.ctx.DrawEllipse(&D2D1_ELLIPSE { point: v(centre.x, centre.y), radiusX: r, radiusY: r }, &track, 2.2, None);
        if played > 0.001 {
            let k = played.min(0.9995);
            let end = -std::f32::consts::FRAC_PI_2 + k * std::f32::consts::TAU;
            let path = dc.factory.CreatePathGeometry()?;
            let sink = path.Open()?;
            sink.BeginFigure(v(centre.x, centre.y - r), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: v(centre.x + r * end.cos(), centre.y + r * end.sin()),
                size: D2D_SIZE_F { width: r, height: r },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if k > 0.5 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            sink.Close()?;
            let brush = dc.paint_cache.brush(dc.ctx, dc.generation, tint)?;
            dc.ctx.DrawGeometry(&path, &brush, 2.2, None);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_capsule_sits_in_the_bottom_left_corner_and_the_player_above_it() {
        // 1440 wide, the start piece at 560, the dock's line at 900.
        let (capsule, open) = fit(1440.0, 560.0, 900.0, 220.0, 0);
        assert_eq!((capsule.w, capsule.h, capsule.y), (220.0, 44.0, 900.0));
        assert_eq!(capsule.x, 12.0, "12 in from the left, as the dock's gap");
        assert_eq!((open.w, open.h), (400.0, 130.0));
        assert!((open.y + open.h - (900.0 + 44.0)).abs() < 0.01, "its foot on the capsule's");
        assert_eq!(open.x, 12.0, "centred on the capsule as far as the screen's edge allows (12 in)");
        // Little room: a round.
        let (round, _) = fit(1440.0, 90.0, 900.0, 220.0, 0);
        // Two chips waiting: they come after the capsule, which stays in the corner.
        let (with, _) = fit(1440.0, 560.0, 900.0, 220.0, 2);
        assert_eq!((with.w, with.x), (220.0, 12.0));
        assert_eq!(round.w, 44.0);
        assert!(spring(0.2, OMEGA) > 0.99 && spring(0.0, OMEGA) == 0.0);
    }
}
