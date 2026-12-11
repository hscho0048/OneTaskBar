//! The live activities beside the dock (`native/src/launcher/ActivityChips.cpp`): after the Now Bar's capsule (or
//! from the screen's margin), a chip per activity on the dock's line, black with a glow of the activity's colour, its
//! symbol in a disc (with a progress ring for a timer), its name and time (only the symbol when tight: `Arrange`).
//! A press opens it in place into a black card with its keys: the Clock app, hiding it, stopping a recording; a
//! press elsewhere folds it.
//!
//! The activities come from the owner's watcher, shared with the island. It wakes only while a running activity's
//! time changes (twice a second). ponytail: one bar (NowBarStack), reordering by drag, the overflow's turns, the
//! Fluid looks, app icons, the arrival and leaving motions and side docks come in the next slices.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use otb_activity::recordings::{ActivityItem, ActivityKind};
use otb_core::{Color, Point, Rect};
use otb_gfx::{GraphicsDevice, Surface, WinComp};
use otb_theme::{DrawCtx, GeometryCache, GlyphPathCache, PaintCache, ThemeStyle, to_d2d_color};
use otb_widgets::text::{TextAlign, TextFormatCache};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect, WM_APP, WM_LBUTTONDOWN, WM_LBUTTONUP};
use windows::core::Result as WinResult;

use crate::now_bar::NowBarDock;
use crate::panel::Painter;

const HIGH: f32 = 44.0;
const WIDE: f32 = 150.0;
const ROUND: f32 = 44.0;
const SPACE: f32 = 8.0;
const MARGIN: f32 = 12.0;
const CARD_W: f32 = 304.0;
const CARD_H: f32 = 68.0;
const FOLD: u32 = WM_APP + 99;

const CHIPS: i32 = 100;
const OPEN_CLOCK: i32 = 1;
const HIDE: i32 = 2;
const STOP: i32 = 3;

type Queue = std::rc::Rc<std::cell::RefCell<Vec<(u32, isize)>>>;

const MEDIA_FULL: f32 = 132.0;
const MEDIA_SMALL: f32 = 84.0;

/// What fits beside the media capsule (`ActivityChips::Arrange`): how many chips, whether they are round, and the
/// most the media capsule may take of `gap` (all of it without chips).
pub fn plan(gap: f32, media: bool, waiting: usize) -> (usize, bool, f32) {
    let room = |chips: usize, round: bool| {
        let wide = if round { ROUND } else { WIDE };
        let own = chips as f32 * wide + chips.saturating_sub(1) as f32 * SPACE;
        if media { own + if chips > 0 { SPACE } else { 0.0 } + if round { MEDIA_SMALL } else { MEDIA_FULL } } else { own }
    };
    for chips in (0..=waiting).rev() {
        let two = chips + usize::from(media) <= 2;
        for round in [false, true] {
            if room(chips, round) <= gap || (two && round) {
                return (chips, round, gap - chips as f32 * (if round { ROUND } else { WIDE } + SPACE));
            }
        }
    }
    (0, false, gap)
}

/// What fits (`Arrange`): as many chips as the room takes, full or round.
pub fn arrange(room: f32, waiting: usize) -> (usize, bool) {
    for n in (1..=waiting).rev() {
        for round in [false, true] {
            let wide = if round { ROUND } else { WIDE };
            if n as f32 * wide + (n.saturating_sub(1)) as f32 * SPACE <= room {
                return (n, round);
            }
        }
    }
    (waiting.min(1), true)
}

/// An activity's name on its chip (`activity::Title`).
fn title_of(kind: ActivityKind) -> &'static str {
    match kind {
        ActivityKind::Recording => "화면 녹화",
        ActivityKind::Timer => "타이머",
        ActivityKind::Stopwatch => "스톱워치",
        _ => "활동",
    }
}

fn glyph_of(kind: ActivityKind) -> &'static str {
    match kind {
        ActivityKind::Recording => "record",
        ActivityKind::Timer => "timer",
        _ => "stopwatch",
    }
}

fn rgb(v: u32, a: f32) -> Color {
    Color::new(((v >> 16) & 0xFF) as f32 / 255.0, ((v >> 8) & 0xFF) as f32 / 255.0, (v & 0xFF) as f32 / 255.0, a)
}

