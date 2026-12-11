//! The full-screen media's two-row board (`FullscreenTiles.cpp`, C# FullscreenTileStrip): widget tiles from the
//! settings' `FullscreenTiles` tokens ("family:CxR") and quick actions from `FullscreenActions`, placed column by
//! column on two rows. The tokens are shared with C#. Moving a tile now takes it out and puts it back at its new place
//! (the C++ swapped it with the one there, which scrambled a drag across several tiles).

use serde_json::Value;

/// A family the board offers, with its sizes.
pub struct Family {
    pub key: &'static str,
    pub title: &'static str,
    pub spans: &'static [&'static str],
}

pub const FAMILIES: [Family; 13] = [
    Family { key: "weather", title: "날씨", spans: &["2x2", "2x1", "1x1"] },
    Family { key: "moon", title: "달의 위상", spans: &["1x1"] },
    Family { key: "rain", title: "강수 확률", spans: &["1x1"] },
    Family { key: "gauges", title: "배터리 상태(원형)", spans: &["2x1", "2x2", "4x1"] },
    Family { key: "power-list", title: "배터리 상태(목록형)", spans: &["2x2", "4x2"] },
    Family { key: "calendar", title: "달력", spans: &["2x2"] },
    Family { key: "todo", title: "리마인더", spans: &["2x1", "2x2", "4x2"] },
    Family { key: "clock-digital", title: "디지털 시계", spans: &["2x1", "2x2", "4x1", "4x2", "1x1"] },
    Family { key: "clock-analog", title: "아날로그 시계", spans: &["2x1", "2x2", "1x1"] },
    Family { key: "clock-dual", title: "듀얼 시계", spans: &["2x1", "2x2", "4x1", "4x2"] },
    Family { key: "player", title: "플레이어", spans: &["2x2", "4x1"] },
    Family { key: "care", title: "디바이스 케어", spans: &["2x1", "2x2", "4x1", "4x2"] },
    Family { key: "search", title: "검색", spans: &["2x1", "4x1"] },
];

pub fn family(key: &str) -> Option<&'static Family> {
    FAMILIES.iter().find(|f| f.key == key)
}

/// A tile token's family and size, when the board offers that size.
pub fn parse(token: &str) -> Option<(&'static str, u32, u32)> {
    let (key, span) = token.split_once(':')?;
    let family = family(key)?;
    if !family.spans.contains(&span) {
        return None;
    }
    let (columns, rows) = crate::catalog::span(span)?;
    Some((family.key, columns, rows))
}

/// The settings' tiles and actions (C#'s defaults when the keys are missing) and whether the board shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub tiles: Vec<String>,
    pub actions: Vec<String>,
    pub enabled: bool,
}

pub fn saved(settings: &Value) -> Saved {
    let list = |name: &str, standard: &[&str]| match settings.get(name).and_then(Value::as_array) {
        Some(items) => items.iter().map(|v| v.as_str().unwrap_or_default().to_owned()).collect(),
        None => standard.iter().map(|s| (*s).to_owned()).collect(),
    };
    Saved {
        tiles: list("FullscreenTiles", &["weather:2x2", "moon:1x1", "rain:1x1", "gauges:2x1", "calendar:2x2", "todo:2x2"]),
        actions: list("FullscreenActions", &["capture", "mute"]),
        enabled: settings.get("FullscreenWidgets").and_then(Value::as_bool).unwrap_or(true),
    }
}

/// Where a tile goes: its column and row (0, 1, or .5 for a one-row tile alone in its columns); `None` when it does
/// not fit in `limit` columns.
pub type Cell = Option<(u32, f32)>;

