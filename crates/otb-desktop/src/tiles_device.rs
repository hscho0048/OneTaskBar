//! The battery list and care tiles (`WidgetDeviceTiles.cpp`, C# PowerListTile, CareTile, LevelBar).

use otb_core::{Color, Point, Rect};
use otb_widgets::text::TextAlign;
use windows::core::Result as WinResult;

use crate::scheme::TileScheme;
use crate::tile_paint::TilePainter;
use crate::tiles::WidgetTile;
use crate::tiles_clock::Level;

/// `.ToString("0.#") + "GB"`.
fn gigabytes(bytes: f64) -> String {
    let value = (bytes / 1_073_741_824.0 * 10.0).round() / 10.0;
    if value == value.floor() { format!("{value:.0}GB") } else { format!("{value:.1}GB") }
}

/// `LevelBar`: a pill track with `share` filled (a round end at every level), the glyph at the left, the value at the
/// right and the name between.
#[allow(clippy::too_many_arguments)]
fn level_bar(p: &mut TilePainter<'_, '_>, scheme: &TileScheme, r: Rect, icon: &str, name: &str, share: f64, value: &str, fill: Color) -> WinResult<()> {
    let (height, width) = (r.height(), r.width());
    let radius = height / 2.0;
    p.fill(r, radius, scheme.track)?;
    if share > 0.0 {
        let length = width.min(height.max((f64::from(width) * share.min(1.0)) as f32));
        p.fill(Rect::from_ltrb(r.left, r.top, r.left + length, r.bottom), radius, fill)?;
    }
    let (inset, glyph) = (height * 0.35, height * 0.62);
    let (left, right) = (r.left + inset, r.right - inset);
    p.named(icon, Point::new(left + glyph / 2.0, r.top + height / 2.0), glyph, scheme.ink)?;
    let value_width = p.text_width(value, 12.0, 400) + 1.0;
    p.label(value, 12.0, 400, TextAlign::Trailing, Rect::from_ltrb(right - value_width, r.top, right, r.bottom), scheme.ink)?;
    if !name.is_empty() {
        p.label(name, 12.0, 400, TextAlign::Leading, Rect::from_ltrb(left + glyph + 6.0, r.top, right - value_width - 4.0, r.bottom), scheme.ink)?;
    }
    Ok(())
}

/// `PowerListTile`: the PC (the host's first level when its glyph is the laptop; named "노트북" when wide) and up to
/// two connected devices, bars of 34 (28 with three) 8 apart; "배터리 정보 없음" when there is nothing.
pub fn power_list(tile: &WidgetTile, p: &mut TilePainter<'_, '_>, scheme: &TileScheme) -> WinResult<()> {
    let (w, h) = (tile.width(), tile.height());
    let levels: Vec<&Level> = tile.levels.iter().filter(|l| l.level >= 0).take(3).collect();
    if levels.is_empty() {
        return p.label(&otb_i18n::t("배터리 정보 없음"), 11.0, 400, TextAlign::Center, Rect::from_ltrb(0.0, 0.0, w, h), scheme.muted);
    }
    let count = levels.len() as f32;
    let bar = if levels.len() >= 3 { 28.0 } else { 34.0 };
    let mut top = ((h - (count * bar + (count - 1.0) * 8.0)) / 2.0).max(12.0);
    let wide = tile.columns == 4;
    for (i, level) in levels.into_iter().enumerate() {
        let name = match (wide, i == 0 && level.icon == "laptop") {
            (false, _) => String::new(),
            (true, true) => otb_i18n::t("노트북"),
            (true, false) => level.name.clone(),
        };
        let value = format!("{}%", level.level);
        level_bar(p, scheme, Rect::from_ltrb(12.0, top, w - 12.0, top + bar), level.icon, &name, f64::from(level.level) / 100.0, &value, scheme.level(level.level))?;
        top += bar + 8.0;
    }
    Ok(())
}