/// The instance an item stands for (hidden ones stay hidden until it changes).
fn identity(item: &ActivityItem) -> String {
    format!("{:?}:{}:{}", item.kind, item.file, item.total)
}

pub struct ActivityChips {
    surface: Surface,
    queue: Queue,
    dock: Option<NowBarDock>,
    media_right: Option<f32>,
    found: otb_activity::watch::Found,
    hidden: Vec<String>,
    /// Sample activities (previews): the watcher's are not read.
    probe: bool,
    items: Vec<ActivityItem>,
    /// Where each shown chip is (monitor DIPs), round or full, and the card's place while one is open.
    boxes: Vec<Rect>,
    round: bool,
    open: Option<usize>,
    host: Rect,
    screen_w: f32,
    tick_at: Option<Instant>,
    spots: Vec<(Rect, i32)>,
    down: Option<i32>,
    outside: Option<otb_widgets::OutsidePress>,
    dirty: bool,
    geom_cache: GeometryCache,
    paint_cache: PaintCache,
    glyphs: GlyphPathCache,
    formats: Option<TextFormatCache>,
    painted: u64,
}

impl ActivityChips {
    pub fn new(comp: &WinComp) -> WinResult<Self> {
        let mut surface = Surface::new(comp, "One TaskBar \u{b7} activities", false, false)?;
        let queue: Queue = Queue::default();
        let sink = Queue::clone(&queue);
        surface.set_message_handler(Some(Box::new(move |msg, _w: WPARAM, l: LPARAM| match msg {
            WM_LBUTTONDOWN | WM_LBUTTONUP | FOLD => {
                sink.borrow_mut().push((msg, l.0));
                Some(LRESULT(0))
            }
            _ => None,
        })));
        Ok(Self {
            surface,
            queue,
            dock: None,
            media_right: None,
            found: otb_activity::watch::Found::default(),
            hidden: Vec::new(),
            probe: false,
            items: Vec::new(),
            boxes: Vec::new(),
            round: false,
            open: None,
            host: Rect::from_ltrb(0.0, 0.0, 0.0, 0.0),
            screen_w: 1920.0,
            tick_at: None,
            spots: Vec::new(),
            down: None,
            outside: None,
            dirty: false,
            geom_cache: GeometryCache::new(16),
            paint_cache: PaintCache::new(16, 8),
            glyphs: GlyphPathCache::new(24),
            formats: None,
            painted: 0,
        })
    }

    pub fn hwnd(&self) -> HWND {
        self.surface.hwnd()
    }

    /// Whether it shows (the owner watches activities while this or the island does).
    pub fn visible(&self) -> bool {
        self.surface.visible()
    }

    /// Whether it may show: a dock line to sit on (the owner starts watching for it).
    pub fn wanted(&self) -> bool {
        self.dock.is_some()
    }

    pub fn painted(&self) -> u64 {
        self.painted
    }

    /// The dock's line (the Now Bar's) and where the media capsule ends, if it shows.
    pub fn set_line(&mut self, dock: Option<NowBarDock>, media_right: Option<f32>) {
        if self.dock.map(|d| (d.monitor, d.start.left, d.start.top)) != dock.map(|d| (d.monitor, d.start.left, d.start.top)) || self.media_right != media_right {
            (self.dock, self.media_right) = (dock, media_right);
            self.dirty = true;
        }
    }

    /// What the owner's watcher found.
    pub fn set_activities(&mut self, found: otb_activity::watch::Found) {
        if found != self.found {
            self.found = found;
            self.dirty = true;
        }
    }

    /// Previews: these activities in place of the watcher's.
    pub fn probe(&mut self, items: Vec<ActivityItem>) {
        self.items = items;
        self.probe = true;
        self.hidden.clear();
        self.dirty = true;
    }

    pub fn press_chip(&mut self, index: usize) {
        self.toggle(index);
    }

    pub fn opened(&self) -> bool {
        self.open.is_some()
    }

    /// How many activities wait to show (the Now Bar leaves them room).
    pub fn waiting(&self) -> usize {
        if self.dock.is_none() { 0 } else { self.items.len().max(usize::from(self.found.recording.is_some()) + usize::from(self.found.clock.timer) + usize::from(self.found.clock.watch)) }
    }

