//! desktop-widgets.json as C# keeps it: one row per widget (`Id`, `Key` "family:CxR", `Monitor`, `X`, `Y`, `Width`,
//! `Height` in DIPs from the monitor's work area corner, `Color`, `Open`, `Bare`), and the arrangement a first run shows
//! (`WidgetEditing.cpp` WriteDefault, C# DesktopWidgetLayouts.Default).

use serde_json::{Value, json};

use crate::tiles::{GAP, span};

pub const FILE: &str = "desktop-widgets.json";
/// The margin from the work area's edge.
pub const STEP: f32 = 24.0;

/// One saved widget.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    pub id: String,
    pub family: String,
    pub columns: u32,
    pub rows: u32,
    pub monitor: String,
    pub x: f32,
    pub y: f32,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub color: String,
    pub open: String,
    pub bare: bool,
}

/// The rows of the file; rows without a readable key are left out (they stay in the file).
pub fn rows(file: &Value) -> Vec<Row> {
    let Some(items) = file.as_array() else { return Vec::new() };
    let text = |row: &Value, name: &str| row.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
    let number = |row: &Value, name: &str| row.get(name).and_then(Value::as_f64).map(|v| v as f32);
    items
        .iter()
        .filter_map(|row| {
            let key = text(row, "Key");
            let (family, size) = key.split_once(':')?;
            let (columns, rows) = crate::catalog::span(size)?;
            Some(Row {
                id: text(row, "Id"),
                family: family.to_owned(),
                columns,
                rows,
                monitor: text(row, "Monitor"),
                x: number(row, "X").unwrap_or(0.0),
                y: number(row, "Y").unwrap_or(0.0),
                width: number(row, "Width"),
                height: number(row, "Height"),
                color: text(row, "Color"),
                open: text(row, "Open"),
                bare: row.get("Bare").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect()
}

/// A new row id: a GUID's 32 hex digits, lower case (`NewId`).
pub fn new_id() -> String {
    // SAFETY: a plain GUID.
    let id = unsafe { windows::Win32::System::Com::CoCreateGuid() }.unwrap_or_default();
    format!("{:032x}", id.to_u128())
}

/// The first run's arrangement on a work area of `width` x `height` DIPs (the primary monitor `monitor`), from its top
/// right: the digital clock, the weather (or the date) beside the calendar, the player, the load beside the batteries
/// (or the drives), the apps, the search; lines that do not fit are left out. Empty when the area is too narrow.
pub fn default_rows(monitor: &str, width: f32, height: f32, battery: bool, weather: bool, id: &mut dyn FnMut() -> String) -> Vec<Value> {
    if width < span(4) + STEP * 2.0 {
        return Vec::new();
    }
    let lines: [&[(&str, &str)]; 6] = [
        &[("clock-digital", "4x2")],
        &[(if weather { "weather" } else { "date" }, "2x2"), ("calendar", "2x2")],
        &[("player", "4x1")],
        &[("system", "2x2"), (if battery { "power-list" } else { "storage" }, "2x2")],
        &[("apps", "4x1")],
        &[("search", "4x1")],
    ];
    let left = width - STEP - span(4);
    let mut y = STEP;
    let mut out = Vec::new();
    for line in lines {
        let Some((_, rows)) = crate::catalog::span(line[0].1) else { continue };
        let tall = span(rows);
        if y + tall > height - 8.0 {
            break;
        }
        let mut x = left;
        for &(family, size) in line {
            let Some((c, r)) = crate::catalog::span(size) else { continue };
            let (w, h) = (span(c), span(r));
            out.push(json!({ "Id": id(), "Key": format!("{family}:{size}"), "Monitor": monitor, "X": x, "Y": y, "Width": w, "Height": h }));
            x += w + GAP;
        }
        y += tall + GAP;
    }
    out
}

/// This PC has a battery (`BatteryFlag` neither "no battery" nor unknown).
pub fn has_battery() -> bool {
    let mut power = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
    // SAFETY: a plain power status read.
    unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut power) }.is_ok() && power.BatteryFlag & 128 == 0 && power.BatteryFlag != 255
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_read_and_the_default_fits_its_area() {
        let file = json!([{ "Id": "a", "Key": "calendar:2x2", "Monitor": "m", "X": 10.0, "Y": 20.0, "Bare": true }, { "Key": "broken" }]);
        let read = rows(&file);
        assert_eq!(read.len(), 1);
        assert_eq!((read[0].family.as_str(), read[0].columns, read[0].rows, read[0].bare), ("calendar", 2, 2, true));
        let mut n = 0;
        let mut ids = || {
            n += 1;
            n.to_string()
        };
        let tall = default_rows("m", 1920.0, 1032.0, false, false, &mut ids);
        let keys: Vec<&str> = tall.iter().filter_map(|r| r["Key"].as_str()).collect();
        assert_eq!(keys, ["clock-digital:4x2", "date:2x2", "calendar:2x2", "player:4x1", "system:2x2", "storage:2x2", "apps:4x1", "search:4x1"]);
        assert!(tall.iter().all(|r| r["Y"].as_f64().unwrap() + r["Height"].as_f64().unwrap() <= 1032.0 - 8.0));
        assert_eq!(default_rows("m", 1920.0, 400.0, true, true, &mut ids).len(), 1);
        assert!(default_rows("m", 300.0, 900.0, true, true, &mut ids).is_empty());
        assert_eq!(new_id().len(), 32);
    }
}
