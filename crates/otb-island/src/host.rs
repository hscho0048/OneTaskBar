//! The island on screen (`Island.cpp` host and `IslandMac.cpp` pictures): a black shape at the top centre of the
//! primary monitor, the Mac style. This slice: the idle and compact pills, the media pill (cover place and the
//! playing bars), the volume, brightness and charge moments. The cards, activities, notices and the squircle style
//! come next.
//!
//! The window is only as large as the shapes it shows (the C++ host kept the biggest card's 380x200 at rest), and it
//! wakes only for motion, a moment's end, or the playing bars at 30 frames a second while they show.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use otb_core::{Color, Point, Rect};
use otb_gfx::{GraphicsDevice, Surface, WinComp};
use otb_system::audio::{AudioCommand, AudioState, AudioWorkerDriver};
use otb_theme::{CornerShape, DrawCtx, GeometryCache, GlyphPathCache, PaintCache, fill_shape, stroke_shape, to_d2d_color};
use otb_winrt::media_session::{MediaCommand, MediaState, MediaWorkerDriver, WinRtMediaBackend};
use otb_winrt::media_cover::CoverPixels;
use otb_winrt::service::Subscription;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::ID2D1Geometry;
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
use otb_widgets::text::{TextAlign, TextFormatCache, draw_text};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};
use windows::Win32::System::Power::{HPOWERNOTIFY, RegisterPowerSettingNotification, UnregisterPowerSettingNotification};
use windows::Win32::System::SystemServices::GUID_ACDC_POWER_SOURCE;
use windows::Win32::UI::WindowsAndMessaging::{DEVICE_NOTIFY_WINDOW_HANDLE, PostMessageW, WM_LBUTTONUP, WM_MOUSEWHEEL, WM_NULL, WM_POWERBROADCAST, WM_RBUTTONUP};
use otb_activity::recordings::{ActivityItem, ActivityKind};
use windows::core::{Interface, Result as WinResult};
use windows_numerics::Matrix3x2;

use crate::state::{Content, IslandState, Kind, Source, radius, satellite, smooth};

const BARS_FRAME: Duration = Duration::from_millis(33);
/// A press outside the open card (`kCollapseMessage`).
const COLLAPSE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 51;
const PBT_POWERSETTINGCHANGE: usize = 0x8013;
const SPEAKER: &str = "M3,9 L7,9 12,5 12,19 7,15 3,15 Z";
const NEAR_WAVE: &str = "M15.5,8 Q19.5,12 15.5,16";
const FAR_WAVE: &str = "M18.5,4.5 Q25,12 18.5,19.5";
const MUTE: &str = "M16,9 L22,15 M22,9 L16,15";
const BOLT: &str = "M14,1 L4,14 11,14 9,23 21,9 14,9 Z";

type AudioSub = Subscription<AudioState, AudioCommand, AudioWorkerDriver<otb_system::Win32AudioBackend>>;
type MediaSub = Subscription<MediaState, MediaCommand, MediaWorkerDriver<WinRtMediaBackend>>;
type Queue = Rc<RefCell<Vec<(u32, usize, isize)>>>;

/// The island's signals: the shared audio and media services (the owner's).
pub struct IslandServices {
    pub audio: Option<Arc<otb_system::audio::AudioService>>,
    pub media: Option<Arc<otb_winrt::media_session::MediaSessionService>>,
}

pub struct Island {
    surface: Surface,
    queue: Queue,
    monitor: HMONITOR,
    pub state: IslandState,
    audio: Option<AudioSub>,
    media_sub: Option<MediaSub>,
    media: MediaState,
    /// The first audio state is where things stand, not a change to show.
    audio_seen: Option<(u8, bool)>,
    power: Option<HPOWERNOTIFY>,
    on_ac: Option<bool>,
    /// The window's box in host DIPs (the part of the 380x200 host it covers now).
    placed: Rect,
    last_frame: Option<Instant>,
    bars_at: Option<Instant>,
    started: Instant,
    geom_cache: GeometryCache,
    paint_cache: PaintCache,
    glyphs: GlyphPathCache,
    formats: Option<TextFormatCache>,
    painted: u64,
    resizes: u64,
    media_service: Option<Arc<otb_winrt::media_session::MediaSessionService>>,
    /// The track's cover on the device: (the picture it was made from, the bitmap).
    cover: Option<(usize, windows::Win32::Graphics::Direct2D::ID2D1Bitmap)>,
    /// The pressable places of the last picture (host DIPs).
    spots: Vec<(Rect, Spot)>,
    /// While the card is open: a press anywhere outside it closes it (`OutsideHook`, on a thread of its own).
    outside: Option<otb_widgets::OutsidePress>,
    /// A synthetic track (previews): device and session events do not replace it.
    probe: bool,
    found: otb_activity::watch::Found,
    /// Timer and stopwatch instances dismissed from the card: (start mark, remaining or elapsed).
    hidden: [Option<(i64, i64)>; 2],
    /// While a running activity shows: when its time changes next.
    tick_at: Option<Instant>,
    /// The notice on the island, and those pressed open for the owner to bring forward.
    notice: Option<otb_winrt::notification_feed::NotificationItem>,
    opened: Vec<otb_winrt::notification_feed::NotificationItem>,
    /// The squircle card's output key was pressed: the owner opens the sound page.
    sound_asked: bool,
    /// The sound device's name (the squircle card shows it).
    device: String,
}

/// What a place on the card does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Spot {
    Output,
    Shuffle,
    Repeat,
    Open,
    Close,
    Stop,
    Head,
    Seek,
    Back,
    Play,
    Forward,
}

fn union(a: Rect, b: Rect) -> Rect {
    Rect::from_ltrb(a.left.min(b.left), a.top.min(b.top), a.right.max(b.right), a.bottom.max(b.bottom))
}

pub(crate) fn rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
}