    pub fn next_wake(&self) -> Option<Duration> {
        self.tick_at.map(|t| t.saturating_duration_since(Instant::now()))
    }

    fn read_items(&mut self) {
        if self.probe {
            self.items.retain(|i| !self.hidden.contains(&identity(i)));
            return;
        }
        let all = otb_activity::watch::items(&self.found, otb_activity::watch::now_100ns());
        // A hidden instance that ended is forgotten.
        self.hidden.retain(|h| all.iter().any(|i| identity(i) == *h));
        self.items = all.into_iter().filter(|i| !self.hidden.contains(&identity(i))).collect();
    }

    /// The chips' places (`LayoutChips`): from after the media capsule (8 apart) or the margin, up to 24 before the
    /// start piece; round when tight.
    fn layout(&mut self) -> Option<(MONITORINFO, f32)> {
        let dock = self.dock?;
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: an initialised info block.
        let _ = unsafe { GetMonitorInfoW(dock.monitor, &mut info) };
        let s = self.surface.scale();
        let m = info.rcMonitor;
        let (start, top) = ((dock.start.left - m.left) as f32 / s, (dock.start.top - m.top) as f32 / s);
        self.screen_w = (m.right - m.left) as f32 / s;
        let left = self.media_right.map_or(MARGIN, |r| r + SPACE);
        let room = start - 24.0 - left;
        let (count, round) = arrange(room, self.items.len());
        self.round = round;
        let wide = if round { ROUND } else { WIDE };
        self.items.truncate(count);
        self.boxes = (0..count).map(|i| Rect::from_ltrb(left + i as f32 * (wide + SPACE), top, left + i as f32 * (wide + SPACE) + wide, top + HIGH)).collect();
        if self.open.is_some_and(|o| o >= count) {
            self.fold();
        }
        Some((info, s))
    }

    /// The card opens where the chip is, centred on it (its foot on the chip's), kept 12 inside the screen.
    fn card_box(&self, index: usize) -> Rect {
        let chip = self.boxes[index];
        let x = (chip.left + chip.width() / 2.0 - CARD_W / 2.0).clamp(MARGIN, (self.screen_w - MARGIN - CARD_W).max(MARGIN));
        Rect::from_ltrb(x, chip.bottom - CARD_H, x + CARD_W, chip.bottom)
    }

    fn toggle(&mut self, index: usize) {
        if self.open == Some(index) {
            self.fold();
            return;
        }
        if index >= self.boxes.len() {
            return;
        }
        self.open = Some(index);
        let mut r = RECT::default();
        // SAFETY: plain window read.
        let _ = unsafe { GetWindowRect(self.surface.hwnd(), &mut r) };
        self.outside = Some(otb_widgets::OutsidePress::start(self.surface.hwnd(), FOLD, r));
        self.dirty = true;
    }

    fn fold(&mut self) {
        self.open = None;
        self.outside = None;
        self.dirty = true;
    }

    fn pressed(&mut self, id: i32) {
        let Some(index) = self.open else {
            if id >= CHIPS {
                self.toggle((id - CHIPS) as usize);
            }
            return;
        };
        let Some(item) = self.items.get(index).cloned() else { return };
        match id {
            OPEN_CLOCK => {
                self.fold();
                open_target("ms-clock:");
            }
            HIDE => {
                self.hidden.push(identity(&item));
                self.fold();
            }
            STOP => {
                self.fold();
                // Game Bar's own captures stop with its Win+Alt+R, a toggle: sent only while the file is still being
                // written. ponytail: ShareX, OBS and the Snipping Tool.
                if !otb_activity::watch::stop_game_bar_recording(&item.file, || otb_shell::start_key_hook::system_chord_with_alt(u32::from(b'R'))) {
                    tracing::info!("no recording to stop any more");
                }
                self.dirty = true;
            }
            _ if id >= CHIPS => self.toggle((id - CHIPS) as usize),
            _ => {}
        }
    }

