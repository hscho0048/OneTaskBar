//! The PC's load, the network and the drives (`WidgetExtraTiles.cpp`, C# SystemTile, NetworkTile, StorageTile).

use otb_core::{Point, Rect};
use otb_widgets::text::TextAlign;
use windows::core::Result as WinResult;

use crate::scheme::TileScheme;
use crate::tile_paint::TilePainter;
use crate::tiles::{WidgetTile, bar, percent, ring};

/// The Wi-Fi as the host last read it (`otb_system::wifi::WifiState`, off the UI thread).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WifiView {
    pub present: bool,
    pub connected: bool,
    pub name: String,
    pub quality: u8,
}

/// What the load and network tiles keep between draws.
#[derive(Debug, Clone, Default)]
pub struct Live {
    idle_before: u64,
    busy_before: u64,
    pub(crate) load: Option<f64>,
    bytes_before: Option<(u64, u64)>,
    bytes_at: u64,
    pub(crate) rates: Option<(f64, f64)>,
    pub wifi: WifiView,
}

fn ticks(t: &windows::Win32::Foundation::FILETIME) -> u64 {
    (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
}

fn size(bytes: f64) -> String {
    const TB: f64 = 1_099_511_627_776.0;
    if bytes >= TB { format!("{:.1}TB", bytes / TB) } else { format!("{:.0}GB", bytes / 1_073_741_824.0) }
}

fn rate(per_second: f64) -> String {
    if per_second >= 1_048_576.0 { format!("{:.1} MB/s", per_second / 1_048_576.0) } else { format!("{:.0} KB/s", per_second / 1024.0) }
}

/// The bytes received and sent by the Wi-Fi interfaces that are up.
fn wifi_bytes() -> Option<(u64, u64)> {
    use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: the table Windows allocates is read within its row count and freed once.
    unsafe {
        GetIfTable2(&mut table).ok().ok()?;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        let (mut received, mut sent, mut any) = (0, 0, false);
        // 71: IF_TYPE_IEEE80211; 1: IfOperStatusUp.
        for row in rows.iter().filter(|r| r.Type == 71 && r.OperStatus.0 == 1) {
            received += row.InOctets;
            sent += row.OutOctets;
            any = true;
        }
        FreeMibTable(table.cast());
        any.then_some((received, sent))
    }
}

/// The fixed drives: "C:", used and total bytes.
fn drives() -> Vec<(String, f64, f64)> {
    use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives};
    // SAFETY: plain drive queries.
    let mask = unsafe { GetLogicalDrives() };
    let mut found = Vec::new();
    for i in 0..26u8 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let root = windows::core::HSTRING::from(format!("{}:\\", char::from(b'A' + i)));
        // SAFETY: plain drive queries on a NUL-terminated root.
        unsafe {
            if GetDriveTypeW(&root) != 3 {
                continue; // DRIVE_FIXED
            }
            let (mut total, mut free) = (0u64, 0u64);
            if GetDiskFreeSpaceExW(&root, None, Some(&mut total), Some(&mut free)).is_err() || total == 0 {
                continue;
            }
            found.push((format!("{}:", char::from(b'A' + i)), (total - free) as f64, total as f64));
        }
    }
    found
}