impl Island {
    pub fn new(comp: &WinComp, monitor: HMONITOR, services: &IslandServices, animations: bool) -> WinResult<Self> {
        let mut surface = Surface::new(comp, "One TaskBar \u{b7} island", false, false)?;
        surface.set_dock_glass(false);
        let queue: Queue = Rc::default();
        let sink = Rc::clone(&queue);
        surface.set_message_handler(Some(Box::new(move |msg, w: WPARAM, l: LPARAM| match msg {
            WM_LBUTTONUP | WM_RBUTTONUP | WM_POWERBROADCAST | COLLAPSE | WM_MOUSEWHEEL => {
                sink.borrow_mut().push((msg, w.0, l.0));
                Some(LRESULT(if msg == WM_POWERBROADCAST { 1 } else { 0 }))
            }
            _ => None,
        })));
        let target = surface.hwnd().0 as isize;
        let waker: otb_winrt::Waker = Arc::new(move || {
            // SAFETY: a stale window only makes the post fail.
            let _ = unsafe { PostMessageW(Some(HWND(target as *mut _)), WM_NULL, WPARAM(0), LPARAM(0)) };
        });
        let audio = services.audio.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&waker)));
        let media_sub = services.media.as_ref().map(|s| s.subscribe_with_wake(Arc::clone(&waker)));
        // SAFETY: power source notices for this window; unregistered in `Drop`.
        let power = unsafe { RegisterPowerSettingNotification(surface.hwnd().into(), &GUID_ACDC_POWER_SOURCE, DEVICE_NOTIFY_WINDOW_HANDLE) }.ok();
        let mut island = Self {
            surface,
            queue,
            monitor,
            state: IslandState::new(animations),
            audio,
            media_sub,
            media: MediaState::default(),
            audio_seen: None,
            power,
            on_ac: None,
            placed: Rect::from_ltrb(0.0, 0.0, 0.0, 0.0),
            last_frame: None,
            bars_at: None,
            started: Instant::now(),
            geom_cache: GeometryCache::new(16),
            paint_cache: PaintCache::new(16, 8),
            glyphs: GlyphPathCache::new(16),
            formats: None,
            painted: 0,
            resizes: 0,
            media_service: services.media.clone(),
            cover: None,
            spots: Vec::new(),
            outside: None,
            probe: false,
            found: otb_activity::watch::Found::default(),
            hidden: [None; 2],
            tick_at: None,
            notice: None,
            opened: Vec::new(),
            sound_asked: false,
            device: String::new(),
        };
        island.read_signals(Instant::now());
        Ok(island)
    }

    pub fn show(&mut self, comp: &mut WinComp, device: &GraphicsDevice) -> WinResult<()> {
        self.surface.use_monitor_dpi(self.monitor);
        self.paint(comp, device)?;
        self.surface.show(comp)
    }

    /// Hidden (a full-screen app); the owner stops watching activities when nothing that shows them is visible.
    pub fn hide(&mut self) {
        self.surface.hide();
    }

    /// The Clock app's timer and stopwatch and a running recording, from the owner's watcher (shared with the
    /// dock's activity chips).
    pub fn set_activities(&mut self, found: otb_activity::watch::Found) {
        if found != self.found {
            self.found = found;
            self.follow_live(Instant::now());
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.surface.hwnd()
    }

    pub fn visible(&self) -> bool {
        self.surface.visible()
    }

    /// Something changed the state from outside (a test, the owner): step and paint from the next frame.
    pub fn wake(&mut self) {
        self.last_frame.get_or_insert(Instant::now());
    }

    /// How often the window changed size (twice per change at most).
    pub fn resizes(&self) -> u64 {
        self.resizes
    }

    pub fn painted(&self) -> u64 {
        self.painted
    }

    /// The playing bars move: a compact media pill (or its neighbour circle) while playing.
    fn bars(&self) -> bool {
        self.media.playing && self.surface.visible() && matches!(self.state.content.kind, Kind::Compact | Kind::Card) && self.state.content.source == Source::Media
    }

    /// A synthetic track in place of the playing one (`ProbeMedia`, previews and checks).
    #[doc(hidden)]
    pub fn probe_media(&mut self, media: MediaState) {
        self.probe = true;
        let live = media.active && !media.title.is_empty();
        self.media = media;
        self.state.set_live(if live { vec![Source::Media] } else { Vec::new() }, Instant::now());
        self.wake();
    }

    /// A new Windows notification in place of its popup for 7 s (`ShowNotice`); false while the island cannot take
    /// it (hidden, or its card open).
    /// The brightness a key just set (`ShowBrightness`): false while a card shows or the island is hidden, and the
    /// bar shows it instead.
    pub fn show_brightness(&mut self, percent: i32) -> bool {
        if !self.visible() {
            return false;
        }
        let shown = self.state.show_brightness(percent, Instant::now());
        self.wake();
        shown
    }

    pub fn show_notice(&mut self, item: otb_winrt::notification_feed::NotificationItem) -> bool {
        if !self.surface.visible() || !self.state.show_notice(Instant::now()) {
            return false;
        }
        self.notice = Some(item);
        self.wake();
        true
    }

    /// The squircle style (`SquircleIsland`): its cards drop below the top and its pill shows slivers.
    pub fn set_squircle(&mut self, squircle: bool) {
        if self.state.squircle != squircle {
            self.state.set_expanded(false, Instant::now());
            self.state.squircle = squircle;
            self.wake();
        }
    }

    /// The squircle card's output key was pressed since the last call.
    pub fn take_sound_request(&mut self) -> bool {
        std::mem::take(&mut self.sound_asked)
    }

    /// The window's DPI scale (for the owner's band).
    pub fn scale(&self) -> f32 {
        self.surface.scale()
    }

    /// The pointer over `shape` (host DIPs) now.
    fn pointer_on(&self, shape: Rect) -> bool {
        let mut at = windows::Win32::Foundation::POINT::default();
        let mut window = windows::Win32::Foundation::RECT::default();
        // SAFETY: plain cursor and window reads.
        let ok = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at).is_ok() && windows::Win32::UI::WindowsAndMessaging::GetWindowRect(self.surface.hwnd(), &mut window).is_ok() };
        let s = self.surface.scale();
        let (x, y) = ((at.x - window.left) as f32 / s + self.placed.left, (at.y - window.top) as f32 / s);
        ok && x >= shape.left && x < shape.right && y >= shape.top && y < shape.bottom
    }

    /// Notices pressed open: the owner brings their senders forward.
    pub fn take_opened(&mut self) -> Vec<otb_winrt::notification_feed::NotificationItem> {
        std::mem::take(&mut self.opened)
    }

    /// A press at `at` (host DIPs) (`Press`): a compact pill opens its card, a neighbour comes into the pill, the
    /// card's keys act on the session, anywhere else on the card folds it.
    pub fn press(&mut self, at: Point, now: Instant) {
        let inside = |r: Rect| at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom;
        match self.state.content.kind {
            Kind::Notice => {
                // The chevron at the top right folds it; anywhere else opens the sender.
                let to = self.state.to;
                let fold = at.x >= to.right - 40.0 && at.y < to.top + 28.0;
                let item = self.notice.take();
                self.state.present(self.state.resting(), None, now);
                self.state.set_live(self.state.sources(), now);
                if !fold && let Some(item) = item {
                    self.opened.push(item);
                }
            }
            Kind::Compact => {
                if let Some(side) = [-1, 1].into_iter().find(|side| self.state.squircle && self.state.sliver(*side).is_some_and(|r| at.x >= r.left - 2.0 && at.x < r.right + 2.0)) {
                    self.state.step_activity(side, now);
                } else if let Some(i) = (0..self.state.neighbours.len()).filter(|_| !self.state.squircle).find(|i| inside(satellite(self.state.to, *i, 1.0))) {
                    self.state.press_neighbour(i, now);
                } else if inside(self.state.to) {
                    self.state.set_expanded(true, now);
                }
            }
            Kind::Card => {
                let spot = self.spots.iter().rev().find(|(r, _)| inside(*r)).copied();
                let send = |command| {
                    if let Some(service) = &self.media_service {
                        service.send(command);
                    }
                };
                let kind = match self.state.content.source {
                    Source::Recording => Some(ActivityKind::Recording),
                    Source::Timer => Some(ActivityKind::Timer),
                    Source::Stopwatch => Some(ActivityKind::Stopwatch),
                    _ => None,
                };
                match spot {
                    Some((_, Spot::Open)) => {
                        self.state.set_expanded(false, now);
                        open_clock();
                    }
                    Some((_, Spot::Close)) => {
                        let c = &self.found.clock;
                        match kind {
                            Some(ActivityKind::Timer) => self.hidden[0] = Some((c.timer_start_100ns, c.remaining_100ns)),
                            Some(ActivityKind::Stopwatch) => self.hidden[1] = Some((c.watch_start_100ns, c.elapsed_100ns)),
                            _ => {}
                        }
                        self.follow_live(now);
                    }
                    Some((_, Spot::Stop)) => {
                        self.state.set_expanded(false, now);
                        stop_recording(self.found.recording.as_ref().map(|r| r.0.as_str()).unwrap_or_default());
                    }
                    Some((_, Spot::Play)) => send(MediaCommand::PlayPause),
                    Some((_, Spot::Shuffle)) => send(MediaCommand::ToggleShuffle),
                    Some((_, Spot::Repeat)) => send(MediaCommand::CycleRepeat),
                    Some((_, Spot::Output)) => {
                        // The sound page (`openSound`): the owner opens it.
                        self.state.set_expanded(false, now);
                        self.sound_asked = true;
                    }
                    Some((r, Spot::Seek)) if self.media.can_seek && self.media.duration > 0.0 => {
                        let k = ((at.x - r.left) / (r.right - r.left)).clamp(0.0, 1.0) as f64;
                        send(MediaCommand::SeekSeconds(k * self.media.duration));
                    }
                    Some((_, which @ (Spot::Back | Spot::Forward))) => {
                        let forward = which == Spot::Forward;
                        // The squircle card has previous and next keys, as the phone's.
                        if self.state.squircle || skips_track(&self.media) {
                            send(if forward { MediaCommand::Next } else { MediaCommand::Previous });
                        } else {
                            let to = (current_position(&self.media) + if forward { 10.0 } else { -10.0 }).clamp(0.0, self.media.duration);
                            send(MediaCommand::SeekSeconds(to));
                        }
                    }
                    Some((_, Spot::Seek)) => {}
                    Some((_, Spot::Head)) | None => self.state.set_expanded(false, now),
                }
            }
            _ => {}
        }
        self.wake();
    }

    /// The outside-press hook lives exactly while the card is open.
    fn follow_card(&mut self) {
        let open = self.state.content.kind == Kind::Card;
        if open && self.outside.is_none() {
            let r = self.card_screen_rect();
            let area = windows::Win32::Foundation::RECT { left: r.left as i32, top: r.top as i32, right: r.right as i32, bottom: r.bottom as i32 };
            self.outside = Some(otb_widgets::OutsidePress::start(self.surface.hwnd(), COLLAPSE, area));
        } else if !open {
            self.outside = None;
        }
    }

    /// The opened card on screen (physical pixels).
    fn card_screen_rect(&self) -> Rect {
        let mut window = windows::Win32::Foundation::RECT::default();
        // SAFETY: plain window read.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(self.surface.hwnd(), &mut window) };
        let s = self.surface.scale();
        let to = self.state.to;
        let x = |dip: f32| window.left as f32 + (dip - self.placed.left) * s;
        Rect::from_ltrb(x(to.left), window.top as f32 + to.top * s, x(to.right), window.top as f32 + to.bottom * s)
    }

    pub fn animating(&self) -> bool {
        self.last_frame.is_some()
    }

    pub fn next_wake(&self) -> Option<Duration> {
        let now = Instant::now();
        [self.state.deadline(), self.bars_at, self.tick_at].into_iter().flatten().min().map(|due| due.saturating_duration_since(now))
    }

    /// New audio, media and power states: moments and the live sources.
    fn read_signals(&mut self, now: Instant) {
        if let Some(latest) = self.audio.as_ref().and_then(|s| s.receiver().try_iter().last())
            && latest.available
        {
            self.device = latest.device_name.clone();
            let seen = (latest.volume, latest.muted);
            if self.audio_seen.is_some_and(|before| before != seen) {
                self.state.show_volume(i32::from(latest.volume), latest.muted, now);
                self.last_frame.get_or_insert(now);
            }
            self.audio_seen = Some(seen);
        }
        if let Some(latest) = self.media_sub.as_ref().and_then(|s| s.receiver().try_iter().last())
            && latest != self.media
            && !self.probe
        {
            let live = latest.active && !latest.title.is_empty();
            let was = self.media.active && !self.media.title.is_empty();
            self.media = latest;
            if live != was {
                self.follow_live(now);
            }
        }
    }

    /// The activities showing now: the watcher's, less those dismissed.
    fn activities(&self) -> Vec<ActivityItem> {
        let clock = &self.found.clock;
        otb_activity::watch::items(&self.found, otb_activity::watch::now_100ns())
            .into_iter()
            .filter(|i| match i.kind {
                ActivityKind::Timer => self.hidden[0] != Some((clock.timer_start_100ns, clock.remaining_100ns)),
                ActivityKind::Stopwatch => self.hidden[1] != Some((clock.watch_start_100ns, clock.elapsed_100ns)),
                _ => true,
            })
            .collect()
    }

    /// The live sources changed: the resting island follows.
    fn follow_live(&mut self, now: Instant) {
        let mut live: Vec<Source> = self
            .activities()
            .iter()
            .map(|i| match i.kind {
                ActivityKind::Recording => Source::Recording,
                ActivityKind::Timer => Source::Timer,
                _ => Source::Stopwatch,
            })
            .collect();
        if self.media.active && !self.media.title.is_empty() {
            live.push(Source::Media);
        }
        self.state.set_live(live, now);
        self.wake();
    }

    /// A running activity in the pill, the card or a neighbour: its time moves (twice a second, ten times for an
    /// open stopwatch card).
    fn ticking(&self) -> Option<Duration> {
        let shows = |source: Source| {
            (matches!(self.state.content.kind, Kind::Compact | Kind::Card) && self.state.content.source == source)
                || (self.state.content.kind == Kind::Compact && self.state.neighbours.contains(&source))
        };
        let running = self.activities().iter().any(|i| {
            i.running && shows(match i.kind {
                ActivityKind::Recording => Source::Recording,
                ActivityKind::Timer => Source::Timer,
                _ => Source::Stopwatch,
            })
        });
        let fast = self.state.content.kind == Kind::Card && self.state.content.source == Source::Stopwatch;
        (running && self.surface.visible()).then_some(Duration::from_millis(if fast { 100 } else { 500 }))
    }

    /// Handles its messages, signals and motion, and paints what changed. Call each loop turn.
    pub fn frame(&mut self, comp: &mut WinComp, device: &GraphicsDevice) {
        let now = Instant::now();
        let events = std::mem::take(&mut *self.queue.borrow_mut());
        for (message, w, l) in events {
            match message {
                WM_POWERBROADCAST if w == PBT_POWERSETTINGCHANGE => {
                    // SAFETY: for this notice lParam points to a POWERBROADCAST_SETTING with at least a DWORD.
                    let ac = unsafe {
                        let setting = &*(l as *const windows::Win32::System::Power::POWERBROADCAST_SETTING);
                        setting.PowerSetting == GUID_ACDC_POWER_SOURCE && setting.DataLength >= 4 && *(setting.Data.as_ptr() as *const u32) == 0
                    };
                    // The first notice only reports the source; a change to AC after it is a plug-in.
                    if self.on_ac == Some(false) && ac {
                        let (level, _) = otb_widgets::battery_pill::system_battery_level();
                        self.state.show_charge(level.unwrap_or(-1), now);
                        self.last_frame.get_or_insert(now);
                    }
                    self.on_ac = Some(ac);
                }
                // The Clock app's timer and stopwatch, from the island itself.
                WM_RBUTTONUP => {
                    self.state.set_expanded(false, now);
                    open_clock();
                }
                // The wheel on a pill steps between its activities (`Step_`).
                WM_MOUSEWHEEL if self.state.content.kind == Kind::Compact => {
                    let delta = ((w >> 16) & 0xFFFF) as u16 as i16;
                    self.state.step_activity(if delta > 0 { -1 } else { 1 }, now);
                    self.wake();
                }
                COLLAPSE => {
                    self.state.set_expanded(false, now);
                    self.last_frame.get_or_insert(now);
                }
                WM_LBUTTONUP => {
                    let at = self.host_point((l & 0xFFFF) as i16 as i32, ((l >> 16) & 0xFFFF) as i16 as i32);
                    self.press(at, now);
                }
                _ => {}
            }
        }
        self.read_signals(now);
        self.follow_card();
        if self.state.deadline().is_some_and(|at| now >= at) {
            // The pointer on a notice keeps it.
            let on = self.pointer_on(self.state.to);
            self.state.expire(now, on);
            self.last_frame.get_or_insert(now);
        }
        let mut repaint = false;
        if let Some(last) = self.last_frame {
            // The owner's frame pacer keeps this to one step per display frame (60, 120, 144 Hz alike).
            let moving = self.state.step(now.duration_since(last).as_secs_f64());
            self.last_frame = moving.then_some(now);
            repaint = true;
        }
        // A running activity's time: drawn as it changes, and a timer that ran out leaves.
        match self.ticking() {
            Some(every) => {
                if self.tick_at.is_none_or(|at| now >= at) {
                    if self.tick_at.is_some() {
                        let showing = self.activities().len();
                        if showing != self.state.sources().iter().filter(|s| **s != Source::Media).count() {
                            self.follow_live(now);
                        }
                        repaint = true;
                    }
                    self.tick_at = Some(now + every);
                }
            }
            None => self.tick_at = None,
        }
        if self.bars() {
            if self.bars_at.is_none_or(|at| now >= at) {
                self.bars_at = Some(now + BARS_FRAME);
                repaint = true;
            }
        } else {
            self.bars_at = None;
        }
        if repaint && self.surface.visible() {
            let _ = self.paint(comp, device);
        }
    }

    /// The window over the part of the host the shapes take: from the shape it leaves to the one it goes to.
    fn place(&mut self, comp: &mut WinComp) -> WinResult<()> {
        // The window changes size twice per change at most: grown when the shape sets off (to cover where it comes
        // from, where it goes and the spring's overshoot), shrunk to the target once it settled. Never in between.
        let s = &self.state;
        let settled = self.last_frame.is_none();
        let (area, margin) = if settled { (s.covered(s.to), 2.0) } else { (s.covered(union(s.from, s.to)), 8.0) };
        let wanted = Rect::from_ltrb(area.left.floor() - margin, 0.0, area.right.ceil() + margin, area.bottom.ceil() + margin);
        let inside = !settled && wanted.left >= self.placed.left && wanted.right <= self.placed.right && wanted.bottom <= self.placed.bottom;
        if wanted == self.placed || inside {
            return Ok(());
        }
        self.placed = wanted;
        self.resizes += 1;
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: an initialised info block.
        let _ = unsafe { GetMonitorInfoW(self.monitor, &mut info) };
        let scale = self.surface.scale();
        let host_left = info.rcMonitor.left + ((info.rcMonitor.right - info.rcMonitor.left) as f32 - crate::state::HOST_WIDTH * scale) as i32 / 2;
        let px = |dip: f32| (dip * scale).round() as i32;
        self.surface.place(comp, host_left + px(wanted.left), info.rcMonitor.top, px(wanted.right - wanted.left), px(wanted.bottom))
    }

    fn paint(&mut self, comp: &mut WinComp, device: &GraphicsDevice) -> WinResult<()> {
        self.place(comp)?;
        let offset = self.placed;
        let input = self.state.covered(self.state.current);
        self.surface.set_input_area(Rect::from_ltrb(input.left - offset.left, input.top, input.right - offset.left, input.bottom));
        let (factory, generation, write) = (device.d2d_factory(), device.generation(), device.write_factory());
        let scale = self.surface.scale();
        let elapsed = self.started.elapsed().as_secs_f64();
        let activities = self.activities();
        let (state, media) = (&self.state, &self.media);
        let Self { surface, geom_cache, paint_cache, glyphs, formats, cover, spots, notice, device, .. } = self;
        let device = device.as_str();
        let formats = formats.get_or_insert_with(|| TextFormatCache::new(write));
        let mut text = Text { write, formats };
        spots.clear();
        surface.draw(comp, |ctx| {
            // SAFETY: valid device context scaled to DIPs by `Surface::draw`; moved into host coordinates.
            unsafe {
                ctx.Clear(Some(&to_d2d_color(Color::from_rgba8(0, 0, 0, 0))));
                let mut before = Matrix3x2::identity();
                ctx.GetTransform(&mut before);
                ctx.SetTransform(&(Matrix3x2::translation(-offset.left, 0.0) * before));
            }
            // The cover on this device, made once per picture.
            let key = media.cover.as_ref().map_or(0, |c| std::sync::Arc::as_ptr(&c.0) as usize);
            if cover.as_ref().map(|c| c.0) != Some(key) {
                *cover = media.cover.as_ref().and_then(|c| cover_bitmap(ctx, &c.0)).map(|b| (key, b));
            }
            let mut dc = DrawCtx { ctx, factory, geom_cache, paint_cache, generation };
            let mut kit = Kit { glyphs, text: &mut text, cover: cover.as_ref().map(|c| &c.1), spots, activities: &activities, notice: notice.as_ref(), device };
            // ponytail: a failed draw keeps the last picture; the next change paints again.
            let _ = draw(&mut dc, &mut kit, state, media, scale, elapsed);
        })?;
        self.painted += 1;
        Ok(())
    }

    /// Where a press lands on the island, in host DIPs (for the next slice's presses).
    pub fn host_point(&self, x: i32, y: i32) -> Point {
        let scale = self.surface.scale();
        Point::new(x as f32 / scale + self.placed.left, y as f32 / scale)
    }
}