/// `FullscreenTiles::Place`: each tile at the first free place by column, then row (a row counts 1.5 columns), in
/// `limit` columns of two rows; a one-row tile with nothing above or below sits in the middle.
pub fn place(sizes: &[(u32, u32)], limit: u32) -> Vec<Cell> {
    let limit = limit.min(128) as usize;
    let mut used = vec![0u32; limit];
    let mut cells: Vec<Cell> = vec![None; sizes.len()];
    for (i, &(columns, rows)) in sizes.iter().enumerate() {
        let (columns, rows) = (columns as usize, rows as usize);
        if columns < 1 || !(1..=2).contains(&rows) {
            continue;
        }
        let mut best = f32::MAX;
        for c in 0..=limit.saturating_sub(columns) {
            if c + columns > limit {
                break;
            }
            for r in 0..=2 - rows {
                let rank = c as f32 + r as f32 * 1.5;
                let mask = ((1u32 << rows) - 1) << r;
                if rank < best && used[c..c + columns].iter().all(|u| u & mask == 0) {
                    best = rank;
                    cells[i] = Some((c as u32, r as f32));
                }
            }
        }
        if let Some((c, r)) = cells[i] {
            let mask = ((1u32 << rows) - 1) << (r as u32);
            used[c as usize..c as usize + columns].iter_mut().for_each(|u| *u |= mask);
        }
    }
    for (i, &(columns, rows)) in sizes.iter().enumerate() {
        if let Some((c, r)) = cells[i]
            && rows == 1
        {
            let other = 1u32 << (1 - r as u32);
            if used[c as usize..(c + columns) as usize].iter().all(|u| u & other == 0) {
                cells[i] = Some((c, 0.5));
            }
        }
    }
    cells
}

/// `tiles` with the shown tile `from` (an index among `shown`, the tokens on the board in order) moved to `to`, the
/// tiles between shifting by one; tokens not on the board keep their places.
pub fn moved(tiles: &[String], shown: &[String], from: usize, to: usize) -> Option<Vec<String>> {
    if from >= shown.len() || to >= shown.len() || from == to {
        return None;
    }
    let mut order = shown.to_vec();
    let token = order.remove(from);
    order.insert(to, token);
    let mut next = order.into_iter();
    Some(tiles.iter().map(|t| if shown.contains(t) { next.next().unwrap_or_else(|| t.clone()) } else { t.clone() }).collect())
}

/// Writes the tiles (`actions` false) or the actions under the settings' locks.
pub fn save(list: &[String], actions: bool) -> bool {
    let key = if actions { "FullscreenActions" } else { "FullscreenTiles" };
    let saved = otb_storage::DataStore::from_env().edit_settings_map(|map| {
        map.insert(key.to_owned(), Value::Array(list.iter().map(|t| Value::String(t.clone())).collect()));
    });
    if let Err(e) = &saved {
        tracing::warn!(target: "fullscreen", "board not saved: {e}");
    }
    saved.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_are_placed_column_first_on_two_rows() {
        // A 2 x 2, then 1 x 1s along the top row (a row down counts 1.5 columns), a 2 x 1 under them.
        let cells = place(&[(2, 2), (1, 1), (1, 1), (2, 1)], 10);
        assert_eq!(cells, vec![Some((0, 0.0)), Some((2, 0.0)), Some((3, 0.0)), Some((2, 1.0))]);
        // A one-row tile alone in its columns sits in the middle.
        assert_eq!(place(&[(2, 2), (2, 1)], 10), vec![Some((0, 0.0)), Some((2, 0.5))]);
        // Too wide for the room.
        assert_eq!(place(&[(4, 1)], 3), vec![None]);
    }

    #[test]
    fn a_move_shifts_the_tiles_between() {
        let tiles: Vec<String> = ["a:1x1", "hidden", "b:1x1", "c:1x1", "d:1x1"].iter().map(|s| s.to_string()).collect();
        let shown: Vec<String> = ["a:1x1", "b:1x1", "c:1x1", "d:1x1"].iter().map(|s| s.to_string()).collect();
        // a to the end: b, c, d move up (a swap would have given d, b, c, a).
        assert_eq!(moved(&tiles, &shown, 0, 3).unwrap(), ["b:1x1", "hidden", "c:1x1", "d:1x1", "a:1x1"]);
        assert!(moved(&tiles, &shown, 1, 1).is_none());
        assert_eq!(parse("calendar:2x2"), Some(("calendar", 2, 2)));
        assert_eq!(parse("calendar:4x4"), None);
        assert_eq!(saved(&Value::Null).tiles.len(), 6);
    }
}
