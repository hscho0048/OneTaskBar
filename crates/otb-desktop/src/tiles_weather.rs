//! The weather and rain tiles (`WidgetWeatherTile.cpp`, `WidgetClockTiles.cpp` DrawRain; C# WeatherTile, RainTile) and
//! their symbols (`WeatherService.Symbol`).

use otb_core::{Color, Rect};
use otb_system::weather::WeatherReport;
use otb_widgets::text::TextAlign;
use windows::core::Result as WinResult;

use crate::scheme::TileScheme;
use crate::tile_paint::TilePainter;
use crate::tiles::WidgetTile;

/// The weather as the host gives it: the report, the problem, the place, and whether anything is set.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WeatherView {
    pub report: Option<WeatherReport>,
    pub problem: String,
    pub place: String,
    pub configured: bool,
}

const CLOUD: &str = "M7,19 A5,5 0 0 1 6,9.1 A7,7 0 0 1 19.5,10 A4.5,4.5 0 0 1 19,19 Z";
const RAIN: &str = "M7,19 A5,5 0 0 1 6,9.1 A7,7 0 0 1 19.5,10 A4.5,4.5 0 0 1 19,19 Z M8,21 L7,24 M13,21 L12,24 M18,21 L17,24";
const SUN: &str = "M12,6 A6,6 0 1 1 11.99,6 Z";
const MOON: &str = "M16,2 A10,10 0 1 0 22,17 A10,10 0 0 1 16,2 Z";
const UMBRELLA: &str = "M12,2 A10,10 0 0 0 2,12 L22,12 A10,10 0 0 0 12,2 Z M11,12 L13,12 L13,19 A3,3 0 0 1 7,19 L9,19 A1,1 0 0 0 11,19 Z";

fn symbol_for(report: Option<&WeatherReport>) -> &'static str {
    match report {
        None => CLOUD,
        Some(r) if r.code >= 51 => RAIN,
        Some(r) if r.code >= 3 => CLOUD,
        Some(r) if r.day => SUN,
        Some(_) => MOON,
    }
}

/// The place in a colour that stands out on the card: a soft blue on dark cards, a deeper one on light cards, the
/// card's own ink on tinted (one-colour) tiles.
fn place_ink(scheme: &TileScheme) -> Color {
    if scheme.monochrome {
        return scheme.ink;
    }
    let s = scheme.surface;
    crate::catalog::rgb(if s.r + s.g + s.b < 1.5 { 0x8CC4FF } else { 0x2F6FDB }, 1.0)
}

/// `WeatherTile`: 2 x 2: the symbol (48) at the top right; at the bottom left the temperature (32), the summary
/// (wrapped) and the place. 1 x 1: the symbol over the temperature; 2 x 1: the symbol, then the temperature over the
/// summary.
pub fn weather(tile: &WidgetTile, p: &mut TilePainter<'_, '_>, scheme: &TileScheme) -> WinResult<()> {
    let (w, h) = (tile.width(), tile.height());
    let inner = w - 28.0;
    let view = &tile.weather;
    let report = view.report.as_ref();
    let temperature = report.map_or_else(|| "--°".to_owned(), |r| format!("{}°", r.temperature.round() as i64));
    let symbol = symbol_for(report);
    if tile.rows == 1 {
        let brief = report.map_or_else(|| view.problem.clone(), |r| r.summary.clone());
        if tile.columns == 1 {
            let tall = p.text_height(&temperature, 23.0, 600, inner);
            let top = (h - 29.0 - tall) / 2.0;
            p.symbol(symbol, Rect::from_ltrb(w / 2.0 - 14.5, top, w / 2.0 + 14.5, top + 29.0), scheme.ink)?;
            return p.label(&temperature, 23.0, 600, TextAlign::Center, Rect::from_ltrb(0.0, top + 29.0, w, top + 29.0 + tall), scheme.ink);
        }
        p.symbol(symbol, Rect::from_ltrb(14.0, h / 2.0 - 17.0, 48.0, h / 2.0 + 17.0), scheme.ink)?;
        let tall = p.text_height(&temperature, 27.0, 600, inner);
        let under = p.text_height("가", 13.0, 400, inner);
        let top = (h - tall - under) / 2.0;
        p.label(&temperature, 27.0, 600, TextAlign::Leading, Rect::from_ltrb(62.0, top, w - 10.0, top + tall), scheme.ink)?;
        return p.label(&brief, 13.0, 400, TextAlign::Leading, Rect::from_ltrb(62.0, top + tall, w - 10.0, top + tall + under), scheme.ink);
    }
    p.symbol(symbol, Rect::from_ltrb(w - 62.0, 14.0, w - 14.0, 62.0), scheme.ink)?;
    let summary = match report {
        Some(r) => r.summary.clone(),
        None if !view.problem.is_empty() => view.problem.clone(),
        None => otb_i18n::t(if view.configured { "날씨를 불러오는 중입니다" } else { "설정에서 위치를 입력하세요" }),
    };
    let temperature_h = p.text_height(&temperature, 32.0, 600, inner);
    let summary_h = p.text_height(&summary, 13.0, 400, inner);
    let place_h = if view.place.is_empty() { 0.0 } else { p.text_height(&view.place, 12.0, 400, inner) };
    let mut top = h - 14.0 - place_h - 4.0 - summary_h - 2.0 - temperature_h;
    p.label(&temperature, 32.0, 600, TextAlign::Leading, Rect::from_ltrb(14.0, top, 14.0 + inner, top + temperature_h), scheme.ink)?;
    top += temperature_h + 2.0;
    p.paragraph(&summary, 13.0, 400, TextAlign::Leading, Rect::from_ltrb(14.0, top, 14.0 + inner, top + summary_h), scheme.ink)?;
    top += summary_h + 4.0;
    if !view.place.is_empty() {
        p.label(&view.place, 12.0, 400, TextAlign::Leading, Rect::from_ltrb(14.0, top, 14.0 + inner, top + place_h), place_ink(scheme))?;
    }
    Ok(())
}

/// `RainTile`: the umbrella (28) over the chance (15 semibold, 4 above), centred.
pub fn rain(tile: &WidgetTile, p: &mut TilePainter<'_, '_>, scheme: &TileScheme) -> WinResult<()> {
    let (w, h) = (tile.width(), tile.height());
    let percent = tile.weather.report.as_ref().map_or_else(|| "--".to_owned(), |r| format!("{}%", r.rain_percent));
    let text_h = p.text_height(&percent, 15.0, 600, 100.0);
    let top = (h - 28.0 - 4.0 - text_h) / 2.0;
    let cx = w / 2.0;
    p.symbol(UMBRELLA, Rect::from_ltrb(cx - 14.0, top, cx + 14.0, top + 28.0), scheme.ink)?;
    p.label(&percent, 15.0, 600, TextAlign::Center, Rect::from_ltrb(0.0, top + 32.0, w, top + 32.0 + text_h), scheme.ink)
}