impl Drop for Island {
    fn drop(&mut self) {
        if let Some(power) = self.power.take() {
            // SAFETY: unregisters the notice made in `new`.
            let _ = unsafe { UnregisterPowerSettingNotification(power) };
        }
    }
}

/// One SVG glyph in a 24 box centred on `at`, `size` across: stroked at 1.8, or filled.
pub(crate) fn glyph(dc: &mut DrawCtx<'_>, glyphs: &mut GlyphPathCache, svg: &'static str, at: Point, size: f32, colour: Color, fill: bool) -> WinResult<()> {
    let geometry: ID2D1Geometry = glyphs.get_or_build_for(dc.factory, dc.generation, svg)?.cast()?;
    let brush = dc.paint_cache.brush(dc.ctx, dc.generation, colour)?;
    let k = size / 24.0;
    let local = Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: at.x - size / 2.0, M32: at.y - size / 2.0 };
    // SAFETY: draws on the live context; the transform is restored.
    unsafe {
        let mut before = Matrix3x2::identity();
        dc.ctx.GetTransform(&mut before);
        dc.ctx.SetTransform(&(local * before));
        if fill {
            dc.ctx.FillGeometry(&geometry, &brush, None);
        } else {
            dc.ctx.DrawGeometry(&geometry, &brush, 1.8, None);
        }
        dc.ctx.SetTransform(&before);
    }
    Ok(())
}