/// The press spot of the care tile's settings key (opens Storage Sense).
pub const CARE_KEY: i32 = 10;

/// `CareTile`: the Windows drive and memory as two bars beside or under the settings key.
pub fn care(tile: &WidgetTile, p: &mut TilePainter<'_, '_>, scheme: &TileScheme) -> WinResult<()> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let (w, h) = (tile.width(), tile.height());
    let (named, wide) = (!(tile.columns == 2 && tile.rows == 1), tile.columns == 4);
    let bar = if tile.rows == 2 { 38.0 } else { 30.0 };
    let key = if tile.columns == 2 && tile.rows == 1 { 36.0 } else { 44.0 };
    let glyph = if tile.rows == 2 { 30.0 } else { 24.0 };
    let (mut storage_share, mut memory_share) = (0.0, 0.0);
    let (mut storage_text, mut memory_text) = (String::new(), String::new());
    let mut system = [0u16; 260];
    // SAFETY: the system folder into a local buffer, and plain space and memory reads.
    unsafe {
        let n = GetSystemDirectoryW(Some(&mut system)) as usize;
        let root = if n >= 3 { String::from_utf16_lossy(&system[..3]) } else { "C:\\".to_owned() };
        let (mut total, mut free) = (0u64, 0u64);
        if GetDiskFreeSpaceExW(&windows::core::HSTRING::from(root), None, Some(&mut total), Some(&mut free)).is_ok() && total > 0 {
            let used = (total - free) as f64;
            storage_share = used / total as f64;
            storage_text = gigabytes(used) + &if wide { format!(" / {}", gigabytes(total as f64)) } else { String::new() };
        }
        let mut memory = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        if GlobalMemoryStatusEx(&mut memory).is_ok() && memory.ullTotalPhys > 0 {
            let taken = (memory.ullTotalPhys - memory.ullAvailPhys) as f64;
            memory_share = taken / memory.ullTotalPhys as f64;
            memory_text = gigabytes(taken) + &if wide { format!(" / {}", gigabytes(memory.ullTotalPhys as f64)) } else { String::new() };
        }
    }
    let (key_box, bars_left, bars_right, bars_top) = if tile.columns == 2 && tile.rows == 2 {
        (Rect::from_ltrb((w - key) / 2.0, 14.0, (w + key) / 2.0, 14.0 + key), 14.0, w - 14.0, h - 14.0 - (bar * 2.0 + 8.0))
    } else {
        let line = key.max(bar * 2.0 + 8.0);
        let line_top = (h - line) / 2.0;
        let key_box = Rect::from_ltrb(14.0, line_top + (line - key) / 2.0, 14.0 + key, line_top + (line + key) / 2.0);
        (key_box, key_box.right + 8.0, w - 14.0, line_top + (line - (bar * 2.0 + 8.0)) / 2.0)
    };
    p.named("settings", Point::new((key_box.left + key_box.right) / 2.0, (key_box.top + key_box.bottom) / 2.0), glyph, scheme.ink)?;
    p.spot(CARE_KEY, key_box);
    let storage_name = if named { otb_i18n::t("저장공간") } else { String::new() };
    let memory_name = if named { otb_i18n::t("메모리") } else { String::new() };
    level_bar(p, scheme, Rect::from_ltrb(bars_left, bars_top, bars_right, bars_top + bar), "computer", &storage_name, storage_share, &storage_text, scheme.storage())?;
    level_bar(p, scheme, Rect::from_ltrb(bars_left, bars_top + bar + 8.0, bars_right, bars_top + bar * 2.0 + 8.0), "apps", &memory_name, memory_share, &memory_text, scheme.memory())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gigabytes_read_as_zero_point_hash() {
        assert_eq!(gigabytes(16.0 * 1_073_741_824.0), "16GB");
        assert_eq!(gigabytes(10.94 * 1_073_741_824.0), "10.9GB");
    }
}