    /// Handles presses, reads what changed and repaints. Call each loop turn.
    pub fn frame(&mut self, comp: &mut WinComp, device: &GraphicsDevice) {
        let events = std::mem::take(&mut *self.queue.borrow_mut());
        let scale = self.surface.scale();
        for (message, l) in events {
            let at = Point::new((l & 0xFFFF) as i16 as f32 / scale + self.host.left, ((l >> 16) & 0xFFFF) as i16 as f32 / scale + self.host.top);
            let hit = self.spots.iter().rev().find(|(r, _)| at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom).map(|(_, id)| *id);
            match message {
                FOLD => {
                    let (mut pt, mut r) = (windows::Win32::Foundation::POINT::default(), RECT::default());
                    // SAFETY: plain cursor and window reads.
                    let _ = unsafe { (GetCursorPos(&mut pt), GetWindowRect(self.surface.hwnd(), &mut r)) };
                    if !(pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom) {
                        self.fold();
                    }
                }
                WM_LBUTTONDOWN => self.down = hit,
                WM_LBUTTONUP => {
                    if self.down.take().is_some_and(|d| Some(d) == hit) {
                        self.pressed(hit.unwrap_or(0));
                    }
                }
                _ => {}
            }
        }
        let now = Instant::now();
        if self.tick_at.is_some_and(|t| now >= t) {
            self.dirty = true;
        }
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        self.read_items();
        let laid = self.layout();
        let running = self.items.iter().any(|i| i.running);
        let Some((info, s)) = laid.filter(|_| !self.items.is_empty()) else {
            self.surface.hide();
            self.tick_at = None;
            self.fold();
            return;
        };
        // The time of a running activity changes: drawn again twice a second (ten times for an open stopwatch).
        let fast = self.open.and_then(|o| self.items.get(o)).is_some_and(|i| i.kind == ActivityKind::Stopwatch && i.running);
        self.tick_at = running.then(|| now + Duration::from_millis(if fast { 100 } else { 500 }));
        let _ = self.paint(comp, device, info, s);
    }

    fn paint(&mut self, comp: &mut WinComp, device: &GraphicsDevice, info: MONITORINFO, s: f32) -> WinResult<()> {
        let mut area = self.boxes.iter().copied().reduce(|a, b| Rect::from_ltrb(a.left.min(b.left), a.top.min(b.top), a.right.max(b.right), a.bottom.max(b.bottom))).unwrap_or(self.host);
        if let Some(o) = self.open {
            let c = self.card_box(o);
            area = Rect::from_ltrb(area.left.min(c.left), area.top.min(c.top), area.right.max(c.right), area.bottom.max(c.bottom));
        }
        let host = Rect::from_ltrb((area.left * s).floor() / s, (area.top * s).floor() / s, (area.right * s).ceil() / s, (area.bottom * s).ceil() / s);
        let m = info.rcMonitor;
        if host != self.host {
            self.host = host;
            if let Some(dock) = self.dock {
                self.surface.use_monitor_dpi(dock.monitor);
            }
            self.surface.place(comp, m.left + (host.left * s + 0.5) as i32, m.top + (host.top * s + 0.5) as i32, (host.width() * s + 0.5) as i32, (host.height() * s + 0.5) as i32)?;
        }
        let (factory, generation, write) = (device.d2d_factory(), device.generation(), device.write_factory());
        let empty = HashMap::new();
        let items = self.items.clone();
        let boxes: Vec<Rect> = self.boxes.iter().map(|b| Rect::from_ltrb(b.left - host.left, b.top - host.top, b.right - host.left, b.bottom - host.top)).collect();
        let card = self.open.map(|o| {
            let c = self.card_box(o);
            (o, Rect::from_ltrb(c.left - host.left, c.top - host.top, c.right - host.left, c.bottom - host.top))
        });
        let round = self.round;
        let Self { surface, geom_cache, paint_cache, glyphs, formats, spots, .. } = self;
        let formats = formats.get_or_insert_with(|| TextFormatCache::new(write));
        spots.clear();
        surface.draw(comp, |ctx| {
            // SAFETY: valid device context scaled to DIPs by `Surface::draw`.
            unsafe { ctx.Clear(Some(&to_d2d_color(Color::from_rgba8(0, 0, 0, 0)))) };
            let dc = DrawCtx { ctx, factory, geom_cache, paint_cache, generation };
            let mut p = Painter::new(dc, ThemeStyle::default(), (host.width(), host.height()), write, formats, glyphs, spots, &empty);
            for (i, (item, chip)) in items.iter().zip(&boxes).enumerate() {
                if card.is_some_and(|(o, _)| o == i) {
                    continue;
                }
                let _ = draw_chip(&mut p, item, *chip, round, i);
            }
            if let Some((o, rect)) = card
                && let Some(item) = items.get(o)
            {
                let _ = draw_card(&mut p, item, rect);
            }
        })?;
        // Input only where something is drawn.
        let mut input = self.boxes.iter().map(|b| Rect::from_ltrb(b.left - host.left, b.top - host.top, b.right - host.left, b.bottom - host.top)).collect::<Vec<_>>();
        if let Some((_, c)) = card {
            input.push(c);
        }
        if let Some(all) = input.into_iter().reduce(|a, b| Rect::from_ltrb(a.left.min(b.left), a.top.min(b.top), a.right.max(b.right), a.bottom.max(b.bottom))) {
            self.surface.set_input_area(all);
        }
        self.surface.show(comp)?;
        self.painted += 1;
        Ok(())
    }
}