fn shape_of(kind: Kind, box_: Rect) -> CornerShape {
    match kind {
        // A card's corners are continuous; the pills stay capsules.
        Kind::Card | Kind::Notice => CornerShape::g2(radius(kind, box_)),
        _ => CornerShape::Pill,
    }
}

/// The black island and what it shows (`Render`, `DrawCompact`, `DrawLevel`).
/// What the pictures draw with: glyphs, words, the cover, and where the presses go.
pub(crate) struct Kit<'a, 'b> {
    pub(crate) glyphs: &'a mut GlyphPathCache,
    pub(crate) text: &'a mut Text<'b>,
    pub(crate) cover: Option<&'a windows::Win32::Graphics::Direct2D::ID2D1Bitmap>,
    pub(crate) spots: &'a mut Vec<(Rect, Spot)>,
    pub(crate) activities: &'a [ActivityItem],
    pub(crate) notice: Option<&'a otb_winrt::notification_feed::NotificationItem>,
    pub(crate) device: &'a str,
}

/// DirectWrite for the island's words.
pub(crate) struct Text<'a> {
    pub(crate) write: &'a IDWriteFactory,
    pub(crate) formats: &'a mut TextFormatCache,
}

fn draw(dc: &mut DrawCtx<'_>, kit: &mut Kit<'_, '_>, state: &IslandState, media: &MediaState, scale: f32, elapsed: f64) -> WinResult<()> {
    if state.squircle {
        return crate::squircle::draw(dc, kit, state, media, scale, elapsed);
    }
    let black = Color::from_rgba8(0, 0, 0, 255);
    let edge = Color::new(0.0, 0.0, 0.0, 0.34);
    let content = state.content;
    if content.kind == Kind::Compact {
        let grown = smooth(state.neighbour_age / 0.3);
        for i in 0..state.neighbours.len() {
            let circle = satellite(state.current, i, grown);
            fill_shape(dc, circle, CornerShape::Circle, black)?;
            stroke_shape(dc, circle, CornerShape::Circle, edge, 1.0 / scale.max(1.0))?;
            draw_satellite(dc, kit, circle, state.neighbours[i], smooth((state.neighbour_age - 0.12) / 0.22))?;
        }
    }
    let shape = shape_of(content.kind, state.current);
    fill_shape(dc, state.current, shape, black)?;
    stroke_shape(dc, state.current, shape, edge, 1.0 / scale.max(1.0))?;
    if content.kind == Kind::Idle {
        return Ok(());
    }
    // The content waits until the shape is most of the way there, then comes in out of a blur (`Soft`).
    let shown = smooth((state.content_age - 0.1) / 0.24);
    if shown <= 0.0 {
        return Ok(());
    }
    // Laid out at the settled size, so the words do not slide while the shape springs; clipped to the shape now.
    let box_ = state.to;
    let mask: ID2D1Geometry = dc.geom_cache.get_or_build(dc.factory, state.current, shape)?;
    soft(dc, (1.0 - shown) * 6.0, shown, &mask, state.current, &mut |dc| match content.kind {
        Kind::Compact if content.source == Source::Media => draw_media_pill(dc, kit, box_, media, elapsed),
        Kind::Volume | Kind::Charge => draw_level(dc, kit.glyphs, kit.text, box_, &content, state.level_shown, elapsed),
        Kind::Card if content.source == Source::Media => draw_media_card(dc, kit, box_, media, elapsed),
        Kind::Notice => draw_notice(dc, kit, box_),
        Kind::Compact => draw_activity_pill(dc, kit, box_, content.source),
        Kind::Card => draw_activity_card(dc, kit, box_, content.source),
        _ => Ok(()),
    })
}

