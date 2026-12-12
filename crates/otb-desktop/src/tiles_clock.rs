//! The moon, analog clock, dual clock and round battery tiles (`WidgetClockTiles.cpp`, C# MoonTile, AnalogClockTile,
//! DualClockTile, GaugeTile).

use otb_core::{Color, Point, Rect};
use otb_widgets::text::TextAlign;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D_SIZE_F};
use windows::Win32::Graphics::Direct2D::{D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_SMALL, D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE};
use windows::core::Result as WinResult;
use windows_numerics::{Matrix3x2, Vector2};

use crate::scheme::TileScheme;
use crate::tile_paint::TilePainter;
use crate::tiles::{WidgetTile, span};

/// A battery a gauge shows: its glyph, its level (-1: an empty ring), charging, and its name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Level {
    pub icon: &'static str,
    pub level: i32,
    pub charging: bool,
    pub name: String,
}

fn on_external_power() -> bool {
    let mut power = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
    // SAFETY: a plain power status read.
    unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut power) }.is_err() || power.ACLineStatus != 0
}

/// `MoonTile`: a 64 track disc with the lit part over it; the phase from the new moon of 2000-01-06 18:14 UTC.
pub fn moon(tile: &WidgetTile, p: &mut TilePainter<'_, '_>, scheme: &TileScheme, unix_days: f64) -> WinResult<()> {
    let new_moon = 10_962.759_722; // 2000-01-06 18:14 UTC in days since 1970
    let cycles = (unix_days - new_moon) / 29.530_588_853;
    let phase = cycles - cycles.floor();
    let waning = phase > 0.5;
    let fold = if waning { 1.0 - phase } else { phase };
    let radius = 32.0f32;
    let inner = ((radius as f64) * (2.0 * std::f64::consts::PI * fold).cos().abs()).max(0.01) as f32;
    let centre = Point::new(tile.width() / 2.0, tile.height() / 2.0);
    p.circle(centre, radius, scheme.track)?;
    let brush = p.dc.paint_cache.brush(p.dc.ctx, p.dc.generation, scheme.ink)?;
    // SAFETY: a path geometry filled on the live context; the transform is restored.
    unsafe {
        let path = p.dc.factory.CreatePathGeometry()?;
        let sink = path.Open()?;
        let (top, bottom) = (Vector2 { X: centre.x, Y: centre.y - radius }, Vector2 { X: centre.x, Y: centre.y + radius });
        sink.BeginFigure(top, D2D1_FIGURE_BEGIN_FILLED);
        sink.AddArc(&D2D1_ARC_SEGMENT { point: bottom, size: D2D_SIZE_F { width: radius, height: radius }, rotationAngle: 0.0, sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE, arcSize: D2D1_ARC_SIZE_SMALL });
        let direction = if fold < 0.25 { D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE } else { D2D1_SWEEP_DIRECTION_CLOCKWISE };
        sink.AddArc(&D2D1_ARC_SEGMENT { point: top, size: D2D_SIZE_F { width: inner, height: radius }, rotationAngle: 0.0, sweepDirection: direction, arcSize: D2D1_ARC_SIZE_SMALL });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        let mut before = Matrix3x2::identity();
        p.dc.ctx.GetTransform(&mut before);
        // A waning moon is lit on the left.
        if waning {
            p.dc.ctx.SetTransform(&(Matrix3x2 { M11: -1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 2.0 * centre.x, M32: 0.0 } * before));
        }
        p.dc.ctx.FillGeometry(&path, &brush, None);
        p.dc.ctx.SetTransform(&before);
    }
    Ok(())
}