/// `SystemTile`: CPU load since the last draw and memory in use, as rings (a 4-wide tile adds the up time).
pub fn system(tile: &mut WidgetTile, p: &mut TilePainter<'_, '_>, scheme: &TileScheme) -> WinResult<()> {
    use windows::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let (w, h) = (tile.width(), tile.height());
    let live = &mut tile.live;
    let (mut idle, mut kernel, mut user) = Default::default();
    // SAFETY: system times into locals.
    if unsafe { windows::Win32::System::Threading::GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.is_ok() {
        let (idle, busy) = (ticks(&idle), ticks(&kernel) + ticks(&user)); // kernel time includes idle
        if live.busy_before == 0 || busy - live.busy_before > 200_000 {
            if live.busy_before != 0 {
                live.load = Some(1.0 - (idle - live.idle_before) as f64 / (busy - live.busy_before) as f64);
            }
            (live.idle_before, live.busy_before) = (idle, busy);
        }
    }
    let load = live.load.unwrap_or(0.0);
    let cpu = live.load.map_or_else(|| "—".to_owned(), percent);
    let mut memory = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: the memory status into a sized local.
    let (used, total) = if unsafe { GlobalMemoryStatusEx(&mut memory) }.is_ok() {
        ((memory.ullTotalPhys - memory.ullAvailPhys) as f64, memory.ullTotalPhys as f64)
    } else {
        (0.0, 0.0)
    };
    let share = if total > 0.0 { used / total } else { 0.0 };
    if tile.rows == 1 {
        p.label("CPU", 11.0, 400, TextAlign::Leading, Rect::from_ltrb(20.0, h / 2.0 - 26.0, 58.0, h / 2.0 - 6.0), scheme.muted)?;
        p.label(&cpu, 11.0, 600, TextAlign::Trailing, Rect::from_ltrb(w - 58.0, h / 2.0 - 26.0, w - 20.0, h / 2.0 - 6.0), scheme.ink)?;
        bar(p, scheme, Rect::from_ltrb(20.0, h / 2.0 - 6.0, w - 20.0, h / 2.0), load)?;
        p.label("RAM", 11.0, 400, TextAlign::Leading, Rect::from_ltrb(20.0, h / 2.0 + 6.0, 58.0, h / 2.0 + 26.0), scheme.muted)?;
        p.label(&percent(share), 11.0, 600, TextAlign::Trailing, Rect::from_ltrb(w - 58.0, h / 2.0 + 6.0, w - 20.0, h / 2.0 + 26.0), scheme.ink)?;
        return bar(p, scheme, Rect::from_ltrb(20.0, h / 2.0 + 26.0, w - 20.0, h / 2.0 + 32.0), share);
    }
    let gb = 1_073_741_824.0;
    let text = format!("{:.1} / {:.0} GB", used / gb, total / gb);
    if tile.columns >= 4 {
        ring(p, scheme, Point::new(64.0, h / 2.0 - 10.0), 40.0, load, &cpu, "CPU")?;
        ring(p, scheme, Point::new(168.0, h / 2.0 - 10.0), 40.0, share, &percent(share), "RAM")?;
        // SAFETY: a plain tick read.
        let minutes = unsafe { GetTickCount64() } / 60_000;
        let days = if minutes >= 1440 { format!("{}일 ", minutes / 1440) } else { String::new() };
        let up = otb_i18n::t(&format!("{days}{}시간 {}분", minutes / 60 % 24, minutes % 60));
        p.label(&otb_i18n::t("메모리"), 11.0, 400, TextAlign::Leading, Rect::from_ltrb(232.0, 46.0, w - 14.0, 64.0), scheme.muted)?;
        p.label(&text, 15.0, 600, TextAlign::Leading, Rect::from_ltrb(232.0, 64.0, w - 14.0, 88.0), scheme.ink)?;
        p.label(&otb_i18n::t("켜 둔 시간"), 11.0, 400, TextAlign::Leading, Rect::from_ltrb(232.0, 100.0, w - 14.0, 118.0), scheme.muted)?;
        return p.label(&up, 15.0, 600, TextAlign::Leading, Rect::from_ltrb(232.0, 118.0, w - 14.0, 142.0), scheme.ink);
    }
    ring(p, scheme, Point::new(52.0, 68.0), 33.0, load, &cpu, "CPU")?;
    ring(p, scheme, Point::new(w - 52.0, 68.0), 33.0, share, &percent(share), "RAM")?;
    p.label(&text, 12.0, 400, TextAlign::Center, Rect::from_ltrb(8.0, h - 40.0, w - 8.0, h - 18.0), scheme.muted)
}

/// `NetworkTile`: the Wi-Fi connection (name and signal) and the bytes a second since the last draw.
pub fn network(tile: &mut WidgetTile, p: &mut TilePainter<'_, '_>, scheme: &TileScheme) -> WinResult<()> {
    let (w, h) = (tile.width(), tile.height());
    let live = &mut tile.live;
    // SAFETY: a plain tick read.
    let now = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
    if live.bytes_before.is_none() || now > live.bytes_at + 500 {
        let bytes = wifi_bytes();
        if let (Some((rx, tx)), Some((rx0, tx0))) = (bytes, live.bytes_before) {
            let seconds = (now - live.bytes_at) as f64 / 1000.0;
            live.rates = Some((rx.saturating_sub(rx0) as f64 / seconds, tx.saturating_sub(tx0) as f64 / seconds));
        }
        live.bytes_before = bytes;
        live.bytes_at = now;
    }
    let wifi = &live.wifi;
    let name = if wifi.connected {
        wifi.name.clone()
    } else {
        otb_i18n::t(if wifi.present { "연결 안 됨" } else { "Wi-Fi 없음" })
    };
    let (down, up) = match live.rates {
        Some((d, u)) => (format!("↓ {}", rate(d)), format!("↑ {}", rate(u))),
        None => ("↓ —".to_owned(), "↑ —".to_owned()),
    };
    // ponytail: the named Wi-Fi glyph without the signal bars (C++ drew a WifiMark of 1-3 bars).
    let icon = if wifi.connected { "wifi" } else { "wifi-off" };
    if tile.rows == 1 {
        p.named(icon, Point::new(32.0, h / 2.0), 26.0, scheme.ink)?;
        p.label(&name, 12.0, 600, TextAlign::Leading, Rect::from_ltrb(54.0, h / 2.0 - 22.0, w - 10.0, h / 2.0), scheme.ink)?;
        return p.label(&down, 11.0, 400, TextAlign::Leading, Rect::from_ltrb(54.0, h / 2.0 + 2.0, w - 10.0, h / 2.0 + 22.0), scheme.muted);
    }
    p.named(icon, Point::new(38.0, 40.0), 40.0, scheme.ink)?;
    p.label(&name, 15.0, 600, TextAlign::Leading, Rect::from_ltrb(18.0, 76.0, w - 14.0, 100.0), scheme.ink)?;
    p.label(&down, 14.0, 600, TextAlign::Leading, Rect::from_ltrb(18.0, 114.0, w - 14.0, 136.0), scheme.ink)?;
    p.label(&up, 14.0, 400, TextAlign::Leading, Rect::from_ltrb(18.0, 138.0, w - 14.0, 160.0), scheme.muted)
}

/// `StorageTile`: each fixed drive's used share; a ring for one drive in the square, else a bar a drive (three at most).
pub fn storage(tile: &WidgetTile, p: &mut TilePainter<'_, '_>, scheme: &TileScheme) -> WinResult<()> {
    let (w, h) = (tile.width(), tile.height());
    let mut list = drives();
    if list.is_empty() {
        return Ok(());
    }
    if tile.columns == 2 && list.len() == 1 {
        let (name, used, total) = &list[0];
        ring(p, scheme, Point::new(w / 2.0, 76.0), 48.0, used / total, &percent(used / total), "")?;
        let text = format!("{name}  {} / {}", size(*used), size(*total));
        return p.label(&text, 12.0, 400, TextAlign::Center, Rect::from_ltrb(8.0, h - 42.0, w - 8.0, h - 20.0), scheme.muted);
    }
    list.truncate(3);
    let row = 46.0;
    let mut top = (h - row * list.len() as f32) / 2.0;
    let side = if tile.columns >= 4 { 24.0 } else { 18.0 };
    for (name, used, total) in &list {
        p.label(name, 13.0, 600, TextAlign::Leading, Rect::from_ltrb(side, top, side + 40.0, top + 22.0), scheme.ink)?;
        let text = if tile.columns >= 4 { format!("{} / {}", size(*used), size(*total)) } else { format!("{} {}", size(total - used), otb_i18n::t("남음")) };
        p.label(&text, 12.0, 400, TextAlign::Trailing, Rect::from_ltrb(side + 40.0, top, w - side, top + 22.0), scheme.muted)?;
        bar(p, scheme, Rect::from_ltrb(side, top + 26.0, w - side, top + 34.0), used / total)?;
        top += row;
    }
    Ok(())
}

/// The apps a tile of this size shows (6 x 2 when four wide, 2 x 2 when two rows, else a row).
pub fn apps_room(columns: u32, rows: u32) -> usize {
    (if columns >= 4 { 6 } else { 2 }) * (if rows >= 2 { 2 } else { 1 })
}

/// Press spots of the apps tile: the `i`th app.
pub const SPOT_APP: i32 = 40;

/// `AppsTile`: the dock's pinned apps in its order (the host gives them, cut to the room); a press opens one.
pub fn apps(tile: &WidgetTile, p: &mut TilePainter<'_, '_>, scheme: &TileScheme) -> WinResult<()> {
    let (w, h) = (tile.width(), tile.height());
    if tile.apps.is_empty() {
        return p.paragraph(&otb_i18n::t("독에 고정한 앱이 여기에 나옵니다"), 12.0, 400, TextAlign::Center, Rect::from_ltrb(12.0, h / 2.0 - 18.0, w - 12.0, h), scheme.muted);
    }
    let across = if tile.columns >= 4 { 6 } else { 2 };
    let down = if tile.rows >= 2 { 2 } else { 1 };
    let side = if tile.rows >= 2 { 52.0 } else { 44.0 };
    let margin_x = if tile.columns >= 4 { 18.0 } else { 22.0 };
    let margin_y = if tile.rows >= 2 { 24.0 } else { 0.0 };
    let (cell_w, cell_h) = ((w - margin_x * 2.0) / across as f32, (h - margin_y * 2.0) / down as f32);
    for (i, icon) in tile.apps.iter().take(across * down).enumerate() {
        let x = margin_x + (i % across) as f32 * cell_w + (cell_w - side) / 2.0;
        let y = margin_y + (i / across) as f32 * cell_h + (cell_h - side) / 2.0;
        let r = Rect::from_ltrb(x, y, x + side, y + side);
        // ponytail: the icon as decoded; C++ themed it into the squircle when that look is on.
        match icon {
            // SAFETY: draws a bitmap made on this canvas.
            Some(bitmap) => unsafe {
                p.dc.ctx.DrawBitmap(
                    bitmap,
                    Some(&windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: r.left, top: r.top, right: r.right, bottom: r.bottom }),
                    1.0,
                    windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                    None,
                    None,
                )
            },
            None => p.named("apps", Point::new(x + side / 2.0, y + side / 2.0), side * 0.6, scheme.ink)?,
        }
        p.spot(SPOT_APP + i as i32, r);
    }
    Ok(())
}