/// Draws `body` inside `clip` (an origin geometry placed at `at`) at `opacity`, blurred by `blur` DIPs while that is
/// more than a hair (`island::Soft`): recorded into a command list only then, so a settled picture costs nothing.
pub(crate) fn soft(dc: &mut DrawCtx<'_>, blur: f32, opacity: f32, clip: &ID2D1Geometry, at: Rect, body: &mut dyn FnMut(&mut DrawCtx<'_>) -> WinResult<()>) -> WinResult<()> {
    use windows::Win32::Graphics::Direct2D::Common::D2D1_COMPOSITE_MODE_SOURCE_OVER;
    use windows::Win32::Graphics::Direct2D::{CLSID_D2D1GaussianBlur, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_PROPERTY_TYPE_FLOAT};
    let layered = |dc: &mut DrawCtx<'_>, body: &mut dyn FnMut(&mut DrawCtx<'_>) -> WinResult<()>| -> WinResult<()> {
        let params = windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS1 {
            contentBounds: rect(at),
            geometricMask: std::mem::ManuallyDrop::new(Some(clip.clone())),
            maskAntialiasMode: windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::translation(at.left, at.top),
            opacity,
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: windows::Win32::Graphics::Direct2D::D2D1_LAYER_OPTIONS1_NONE,
        };
        // SAFETY: the layer is popped below on the same context.
        unsafe { dc.ctx.PushLayer(&params, None) };
        let out = body(dc);
        // SAFETY: pops the layer pushed above.
        unsafe { dc.ctx.PopLayer() };
        drop(std::mem::ManuallyDrop::into_inner(params.geometricMask));
        out
    };
    if blur < 0.25 {
        return layered(dc, body);
    }
    // Recorded without the surface's atlas offset, then the blurred picture is put at that offset.
    // SAFETY: the context's target and transform are restored before returning; the list and effect are local.
    unsafe {
        let mut before = Matrix3x2::identity();
        dc.ctx.GetTransform(&mut before);
        let target = dc.ctx.GetTarget()?;
        let list = dc.ctx.CreateCommandList()?;
        dc.ctx.SetTarget(&list);
        dc.ctx.SetTransform(&Matrix3x2 { M31: 0.0, M32: 0.0, ..before });
        let out = layered(dc, body);
        dc.ctx.SetTarget(&target);
        list.Close()?;
        let effect = dc.ctx.CreateEffect(&CLSID_D2D1GaussianBlur)?;
        let deviation = blur * before.M11;
        effect.SetValue(0, D2D1_PROPERTY_TYPE_FLOAT, std::slice::from_raw_parts((&deviation as *const f32).cast::<u8>(), 4))?;
        effect.SetInput(0, &list, true);
        dc.ctx.SetTransform(&Matrix3x2::translation(before.M31, before.M32));
        dc.ctx.DrawImage(&effect.GetOutput()?, None, None, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_COMPOSITE_MODE_SOURCE_OVER);
        dc.ctx.SetTransform(&before);
        out
    }
}

/// The cover on the device (premultiplied BGRA, 96 DPI).
fn cover_bitmap(ctx: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext, cover: &CoverPixels) -> Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap> {
    use windows::Win32::Graphics::Direct2D::Common::{D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT};
    use windows::Win32::Graphics::Direct2D::D2D1_BITMAP_PROPERTIES1;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    // SAFETY: `pixels` holds width*height premultiplied BGRA pixels, stride width*4.
    unsafe { ctx.CreateBitmap(D2D_SIZE_U { width: cover.width, height: cover.height }, Some(cover.pixels.as_ptr().cast()), cover.width * 4, &props) }.ok().and_then(|b| b.cast().ok())
}

/// The cover filling `box_` (cut at its sides when it is not that shape), its corners `radius`; its grey place
/// without one (`Art`).
fn art(dc: &mut DrawCtx<'_>, cover: Option<&windows::Win32::Graphics::Direct2D::ID2D1Bitmap>, box_: Rect, radius: f32) -> WinResult<()> {
    let Some(bitmap) = cover else {
        return fill_round(dc, box_, radius, Color::from_rgba8(0x3A, 0x3F, 0x4A, 255));
    };
    // SAFETY: a bitmap brush over the cover on the live context.
    unsafe {
        let size = bitmap.GetSize();
        let (w, h) = (box_.right - box_.left, box_.bottom - box_.top);
        let k = (w / size.width).max(h / size.height);
        let brush = dc.ctx.CreateBitmapBrush(bitmap, None, None)?;
        brush.SetTransform(&(Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: box_.left + (w - size.width * k) / 2.0, M32: box_.top + (h - size.height * k) / 2.0 }));
        let rounded = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT { rect: rect(box_), radiusX: radius, radiusY: radius };
        dc.ctx.FillRoundedRectangle(&rounded, &brush);
    }
    Ok(())
}

/// Seconds into the track now: where the session last said, plus the time since while playing (`Current`).
pub(crate) fn current_position(media: &MediaState) -> f64 {
    if !media.playing || media.sampled_100ns == 0 {
        return media.position;
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0i64, |d| (d.as_nanos() / 100) as i64 + 116_444_736_000_000_000);
    (media.position + (now - media.sampled_100ns) as f64 / 1e7).clamp(0.0, media.duration.max(media.position))
}

/// Music apps change tracks; browsers and video apps jump ten seconds (`SkipsTrack`).
fn skips_track(media: &MediaState) -> bool {
    let app = media.app_id.to_lowercase();
    let video = ["chrome", "msedge", "browser", "firefox", "whale", "brave", "opera", "netflix", "youtube"].iter().any(|v| app.contains(v));
    !video || !media.can_seek
}

/// "m:ss", or "h:mm:ss" past an hour.
pub(crate) fn clock(seconds: f64) -> String {
    let total = (seconds + 0.5).max(0.0) as u64;
    if total >= 3600 { format!("{}:{:02}:{:02}", total / 3600, total / 60 % 60, total % 60) } else { format!("{}:{:02}", total / 60, total % 60) }
}

