//! A widget's tile (`WidgetTiles.cpp`, C# InfoTile): drawn at its design size (cells of 88 with 14 between) and
//! scaled into the card by the host; spots record the presses it takes. This part: the digital clock, the calendar,
//! today's date and the year's progress, with the shared ring and bar.

use std::collections::BTreeMap;

use otb_core::{Point, Rect};
use otb_widgets::text::TextAlign;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::core::Result as WinResult;

use crate::holidays::{days_from, holidays_for, weekday};
use crate::scheme::TileScheme;
use crate::tile_paint::TilePainter;

pub const CELL: f32 = 88.0;
pub const GAP: f32 = 14.0;

/// The span of `cells` cells.
pub fn span(cells: u32) -> f32 {
    cells as f32 * CELL + cells.saturating_sub(1) as f32 * GAP
}

fn days_in(year: i32, month: u32) -> u32 {
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn date(now: &SYSTEMTIME, pattern: &str) -> String {
    otb_shell::i18n::format_date(now, pattern)
}

/// "N%" of a share, rounded.
pub fn percent(share: f64) -> String {
    format!("{}%", (share.clamp(0.0, 1.0) * 100.0 + 0.5).floor() as i32)
}

/// One widget's tile and what it keeps between drawings.
#[derive(Debug, Clone, Default)]
pub struct WidgetTile {
    pub family: String,
    pub columns: u32,
    pub rows: u32,
    /// The calendar: months from this one.
    pub calendar_shift: i32,
    holidays: BTreeMap<i32, String>,
    holiday_year: i32,
    /// The dual clock's other zone (`DualClockZone`, a Windows zone id).
    pub dual_zone: String,
    /// The battery rings' thickness (`WidgetRingThickness`).
    pub ring: f32,
    /// The batteries the gauges show, read by the host off the UI thread.
    pub levels: Vec<crate::tiles_clock::Level>,
    /// The load and network tiles' readings between draws, and the Wi-Fi the host gives.
    pub live: crate::tiles_extra::Live,
    /// What plays now, as the host gives it (the cover made on this widget's canvas).
    pub media: Option<crate::tiles_action::MediaView>,
    /// The reminder list's first shown row and the last it can start at.
    pub list_first: i32,
    pub list_last: i32,
    /// The reminders as last drawn (a press finishes the one it shows).
    pub todo: Vec<String>,
    /// The weather as the host last read it (`otb_system::weather::Weather`).
    pub weather: crate::tiles_weather::WeatherView,
    /// The dock's pinned apps in its order, each with its icon once decoded (made on this widget's canvas).
    pub apps: Vec<Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap>>,
    /// The photo, decoded and scaled on a worker and made on this widget's canvas; `preview` in the gallery.
    pub photo: Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap>,
    pub preview: bool,
}

impl WidgetTile {
    pub fn new(family: &str, columns: u32, rows: u32) -> Self {
        Self { family: family.into(), columns, rows, ring: 5.0, ..Self::default() }
    }

    pub fn width(&self) -> f32 {
        span(self.columns)
    }

    pub fn height(&self) -> f32 {
        span(self.rows)
    }

    /// One-row wide tiles are pills; others keep the card corner.
    pub fn pill(&self) -> bool {
        self.rows == 1 && self.columns > 1
    }

    /// Whether this family and span is one the tiles draw (`Known`).
    pub fn known(&self) -> bool {
        let (c, r) = (self.columns, self.rows);
        match self.family.as_str() {
            "clock-digital" | "calendar" | "moon" | "rain" | "gauges" | "clock-analog" | "clock-dual" | "care" | "player" => true,
            "weather" => c <= 2,
            "power-list" => r == 2,
            "search" => r == 1,
            "todo" | "progress" | "system" | "network" | "storage" | "apps" => c >= 2,
            "date" => r <= 2 && c <= 2,
            "photo" => c >= 2 && r >= 2,
            _ => false,
        }
    }

    /// The `index`th reminder as last drawn.
    pub fn todo_shown(&self, index: usize) -> Option<String> {
        self.todo.get(index).cloned()
    }

    /// The next redraw in milliseconds from `now` (`NextChange`): clocks and calendars with the minute.
    pub fn next_change(&self, now: &SYSTEMTIME) -> u32 {
        let on_battery = {
            let mut power = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
            // SAFETY: a plain power status read.
            unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut power) }.is_ok() && power.ACLineStatus == 0
        };
        match self.family.as_str() {
            "weather" | "rain" | "storage" | "apps" => 60_000,
            "gauges" | "power-list" => {
                if on_battery {
                    30_000
                } else {
                    10_000
                }
            }
            "moon" | "player" | "search" => 3_600_000,
            // The second hand only moves on external power.
            "clock-analog" if !on_battery => 1000 - u32::from(now.wMilliseconds) + 5,
            "care" => 30_000,
            // The first reading comes a second after the first draw.
            "system" if self.live.load.is_none() => 1000,
            "network" if self.live.rates.is_none() => 1000,
            "system" | "network" => {
                if on_battery {
                    10_000
                } else {
                    3_000
                }
            }
            _ => (60 - u32::from(now.wSecond)) * 1000 - u32::from(now.wMilliseconds) + 20,
        }
    }

    /// A press on spot `id`: true when the tile changed (it is drawn again).
    pub fn press(&mut self, id: i32) -> bool {
        if self.family != "calendar" {
            return false;
        }
        // A month back or on (at most 1200); the title returns to this month.
        match id {
            1 => self.calendar_shift = (self.calendar_shift - 1).max(-1200),
            3 => self.calendar_shift = (self.calendar_shift + 1).min(1200),
            2 => self.calendar_shift = 0,
            _ => return false,
        }
        true
    }

    /// Draws the tile's content (the card is the host's).
    pub fn draw(&mut self, p: &mut TilePainter<'_, '_>, scheme: &TileScheme, now: &SYSTEMTIME) -> WinResult<()> {
        p.spots.clear();
        let family = self.family.clone();
        match family.as_str() {
            "clock-digital" => self.draw_clock(p, scheme, now),
            "calendar" => self.draw_calendar(p, scheme, now),
            "date" => self.draw_date(p, scheme, now),
            "progress" => self.draw_progress(p, scheme, now),
            other => crate::tiles_more::draw(self, other, p, scheme, now),
        }
    }

    /// `DigitalClockTile`: a 2 x 2 has the date at the top left and the period with the time at the bottom left; the
    /// other spans centre the period over the time.
    fn draw_clock(&self, p: &mut TilePainter<'_, '_>, scheme: &TileScheme, now: &SYSTEMTIME) -> WinResult<()> {
        let (w, h) = (self.width(), self.height());
        let hour = if now.wHour.is_multiple_of(12) { 12 } else { now.wHour % 12 };
        let time = format!("{hour}:{:02}", now.wMinute);
        let period = otb_i18n::t(if now.wHour < 12 { "오전" } else { "오후" });
        let (wide, tall) = (self.columns == 4, self.rows == 2);
        if tall && !wide {
            let day = date(now, "M월 d일\ndddd");
            let day_h = p.text_height(&day, 14.0, 600, w - 32.0);
            p.paragraph(&day, 14.0, 600, TextAlign::Leading, Rect::from_ltrb(16.0, 16.0, w - 16.0, 16.0 + day_h), scheme.ink)?;
            let clock_h = p.text_height(&time, 38.0, 600, 400.0);
            let period_h = p.text_height(&period, 12.0, 400, 100.0);
            let period_w = p.text_width(&period, 12.0, 400) + 1.0;
            let foot = h - 14.0;
            p.label(&period, 12.0, 400, TextAlign::Leading, Rect::from_ltrb(16.0, foot - 8.0 - period_h, 16.0 + period_w, foot - 8.0), scheme.muted)?;
            return p.label(&time, 38.0, 600, TextAlign::Leading, Rect::from_ltrb(16.0 + period_w + 4.0, foot - clock_h, w - 12.0, foot), scheme.ink);
        }
        let size = if wide {
            if tall { 60.0 } else { 44.0 }
        } else if tall {
            38.0
        } else if self.columns == 1 {
            22.0
        } else {
            24.0
        };
        let period_size = if tall { 12.0 } else { 11.0 };
        let clock_h = p.text_height(&time, size, 600, 400.0);
        let period_h = p.text_height(&period, period_size, 400, 100.0);
        let top = (h - clock_h - period_h) / 2.0;
        p.label(&period, period_size, 400, TextAlign::Center, Rect::from_ltrb(0.0, top, w, top + period_h), scheme.muted)?;
        p.label(&time, size, 600, TextAlign::Center, Rect::from_ltrb(0.0, top + period_h, w, top + period_h + clock_h), scheme.ink)
    }

    /// `CalendarTile`: ‹ the month ›, the weekday names, the month's weeks (today on the track colour, Sundays,
    /// Saturdays and holidays coloured); 4 x 4 is a full page with larger type.
    fn draw_calendar(&mut self, p: &mut TilePainter<'_, '_>, scheme: &TileScheme, now: &SYSTEMTIME) -> WinResult<()> {
        use otb_core::Color;
        let large = self.columns >= 3 || self.rows >= 3;
        let (w, h) = (self.width(), self.height());
        let margin = if large { 18.0 } else { 8.0 };
        let (title_size, name_size, day_size, key, arrow): (f32, f32, f32, f32, f32) = if large { (24.0, 15.0, 20.0, 38.0, 26.0) } else { (16.0, 11.0, 12.5, 24.0, 18.0) };
        let shifted = i32::from(now.wMonth) - 1 + self.calendar_shift;
        let year = i32::from(now.wYear) + shifted.div_euclid(12);
        let month = shifted.rem_euclid(12) as u32 + 1;
        if self.holiday_year != year {
            (self.holidays, self.holiday_year) = (holidays_for(year), year);
        }
        let lum = |c: Color| c.r * 0.2126 + c.g * 0.7152 + c.b * 0.0722;
        let pale = lum(scheme.ink) > 0.5;
        let (mut sunday, mut saturday) = if pale {
            (Color::from_rgba8(0xFF, 0xA8, 0xA8, 255), Color::from_rgba8(0xA9, 0xCC, 0xFF, 255))
        } else {
            (Color::from_rgba8(0x9A, 0x22, 0x33, 255), Color::from_rgba8(0x16, 0x47, 0x9B, 255))
        };
        if scheme.coloured {
            (sunday, saturday) = (Color::from_rgba8(0xFF, 0xE0, 0x9A, 255), Color::from_rgba8(0xD2, 0xEA, 0xFF, 255));
        }
        let (left, right, top) = (margin, w - margin, margin);
        let first = SYSTEMTIME { wYear: year as u16, wMonth: month as u16, wDay: 1, ..Default::default() };
        let title = date(&first, if large || (self.calendar_shift != 0 && year != i32::from(now.wYear)) { "yyyy년 M월" } else { "M월" });
        let header = key.max(p.text_height(&title, title_size, 600, 300.0));
        let previous = Rect::from_ltrb(left, top + (header - key) / 2.0, left + key, top + (header + key) / 2.0);
        let next = Rect::from_ltrb(right - key, previous.top, right, previous.bottom);
        p.label("‹", arrow, 400, TextAlign::Center, previous, scheme.ink)?;
        p.label("›", arrow, 400, TextAlign::Center, next, scheme.ink)?;
        let title_box = Rect::from_ltrb(previous.right, top, next.left, top + header);
        p.label(&title, title_size, 600, TextAlign::Center, title_box, scheme.ink)?;
        p.spot(1, previous);
        p.spot(2, title_box);
        p.spot(3, next);
        let names_top = top + header + if large { 8.0 } else { 2.0 };
        let name_h = p.text_height("일", name_size, 400, 100.0);
        let cell = (right - left) / 7.0;
        for (c, name) in ["일", "월", "화", "수", "목", "금", "토"].iter().enumerate() {
            let ink = match c {
                0 => sunday,
                6 => saturday,
                _ => scheme.muted,
            };
            let x = left + c as f32 * cell;
            p.label(&otb_i18n::t(name), name_size, 400, TextAlign::Center, Rect::from_ltrb(x, names_top, x + cell, names_top + name_h), ink)?;
        }
        let offset = weekday(days_from(year, month, 1));
        let count = days_in(year, month);
        let weeks = (offset + count).div_ceil(7);
        let grid_top = names_top + name_h + if large { 6.0 } else { 2.0 };
        let grid_bottom = h - if large { 14.0 } else { margin };
        let row = (grid_bottom - grid_top) / weeks as f32;
        let pad = if large { 2.0 } else { 0.0 };
        for i in 0..weeks * 7 {
            let Some(day) = (i + 1).checked_sub(offset).filter(|d| (1..=count).contains(d)) else { continue };
            let (column, line) = (i % 7, i / 7);
            let r = Rect::from_ltrb(left + column as f32 * cell + pad, grid_top + line as f32 * row + pad, left + (column + 1) as f32 * cell - pad, grid_top + (line + 1) as f32 * row - pad);
            let holiday = self.holidays.contains_key(&(year * 10_000 + month as i32 * 100 + day as i32));
            let today = self.calendar_shift == 0 && day == u32::from(now.wDay);
            if today {
                // On a widget colour today is a white face with dark ink.
                p.fill(r, if large { 12.0 } else { 5.0 }, if scheme.coloured { Color::from_rgba8(255, 255, 255, 240) } else { scheme.track })?;
            }
            let mut ink = if holiday || column == 0 {
                sunday
            } else if column == 6 {
                saturday
            } else {
                scheme.ink
            };
            if scheme.coloured && today {
                ink = Color::from_rgba8(0x1B, 0x1D, 0x26, 255);
            }
            p.label(&day.to_string(), day_size, if holiday { 600 } else { 400 }, TextAlign::Center, r, ink)?;
        }
        Ok(())
    }

    /// The weekday over a big day number and the month; the wide pill puts them side by side.
    fn draw_date(&self, p: &mut TilePainter<'_, '_>, scheme: &TileScheme, now: &SYSTEMTIME) -> WinResult<()> {
        let (w, h) = (self.width(), self.height());
        let (day, week, month) = (now.wDay.to_string(), date(now, "dddd"), date(now, "M월"));
        let accent = if scheme.coloured || scheme.navy { scheme.ink } else { otb_core::Color::new(0.9, 0.3, 0.34, 1.0) };
        if self.columns == 2 && self.rows == 1 {
            p.label(&day, 40.0, 600, TextAlign::Center, Rect::from_ltrb(8.0, 0.0, 88.0, h), scheme.ink)?;
            p.label(&week, 14.0, 600, TextAlign::Leading, Rect::from_ltrb(94.0, h / 2.0 - 21.0, w - 10.0, h / 2.0), accent)?;
            return p.label(&month, 12.0, 400, TextAlign::Leading, Rect::from_ltrb(94.0, h / 2.0 + 1.0, w - 10.0, h / 2.0 + 21.0), scheme.muted);
        }
        let small = self.rows == 1;
        let (size, label) = if small { (34.0, 11.0) } else { (76.0, 16.0) };
        let label_h = p.text_height(&week, label, 600, 400.0);
        let day_h = p.text_height(&day, size, 600, 400.0);
        let total = label_h + day_h + if small { 0.0 } else { label_h };
        let top = (h - total) / 2.0;
        p.label(&week, label, 600, TextAlign::Center, Rect::from_ltrb(0.0, top, w, top + label_h), accent)?;
        p.label(&day, size, 600, TextAlign::Center, Rect::from_ltrb(0.0, top + label_h, w, top + label_h + day_h), scheme.ink)?;
        if !small {
            p.label(&month, label, 400, TextAlign::Center, Rect::from_ltrb(0.0, top + label_h + day_h, w, top + total), scheme.muted)?;
        }
        Ok(())
    }

    /// How much of the year, the month and the day has gone.
    fn draw_progress(&self, p: &mut TilePainter<'_, '_>, scheme: &TileScheme, now: &SYSTEMTIME) -> WinResult<()> {
        let (w, h) = (self.width(), self.height());
        let year = i32::from(now.wYear);
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        let year_day: u32 = (1..u32::from(now.wMonth)).map(|m| days_in(year, m)).sum::<u32>() + u32::from(now.wDay) - 1;
        let day_share = f64::from(u32::from(now.wHour) * 60 + u32::from(now.wMinute)) / 1440.0;
        let shares = [
            (f64::from(year_day) + day_share) / if leap { 366.0 } else { 365.0 },
            (f64::from(now.wDay - 1) + day_share) / f64::from(days_in(year, u32::from(now.wMonth))),
            day_share,
        ];
        let names = [date(now, "yyyy년"), date(now, "M월"), otb_i18n::t("오늘")];
        if self.rows == 2 && self.columns == 2 {
            // The year as a ring, the month and the day as bars under it.
            ring(p, scheme, Point::new(w / 2.0, 62.0), 40.0, shares[0], &percent(shares[0]), "")?;
            let mut top = 120.0;
            for i in 1..3 {
                p.label(&names[i], 11.0, 400, TextAlign::Leading, Rect::from_ltrb(16.0, top, 66.0, top + 20.0), scheme.muted)?;
                bar(p, scheme, Rect::from_ltrb(68.0, top + 7.0, w - 16.0, top + 13.0), shares[i])?;
                top += 24.0;
            }
            return Ok(());
        }
        let count = if self.rows == 1 { 1 } else { 3 };
        let row = if self.rows == 1 { 34.0 } else { 46.0 };
        let side = if self.rows == 1 { 20.0 } else { 24.0 };
        let mut top = (h - row * count as f32) / 2.0;
        for i in 0..count {
            p.label(&names[i], 13.0, 600, TextAlign::Leading, Rect::from_ltrb(side, top, w - side - 50.0, top + 22.0), scheme.ink)?;
            p.label(&percent(shares[i]), 12.0, 400, TextAlign::Trailing, Rect::from_ltrb(w - side - 60.0, top, w - side, top + 22.0), scheme.muted)?;
            bar(p, scheme, Rect::from_ltrb(side, top + 25.0, w - side, top + 33.0), shares[i])?;
            top += row;
        }
        Ok(())
    }
}

