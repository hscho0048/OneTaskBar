//! The calendar (`native/src/launcher/CalendarPanel.cpp`, C# CalendarWindow, non-Dex): a 346 x 370 glass panel
//! beside the panel or bar whose clock opened it: "yyyy년 M월" (19 semibold) with previous / next keys, the weekday
//! names and six weeks of days (today on #3478FD, the chosen day on the card face, Sundays red, other months faded),
//! and "오늘" at the bottom.

use std::time::{Duration, Instant};

use otb_core::{Color, Point, Rect};
use otb_widgets::text::TextAlign;
use windows::Win32::Foundation::{RECT, SYSTEMTIME};
use windows::core::Result as WinResult;

use crate::panel::{Painter, PanelContent, Placing};

const PREVIOUS: i32 = 1;
const NEXT: i32 = 2;
const TODAY: i32 = 3;
const DAYS: i32 = 100;
const BACK: &str = "M15,5 L8,12 15,19";
const CHEVRON: &str = "M8,5 L15,12 8,19";

/// A day: (year, month 1-12, day).
pub type Day = (i32, i32, i32);

pub fn days_in(year: i32, month: i32) -> i32 {
    const DAYS: [i32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    if month == 2 && leap { 29 } else { DAYS[(month - 1) as usize] }
}

/// Day of the week (0 Sunday), Sakamoto's form of Zeller's rule. The weeks always begin on Sunday, as in C++ (and
/// C#), whatever the locale's `LOCALE_IFIRSTDAYOFWEEK` says.
pub fn weekday(year: i32, month: i32, day: i32) -> i32 {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if month < 3 { year - 1 } else { year };
    (y + y / 4 - y / 100 + y / 400 + T[(month - 1) as usize] + day) % 7
}

/// The month `months` away from `(year, month)`.
pub fn moved(year: i32, month: i32, months: i32) -> (i32, i32) {
    let index = year * 12 + month - 1 + months;
    (index.div_euclid(12), index.rem_euclid(12) + 1)
}

/// Cell `i` (0..42) of the month's six weeks: the day it shows.
pub fn cell(year: i32, month: i32, i: i32) -> Day {
    let day = i - weekday(year, month, 1) + 1;
    if day < 1 {
        let (y, m) = moved(year, month, -1);
        return (y, m, day + days_in(y, m));
    }
    if day > days_in(year, month) {
        let (y, m) = moved(year, month, 1);
        return (y, m, day - days_in(year, month));
    }
    (year, month, day)
}

/// Today, and when the next local midnight comes.
fn local_today() -> (Day, Instant) {
    // SAFETY: reads the local time.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let past = (u64::from(t.wHour) * 3600 + u64::from(t.wMinute) * 60 + u64::from(t.wSecond)) * 1000 + u64::from(t.wMilliseconds);
    let left = Duration::from_millis((86_400_000 - past.min(86_399_999)) + 50);
    ((i32::from(t.wYear), i32::from(t.wMonth), i32::from(t.wDay)), Instant::now() + left)
}

#[derive(Default)]
pub struct Calendar {
    /// The panel or bar it opened beside (screen pixels), if any.
    pub anchor: Option<RECT>,
    shown: (i32, i32),
    selected: Day,
    today: Day,
    midnight: Option<Instant>,
}

impl Calendar {
    fn go(&mut self, months: i32) {
        self.shown = moved(self.shown.0, self.shown.1, months);
    }
}

impl PanelContent for Calendar {
    fn load(&mut self) {
        let (today, at) = local_today();
        (self.today, self.midnight) = (today, Some(at));
        self.selected = self.today;
        self.shown = (self.today.0, self.today.1);
    }

    fn due(&self) -> Option<Instant> {
        self.midnight
    }

    /// Past midnight (or the clock moved): today's mark moves; a chosen today goes with it.
    fn time_changed(&mut self) -> bool {
        let (today, at) = local_today();
        self.midnight = Some(at);
        if today == self.today {
            return false;
        }
        if self.selected == self.today {
            self.selected = today;
        }
        self.today = today;
        true
    }

    fn preferred(&self) -> (f32, f32) {
        (346.0, 370.0)
    }

    fn mirrors(&self) -> bool {
        false
    }

    /// Above the panel it came from with the right edges lined up; left of it (12 apart, the tops level) when there
    /// is no room, or right of it; inside the work area.
    fn position(&self, (w, h): (f32, f32), at: &Placing) -> Point {
        let work = at.work;
        let (mut x, mut y) = (work.right - w, work.bottom - h);
        if let Some(anchor) = self.anchor {
            let a = at.dips(anchor);
            let above = a.top - h - 12.0;
            (x, y) = (a.left - w - 12.0, a.top);
            if above >= work.top + 8.0 {
                (x, y) = (a.right - w, above);
            } else if x < work.left {
                x = a.right + 12.0;
            }
        }
        Point::new(x.min(work.right - w).max(work.left), y.min(work.bottom - h).max(work.top))
    }

    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let (ink, soft) = (p.ink(), p.muted());
        let (left, right, top, bottom) = (18.0, p.width - 18.0, 18.0, p.height - 18.0);
        let (year, month) = self.shown;
        let first = SYSTEMTIME { wYear: year as u16, wMonth: month as u16, wDay: 1, ..Default::default() };
        let title = otb_shell::i18n::format_date(&first, "yyyy년 M월");
        let previous = Rect::from_ltrb(right - 64.0, top + 6.0, right - 32.0, top + 38.0);
        let next = Rect::from_ltrb(right - 32.0, top + 6.0, right, top + 38.0);
        p.reveal_row(0, |p| {
            p.label(&title, 19.0, 600, TextAlign::Leading, Rect::from_ltrb(left, top, right - 70.0, top + 44.0), ink)?;
            p.press(PREVIOUS, previous, |p| p.glyph(BACK, Point::new(previous.left + 16.0, previous.top + 16.0), 17.0, ink))?;
            p.press(NEXT, next, |p| p.glyph(CHEVRON, Point::new(next.left + 16.0, next.top + 16.0), 17.0, ink))
        })?;
        let today_key = Rect::from_ltrb(left, bottom - 34.0, right, bottom);
        let today_word = otb_i18n::t("오늘");
        p.reveal_row(1, |p| {
            p.press(TODAY, today_key, |p| {
                p.card(today_key, 17.0)?;
                p.label(&today_word, 13.0, 400, TextAlign::Center, today_key, ink)
            })
        })?;
        let (today, selected) = (self.today, self.selected);
        p.reveal_row(2, |p| {
            // Seven rows of seven: the names (12, muted), then the days (13; buttons 2 apart, radius 18).
            let grid_top = top + 54.0;
            let (cell_w, cell_h) = ((right - left) / 7.0, (today_key.top - 10.0 - grid_top) / 7.0);
            for (c, name) in ["일", "월", "화", "수", "목", "금", "토"].iter().enumerate() {
                let x = left + c as f32 * cell_w;
                p.label(&otb_i18n::t(name), 12.0, 400, TextAlign::Center, Rect::from_ltrb(x, grid_top, x + cell_w, grid_top + cell_h), soft)?;
            }
            for i in 0..42 {
                let day = cell(year, month, i);
                let (column, row) = ((i % 7) as f32, (i / 7 + 1) as f32);
                let r = Rect::from_ltrb(left + column * cell_w + 2.0, grid_top + row * cell_h + 2.0, left + (column + 1.0) * cell_w - 2.0, grid_top + (row + 1.0) * cell_h - 2.0);
                p.press(DAYS + i, r, |p| {
                    // The today and chosen marks are true circles, not ovals.
                    let radius = 18.0f32.min(r.width().min(r.height()) / 2.0);
                    let centre = Point::new((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
                    if day == today {
                        p.circle(centre, radius, Color::from_rgba8(0x34, 0x78, 0xFD, 0xFF))?;
                    } else if day == selected {
                        p.card(Rect::from_ltrb(centre.x - radius, centre.y - radius, centre.x + radius, centre.y + radius), radius)?;
                    }
                    let mut color = if day == today {
                        Color::from_rgba8(0xF4, 0xF8, 0xF5, 0xFF)
                    } else if column == 0.0 {
                        Color::from_rgba8(0xE6, 0x6B, 0x71, 0xFF)
                    } else {
                        ink
                    };
                    if day.1 != month {
                        color = Color::new(color.r, color.g, color.b, color.a * 0.35);
                    }
                    p.label(&day.2.to_string(), 13.0, 400, TextAlign::Center, r, color)
                })?;
            }
            Ok(())
        })
    }

    fn pressed(&mut self, id: i32) {
        match id {
            PREVIOUS => self.go(-1),
            NEXT => self.go(1),
            TODAY => self.load(),
            _ if (DAYS..DAYS + 42).contains(&id) => {
                // A day is chosen and its month shows.
                let day = cell(self.shown.0, self.shown.1, id - DAYS);
                self.selected = day;
                self.shown = (day.0, day.1);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_weeks_begin_on_sunday_with_the_months_around() {
        assert_eq!(weekday(2026, 12, 1), 2, "1 Dec 2026 is a Tuesday");
        assert_eq!(days_in(2024, 2), 29);
        assert_eq!(days_in(2100, 2), 28);
        assert_eq!(moved(2026, 12, 1), (2027, 1));
        assert_eq!(moved(2026, 1, -1), (2025, 12));
        assert_eq!(cell(2026, 12, 0), (2026, 11, 29), "two days of November lead");
        assert_eq!(cell(2026, 12, 2), (2026, 12, 1));
        assert_eq!(cell(2026, 12, 41), (2027, 1, 9));
        let mut c = Calendar::default();
        c.load();
        c.shown = (2026, 12);
        c.pressed(DAYS);
        assert_eq!((c.selected, c.shown), ((2026, 11, 29), (2026, 11)), "a faded day brings its month");
        // Midnight passed while it was open: today's mark moves, a chosen today with it.
        c.today = (2000, 1, 1);
        c.selected = c.today;
        assert!(c.time_changed());
        assert!(c.selected == c.today && c.today != (2000, 1, 1));
        assert!(!c.time_changed(), "nothing more until the next midnight");
        assert!(c.due().is_some_and(|at| at > Instant::now()));
    }
}
