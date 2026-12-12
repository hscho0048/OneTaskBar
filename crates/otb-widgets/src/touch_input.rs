//! Deferred touch-to-mouse pointer adapter preventing re-entrant dispatch UAF (`native/src/ui/TouchInput.h`, `TouchInput.cpp`, §6.2 #7).

use std::collections::VecDeque;

use otb_core::Point;

pub const HOLD_MS: u64 = 350;
pub const CONTEXT_HOLD_MS: u64 = 600;
pub const WHEEL_DELTA: i32 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchScroll {
    None,
    Pixels,
    Pages,
    Swipe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerEventKind {
    Down,
    Update,
    Up,
    Cancel,
    CaptureChanged,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointerSample {
    pub kind: PointerEventKind,
    pub id: u32,
    pub primary: bool,
    pub in_contact: bool,
    pub screen_point: Point,
    pub time_ms: u64,
    pub dpi_scale: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EmittedMouseEvent {
    Move { left_down: bool, screen_point: Point },
    LeftDown { screen_point: Point },
    LeftUp { screen_point: Point },
    RightUp { screen_point: Point },
    CancelMode { screen_point: Point },
    MouseLeave { screen_point: Point },
    MouseWheel { delta: i32, screen_point: Point },
}

/// Primary touch contact translator emitting events into a deferred queue (`TouchInput.cpp:55-173`).
///
/// Consumers drain `take_pending()` after `feed()` returns so callbacks cannot trigger re-entrant
/// `WndProc` mutations on an active borrow (`§6.2 #7`).
#[derive(Debug)]
pub struct TouchInput {
    contact: Option<u32>,
    recent_contact: Option<u32>,
    recent_at_ms: u64,
    origin: Point,
    last: Point,
    began_ms: u64,
    mode: TouchScroll,
    panning: bool,
    horizontal: bool,
    dragged: bool,
    wheel_remainder: f64,
    queue: VecDeque<EmittedMouseEvent>,
}

impl Default for TouchInput {
    fn default() -> Self {
        Self::new()
    }
}

impl TouchInput {
    pub fn new() -> Self {
        Self {
            contact: None,
            recent_contact: None,
            recent_at_ms: 0,
            origin: Point::default(),
            last: Point::default(),
            began_ms: 0,
            mode: TouchScroll::None,
            panning: false,
            horizontal: false,
            dragged: false,
            wheel_remainder: 0.0,
            queue: VecDeque::with_capacity(8),
        }
    }

    #[inline]
    pub fn active(&self) -> bool {
        self.contact.is_some()
    }

    #[inline]
    pub fn active_contact(&self) -> Option<u32> {
        self.contact
    }

    #[inline]
    pub fn panning(&self) -> bool {
        self.panning
    }

    #[inline]
    pub fn last_point(&self) -> Point {
        self.last
    }

    #[inline]
    pub fn is_recent(&self, id: u32, now_ms: u64) -> bool {
        self.recent_contact == Some(id) && now_ms.saturating_sub(self.recent_at_ms) < 2000
    }

    /// Drains all deferred mouse/wheel events in FIFO order without borrowing during callback execution.
    pub fn drain(&mut self) -> Vec<EmittedMouseEvent> {
        self.queue.drain(..).collect()
    }

    pub fn cancel(&mut self) {
        if self.contact.is_none() {
            return;
        }
        self.contact = None;
        if !self.panning {
            self.queue.push_back(EmittedMouseEvent::CancelMode {
                screen_point: self.last,
            });
        }
        self.queue.push_back(EmittedMouseEvent::MouseLeave {
            screen_point: self.last,
        });
        self.panning = false;
    }

    pub fn feed(&mut self, sample: PointerSample, scroll_mode: TouchScroll) {
        if sample.id == 0 {
            return;
        }
        self.recent_contact = Some(sample.id);
        self.recent_at_ms = sample.time_ms;

        match sample.kind {
            PointerEventKind::Down => {
                if self.contact.is_some() || !sample.primary {
                    return;
                }
                self.contact = Some(sample.id);
                self.origin = sample.screen_point;
                self.last = sample.screen_point;
                self.began_ms = sample.time_ms;
                self.panning = false;
                self.horizontal = false;
                self.dragged = false;
                self.wheel_remainder = 0.0;
                self.mode = scroll_mode;

                self.queue.push_back(EmittedMouseEvent::Move {
                    left_down: false,
                    screen_point: self.last,
                });
                self.queue.push_back(EmittedMouseEvent::LeftDown {
                    screen_point: self.last,
                });
            }
            PointerEventKind::Cancel | PointerEventKind::CaptureChanged => {
                if self.contact == Some(sample.id) {
                    self.cancel();
                }
            }
            PointerEventKind::Update => {
                if self.contact != Some(sample.id) {
                    return;
                }
                if !sample.in_contact {
                    self.cancel();
                    return;
                }
                let scale = sample.dpi_scale.max(0.5) as f64;
                let dx = (sample.screen_point.x - self.origin.x) as f64;
                let dy = (sample.screen_point.y - self.origin.y) as f64;
                let slop = 8.0 * scale;
                let moved = dx.abs().max(dy.abs()) >= slop;
                let elapsed = sample.time_ms.saturating_sub(self.began_ms);

                if !self.panning
                    && !self.dragged
                    && self.mode != TouchScroll::None
                    && moved
                    && elapsed < HOLD_MS
                    && (self.mode == TouchScroll::Pages || dy.abs() >= dx.abs())
                {
                    self.panning = true;
                    self.horizontal = self.mode == TouchScroll::Pages && dx.abs() > dy.abs();
                    self.queue.push_back(EmittedMouseEvent::CancelMode {
                        screen_point: self.origin,
                    });
                }

                if self.panning {
                    self.emit_pan(sample.screen_point, scale);
                } else if self.mode == TouchScroll::None
                    || elapsed >= HOLD_MS
                    || (self.mode == TouchScroll::Swipe && dx.abs() > dy.abs())
                {
                    self.dragged = self.dragged || moved;
                    self.queue.push_back(EmittedMouseEvent::Move {
                        left_down: true,
                        screen_point: sample.screen_point,
                    });
                }
                self.last = sample.screen_point;
            }
            PointerEventKind::Up => {
                if self.contact != Some(sample.id) {
                    return;
                }
                let was_panning = self.panning;
                self.contact = None;
                self.last = sample.screen_point;
                let scale = sample.dpi_scale.max(0.5) as f64;
                let dx = (self.last.x - self.origin.x) as f64;
                let dy = (self.last.y - self.origin.y) as f64;
                let slop = 8.0 * scale;
                let moved = dx.abs().max(dy.abs()) >= slop;

                if !was_panning {
                    if !self.dragged
                        && ((moved && self.mode != TouchScroll::None)
                            || sample.time_ms.saturating_sub(self.began_ms) >= CONTEXT_HOLD_MS)
                    {
                        self.queue.push_back(EmittedMouseEvent::CancelMode {
                            screen_point: self.last,
                        });
                        if !moved {
                            self.queue.push_back(EmittedMouseEvent::RightUp {
                                screen_point: self.last,
                            });
                        }
                    } else {
                        if moved && !self.dragged {
                            self.queue.push_back(EmittedMouseEvent::Move {
                                left_down: true,
                                screen_point: self.last,
                            });
                        }
                        self.queue.push_back(EmittedMouseEvent::LeftUp {
                            screen_point: self.last,
                        });
                    }
                }
                self.queue.push_back(EmittedMouseEvent::MouseLeave {
                    screen_point: self.last,
                });
                self.panning = false;
            }
        }
    }

    fn emit_pan(&mut self, at: Point, scale: f64) {
        let distance = if self.horizontal {
            (at.x - self.last.x) as f64 / scale
        } else {
            (at.y - self.last.y) as f64 / scale
        };
        if self.mode == TouchScroll::Pages {
            self.wheel_remainder += distance;
            while self.wheel_remainder.abs() >= 48.0 {
                let dir = if self.wheel_remainder > 0.0 { 1 } else { -1 };
                self.wheel_remainder -= (dir as f64) * 48.0;
                self.queue.push_back(EmittedMouseEvent::MouseWheel {
                    delta: dir * WHEEL_DELTA,
                    screen_point: at,
                });
            }
        } else {
            self.wheel_remainder += distance * (WHEEL_DELTA as f64) / 48.0;
            let delta = self.wheel_remainder as i32;
            self.wheel_remainder -= delta as f64;
            if delta != 0 {
                self.queue.push_back(EmittedMouseEvent::MouseWheel {
                    delta: delta.clamp(-32767, 32767),
                    screen_point: at,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defers_events_into_queue_and_transitions_cleanly_to_pan() {
        let mut ti = TouchInput::new();
        ti.feed(
            PointerSample {
                kind: PointerEventKind::Down,
                id: 7,
                primary: true,
                in_contact: true,
                screen_point: Point::new(100.0, 200.0),
                time_ms: 1000,
                dpi_scale: 1.0,
            },
            TouchScroll::Pixels,
        );
        let events = ti.drain();
        assert_eq!(events.len(), 2);
        assert!(matches!(events[0], EmittedMouseEvent::Move { left_down: false, .. }));
        assert!(matches!(events[1], EmittedMouseEvent::LeftDown { .. }));

        // Pan beyond 8 DIP slop vertically.
        ti.feed(
            PointerSample {
                kind: PointerEventKind::Update,
                id: 7,
                primary: true,
                in_contact: true,
                screen_point: Point::new(100.0, 224.0),
                time_ms: 1050,
                dpi_scale: 1.0,
            },
            TouchScroll::Pixels,
        );
        assert!(ti.panning());
        let pan_events = ti.drain();
        assert!(matches!(pan_events[0], EmittedMouseEvent::CancelMode { .. }));
        assert!(matches!(pan_events[1], EmittedMouseEvent::MouseWheel { delta: 60, .. }));
    }
}