/// The media card (`DrawMediaCard`), drawn on its 240-wide design and scaled to the card: cover, title and artist,
/// the bars, the elapsed and remaining time with the seek bar, and back, play or pause, forward.
fn draw_media_card(dc: &mut DrawCtx<'_>, kit: &mut Kit<'_, '_>, shape: Rect, media: &MediaState, elapsed: f64) -> WinResult<()> {
    let (x, y) = (shape.left, shape.top);
    let k = (shape.right - shape.left) / (crate::state::CARD_WIDTH / 1.5);
    let right = x + (shape.right - shape.left) / k;
    let white = |a: f32| Color::new(1.0, 1.0, 1.0, a);
    let mut before = Matrix3x2::identity();
    // SAFETY: the transform is restored at the end.
    unsafe {
        dc.ctx.GetTransform(&mut before);
        dc.ctx.SetTransform(&(Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: x * (1.0 - k), M32: y * (1.0 - k) } * before));
    }
    let first = kit.spots.len();
    let out = (|| -> WinResult<()> {
        art(dc, kit.cover, Rect::from_ltrb(x + 13.0, y + 22.0, x + 55.0, y + 50.0), 5.0)?;
        // ponytail: titles too wide are cut; the running marquee comes with the squircle style.
        let bold = kit.text.formats.message(kit.text.write, 12.0, 700, TextAlign::Leading, false)?;
        draw_text(dc.ctx, dc.paint_cache, dc.generation, &media.title, &bold, Rect::from_ltrb(x + 63.0, y + 22.0, x + 196.0, y + 38.0), white(1.0))?;
        let normal = kit.text.formats.message(kit.text.write, 11.5, 400, TextAlign::Leading, false)?;
        draw_text(dc.ctx, dc.paint_cache, dc.generation, &media.artist, &normal, Rect::from_ltrb(x + 63.0, y + 38.0, x + 196.0, y + 54.0), white(0.55))?;
        draw_bars(dc, Point::new(x + 215.0, y + 34.0), 14.0, white(0.85), media.playing, elapsed)?;
        kit.spots.push((Rect::from_ltrb(x, y, right, y + 60.0), Spot::Head));
        // Elapsed, the thick bar, what is left.
        let (at, length) = (current_position(media), media.duration);
        let small = kit.text.formats.message(kit.text.write, 10.0, 600, TextAlign::Leading, false)?;
        draw_text(dc.ctx, dc.paint_cache, dc.generation, &clock(at), &small, Rect::from_ltrb(x + 13.0, y + 64.0, x + 42.0, y + 80.0), white(0.5))?;
        if length > 0.0 {
            let trailing = kit.text.formats.message(kit.text.write, 10.0, 600, TextAlign::Trailing, false)?;
            draw_text(dc.ctx, dc.paint_cache, dc.generation, &format!("\u{2212}{}", clock(length - at)), &trailing, Rect::from_ltrb(x + 195.0, y + 64.0, right - 13.0, y + 80.0), white(0.5))?;
        }
        let track = Rect::from_ltrb(x + 43.0, y + 68.5, x + 192.0, y + 75.5);
        fill_shape(dc, track, CornerShape::Pill, white(0.18))?;
        if length > 0.0 {
            let done = (at / length).clamp(0.0, 1.0) as f32;
            fill_round(dc, Rect::from_ltrb(track.left, track.top, track.left + ((track.right - track.left) * done).max(7.0), track.bottom), 3.5, white(0.75))?;
        }
        kit.spots.push((Rect::from_ltrb(track.left, track.top - 7.0, track.right, track.bottom + 7.0), Spot::Seek));
        // Back, play or pause, forward: the track in a music app, ten seconds in a browser or video app.
        let row = y + 103.0;
        let tracks = skips_track(media);
        for (cx, forward) in [(x + 58.0, false), (x + 182.0, true)] {
            if tracks {
                let (head, bar) = if forward { ("M6,5 L16,12 6,19 Z", "M18,5 L18,19") } else { ("M18,5 L8,12 18,19 Z", "M6,5 L6,19") };
                glyph(dc, kit.glyphs, head, Point::new(cx, row), 20.0, white(1.0), true)?;
                glyph(dc, kit.glyphs, bar, Point::new(cx, row), 20.0, white(1.0), false)?;
            } else {
                let svg = if forward { "M12,2.5 A9.5,9.5 0 1 1 4.2,6.6 M16.5,2.5 L10.5,-1.5 10.5,6.5 Z" } else { "M12,2.5 A9.5,9.5 0 1 0 19.8,6.6 M7.5,2.5 L13.5,-1.5 13.5,6.5 Z" };
                glyph(dc, kit.glyphs, svg, Point::new(cx, row), 24.0, white(1.0), false)?;
                let ten = kit.text.formats.message(kit.text.write, 8.5, 700, TextAlign::Center, false)?;
                draw_text(dc.ctx, dc.paint_cache, dc.generation, "10", &ten, Rect::from_ltrb(cx - 9.0, row - 5.0, cx + 9.0, row + 7.0), white(1.0))?;
            }
        }
        if media.playing {
            fill_round(dc, Rect::from_ltrb(x + 113.0, row - 11.0, x + 118.5, row + 11.0), 1.5, white(1.0))?;
            fill_round(dc, Rect::from_ltrb(x + 122.5, row - 11.0, x + 128.0, row + 11.0), 1.5, white(1.0))?;
        } else {
            glyph(dc, kit.glyphs, "M8,5 L19,12 8,19 Z", Point::new(x + 121.0, row), 22.0, white(1.0), true)?;
        }
        kit.spots.push((Rect::from_ltrb(x + 38.0, row - 18.0, x + 78.0, row + 18.0), Spot::Back));
        kit.spots.push((Rect::from_ltrb(x + 100.0, row - 18.0, x + 140.0, row + 18.0), Spot::Play));
        kit.spots.push((Rect::from_ltrb(x + 162.0, row - 18.0, x + 202.0, row + 18.0), Spot::Forward));
        Ok(())
    })();
    // SAFETY: restores the transform saved above.
    unsafe { dc.ctx.SetTransform(&before) };
    // The places pressed are scaled with the card (`Enlarge`).
    for (r, _) in &mut kit.spots[first..] {
        *r = Rect::from_ltrb(x + (r.left - x) * k, y + (r.top - y) * k, x + (r.right - x) * k, y + (r.bottom - y) * k);
    }
    out
}

const ORANGE: u32 = 0xFF9F0A;
const RED: u32 = 0xFF453A;
const TIMER: &str = "M6,3 L18,3 M6,21 L18,21 M7.5,3 C7.5,8 12,10 12,12 C12,14 7.5,16 7.5,21 M16.5,3 C16.5,8 12,10 12,12 C12,14 16.5,16 16.5,21";
const RECORD_RING: &str = "M2,12 A10,10 0 1 1 22,12 A10,10 0 1 1 2,12";
const RECORD_DOT: &str = "M6.5,12 A5.5,5.5 0 1 1 17.5,12 A5.5,5.5 0 1 1 6.5,12 Z";
const STOPWATCH: &str = "M3.5,13.5 A8.5,8.5 0 1 1 20.5,13.5 A8.5,8.5 0 1 1 3.5,13.5 M9.5,1.8 L14.5,1.8 M12,1.8 L12,5 M18.5,7 L20.5,5 M12,13.5 L15.5,10";

pub(crate) fn rgb(colour: u32, alpha: f32) -> Color {
    Color::new(((colour >> 16) & 0xFF) as f32 / 255.0, ((colour >> 8) & 0xFF) as f32 / 255.0, (colour & 0xFF) as f32 / 255.0, alpha)
}

pub(crate) fn activity_of(kit: &Kit<'_, '_>, source: Source) -> Option<ActivityItem> {
    let kind = match source {
        Source::Recording => ActivityKind::Recording,
        Source::Timer => ActivityKind::Timer,
        Source::Stopwatch => ActivityKind::Stopwatch,
        _ => return None,
    };
    kit.activities.iter().find(|i| i.kind == kind).cloned()
}

/// An activity's mark (`activity::Glyph`): the record ring, the timer's hourglass, the stopwatch.
pub(crate) fn activity_glyph(dc: &mut DrawCtx<'_>, glyphs: &mut GlyphPathCache, kind: ActivityKind, at: Point, size: f32, ink: Color) -> WinResult<()> {
    match kind {
        ActivityKind::Recording => {
            glyph(dc, glyphs, RECORD_RING, at, size, ink, false)?;
            glyph(dc, glyphs, RECORD_DOT, at, size, ink, true)
        }
        ActivityKind::Timer => glyph(dc, glyphs, TIMER, at, size, ink, false),
        _ => glyph(dc, glyphs, STOPWATCH, at, size, ink, false),
    }
}

/// The time an activity shows (`activity::Text`): a countdown shows the second it is in.
pub(crate) fn activity_text(item: &ActivityItem, tenths: bool) -> String {
    otb_activity::recordings::format_activity_clock(item.seconds, item.kind == ActivityKind::Timer, tenths)
}

/// The compact pill of an activity (`DrawCompact`): its mark at the left, its time at the right, orange (red for a
/// recording), faded while paused.
fn draw_activity_pill(dc: &mut DrawCtx<'_>, kit: &mut Kit<'_, '_>, box_: Rect, source: Source) -> WinResult<()> {
    let Some(item) = activity_of(kit, source) else { return Ok(()) };
    let middle = (box_.top + box_.bottom) / 2.0;
    let colour = if item.kind == ActivityKind::Recording { RED } else { ORANGE };
    activity_glyph(dc, kit.glyphs, item.kind, Point::new(box_.left + 19.0, middle), 13.0, rgb(colour, 1.0))?;
    let format = kit.text.formats.message(kit.text.write, 12.5, 600, TextAlign::Trailing, false)?;
    let ink = rgb(colour, if item.running { 1.0 } else { 0.6 });
    draw_text(dc.ctx, dc.paint_cache, dc.generation, &activity_text(&item, false), &format, Rect::from_ltrb(box_.left + 30.0, box_.top, box_.right - 12.0, box_.bottom), ink)
}

