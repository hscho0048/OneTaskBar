//! The other tiles (`WidgetClockTiles.cpp`, `WidgetExtraTiles.cpp`, `WidgetDeviceTiles.cpp`, `WidgetActionTiles.cpp`,
//! `WidgetTodoTile.cpp`, `WidgetWeatherTile.cpp`), filled in family by family.

use otb_widgets::text::TextAlign;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::core::Result as WinResult;

use crate::scheme::TileScheme;
use crate::tile_paint::TilePainter;
use crate::tiles::WidgetTile;

/// Draws the families the first part does not.
pub fn draw(tile: &mut WidgetTile, family: &str, p: &mut TilePainter<'_, '_>, scheme: &TileScheme, _now: &SYSTEMTIME) -> WinResult<()> {
    // ponytail: until each family is ported its title shows in place of its content.
    let title = crate::catalog::find(family).map_or(family, |k| k.title);
    p.label(&otb_i18n::t(title), 13.0, 600, TextAlign::Center, otb_core::Rect::from_ltrb(0.0, 0.0, tile.width(), tile.height()), scheme.muted)
}
