//! The hidden apps panel (`native/src/dock/DockOverflow.cpp`): the apps that do not fit on the pill, in a glass
//! grid beside the "more" key. Resting on the key opens it after 220 ms, a click on the key toggles it; it closes
//! 330 ms after the pointer leaves both, on a click inside, or with the dock. Scrolls past 276 DIPs.
//!
//! No timers and no global mouse hook: the dock's loop steps it and wakes for its deadlines. The C++ panel also
//! closed on a click anywhere outside; here leaving the key and the panel already closes it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use otb_gfx::{ButtonPress, Surface, Tween, WinComp};
use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONUP};
use windows::core::Result as WinResult;

use crate::input::MotionStyle;
use crate::layout::Edge;

pub const CELL_WIDTH: f32 = 50.0;
pub const CELL_HEIGHT: f32 = 52.0;
pub const MARGIN: f32 = 12.0;
pub const RADIUS: f32 = 24.0;
/// Resting on "more" this long opens the panel (`kMoreTimer`).
pub const OPEN_DELAY: Duration = Duration::from_millis(220);
/// Leaving the key and the panel closes it after this (`ScheduleClose`).
const CLOSE_DELAY: Duration = Duration::from_millis(330);
const WM_MOUSELEAVE: u32 = 0x02A3;

/// The grid for `count` apps on a monitor of `screen` DIPs (`DockOverflowPanel::Place`): up to 8 columns (fewer
/// on a narrow screen), at most 276 high (less on a short one), scrolling the rest.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverflowGrid {
    pub columns: usize,
    pub width: f32,
    pub height: f32,
    pub scroll_most: f32,
}

impl OverflowGrid {
    pub fn compute(count: usize, screen_width: f32, screen_height: f32) -> Self {
        let fit = (((screen_width - 48.0) / CELL_WIDTH) as usize).max(1);
        let columns = count.min(8).clamp(1, fit);
        let rows = count.div_ceil(columns) as f32;
        let content = rows * CELL_HEIGHT + MARGIN * 2.0;
        let height = 276.0f32.min((screen_height - 110.0).max(60.0)).min(content);
        Self { columns, width: columns as f32 * CELL_WIDTH + MARGIN * 2.0, height, scroll_most: (content - height).max(0.0) }
    }

    /// Top-left of cell `index` with the grid scrolled by `scroll`.
    pub fn cell(&self, index: usize, scroll: f32) -> (f32, f32) {
        (MARGIN + (index % self.columns) as f32 * CELL_WIDTH, MARGIN + (index / self.columns) as f32 * CELL_HEIGHT - scroll)
    }

    /// The app under `(x, y)` DIPs on the panel (`HitTest`).
    pub fn hit(&self, count: usize, x: f32, y: f32, scroll: f32) -> Option<usize> {
        let column = (x - MARGIN) / CELL_WIDTH;
        let row = (y - MARGIN + scroll) / CELL_HEIGHT;
        if column < 0.0 || column >= self.columns as f32 || row < 0.0 {
            return None;
        }
        let index = row as usize * self.columns + column as usize;
        (index < count).then_some(index)
    }
}

/// A popup of `width` x `height` pixels beside `anchor`, `gap` from it, inside `area` less 8 (`DockBeside`): above a
/// bottom dock, below a top one, to the side of a vertical one.
pub fn beside(anchor: &RECT, width: i32, height: i32, area: &RECT, edge: Edge, gap: i32) -> RECT {
    let (mut x, mut y) = ((anchor.left + anchor.right - width) / 2, anchor.top - height - gap);
    match edge {
        Edge::Top => y = anchor.bottom + gap,
        Edge::Left => (x, y) = (anchor.right + gap, (anchor.top + anchor.bottom - height) / 2),
        Edge::Right => (x, y) = (anchor.left - width - gap, (anchor.top + anchor.bottom - height) / 2),
        Edge::Bottom => {}
    }
    let x = x.clamp(area.left + 8, (area.right - width - 8).max(area.left + 8));
    let y = y.clamp(area.top + 8, (area.bottom - height - 8).max(area.top + 8));
    RECT { left: x, top: y, right: x + width, bottom: y + height }
}

/// What a pointer message on the panel asks of the dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowPick {
    /// Hidden app `index` (in the panel's order) clicked, or right-clicked for its menu.
    Chosen(usize, bool),
}

type Queue = Rc<RefCell<Vec<(u32, WPARAM, i32, i32)>>>;

/// The panel window and its state; the dock owns it and paints it through [`crate::surfaces::DockSurfaces`].
pub struct OverflowPanel {
    pub(crate) surface: Surface,
    queue: Queue,
    pub(crate) grid: OverflowGrid,
    pub(crate) scroll: f32,
    /// Keys of the apps shown, in order.
    pub(crate) keys: Vec<String>,
    pub(crate) anchor: RECT,
    pub(crate) presses: HashMap<usize, ButtonPress>,
    hover: Option<usize>,
    down: Option<usize>,
    pub(crate) shown: Tween,
    leaving: bool,
    close_at: Option<Instant>,
    pub(crate) dirty: bool,
}