/// A neighbour circle's picture (`DrawSatellite`): the cover for media, else the activity's mark.
fn draw_satellite(dc: &mut DrawCtx<'_>, kit: &mut Kit<'_, '_>, circle: Rect, source: Source, alpha: f32) -> WinResult<()> {
    if alpha <= 0.0 {
        return Ok(());
    }
    let half = (circle.right - circle.left) / 2.0;
    let centre = Point::new(circle.left + half, circle.top + half);
    if source == Source::Media {
        let r = half * 0.62;
        return art(dc, kit.cover, Rect::from_ltrb(centre.x - r, centre.y - r, centre.x + r, centre.y + r), r);
    }
    let Some(item) = activity_of(kit, source) else { return Ok(()) };
    let colour = if item.kind == ActivityKind::Recording { RED } else { ORANGE };
    activity_glyph(dc, kit.glyphs, item.kind, centre, half * 1.1, rgb(colour, alpha))
}

/// The activity card (`DrawActivityCard`), on its 64-high design scaled to the card: round keys (stop for a
/// recording; open the Clock and dismiss for a timer or stopwatch) and the time large at the right.
pub(crate) fn draw_activity_card(dc: &mut DrawCtx<'_>, kit: &mut Kit<'_, '_>, shape: Rect, source: Source) -> WinResult<()> {
    let Some(item) = activity_of(kit, source) else { return Ok(()) };
    let k = (shape.bottom - shape.top) / (crate::state::ACTIVITY_CARD_HEIGHT / 1.5);
    let (x0, y0) = (shape.left, shape.top);
    let right = x0 + (shape.right - shape.left) / k;
    let middle = y0 + (shape.bottom - shape.top) / k / 2.0;
    let mut before = Matrix3x2::identity();
    // SAFETY: the transform is restored at the end.
    unsafe {
        dc.ctx.GetTransform(&mut before);
        dc.ctx.SetTransform(&(Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: x0 * (1.0 - k), M32: y0 * (1.0 - k) } * before));
    }
    let first = kit.spots.len();
    let out = (|| -> WinResult<()> {
        let mut x = x0 + 14.0;
        let mut key = |dc: &mut DrawCtx<'_>, kit: &mut Kit<'_, '_>, spot: Spot, face: Color, mark: &dyn Fn(&mut DrawCtx<'_>, &mut GlyphPathCache, Point) -> WinResult<()>| -> WinResult<()> {
            let disc = Rect::from_ltrb(x, middle - 18.0, x + 36.0, middle + 18.0);
            fill_shape(dc, disc, CornerShape::Circle, face)?;
            mark(dc, kit.glyphs, Point::new(x + 18.0, middle))?;
            kit.spots.push((disc, spot));
            x += 42.0;
            Ok(())
        };
        if item.kind == ActivityKind::Recording {
            key(dc, kit, Spot::Stop, rgb(RED, 1.0), &|dc, glyphs, at| glyph(dc, glyphs, "M7,7 L17,7 17,17 7,17 Z", at, 14.0, Color::WHITE, true))?;
            let words = kit.text.formats.message(kit.text.write, 12.0, 600, TextAlign::Leading, false)?;
            draw_text(dc.ctx, dc.paint_cache, dc.generation, &otb_i18n::t("화면 녹화"), &words, Rect::from_ltrb(x + 4.0, y0, x + 90.0, y0 + (shape.bottom - shape.top) / k), Color::WHITE)?;
        } else {
            key(dc, kit, Spot::Open, rgb(ORANGE, 0.28), &|dc, glyphs, at| activity_glyph(dc, glyphs, item.kind, at, 14.0, rgb(ORANGE, 1.0)))?;
            key(dc, kit, Spot::Close, Color::new(1.0, 1.0, 1.0, 0.16), &|dc, glyphs, at| glyph(dc, glyphs, "M7,7 L17,17 M17,7 L7,17", at, 14.0, Color::WHITE, false))?;
        }
        let colour = if item.kind == ActivityKind::Recording { RED } else { ORANGE };
        let large = kit.text.formats.message(kit.text.write, 22.0, 600, TextAlign::Trailing, false)?;
        let time = activity_text(&item, item.kind == ActivityKind::Stopwatch);
        draw_text(dc.ctx, dc.paint_cache, dc.generation, &time, &large, Rect::from_ltrb(x - 2.0, y0, right - 18.0, y0 + (shape.bottom - shape.top) / k), rgb(colour, 1.0))
    })();
    // SAFETY: restores the transform saved above.
    unsafe { dc.ctx.SetTransform(&before) };
    for (r, _) in &mut kit.spots[first..] {
        *r = Rect::from_ltrb(x0 + (r.left - x0) * k, y0 + (r.top - y0) * k, x0 + (r.right - x0) * k, y0 + (r.bottom - y0) * k);
    }
    out
}

/// A notification on the island (`DrawNotice`): the fold chevron at the top right, then the app, the title and up
/// to two lines of text. ponytail: the app's logo (36) comes with the notification centre's icons.
pub(crate) fn draw_notice(dc: &mut DrawCtx<'_>, kit: &mut Kit<'_, '_>, card: Rect) -> WinResult<()> {
    let Some(item) = kit.notice else { return Ok(()) };
    glyph(dc, kit.glyphs, "M5,9 L12,16 19,9", Point::new(card.right - 26.0, card.top + 14.0), 14.0, Color::WHITE, false)?;
    let middle = card.top + 28.0 + (card.bottom - card.top - 28.0) / 2.0;
    let (x, right, top) = (card.left + 16.0, card.right - 16.0, middle - 38.0);
    let app = kit.text.formats.message(kit.text.write, 11.0, 400, TextAlign::Leading, false)?;
    draw_text(dc.ctx, dc.paint_cache, dc.generation, &item.app_name, &app, Rect::from_ltrb(x, top, right, top + 16.0), Color::new(1.0, 1.0, 1.0, 0.8))?;
    let title = kit.text.formats.message(kit.text.write, 14.0, 600, TextAlign::Leading, false)?;
    draw_text(dc.ctx, dc.paint_cache, dc.generation, &item.title, &title, Rect::from_ltrb(x, top + 19.0, right, top + 39.0), Color::WHITE)?;
    // Up to two lines (36 high), wrapped on this layout alone (the cached format stays single-line).
    let body = kit.text.formats.message(kit.text.write, 12.0, 400, TextAlign::Leading, true)?;
    let wide: Vec<u16> = item.body.encode_utf16().collect();
    let brush = dc.paint_cache.brush(dc.ctx, dc.generation, Color::new(1.0, 1.0, 1.0, 0.9))?;
    // SAFETY: a DirectWrite layout over a local buffer, drawn clipped to its two lines on the live context.
    unsafe {
        let layout = kit.text.write.CreateTextLayout(&wide, &body, right - x, 36.0)?;
        layout.SetWordWrapping(windows::Win32::Graphics::DirectWrite::DWRITE_WORD_WRAPPING_WRAP)?;
        dc.ctx.PushAxisAlignedClip(&rect(Rect::from_ltrb(x, top + 42.0, right, top + 78.0)), windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED);
        dc.ctx.DrawTextLayout(windows_numerics::Vector2 { X: x, Y: top + 42.0 }, &layout, &brush, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE);
        dc.ctx.PopAxisAlignedClip();
    }
    Ok(())
}

/// The Clock app (`clock_app::Open`).
fn open_clock() {
    use windows::Win32::UI::Shell::ShellExecuteW;
    // SAFETY: opens the Clock's URI with the shell.
    unsafe { ShellExecuteW(None, windows::core::w!("open"), windows::core::w!("ms-clock:"), None, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL) };
}

/// Stops the recording that writes `file` (`StopRecording`): Game Bar's own Win+Alt+R for its captures.
/// ponytail: ShareX's task and bringing the Snipping Tool or OBS forward are not here yet.
/// Its key is a toggle: sent only while the file is still being written (checked here and now).
fn stop_recording(file: &str) {
    if !otb_activity::watch::stop_game_bar_recording(file, || otb_shell::start_key_hook::system_chord_with_alt(u32::from(b'R'))) {
        tracing::info!("no recording to stop any more");
    }
}