fn open_target(target: &str) {
    let target = windows::core::HSTRING::from(target);
    // SAFETY: opens the app with the shell.
    unsafe { windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), &target, None, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL) };
}

/// The progress of a timer (how much has run), `None` for the others.
fn progress_of(item: &ActivityItem) -> Option<f32> {
    (item.kind == ActivityKind::Timer && item.total > 0.0).then(|| (1.0 - item.seconds / item.total).clamp(0.0, 1.0) as f32)
}

/// A chip: black (94 %), a glow of its colour behind the disc, the disc with the symbol (a progress ring for a
/// timer), and the name over the time unless it is round; the 1 px outline.
fn draw_chip(p: &mut Painter<'_, '_>, item: &ActivityItem, chip: Rect, round: bool, index: usize) -> WinResult<()> {
    let radius = HIGH.min(chip.height()) / 2.0;
    let accent = rgb(item.kind.accent_color_rgb(), 1.0);
    p.press(CHIPS + index as i32, chip, |p| {
        p.fill(chip, radius, Color::new(0.0, 0.0, 0.0, 0.94))?;
        let centre = Point::new(chip.left + 22.0, chip.top + 22.0);
        // The glow: the colour, faint, about the disc.
        let glow = if item.running { 0.22 } else { 0.13 };
        p.circle(centre, 20.0, Color::new(accent.r, accent.g, accent.b, glow))?;
        p.outline(Rect::from_ltrb(chip.left + 0.5, chip.top + 0.5, chip.right - 0.5, chip.bottom - 0.5), radius - 0.5, 1.0, Color::new(1.0, 1.0, 1.0, 0x66 as f32 / 255.0))?;
        let progress = progress_of(item);
        let (r, size) = if progress.is_some() { (12.0, 14.0) } else { (14.0, 16.0) };
        p.circle(centre, r, accent)?;
        p.named(glyph_of(item.kind), centre, size, Color::WHITE, None)?;
        if let Some(k) = progress {
            ring(p, centre, 16.5, k, accent)?;
        }
        if round {
            return Ok(());
        }
        let ink = if item.running { Color::WHITE } else { Color::new(1.0, 1.0, 1.0, 0.55) };
        let name = if item.title.is_empty() { otb_i18n::t(title_of(item.kind)) } else { item.title.clone() };
        let text_left = chip.left + 44.0;
        p.label(&name, 12.5, 600, TextAlign::Leading, Rect::from_ltrb(text_left, chip.top + 5.0, chip.right - 14.0, chip.top + 23.0), ink)?;
        let time = otb_activity::recordings::format_activity_clock(item.seconds, item.kind == ActivityKind::Timer, false);
        p.label(&time, 10.5, 400, TextAlign::Leading, Rect::from_ltrb(text_left, chip.top + 22.0, chip.right - 14.0, chip.bottom - 4.0), Color::new(1.0, 1.0, 1.0, if item.running { 0.66 } else { 0.45 }))
    })
}