impl OverflowPanel {
    pub fn new(comp: &WinComp) -> WinResult<Self> {
        let mut surface = Surface::new(comp, "One TaskBar \u{b7} \u{c228}\u{aca8}\u{c9c4} \u{c571}", false, true)?;
        surface.set_dock_glass(true);
        let queue: Queue = Rc::default();
        let sink = Rc::clone(&queue);
        let hwnd = surface.hwnd();
        let mut tracking = false;
        surface.set_message_handler(Some(Box::new(move |msg, w: WPARAM, l: LPARAM| {
            let (x, y) = ((l.0 & 0xFFFF) as i16 as i32, ((l.0 >> 16) & 0xFFFF) as i16 as i32);
            match msg {
                WM_MOUSEMOVE if !tracking => {
                    let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    // SAFETY: leave tracking for the panel's own window.
                    tracking = unsafe { TrackMouseEvent(&mut track) }.is_ok();
                }
                WM_MOUSELEAVE => tracking = false,
                WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONUP | WM_MOUSEWHEEL => {}
                _ => return None,
            }
            sink.borrow_mut().push((msg, w, x, y));
            Some(LRESULT(0))
        })));
        Ok(Self {
            surface,
            queue,
            grid: OverflowGrid::compute(1, 1920.0, 1080.0),
            scroll: 0.0,
            keys: Vec::new(),
            anchor: RECT::default(),
            presses: HashMap::new(),
            hover: None,
            down: None,
            shown: Tween { from: 0.0, to: 0.0, value: 0.0, ..Tween::default() },
            leaving: false,
            close_at: None,
            dirty: false,
        })
    }

    /// On screen and not on its way out.
    pub fn open(&self) -> bool {
        self.surface.visible() && !self.leaving
    }

    /// Starts showing for `keys` beside `anchor`; the caller has placed and painted it.
    pub(crate) fn begin(&mut self, keys: Vec<String>, anchor: RECT, motion: MotionStyle) {
        self.keys = keys;
        self.anchor = anchor;
        self.scroll = 0.0;
        self.hover = None;
        self.down = None;
        self.presses.clear();
        self.close_at = None;
        self.leaving = false;
        self.shown = Tween { from: 0.0, to: 0.0, value: 0.0, ..Tween::default() };
        self.shown.start(1.0, 0.34, 1.0, motion.enabled);
        self.apply();
    }

    /// Slides out (`Close`); hidden once it is done.
    pub fn close(&mut self, motion: MotionStyle) {
        if !self.open() {
            return;
        }
        self.close_at = None;
        self.leaving = true;
        self.shown.start(0.0, 0.145, 1.0, motion.enabled);
        if !self.shown.moving() {
            self.end();
        }
    }

    /// Gone at once (`End`): with the dock, or after a pick.
    pub fn end(&mut self) {
        self.leaving = false;
        self.close_at = None;
        self.surface.hide();
    }

    /// The pointer left the key or the panel: close unless it comes back in time (`ScheduleClose`).
    pub fn schedule_close(&mut self) {
        if self.open() && self.close_at.is_none() {
            self.close_at = Some(Instant::now() + CLOSE_DELAY);
        }
    }

    /// The pointer is on the key again (`KeepOpen`).
    pub fn keep_open(&mut self) {
        self.close_at = None;
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.close_at
    }

    pub fn moving(&self) -> bool {
        self.surface.visible() && (self.shown.moving() || self.presses.values().any(ButtonPress::moving))
    }

    fn apply(&mut self) {
        let t = self.shown.value.clamp(0.0, 1.0);
        self.surface.set_content_motion(t, 0.965 + 0.035 * t, 0.5, 1.0, 12.0 * (1.0 - t));
        self.surface.set_plate_opacity(t);
        self.surface.set_backdrop_opacity(t);
    }