/// The playing bars: five round bars moving with the music, dots while paused (`DrawBars`).
fn draw_bars(dc: &mut DrawCtx<'_>, centre: Point, high: f32, colour: Color, playing: bool, elapsed: f64) -> WinResult<()> {
    let shape = [0.45f32, 0.75, 1.0, 0.65, 0.35];
    let now = elapsed * 1000.0;
    for (i, k) in shape.iter().enumerate() {
        let tall = if playing {
            let beat = (now / (95.0 + i as f64 * 17.0) + i as f64 * 1.9).sin() * 0.5 + 0.5;
            (high * k * (0.35 + 0.65 * beat as f32)).max(2.0)
        } else {
            2.0
        };
        let left = centre.x - 8.5 + i as f32 * 3.8;
        fill_round(dc, Rect::from_ltrb(left, centre.y - tall / 2.0, left + 2.0, centre.y + tall / 2.0), 1.0, colour)?;
    }
    Ok(())
}

pub(crate) fn fill_round(dc: &mut DrawCtx<'_>, r: Rect, radius: f32, colour: Color) -> WinResult<()> {
    let brush = dc.paint_cache.brush(dc.ctx, dc.generation, colour)?;
    let rounded = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT { rect: rect(r), radiusX: radius, radiusY: radius };
    // SAFETY: fill on the live context.
    unsafe { dc.ctx.FillRoundedRectangle(&rounded, &brush) };
    Ok(())
}

/// The media pill: the cover's place at the left, five round bars at the right (dots while paused).
fn draw_media_pill(dc: &mut DrawCtx<'_>, kit: &mut Kit<'_, '_>, box_: Rect, media: &MediaState, elapsed: f64) -> WinResult<()> {
    let middle = (box_.top + box_.bottom) / 2.0;
    art(dc, kit.cover, Rect::from_ltrb(box_.left + 11.0, middle - 7.0, box_.left + 31.0, middle + 7.0), 3.5)?;
    draw_bars(dc, Point::new(box_.right - 22.0, middle), 12.0, Color::new(1.0, 1.0, 1.0, 0.9), media.playing, elapsed)
}

/// The keyboard bar's slider inside the island (`DrawLevel`): the pill is the bar, filled to the level; charging is
/// blue with its light running along and the percentage.
pub(crate) fn draw_level(dc: &mut DrawCtx<'_>, glyphs: &mut GlyphPathCache, text: &mut Text<'_>, box_: Rect, content: &Content, level: f32, elapsed: f64) -> WinResult<()> {
    const INSET: f32 = 4.0;
    let track = Rect::from_ltrb(box_.left + INSET, box_.top + INSET, box_.right - INSET, box_.bottom - INSET);
    let height = track.bottom - track.top;
    let middle = (track.top + track.bottom) / 2.0;
    fill_shape(dc, track, CornerShape::Pill, Color::new(1.0, 1.0, 1.0, 0.16))?;
    let fill = (track.right - track.left) * level.clamp(0.0, 100.0) / 100.0;
    // Below one round end the same shape slides out to the left, so the bar keeps shrinking down to nothing.
    let filled = Rect::from_ltrb(track.left + (fill - height).min(0.0), track.top, track.left + fill, track.bottom);
    let clip = |dc: &mut DrawCtx<'_>, inside: Rect, body: &mut dyn FnMut(&mut DrawCtx<'_>) -> WinResult<()>| -> WinResult<()> {
        let geometry = dc.geom_cache.get_or_build(dc.factory, inside, CornerShape::Pill)?;
        let mask: ID2D1Geometry = geometry.cast()?;
        let params = windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS1 {
            contentBounds: rect(inside),
            geometricMask: std::mem::ManuallyDrop::new(Some(mask)),
            maskAntialiasMode: windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::translation(inside.left, inside.top),
            opacity: 1.0,
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: windows::Win32::Graphics::Direct2D::D2D1_LAYER_OPTIONS1_NONE,
        };
        // SAFETY: the layer is popped below on the same context.
        unsafe { dc.ctx.PushLayer(&params, None) };
        let out = body(dc);
        // SAFETY: pops the layer pushed above.
        unsafe { dc.ctx.PopLayer() };
        let _ = std::mem::ManuallyDrop::into_inner(params.geometricMask);
        out
    };
    if content.kind == Kind::Charge {
        if fill > 0.0 {
            // Blue, its tones moving with the charging light (1.6 s).
            let run = (elapsed / 1.6).fract() as f32;
            let blend = ((run * std::f32::consts::TAU).sin() + 1.0) / 2.0;
            let mix = |a: u32, b: u32| {
                let channel = |shift: u32| ((a >> shift) & 0xFF) as f32 + (((b >> shift) & 0xFF) as f32 - ((a >> shift) & 0xFF) as f32) * blend;
                Color::new(channel(16) / 255.0, channel(8) / 255.0, channel(0) / 255.0, 1.0)
            };
            let tone = mix(0x1BA8F1, 0x2A5CF6);
            clip(dc, track, &mut |dc| fill_shape(dc, filled, CornerShape::Pill, tone))?;
        }
        let centre = (box_.left + box_.right) / 2.0;
        glyph(dc, glyphs, BOLT, Point::new(centre - 25.0, middle), 15.0, Color::WHITE, true)?;
        let label = if content.value >= 0 { format!("{}%", content.value) } else { "\u{2013}".to_owned() };
        let format = text.formats.message(text.write, 15.0, 700, TextAlign::Center, false)?;
        draw_text(dc.ctx, dc.paint_cache, dc.generation, &label, &format, Rect::from_ltrb(centre - 22.0, track.top, centre + 34.0, track.bottom), Color::WHITE)?;
        return Ok(());
    }
    if fill > 0.0 {
        clip(dc, track, &mut |dc| fill_shape(dc, filled, CornerShape::Pill, Color::new(1.0, 1.0, 1.0, 0.96)))?;
    }
    let mark = Point::new(track.left + height / 2.0 + 2.0, middle);
    let size = height * 0.5 + 1.0;
    // Light on the dark track, dark where the white fill covers it.
    let mut words = |dc: &mut DrawCtx<'_>, ink: Color| -> WinResult<()> {
        if content.light {
            return draw_sun(dc, mark, size, ink);
        }
        glyph(dc, glyphs, SPEAKER, mark, size, ink, true)?;
        if content.muted || content.value == 0 {
            return glyph(dc, glyphs, MUTE, mark, size, ink, false);
        }
        glyph(dc, glyphs, NEAR_WAVE, mark, size, ink, false)?;
        if content.value > 33 {
            glyph(dc, glyphs, FAR_WAVE, mark, size, ink, false)?;
        }
        Ok(())
    };
    words(dc, Color::WHITE)?;
    if fill > 0.0 {
        clip(dc, filled, &mut |dc| words(dc, Color::from_rgba8(0x23, 0x2A, 0x35, 255)))?;
    }
    Ok(())
}

/// The brightness mark: a disc with eight rays.
fn draw_sun(dc: &mut DrawCtx<'_>, at: Point, size: f32, ink: Color) -> WinResult<()> {
    let k = size / 24.0;
    let brush = dc.paint_cache.brush(dc.ctx, dc.generation, ink)?;
    let ellipse = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE { point: windows_numerics::Vector2 { X: at.x, Y: at.y }, radiusX: 4.2 * k, radiusY: 4.2 * k };
    // SAFETY: draws on the live context.
    unsafe {
        dc.ctx.FillEllipse(&ellipse, &brush);
        for i in 0..8 {
            let a = i as f32 * std::f32::consts::FRAC_PI_4;
            let (c, s) = (a.cos(), a.sin());
            dc.ctx.DrawLine(
                windows_numerics::Vector2 { X: at.x + 8.0 * k * c, Y: at.y + 8.0 * k * s },
                windows_numerics::Vector2 { X: at.x + 10.6 * k * c, Y: at.y + 10.6 * k * s },
                &brush,
                1.8 * k,
                None,
            );
        }
    }
    Ok(())
}

