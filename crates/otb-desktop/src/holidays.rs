//! Korea's public holidays for the calendar tile (`native/src/desktop/Holidays.cpp`): the fixed days, 설날, 부처님오신날
//! and 추석 from the lunar calendar (Windows' own ICU, icu.dll, Windows 10 1903+), and the substitute days; only when the
//! user's region is Korea. Keys are yyyymmdd.

use std::collections::{BTreeMap, BTreeSet};

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
pub fn days_from(y: i32, m: u32, d: u32) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { i64::from(m) - 3 } else { i64::from(m) + 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of a day count: (year, month, day).
pub fn civil(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    ((yoe + era * 400 + i64::from(m <= 2)) as i32, m, d)
}

/// 0 Sunday (1970-01-01 was a Thursday).
pub fn weekday(day: i64) -> u32 {
    ((day % 7 + 7 + 4) % 7) as u32
}

fn key(day: i64) -> i32 {
    let (y, m, d) = civil(day);
    y * 10_000 + m as i32 * 100 + d as i32
}

/// The civil day in `[from, from + span)` whose dangi (Korean lunar) date is `month`/`day` (not a leap month).
fn lunar(year: i32, month: i32, day_of_month: i32, from_month: u32, span: i64) -> Option<i64> {
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    type Open = unsafe extern "C" fn(*const u16, i32, *const u8, i32, *mut i32) -> *mut core::ffi::c_void;
    type Close = unsafe extern "C" fn(*mut core::ffi::c_void);
    type SetMillis = unsafe extern "C" fn(*mut core::ffi::c_void, f64, *mut i32);
    type Get = unsafe extern "C" fn(*const core::ffi::c_void, i32, *mut i32) -> i32;
    const MONTH: i32 = 2;
    const DATE: i32 = 5;
    const LEAP: i32 = 22;
    // SAFETY: icu.dll's C API (its documented signatures), the calendar closed before returning.
    unsafe {
        let icu = LoadLibraryW(windows::core::w!("icu.dll")).ok()?;
        let open: Open = std::mem::transmute(GetProcAddress(icu, windows::core::s!("ucal_open"))?);
        let close: Close = std::mem::transmute(GetProcAddress(icu, windows::core::s!("ucal_close"))?);
        let set_millis: SetMillis = std::mem::transmute(GetProcAddress(icu, windows::core::s!("ucal_setMillis"))?);
        let get: Get = std::mem::transmute(GetProcAddress(icu, windows::core::s!("ucal_get"))?);
        let zone: Vec<u16> = "UTC".encode_utf16().chain([0]).collect();
        let mut status = 0i32;
        let calendar = open(zone.as_ptr(), -1, c"ko_KR@calendar=dangi".as_ptr().cast(), 0, &mut status);
        if calendar.is_null() || status > 0 {
            return None;
        }
        let first = days_from(year, from_month, 1);
        let mut found = None;
        for day in first..first + span {
            status = 0;
            set_millis(calendar, day as f64 * 86_400_000.0 + 43_200_000.0, &mut status);
            if get(calendar, MONTH, &mut status) == month - 1 && get(calendar, DATE, &mut status) == day_of_month && get(calendar, LEAP, &mut status) == 0 && status <= 0 {
                found = Some(day);
                break;
            }
        }
        close(calendar);
        found
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Substitute {
    None,
    Sunday,
    Weekend,
}

struct Holiday {
    first: i64,
    last: i64,
    name: &'static str,
    rule: Substitute,
}

/// Whether the user's region is Korea.
fn korea() -> bool {
    use windows::Win32::Globalization::{GetLocaleInfoEx, GetUserDefaultLocaleName, LOCALE_SISO3166CTRYNAME};
    let mut locale = [0u16; 85];
    let mut region = [0u16; 16];
    // SAFETY: names into sized buffers.
    unsafe {
        if GetUserDefaultLocaleName(&mut locale) == 0 {
            return false;
        }
        let length = GetLocaleInfoEx(windows::core::PCWSTR(locale.as_ptr()), LOCALE_SISO3166CTRYNAME, Some(&mut region)).max(1) as usize - 1;
        String::from_utf16_lossy(&region[..length]).eq_ignore_ascii_case("KR")
    }
}

/// `year`'s holidays by yyyymmdd (empty outside Korea).
pub fn holidays_for(year: i32) -> BTreeMap<i32, String> {
    if !korea() {
        return BTreeMap::new();
    }
    compute(year, |m, d, from, span| lunar(year, m, d, from, span))
}

/// The holidays with `lunar` giving the lunar festivals' days.
fn compute(year: i32, lunar: impl Fn(i32, i32, u32, i64) -> Option<i64>) -> BTreeMap<i32, String> {
    let mut holidays: Vec<Holiday> = Vec::new();
    let mut add = |m: u32, d: u32, name: &'static str, rule: Substitute| {
        let day = days_from(year, m, d);
        holidays.push(Holiday { first: day, last: day, name, rule });
    };
    let after = |y: i32, rule: Substitute| if year >= y { rule } else { Substitute::None };
    add(1, 1, "신정", Substitute::None);
    add(3, 1, "삼일절", after(2021, Substitute::Weekend));
    add(5, 5, "어린이날", after(2014, Substitute::Weekend));
    add(6, 6, "현충일", Substitute::None);
    add(8, 15, "광복절", after(2021, Substitute::Weekend));
    add(10, 3, "개천절", after(2021, Substitute::Weekend));
    add(12, 25, "성탄절", after(2023, Substitute::Weekend));
    if year >= 2013 {
        add(10, 9, "한글날", after(2021, Substitute::Weekend));
    }
    if year >= 2026 {
        add(5, 1, "노동절", Substitute::Weekend);
        add(7, 17, "제헌절", Substitute::Weekend);
    }
    if year == 2026 {
        add(6, 3, "전국동시지방선거", Substitute::None);
    }
    let festival = after(2014, Substitute::Sunday);
    if let Some(seol) = lunar(1, 1, 1, 60) {
        holidays.push(Holiday { first: seol - 1, last: seol + 1, name: "설날", rule: festival });
    }
    if let Some(buddha) = lunar(4, 8, 4, 75) {
        holidays.push(Holiday { first: buddha, last: buddha, name: "부처님오신날", rule: after(2023, Substitute::Weekend) });
    }
    if let Some(chuseok) = lunar(8, 15, 9, 50) {
        holidays.push(Holiday { first: chuseok - 1, last: chuseok + 1, name: "추석", rule: festival });
    }
    let mut by_day: BTreeMap<i64, String> = BTreeMap::new();
    let mut overlaps: BTreeSet<i64> = BTreeSet::new();
    for holiday in &holidays {
        for day in holiday.first..=holiday.last {
            match by_day.get_mut(&day) {
                Some(name) => {
                    overlaps.insert(day);
                    name.push_str(" · ");
                    name.push_str(holiday.name);
                }
                None => {
                    by_day.insert(day, holiday.name.to_owned());
                }
            }
        }
    }
    // Substitute days, the holidays taken by their last day.
    holidays.sort_by_key(|h| h.last);
    let mut replaced: BTreeSet<i64> = BTreeSet::new();
    for holiday in &holidays {
        if holiday.rule == Substitute::None {
            continue;
        }
        let mut needed = false;
        let mut overlap = None;
        for day in holiday.first..=holiday.last {
            let w = weekday(day);
            if w == 0 || (w == 6 && holiday.rule == Substitute::Weekend) {
                needed = true;
                break;
            }
            if overlaps.contains(&day) && w != 6 {
                (needed, overlap) = (true, Some(day));
                break;
            }
        }
        if !needed || overlap.is_some_and(|o| !replaced.insert(o)) {
            continue;
        }
        let mut next = holiday.last + 1;
        while by_day.contains_key(&next) || matches!(weekday(next), 0 | 6) {
            next += 1;
        }
        by_day.insert(next, format!("대체공휴일 · {}", holiday.name));
    }
    by_day.into_iter().map(|(day, name)| (key(day), name)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_round_trip_and_weekdays_hold() {
        assert_eq!(days_from(1970, 1, 1), 0);
        assert_eq!(civil(days_from(2026, 12, 11)), (2026, 12, 11));
        assert_eq!(weekday(days_from(2026, 12, 11)), 5, "a Friday");
    }

    #[test]
    fn substitutes_follow_the_rules() {
        // 2026: 삼일절 on a Sunday moves to Monday 3/2; 광복절 on a Saturday (weekend rule) moves to Monday 8/17.
        let days = compute(2026, |_, _, _, _| None);
        assert_eq!(days.get(&20260301).map(String::as_str), Some("삼일절"));
        assert_eq!(days.get(&20260302).map(String::as_str), Some("대체공휴일 · 삼일절"));
        assert_eq!(days.get(&20260817).map(String::as_str), Some("대체공휴일 · 광복절"));
        assert!(days.contains_key(&20260603));
    }

    /// Windows' lunar calendar (icu.dll) gives 2026's 설날 as February 17.
    #[test]
    fn lunar_new_year_from_windows() {
        if let Some(day) = lunar(2026, 1, 1, 1, 60) {
            assert_eq!(civil(day), (2026, 2, 17));
        }
    }
}
