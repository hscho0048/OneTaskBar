//! The player, search and reminder tiles (`WidgetActionTiles.cpp`, `WidgetTodoTile.cpp`, C# PlayerTile, SearchTile,
//! TodoTile and TodoStore). On the desktop the reminders take no input: the list from fullscreen-todo.json, a press on
//! a circle finishes that item.

use otb_core::{Point, Rect};
use otb_widgets::text::TextAlign;
use serde_json::Value;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::core::Result as WinResult;

use crate::scheme::TileScheme;
use crate::tile_paint::TilePainter;
use crate::tiles::WidgetTile;

/// What plays now (the host reads the media session and makes the cover on the widget's canvas).
#[derive(Debug, Clone, Default)]
pub struct MediaView {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub app_id: String,
    pub cover: Option<ID2D1Bitmap>,
}

/// Press spots: the cover opens the playing app, then previous / play-pause / next, the search, a reminder's circle.
pub const SPOT_COVER: i32 = 23;
pub const SPOT_KEYS: i32 = 20;
pub const SPOT_SEARCH: i32 = 30;
pub const SPOT_TODO: i32 = 200;

const TODO_FILE: &str = "fullscreen-todo.json";
const TODO_LIMIT: usize = 50;
const TODO_TEXT: usize = 120;

/// The array's reminders as `TodoStore.Load` keeps them: strings that are not blank, trimmed and cut, 50 at most.
fn todo_items(file: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(values)) = file else { return Vec::new() };
    values.iter().filter_map(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(|t| t.chars().take(TODO_TEXT).collect()).take(TODO_LIMIT).collect()
}

fn load_todo() -> Vec<String> {
    todo_items(otb_storage::DataStore::from_env().load_value(TODO_FILE).ok().flatten().as_ref())
}

/// Removes the `index`th non-blank reminder of `file` when it still reads `shown` (trimmed and cut as the list shows it).
fn remove_shown(file: &mut Value, index: usize, shown: &str) -> bool {
    let Value::Array(values) = file else { return false };
    let at = values.iter().enumerate().filter(|(_, v)| v.as_str().is_some_and(|t| !t.trim().is_empty())).nth(index).map(|(at, _)| at);
    let Some(at) = at.filter(|&at| values[at].as_str().is_some_and(|t| t.trim().chars().take(TODO_TEXT).eq(shown.chars()))) else { return false };
    values.remove(at);
    true
}

/// Removes the `index`th reminder (counted as the list shows them) under the store's locks, only when it still reads
/// `shown` (the file may have changed since it was drawn: then nothing goes and the tile reads it again); false when it
/// was not removed or the file could not be written (the C# app running, or the disk).
pub fn finish_todo(index: usize, shown: &str) -> bool {
    let edited = otb_storage::DataStore::from_env().edit_json_value(
        TODO_FILE,
        || Value::Array(Vec::new()),
        |file| Ok(remove_shown(file, index, shown)),
    );
    if let Err(e) = &edited {
        tracing::warn!(target: "widgets", "reminder not saved: {e}");
    }
    edited.unwrap_or(false)
}

/// `PlayerTile`: the cover (a press opens the playing app), "title - artist" ("미디어 없음" when nothing plays) and the
/// previous / play-pause / next keys of 38. 4 x 1: a 68 circle at the left; 2 x 2: the cover over a 70-high panel.
pub fn player(tile: &WidgetTile, p: &mut TilePainter<'_, '_>, scheme: &TileScheme) -> WinResult<()> {
    let (w, h) = (tile.width(), tile.height());
    let media = tile.media.as_ref();
    let text = match media {
        None => otb_i18n::t("미디어 없음"),
        Some(m) if m.artist.is_empty() => m.title.clone(),
        Some(m) => format!("{} - {}", m.title, m.artist),
    };
    let cover = media.and_then(|m| m.cover.as_ref());
    let (art, side, side_right, side_top, side_bottom) = if tile.rows == 2 {
        let art = Rect::from_ltrb(0.0, 0.0, w, h - 70.0);
        p.fill(Rect::from_ltrb(0.0, h - 70.0, w, h), 0.0, scheme.surface)?;
        match cover {
            Some(bitmap) => p.cover(bitmap, art, 0.0)?,
            None => p.fill(art, 0.0, scheme.track)?,
        }
        (art, 10.0, w - 10.0, h - 70.0, h)
    } else {
        let art = Rect::from_ltrb(10.0, (h - 68.0) / 2.0, 78.0, (h + 68.0) / 2.0);
        match cover {
            Some(bitmap) => p.cover(bitmap, art, 34.0)?,
            None => p.circle(Point::new(44.0, h / 2.0), 34.0, scheme.track)?,
        }
        (art, 90.0, w - 24.0, 0.0, h)
    };
    if media.is_some_and(|m| !m.app_id.is_empty()) {
        p.spot(SPOT_COVER, art);
    }
    // The words and the keys as one centred stack.
    let gap = if tile.rows == 2 { 2.0 } else { 0.0 };
    let title_height = p.text_height("가", 12.0, 600, 400.0);
    let top = side_top + (side_bottom - side_top - (title_height + gap + 38.0)) / 2.0;
    p.label(&text, 12.0, 600, TextAlign::Center, Rect::from_ltrb(side, top, side_right, top + title_height), scheme.ink)?;
    let keys_top = top + title_height + gap;
    let middle = (side + side_right) / 2.0;
    let playing = media.is_some_and(|m| m.playing);
    for (i, (kind, size)) in [("previous", 18.0), (if playing { "pause" } else { "play" }, 22.0), ("next", 18.0)].into_iter().enumerate() {
        let left = middle - 57.0 + i as f32 * 38.0;
        p.named(kind, Point::new(left + 19.0, keys_top + 19.0), size, scheme.ink)?;
        p.spot(SPOT_KEYS + i as i32, Rect::from_ltrb(left, keys_top, left + 38.0, keys_top + 38.0));
    }
    Ok(())
}