/// `AnalogClockTile`: the face fills a two-row tile, is 72 in a 1 x 1, and sits at the left of a 2 x 1 with the date
/// beside it; the second hand shows on external power only.
pub fn analog(tile: &WidgetTile, p: &mut TilePainter<'_, '_>, scheme: &TileScheme, now: &SYSTEMTIME) -> WinResult<()> {
    let (w, h) = (tile.width(), tile.height());
    let size = if tile.rows == 2 { span(2) - 12.0 } else { 72.0 };
    let left = if tile.rows == 2 || tile.columns == 1 { (w - size) / 2.0 } else { 8.0 };
    let top = (h - size) / 2.0;
    let centre = Point::new(left + size / 2.0, top + size / 2.0);
    for i in 0..60 {
        let angle = f64::from(i) * std::f64::consts::PI / 30.0;
        let major = i % 5 == 0;
        let inner = if major { 0.84 } else { 0.92 };
        let from = Point::new(left + size * (0.5 + 0.48 * inner * angle.sin() * 1.04) as f32, top + size * (0.5 - 0.48 * inner * angle.cos() * 1.04) as f32);
        let to = Point::new(left + size * (0.5 + 0.49 * angle.sin()) as f32, top + size * (0.5 - 0.49 * angle.cos()) as f32);
        let brush = p.dc.paint_cache.brush(p.dc.ctx, p.dc.generation, if major { scheme.ink } else { scheme.muted })?;
        // SAFETY: draws on the live context.
        unsafe { p.dc.ctx.DrawLine(Vector2 { X: from.x, Y: from.y }, Vector2 { X: to.x, Y: to.y }, &brush, size * if major { 0.012 } else { 0.004 }, None) };
    }
    let hand = |p: &mut TilePainter<'_, '_>, degrees: f64, length: f32, thickness: f32, color: Color| {
        let angle = degrees.to_radians();
        p.line(centre, Point::new(centre.x + length * angle.sin() as f32, centre.y - length * angle.cos() as f32), thickness, color)
    };
    hand(p, (f64::from(now.wHour % 12) + f64::from(now.wMinute) / 60.0) * 30.0, size * 0.25, size * 0.028, scheme.ink)?;
    hand(p, f64::from(now.wMinute) * 6.0, size * 0.38, size * 0.022, scheme.ink)?;
    if on_external_power() {
        hand(p, f64::from(now.wSecond) * 6.0, size * 0.42, (size * 0.006).max(0.6), crate::catalog::rgb(0xE5483B, 1.0))?;
    }
    if tile.rows == 2 || tile.columns == 1 {
        return Ok(());
    }
    let date = otb_shell::i18n::format_date(now, "dddd,\nM월 d일");
    let height = p.text_height(&date, 13.0, 600, w - 102.0);
    p.paragraph(&date, 13.0, 600, TextAlign::Leading, Rect::from_ltrb(92.0, (h - height) / 2.0, w - 10.0, (h + height) / 2.0), scheme.ink)
}

/// Windows zone names and their Korean labels (`DualClockZones.All`).
fn zone_name(id: &str) -> String {
    const ZONES: [(&str, &str); 9] = [
        ("GMT Standard Time", "런던"),
        ("Eastern Standard Time", "뉴욕"),
        ("Pacific Standard Time", "로스앤젤레스"),
        ("Romance Standard Time", "파리"),
        ("Tokyo Standard Time", "도쿄"),
        ("China Standard Time", "베이징"),
        ("AUS Eastern Standard Time", "시드니"),
        ("UTC", "UTC"),
        ("Korea Standard Time", "서울"),
    ];
    ZONES.iter().find(|(z, _)| *z == id).map_or_else(|| id.to_owned(), |(_, name)| otb_i18n::t(name))
}

fn wide(text: &[u16]) -> String {
    let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..end])
}

