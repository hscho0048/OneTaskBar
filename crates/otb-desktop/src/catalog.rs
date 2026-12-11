//! Every desktop widget kind (`native/src/desktop/WidgetCatalog.cpp`): its gallery category, its sizes ("2x2"), its
//! own two colours and the Windows app a click opens; and the menu's colours. desktop-widgets.json rows name kinds by
//! `key` and colours by `name`.

/// A widget kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kind {
    pub key: &'static str,
    pub title: &'static str,
    pub category: usize,
    pub spans: &'static [&'static str],
    /// Its own colours, 0xRRGGBB, top and bottom of the gradient.
    pub top: u32,
    pub bottom: u32,
}

/// The gallery's categories, in order.
pub const CATEGORIES: [&str; 6] = ["시계·날짜", "날씨", "일정", "미디어·사진", "기기·시스템", "바로가기"];

const fn kind(key: &'static str, title: &'static str, category: usize, spans: &'static [&'static str], top: u32, bottom: u32) -> Kind {
    Kind { key, title, category, spans, top, bottom }
}

/// The twenty kinds, in the gallery's order.
pub const KINDS: [Kind; 20] = [
    kind("clock-digital", "디지털 시계", 0, &["4x2", "2x2", "4x1", "2x1", "1x1"], 0x5B63E0, 0x8A4FD0),
    kind("clock-analog", "아날로그 시계", 0, &["2x2", "2x1", "1x1"], 0x46587E, 0x242C44),
    kind("clock-dual", "듀얼 시계", 0, &["4x2", "2x2", "4x1", "2x1"], 0x4C62C4, 0x2B3480),
    kind("date", "오늘 날짜", 0, &["2x2", "2x1", "1x1"], 0xF0576A, 0xC4385F),
    kind("progress", "올해 진행률", 0, &["4x2", "2x2", "2x1"], 0x2FA98E, 0x1C7384),
    kind("weather", "날씨", 1, &["2x2", "2x1", "1x1"], 0x3590E8, 0x5AB6EE),
    kind("rain", "강수 확률", 1, &["1x1"], 0x3A70C6, 0x2C93B8),
    kind("moon", "달의 위상", 1, &["1x1"], 0x2A3157, 0x453978),
    kind("calendar", "달력", 2, &["2x2", "4x4"], 0xE45E78, 0xA84684),
    kind("todo", "리마인더", 2, &["2x2", "4x2", "2x1"], 0xE99A34, 0xD2682E),
    kind("player", "플레이어", 3, &["4x1", "2x2"], 0xC24CA4, 0x6948C4),
    kind("photo", "사진", 3, &["2x2", "4x2", "4x4"], 0x4A5870, 0x2C3448),
    kind("system", "시스템 성능", 4, &["2x2", "4x2", "2x1"], 0x1D8597, 0x32499A),
    kind("network", "네트워크", 4, &["2x2", "2x1"], 0x2F74EA, 0x4A46C2),
    kind("storage", "드라이브 저장공간", 4, &["2x2", "4x2"], 0xC4703C, 0x96486C),
    kind("power-list", "배터리 상태(목록형)", 4, &["2x2", "4x2"], 0x27A862, 0x157F78),
    kind("gauges", "배터리 상태(원형)", 4, &["2x1", "2x2", "4x1"], 0x2BA878, 0x1F7396),
    kind("care", "디바이스 케어", 4, &["2x2", "4x1", "4x2", "2x1"], 0x2795BE, 0x2D68B8),
    kind("apps", "즐겨찾는 앱", 5, &["4x1", "2x2", "4x2"], 0x5C6880, 0x384056),
    kind("search", "검색", 5, &["4x1", "2x1"], 0x826EE0, 0x5C86E2),
];

pub fn find(key: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.key == key)
}

/// A colour of the right-click menu; "glass" has none of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colour {
    pub name: &'static str,
    pub title: &'static str,
    pub top: u32,
    pub bottom: u32,
}

pub const COLOURS: [Colour; 10] = [
    Colour { name: "blue", title: "파랑", top: 0x347AF2, bottom: 0x3D4EC4 },
    Colour { name: "violet", title: "보라", top: 0x8A5CE6, bottom: 0x5538B4 },
    Colour { name: "pink", title: "분홍", top: 0xEC6AA8, bottom: 0xB43F94 },
    Colour { name: "red", title: "빨강", top: 0xEA5455, bottom: 0xB02F52 },
    Colour { name: "orange", title: "주황", top: 0xF08A3C, bottom: 0xCE5430 },
    Colour { name: "amber", title: "노랑", top: 0xE6A92C, bottom: 0xC87822 },
    Colour { name: "green", title: "초록", top: 0x35AE62, bottom: 0x1A7C66 },
    Colour { name: "teal", title: "청록", top: 0x1FA5A8, bottom: 0x1C688E },
    Colour { name: "graphite", title: "먹색", top: 0x4A5060, bottom: 0x252A36 },
    Colour { name: "glass", title: "투명 글래스", top: 0, bottom: 0 },
];

pub fn find_colour(name: &str) -> Option<&'static Colour> {
    COLOURS.iter().find(|c| c.name == name)
}

