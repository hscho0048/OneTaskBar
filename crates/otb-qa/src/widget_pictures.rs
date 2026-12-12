//! `otb-qa widget-pictures FOLDER`: every widget kind at its first size on the glass card over this PC's wallpaper,
//! saved as FOLDER/widget-<kind>.png (2x; `--scale 1` for 1x). Reads the wallpaper; changes nothing.

use otb_desktop::card::{Backdrop, CardLook};
use otb_desktop::host::Canvas;
use otb_desktop::picture::{Kit, Look, paint, save_png};
use otb_desktop::scheme::TileScheme;
use otb_desktop::tiles::WidgetTile;

pub fn run(args: &[String]) -> i32 {
    let Some(folder) = args.first().map(std::path::PathBuf::from) else {
        eprintln!("usage: otb-qa widget-pictures FOLDER");
        return 2;
    };
    let _ = std::fs::create_dir_all(&folder);
    // SAFETY: COM for this thread.
    let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED) };
    let Some(screen) = otb_desktop::screens::read().into_iter().next() else { return 1 };
    let wallpaper = otb_desktop::wallpaper::read(screen.bounds);
    let tint = TileScheme::tinted(wallpaper.average);
    let Ok(mut kit) = Kit::new() else { return 1 };
    let scale = args.windows(2).find(|w| w[0] == "--scale").and_then(|w| w[1].parse::<f32>().ok()).unwrap_or(2.0);
    let mut saved = 0;
    for kind in otb_desktop::catalog::KINDS {
        let Some((columns, rows)) = otb_desktop::catalog::span(kind.spans[0]) else { continue };
        let mut tile = WidgetTile::new(kind.key, columns, rows);
        // Sample batteries for the gauges (no device is read).
        tile.levels = vec![
            otb_desktop::tiles_clock::Level { icon: "laptop", level: 80, charging: true, name: "PC".into() },
            otb_desktop::tiles_clock::Level { icon: "earbuds", level: 15, charging: false, name: "Galaxy Buds".into() },
        ];
        // A sample report (nothing is asked of the network).
        tile.weather = otb_desktop::tiles_weather::WeatherView {
            report: Some(otb_system::weather::WeatherReport { temperature: 3.4, code: 2, rain_percent: 60, day: true, summary: "오후 1:00 이후에 비가 내릴 가능성이 있습니다".into() }),
            problem: String::new(),
            place: "서울".into(),
            configured: true,
        };
        let (w, h) = (tile.width() * 0.72, tile.height() * 0.72);
        let Ok(mut canvas) = Canvas::new(&kit.factory, (w * scale) as i32, (h * scale) as i32, scale) else { continue };
        let piece = canvas.bitmap(&wallpaper.pixels, wallpaper.width, wallpaper.height).ok();
        let back = piece.as_ref().and_then(|bitmap| canvas.blurred(&Backdrop { bitmap, offset_x: -200.0, offset_y: -200.0 }, 26.0, scale).ok());
        let look = Look {
            card: CardLook { glass: true, opacity: 1.0, blur: 26.0, outline: false, dark: false },
            tint,
            colours: None,
            bare: false,
            dark_theme: false,
            backdrop: back.as_ref(),
            // The clock shows the selection ring as well.
            selected: kind.key == "clock-digital",
        };
        // SAFETY: plain clock read.
        let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        if let Err(e) = paint(&mut kit, &mut canvas, &mut tile, look, scale, &now) {
            eprintln!("{}: {e}", kind.key);
            continue;
        }
        if save_png(&folder.join(format!("widget-{}.png", kind.key)), canvas.pixels(), canvas.width as u32, canvas.height as u32).is_ok() {
            saved += 1;
        }
    }
    println!("widget pictures saved: {saved}");
    0
}
