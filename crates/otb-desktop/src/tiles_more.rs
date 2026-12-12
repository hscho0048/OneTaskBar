//! The other tiles (`WidgetClockTiles.cpp`, `WidgetExtraTiles.cpp`, `WidgetDeviceTiles.cpp`, `WidgetActionTiles.cpp`,
//! `WidgetTodoTile.cpp`, `WidgetWeatherTile.cpp`), by family.

use otb_widgets::text::TextAlign;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::core::Result as WinResult;

use crate::scheme::TileScheme;
use crate::tile_paint::TilePainter;
use crate::tiles::WidgetTile;

/// Days since 1970 now (UTC), with the fraction.
fn unix_days() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() / 86_400.0)
}

/// Draws the families the first part does not.
pub fn draw(tile: &mut WidgetTile, family: &str, p: &mut TilePainter<'_, '_>, scheme: &TileScheme, now: &SYSTEMTIME) -> WinResult<()> {
    match family {
        "moon" => crate::tiles_clock::moon(tile, p, scheme, unix_days()),
        "clock-analog" => crate::tiles_clock::analog(tile, p, scheme, now),
        "clock-dual" => crate::tiles_clock::dual(tile, p, scheme, now, &tile.dual_zone.clone()),
        "system" => crate::tiles_extra::system(tile, p, scheme),
        "network" => crate::tiles_extra::network(tile, p, scheme),
        "storage" => crate::tiles_extra::storage(tile, p, scheme),
        "power-list" => crate::tiles_device::power_list(tile, p, scheme),
        "care" => crate::tiles_device::care(tile, p, scheme),
        "player" => crate::tiles_action::player(tile, p, scheme),
        "search" => crate::tiles_action::search(tile, p, scheme),
        "todo" => crate::tiles_action::todo(tile, p, scheme),
        "weather" => crate::tiles_weather::weather(tile, p, scheme),
        "rain" => crate::tiles_weather::rain(tile, p, scheme),
        "apps" => crate::tiles_extra::apps(tile, p, scheme),
        "photo" => crate::tiles_extra::photo(tile, p, scheme),
        "gauges" => crate::tiles_clock::gauges(tile, p, scheme, &tile.levels.clone(), tile.ring),
        _ => {
            // A kind this build does not know (a newer data file): its title.
            let title = crate::catalog::find(family).map_or(family, |k| k.title);
            p.label(&otb_i18n::t(title), 13.0, 600, TextAlign::Center, otb_core::Rect::from_ltrb(0.0, 0.0, tile.width(), tile.height()), scheme.muted)
        }
    }
}