thread_local! {
    /// The zone records looked up so far, by Windows zone id (`EnumDynamicTimeZoneInformation` runs once per id).
    static ZONES_FOUND: std::cell::RefCell<Vec<(String, Option<windows::Win32::System::Time::DYNAMIC_TIME_ZONE_INFORMATION>)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Forgets the looked-up zones: the host calls this on WM_TIMECHANGE and WM_SETTINGCHANGE "TimeZone".
pub fn forget_zones() {
    ZONES_FOUND.with(|found| found.borrow_mut().clear());
}

fn zone_record(id: &str) -> Option<windows::Win32::System::Time::DYNAMIC_TIME_ZONE_INFORMATION> {
    use windows::Win32::System::Time::{DYNAMIC_TIME_ZONE_INFORMATION, EnumDynamicTimeZoneInformation};
    ZONES_FOUND.with(|found| {
        if let Some((_, zone)) = found.borrow().iter().find(|(z, _)| z == id) {
            return *zone;
        }
        let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
        let mut index = 0;
        let record = loop {
            // SAFETY: zone records into a local.
            if unsafe { EnumDynamicTimeZoneInformation(index, &mut zone) } != 0 {
                break None;
            }
            if wide(&zone.TimeZoneKeyName) == id {
                break Some(zone);
            }
            index += 1;
        };
        found.borrow_mut().push((id.to_owned(), record));
        record
    })
}

/// The time in zone `id` now (its dynamic rules, so a year's own daylight-saving dates hold) and its distance from
/// here in hours (one decimal); `None` when Windows does not know it.
fn time_there(id: &str) -> Option<(SYSTEMTIME, f64)> {
    use windows::Win32::System::Time::{SystemTimeToFileTime, SystemTimeToTzSpecificLocalTimeEx};
    let zone = zone_record(id)?;
    // SAFETY: times into locals.
    unsafe {
        let utc = windows::Win32::System::SystemInformation::GetSystemTime();
        let local = windows::Win32::System::SystemInformation::GetLocalTime();
        let mut there = SYSTEMTIME::default();
        SystemTimeToTzSpecificLocalTimeEx(Some(&zone), &utc, &mut there).ok()?;
        let ticks = |t: &SYSTEMTIME| {
            let mut file = windows::Win32::Foundation::FILETIME::default();
            let _ = SystemTimeToFileTime(t, &mut file);
            (i64::from(file.dwHighDateTime) << 32) | i64::from(file.dwLowDateTime)
        };
        let hours = ((ticks(&there) - ticks(&local)) as f64 / 36_000_000_000.0 * 10.0).round() / 10.0;
        Some((there, hours))
    }
}

/// `DualClockTile`: here and the chosen zone, one above the other in a 2 x 2, else side by side; the second half on the
/// track colour; the place, the time with its period hanging at the left, and a note.
pub fn dual(tile: &WidgetTile, p: &mut TilePainter<'_, '_>, scheme: &TileScheme, now: &SYSTEMTIME, zone: &str) -> WinResult<()> {
    use windows::Win32::System::Time::{DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation};
    let (w, h) = (tile.width(), tile.height());
    let id = if zone.is_empty() { "GMT Standard Time" } else { zone };
    let mut local = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: the local zone into a local.
    unsafe { GetDynamicTimeZoneInformation(&mut local) };
    let local_id = wide(&local.TimeZoneKeyName);
    let mut here = zone_name(&local_id);
    if here == local_id {
        here = otb_i18n::t("현재 위치");
    }
    let (there, gap) = match time_there(id) {
        Some((t, hours)) => {
            let sign = if hours >= 0.0 { "+" } else { "" };
            let amount = if hours == hours.floor() { format!("{hours:.0}") } else { format!("{hours:.1}") };
            (t, format!("{sign}{amount}{}", otb_i18n::t("시간")))
        }
        None => (*now, String::new()),
    };
    let vertical = tile.columns == 2 && tile.rows == 2;
    let main = if tile.columns == 4 && tile.rows == 2 {
        38.0
    } else if tile.columns == 2 && tile.rows == 1 {
        18.0
    } else {
        28.0
    };
    let place_size = if tile.columns == 4 && tile.rows == 2 { 15.0 } else { 11.0 };
    let noted = tile.rows == 2 || tile.columns == 4;
    for i in 0..2 {
        let half = if vertical { Rect::from_ltrb(0.0, i as f32 * h / 2.0, w, (i + 1) as f32 * h / 2.0) } else { Rect::from_ltrb(i as f32 * w / 2.0, 0.0, (i + 1) as f32 * w / 2.0, h) };
        if i == 1 {
            p.fill(half, 0.0, scheme.track)?;
        }
        let time = if i == 1 { there } else { *now };
        let name = if i == 1 { zone_name(id) } else { here.clone() };
        let note = if tile.rows == 2 {
            if i == 1 { gap.clone() } else { otb_i18n::t("현재 시간대") }
        } else {
            otb_shell::i18n::format_date(&time, "M월 d일 dddd")
        };
        let hour = if time.wHour.is_multiple_of(12) { 12 } else { time.wHour % 12 };
        let clock = format!("{hour}:{:02}", time.wMinute);
        let period = otb_i18n::t(if time.wHour < 12 { "오전" } else { "오후" });
        let place_h = p.text_height("가", place_size, 600, 200.0);
        let clock_h = p.text_height(&clock, main, 600, 300.0);
        let note_h = if noted { p.text_height("가", 10.0, 400, 200.0) } else { 0.0 };
        let mut y = (half.top + half.bottom - place_h - clock_h - note_h) / 2.0;
        let cx = (half.left + half.right) / 2.0;
        p.label(&name, place_size, 600, TextAlign::Center, Rect::from_ltrb(half.left, y, half.right, y + place_h), scheme.ink)?;
        y += place_h;
        let clock_w = p.text_width(&clock, main, 600) + 1.0;
        p.label(&clock, main, 600, TextAlign::Center, Rect::from_ltrb(cx - clock_w, y, cx + clock_w, y + clock_h), scheme.ink)?;
        let period_h = p.text_height(&period, 10.0, 400, 60.0);
        let foot = y + clock_h - main * 0.16;
        p.label(&period, 10.0, 400, TextAlign::Trailing, Rect::from_ltrb(half.left, foot - period_h, cx - clock_w / 2.0 - 3.0, foot), scheme.muted)?;
        if noted {
            p.label(&note, 10.0, 400, TextAlign::Center, Rect::from_ltrb(half.left, y + clock_h, half.right, y + clock_h + note_h), scheme.ink)?;
        }
    }
    Ok(())
}

/// `GaugeTile`: a ring of 60 per battery (the PC, then connected devices), as many as the tile has cells (up to four,
/// the rest empty rings), in a grid as wide as the tile; each grows to its cell, at most 112 high.
pub fn gauges(tile: &WidgetTile, p: &mut TilePainter<'_, '_>, scheme: &TileScheme, levels: &[Level], ring: f32) -> WinResult<()> {
    let (w, h) = (tile.width(), tile.height());
    let slots = (tile.columns * tile.rows).clamp(1, 4) as usize;
    let mut items: Vec<Level> = levels.iter().take(slots).cloned().collect();
    while items.len() < slots {
        items.push(Level { level: -1, ..Level::default() });
    }
    let across = items.len().min(tile.columns as usize).max(1);
    let down = items.len().div_ceil(across);
    let cell = w / across as f32;
    let mut scale = ((cell - 12.0) / 60.0).clamp(1.0, 112.0 / 60.0);
    let mut tall = 60.0 * scale + 12.0;
    // A single-row tile has no room for the growth.
    if tall * down as f32 > h {
        scale = ((h / down as f32 - 12.0) / 60.0).max(0.5);
        tall = 60.0 * scale + 12.0;
    }
    let top = (h - tall * down as f32) / 2.0;
    for (i, item) in items.iter().enumerate() {
        let cx = ((i % across) as f32 + 0.5) * cell;
        let cy = top + ((i / across) as f32 + 0.5) * tall;
        p.placed(cx - 30.0 * scale, cy - 30.0 * scale, scale, |p| {
            let centre = Point::new(30.0, 28.0);
            // An arc of the gauge ring from 135 degrees over the level's share of 270.
            p.arc(centre, 25.0, 135.0, 270.0, ring, scheme.track)?;
            if item.icon.is_empty() {
                return Ok(());
            }
            // ponytail: charging shows the level colour (C++ drew the taskbar's charging gradient).
            p.arc(centre, 25.0, 135.0, 270.0 * f64::from(item.level.clamp(0, 100)) / 100.0, ring, scheme.level(item.level))?;
            p.named(item.icon, Point::new(30.0, 25.0), 20.0, scheme.ink)?;
            let text = format!("{}{}", if item.charging { "⚡" } else { "" }, item.level);
            p.label(&text, 11.0, 400, TextAlign::Center, Rect::from_ltrb(0.0, 40.0, 60.0, 55.0), scheme.ink)
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones_have_names_and_times() {
        assert_eq!(zone_name("Nowhere Time"), "Nowhere Time");
        if let Some((_, hours)) = time_there("UTC") {
            assert!((-14.0..=14.0).contains(&hours));
        }
    }
}