/// `PhotoTile`: a picture from the Pictures folder (the host picks another every ten minutes).
pub fn photo(tile: &WidgetTile, p: &mut TilePainter<'_, '_>, scheme: &TileScheme) -> WinResult<()> {
    let (w, h) = (tile.width(), tile.height());
    if let Some(bitmap) = &tile.photo {
        return p.cover(bitmap, Rect::from_ltrb(0.0, 0.0, w, h), 28.0);
    }
    p.named("photo", Point::new(w / 2.0, h / 2.0 - 14.0), 40.0, scheme.ink)?;
    let text = otb_i18n::t(if tile.preview { "사진 폴더의 사진" } else { "사진 폴더가 비어 있습니다" });
    p.label(&text, 12.0, 400, TextAlign::Center, Rect::from_ltrb(8.0, h / 2.0 + 18.0, w - 8.0, h / 2.0 + 44.0), scheme.muted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_rates_read_as_the_c_sharp_tiles() {
        assert_eq!(size(500.0 * 1_073_741_824.0), "500GB");
        assert_eq!(size(2.0 * 1_099_511_627_776.0), "2.0TB");
        assert_eq!(rate(2048.0), "2 KB/s");
        assert_eq!(rate(3.0 * 1_048_576.0), "3.0 MB/s");
        assert!(!drives().is_empty());
    }
}