    /// Handles its pointer messages, steps its motion and its close deadline. Returns a pick for the dock.
    pub(crate) fn frame(&mut self, dt: f64, motion: MotionStyle) -> Option<OverflowPick> {
        let MotionStyle { version, enabled, .. } = motion;
        let mut pick = None;
        let events = std::mem::take(&mut *self.queue.borrow_mut());
        let scale = self.surface.scale();
        let count = self.keys.len();
        for (message, w, x, y) in events {
            if self.leaving {
                continue;
            }
            let (x, y) = (x as f32 / scale, y as f32 / scale);
            let at = self.grid.hit(count, x, y, self.scroll);
            match message {
                WM_MOUSEMOVE | WM_MOUSELEAVE => {
                    if message == WM_MOUSEMOVE {
                        self.keep_open();
                    } else {
                        self.schedule_close();
                    }
                    let next = if message == WM_MOUSELEAVE { None } else { at };
                    if next != self.hover {
                        if let Some(i) = self.hover {
                            self.presses.entry(i).or_default().leave(version, enabled);
                        }
                        self.hover = next;
                        if let Some(i) = next {
                            self.presses.entry(i).or_default().enter(version, enabled);
                        }
                    }
                }
                WM_MOUSEWHEEL => {
                    let delta = ((w.0 >> 16) & 0xFFFF) as u16 as i16 as f32 / 120.0;
                    let scroll = (self.scroll - delta * CELL_HEIGHT).clamp(0.0, self.grid.scroll_most);
                    if scroll != self.scroll {
                        self.scroll = scroll;
                        self.dirty = true;
                    }
                }
                WM_LBUTTONDOWN => {
                    self.down = at;
                    if let Some(i) = at {
                        self.presses.entry(i).or_default().down(version, enabled);
                    }
                }
                WM_LBUTTONUP | WM_RBUTTONUP => {
                    let menu = message == WM_RBUTTONUP;
                    let down = self.down.take();
                    match at {
                        Some(i) if menu || down == Some(i) => {
                            self.end();
                            pick = Some(OverflowPick::Chosen(i, menu));
                        }
                        _ => {
                            if let Some(i) = down {
                                self.presses.entry(i).or_default().up(false, version, enabled);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let mut pressing = false;
        for press in self.presses.values_mut() {
            press.step(dt);
            pressing |= press.moving();
        }
        if pressing {
            self.dirty = true;
        }
        if self.shown.moving() {
            self.shown.step(dt);
            self.apply();
            if self.leaving && !self.shown.moving() {
                self.end();
            }
        }
        if self.close_at.is_some_and(|at| Instant::now() >= at) {
            self.close_at = None;
            if !self.pointer_inside() {
                self.close(motion);
            }
        }
        pick
    }

    /// The pointer over the panel or its key (`kCloseTimer`'s check).
    fn pointer_inside(&self) -> bool {
        let mut at = POINT::default();
        let mut window = RECT::default();
        // SAFETY: plain cursor and window reads.
        let ok = unsafe { GetCursorPos(&mut at).is_ok() && GetWindowRect(self.surface.hwnd(), &mut window).is_ok() };
        let inside = |r: &RECT| at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom;
        ok && (inside(&window) || inside(&self.anchor))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grid_takes_up_to_eight_columns_and_scrolls_past_276() {
        let three = OverflowGrid::compute(3, 1440.0, 900.0);
        assert_eq!((three.columns, three.width, three.height, three.scroll_most), (3, 3.0 * 50.0 + 24.0, 52.0 + 24.0, 0.0));
        let many = OverflowGrid::compute(40, 1440.0, 900.0);
        assert_eq!((many.columns, many.height), (8, 276.0));
        assert_eq!(many.scroll_most, 5.0 * 52.0 + 24.0 - 276.0);
        assert_eq!(OverflowGrid::compute(40, 300.0, 900.0).columns, 5, "a narrow screen keeps fewer");
        assert_eq!(OverflowGrid::compute(40, 1440.0, 300.0).height, 190.0, "a short one keeps 110 free");
        // Hits by cell, scrolled, and none past the last app.
        assert_eq!(many.hit(40, 12.0 + 50.0 + 5.0, 12.0 + 5.0, 0.0), Some(1));
        assert_eq!(many.hit(40, 12.0 + 5.0, 12.0 + 5.0, 52.0), Some(8));
        assert_eq!(three.hit(3, 12.0 + 5.0, 12.0 + 52.0 + 5.0, 0.0), None);
        assert_eq!((three.hit(3, 5.0, 20.0, 0.0), many.cell(9, 10.0)), (None, (62.0, 54.0)));
    }

    #[test]
    fn the_panel_sits_beside_the_key_inside_the_monitor() {
        let area = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let key = RECT { left: 900, top: 1000, right: 946, bottom: 1044 };
        let above = beside(&key, 200, 100, &area, Edge::Bottom, 12);
        assert_eq!((above.left, above.bottom), (823, 988));
        let below = beside(&RECT { top: 10, bottom: 54, ..key }, 200, 100, &area, Edge::Top, 12);
        assert_eq!(below.top, 66);
        let right = beside(&RECT { left: 12, right: 56, top: 500, bottom: 546 }, 200, 100, &area, Edge::Left, 12);
        assert_eq!((right.left, right.top), (68, 473));
        let clamped = beside(&RECT { left: 1900, right: 1920, ..key }, 200, 100, &area, Edge::Bottom, 12);
        assert_eq!(clamped.right, 1912, "8 inside the edge");
    }
}