/// `SearchTile`: the search glyph and "앱, 파일, 설정 검색" ("검색" when narrow); the whole tile opens the search.
pub fn search(tile: &WidgetTile, p: &mut TilePainter<'_, '_>, scheme: &TileScheme) -> WinResult<()> {
    let (w, h) = (tile.width(), tile.height());
    let wide = tile.columns == 4;
    let hint = otb_i18n::t(if wide { "앱, 파일, 설정 검색" } else { "검색" });
    let content = 36.0 + p.text_width(&hint, 14.0, 400) + 1.0;
    let left = if wide { 18.0 } else { ((w - content) / 2.0).max(18.0) };
    p.named("search", Point::new(left + 13.0, h / 2.0), 26.0, scheme.ink)?;
    p.label(&hint, 14.0, 400, TextAlign::Leading, Rect::from_ltrb(left + 36.0, 0.0, w - 18.0, h), scheme.muted)?;
    p.spot(SPOT_SEARCH, Rect::from_ltrb(0.0, 0.0, w, h));
    Ok(())
}

/// Moves the reminder list by `steps` rows; false when it did not move.
pub fn scroll(tile: &mut WidgetTile, steps: i32) -> bool {
    if tile.family != "todo" {
        return false;
    }
    let next = (tile.list_first - steps).clamp(0, tile.list_last);
    let moved = next != tile.list_first;
    tile.list_first = next;
    moved
}

/// `TodoTile`: two rows: "리마인더" in a 26 header, the rows under it; one row: the rows centred. A row: a 15 circle
/// before the words, and one more row than fits so a cut row shows there is more.
pub fn todo(tile: &mut WidgetTile, p: &mut TilePainter<'_, '_>, scheme: &TileScheme) -> WinResult<()> {
    let (w, h) = (tile.width(), tile.height());
    let tall = tile.rows == 2;
    let left = if tall { 14.0 } else { 22.0 };
    let right = w - left;
    let mut top = if tall { 12.0 } else { 8.0 };
    let bottom = h - top;
    if tall {
        p.label(&otb_i18n::t("리마인더"), 13.0, 600, TextAlign::Leading, Rect::from_ltrb(left, top, right, top + 26.0), scheme.ink)?;
        top += 26.0;
    }
    let items = load_todo();
    tile.todo.clone_from(&items);
    let row = p.text_height("가", 12.0, 400, 100.0).max(15.0) + 4.0;
    if items.is_empty() {
        (tile.list_first, tile.list_last) = (0, 0);
        let small = p.text_height("가", 11.0, 400, 100.0);
        let y = if tall { top } else { (top + bottom - small) / 2.0 };
        return p.label(&otb_i18n::t("전체화면 미디어에서 추가"), 11.0, 400, TextAlign::Leading, Rect::from_ltrb(left, y, right, y + small), scheme.muted);
    }
    let visible = (((bottom - top) / row) as i32).max(1);
    tile.list_last = (items.len() as i32 - visible).max(0);
    tile.list_first = tile.list_first.min(tile.list_last);
    let shown = visible.min(items.len() as i32 - tile.list_first);
    let mut y = if tall { top } else { top.max((top + bottom - shown as f32 * row) / 2.0) };
    // SAFETY: a clip pushed here and popped below on the same context.
    unsafe {
        p.dc.ctx.PushAxisAlignedClip(
            &windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: 0.0, top, right: w, bottom },
            windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED,
        )
    };
    let mut drawn = Ok(());
    for (i, item) in items.iter().enumerate().skip(tile.list_first as usize) {
        if y >= bottom {
            break;
        }
        let middle = y + row / 2.0;
        drawn = p.ring(Point::new(left + 7.5, middle), 6.8, 1.4, scheme.ink).and_then(|()| p.label(item, 12.0, 400, TextAlign::Leading, Rect::from_ltrb(left + 22.0, y, right, y + row), scheme.ink));
        if drawn.is_err() {
            break;
        }
        p.spot(SPOT_TODO + i as i32, Rect::from_ltrb(left, y, left + 15.0, y + row));
        y += row;
    }
    // SAFETY: pops the clip pushed above.
    unsafe { p.dc.ctx.PopAxisAlignedClip() };
    drawn
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reminders_read_as_todo_store() {
        let file = serde_json::json!(["  milk ", "", 3, "   ", "x".repeat(200)]);
        let items = todo_items(Some(&file));
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], "milk");
        assert_eq!(items[1].chars().count(), TODO_TEXT);
        assert!(todo_items(None).is_empty());
        let mut file = serde_json::json!(["a", " ", "b", "c"]);
        assert!(!remove_shown(&mut file, 1, "c"), "the list moved: nothing goes");
        assert!(remove_shown(&mut file, 1, "b"));
        assert_eq!(file, serde_json::json!(["a", " ", "c"]));
    }
}