/// The open card (304 x 68, black): the symbol, the name and the time (tenths for a stopwatch), and its keys at the
/// right: stop (a recording) or the Clock app, and hiding it.
fn draw_card(p: &mut Painter<'_, '_>, item: &ActivityItem, card: Rect) -> WinResult<()> {
    let accent = rgb(item.kind.accent_color_rgb(), 1.0);
    p.fill(card, 24.0, Color::new(0.0, 0.0, 0.0, 0.96))?;
    p.outline(Rect::from_ltrb(card.left + 0.5, card.top + 0.5, card.right - 0.5, card.bottom - 0.5), 23.5, 1.0, Color::new(1.0, 1.0, 1.0, 0x66 as f32 / 255.0))?;
    let centre = Point::new(card.left + 34.0, (card.top + card.bottom) / 2.0);
    p.circle(centre, 18.0, accent)?;
    p.named(glyph_of(item.kind), centre, 20.0, Color::WHITE, None)?;
    if let Some(k) = progress_of(item) {
        ring(p, centre, 22.0, k, accent)?;
    }
    let name = if item.title.is_empty() { otb_i18n::t(title_of(item.kind)) } else { item.title.clone() };
    let time = otb_activity::recordings::format_activity_clock(item.seconds, item.kind == ActivityKind::Timer, item.kind == ActivityKind::Stopwatch);
    let words = Rect::from_ltrb(card.left + 64.0, card.top, card.right - 96.0, card.bottom);
    p.label(&name, 12.0, 400, TextAlign::Leading, Rect::from_ltrb(words.left, words.top + 12.0, words.right, words.top + 30.0), Color::new(1.0, 1.0, 1.0, 0.66))?;
    p.label(&time, 20.0, 600, TextAlign::Leading, Rect::from_ltrb(words.left, words.top + 28.0, words.right, words.bottom - 8.0), Color::WHITE)?;
    let cy = (card.top + card.bottom) / 2.0;
    let mut x = card.right - 32.0;
    let keys: [(i32, &str, Color); 2] = if item.kind == ActivityKind::Recording {
        [(HIDE, "close", Color::new(1.0, 1.0, 1.0, 0.16)), (STOP, "", rgb(0xE53935, 1.0))]
    } else {
        [(HIDE, "close", Color::new(1.0, 1.0, 1.0, 0.16)), (OPEN_CLOCK, glyph_of(item.kind), Color::new(accent.r, accent.g, accent.b, 0.28))]
    };
    for (id, glyph, face) in keys {
        let key = Rect::from_ltrb(x - 18.0, cy - 18.0, x + 18.0, cy + 18.0);
        p.press(id, key, |p| {
            p.circle(Point::new(x, cy), 18.0, face)?;
            if id == STOP {
                return p.fill(Rect::from_ltrb(x - 6.0, cy - 6.0, x + 6.0, cy + 6.0), 2.0, Color::WHITE);
            }
            p.named(glyph, Point::new(x, cy), 16.0, if id == OPEN_CLOCK { accent } else { Color::WHITE }, None)
        })?;
        x -= 44.0;
    }
    Ok(())
}

/// A ring of radius `r` (2.2 wide), the done part from the top, clockwise.
fn ring(p: &mut Painter<'_, '_>, centre: Point, r: f32, done: f32, tint: Color) -> WinResult<()> {
    use windows::Win32::Graphics::Direct2D::Common::{D2D_SIZE_F, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN};
    use windows::Win32::Graphics::Direct2D::{D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_SWEEP_DIRECTION_CLOCKWISE};
    if done <= 0.001 {
        return Ok(());
    }
    let dc = &mut p.dc;
    let v = |x: f32, y: f32| windows_numerics::Vector2 { X: x, Y: y };
    let k = done.min(0.9995);
    let end = -std::f32::consts::FRAC_PI_2 + k * std::f32::consts::TAU;
    // SAFETY: a path built and drawn on the live context.
    unsafe {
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_many_chips_as_fit_full_then_round() {
        assert_eq!(arrange(400.0, 2), (2, false), "two full chips");
        assert_eq!(arrange(200.0, 2), (2, true), "two rounds when two full ones do not fit");
        assert_eq!(arrange(100.0, 3), (2, true));
        assert_eq!(arrange(20.0, 3), (1, true), "one at least");
        assert_eq!(arrange(500.0, 0), (0, true));
        let a = ActivityItem { kind: ActivityKind::Timer, total: 60.0, seconds: 15.0, ..Default::default() };
        assert_eq!(progress_of(&a), Some(0.75));
        assert_eq!(progress_of(&ActivityItem { kind: ActivityKind::Stopwatch, ..Default::default() }), None);
    }
}