/// `0xRRGGBB` as a colour.
pub fn rgb(value: u32, alpha: f32) -> otb_core::Color {
    otb_core::Color::new(((value >> 16) & 255) as f32 / 255.0, ((value >> 8) & 255) as f32 / 255.0, (value & 255) as f32 / 255.0, alpha)
}

/// Whether a packaged app is installed (its AppsFolder item parses).
fn installed(app_id: &str) -> bool {
    use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName};
    let name = windows::core::HSTRING::from(format!("shell:AppsFolder\\{app_id}"));
    // SAFETY: parses a shell name into an item that is dropped at once.
    unsafe { SHCreateItemFromParsingName::<_, _, IShellItem>(&name, None) }.is_ok()
}

/// The first installed app of `apps`, else `fallback`.
fn first_of(apps: &[&str], fallback: &str) -> String {
    apps.iter().find(|a| installed(a)).map_or_else(|| fallback.to_owned(), |a| format!("app:{a}"))
}

/// What a click opens when the row's "Open" is empty (`DefaultTarget`): "app:<AppUserModelID>", a settings or web
/// address, "exe:<file>", or empty (nothing).
pub fn default_target(family: &str) -> String {
    match family {
        f if f.starts_with("clock-") => first_of(&["Microsoft.WindowsAlarms_8wekyb3d8bbwe!App"], "ms-settings:dateandtime"),
        "calendar" | "date" | "progress" => first_of(
            &["microsoft.windowscommunicationsapps_8wekyb3d8bbwe!microsoft.windowslive.calendar", "Microsoft.OutlookForWindows_8wekyb3d8bbwe!Microsoft.OutlookforWindows"],
            "ms-settings:dateandtime",
        ),
        "weather" | "rain" | "moon" => first_of(&["Microsoft.BingWeather_8wekyb3d8bbwe!App"], "https://www.msn.com/ko-kr/weather/forecast"),
        "todo" => first_of(&["Microsoft.Todos_8wekyb3d8bbwe!App"], ""),
        "player" => first_of(&["Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"], "ms-settings:apps-volume"),
        "photo" => first_of(&["Microsoft.Windows.Photos_8wekyb3d8bbwe!App"], ""),
        "power-list" | "gauges" => "ms-settings:powersleep".into(),
        "care" | "storage" => "ms-settings:storagesense".into(),
        "system" => "exe:taskmgr.exe".into(),
        "network" => "ms-settings:network-status".into(),
        _ => String::new(),
    }
}

/// The row's choice: "" the default, "none" nothing, else its own target.
pub fn target(family: &str, open: &str) -> String {
    match open {
        "" => default_target(family),
        "none" => String::new(),
        other => other.to_owned(),
    }
}

/// Opens a target (`Launch`); false when there is nothing to open.
// ponytail: an app opens through the shell (C++ brought its window forward first, MediaCard::OpenApp).
pub fn launch(target: &str) -> bool {
    if target.is_empty() {
        return false;
    }
    let file = if let Some(app) = target.strip_prefix("app:") {
        format!("shell:AppsFolder\\{app}")
    } else {
        target.strip_prefix("exe:").unwrap_or(target).to_owned()
    };
    let file = windows::core::HSTRING::from(file);
    // SAFETY: opens a file, page or app with the shell.
    unsafe { windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), &file, None, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL) };
    true
}

/// The name the menu shows for a target (`TargetName`); `apps` maps app ids to names (apps.json).
pub fn target_name(target: &str, apps: &dyn Fn(&str) -> Option<String>) -> String {
    if target.is_empty() {
        return otb_i18n::t("열지 않음");
    }
    if let Some(id) = target.strip_prefix("app:") {
        return apps(id).unwrap_or_else(|| id.split('_').next().unwrap_or(id).to_owned());
    }
    if target.starts_with("ms-settings:") {
        return otb_i18n::t("Windows 설정");
    }
    if target == "exe:taskmgr.exe" {
        return otb_i18n::t("작업 관리자");
    }
    if target.starts_with("http") {
        return otb_i18n::t("웹 페이지");
    }
    target.rsplit(['\\', '/']).next().unwrap_or(target).to_owned()
}

/// A span "CxR" as (columns, rows).
pub fn span(text: &str) -> Option<(u32, u32)> {
    let (c, r) = text.split_once('x')?;
    Some((c.parse().ok()?, r.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_has_sizes_and_the_rows_choice_wins() {
        assert!(KINDS.iter().all(|k| !k.spans.is_empty() && k.spans.iter().all(|s| span(s).is_some()) && k.category < CATEGORIES.len()));
        assert_eq!(find("calendar").map(|k| k.spans), Some(&["2x2", "4x4"][..]));
        assert_eq!(target("system", "none"), "");
        assert_eq!(target("system", ""), "exe:taskmgr.exe");
        assert_eq!(target("system", "https://example.com"), "https://example.com");
        assert_eq!(target_name("exe:C:\\Tools\\app.exe", &|_| None), "app.exe");
        assert_eq!(find_colour("glass").map(|c| c.top), Some(0));
        assert_eq!(span("4x2"), Some((4, 2)));
    }
}