/// A ring with `share` of a turn drawn from 12 o'clock, its value inside and its name under it.
pub fn ring(p: &mut TilePainter<'_, '_>, scheme: &TileScheme, centre: Point, radius: f32, share: f64, value: &str, name: &str) -> WinResult<()> {
    let width = (radius * 0.2).max(5.0);
    p.ring(centre, radius, width, scheme.track)?;
    p.arc(centre, radius, -90.0, share.clamp(0.0, 1.0) * 360.0, width, scheme.ink)?;
    p.label(value, (radius * 0.44).max(11.0), 600, TextAlign::Center, Rect::from_ltrb(centre.x - radius, centre.y - radius, centre.x + radius, centre.y + radius), scheme.ink)?;
    if !name.is_empty() {
        let foot = centre.y + radius + width / 2.0;
        p.label(name, 11.0, 400, TextAlign::Center, Rect::from_ltrb(centre.x - radius - 8.0, foot + 2.0, centre.x + radius + 8.0, foot + 18.0), scheme.muted)?;
    }
    Ok(())
}

/// A rounded bar with `share` of it filled.
pub fn bar(p: &mut TilePainter<'_, '_>, scheme: &TileScheme, r: Rect, share: f64) -> WinResult<()> {
    let radius = r.height() / 2.0;
    p.fill(r, radius, scheme.track)?;
    if share <= 0.0 {
        return Ok(());
    }
    let length = r.height().max((r.width() as f64 * share.min(1.0)) as f32);
    p.fill(Rect::from_ltrb(r.left, r.top, r.left + length, r.bottom), radius, scheme.ink)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_and_calendar_steps() {
        assert_eq!(span(2), 190.0);
        let mut tile = WidgetTile::new("calendar", 2, 2);
        assert!(tile.press(1) && tile.calendar_shift == -1);
        assert!(tile.press(2) && tile.calendar_shift == 0);
        assert!(!WidgetTile::new("clock-digital", 2, 2).clone().press(1));
        assert!(WidgetTile::new("photo", 2, 2).known() && !WidgetTile::new("photo", 2, 1).known());
        let now = SYSTEMTIME { wSecond: 50, wMilliseconds: 0, ..Default::default() };
        assert_eq!(WidgetTile::new("calendar", 2, 2).next_change(&now), 10_020, "with the minute");
        assert_eq!(percent(0.499), "50%");
    }
}
