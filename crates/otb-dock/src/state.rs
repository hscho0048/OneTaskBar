//! Pure dock model: settings from `settings.json` and the app row built from pins and running windows
//! (`native/src/dock/Dock.cpp:200-262` `Dock::Refresh`, `Dock.cpp:1866-1909` `ReadSettings`).

use otb_theme::{ThemeStyle, WindowsLook};
use serde_json::Value;

/// One pinned app (`shell/Pins.h`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pin {
    pub key: String,
    pub name: String,
    pub app_id: String,
    pub target: String,
    pub executable: String,
    pub hidden: bool,
}

/// A window the taskbar shows (`shell/AppWindows.h`); `handle` is the raw HWND.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppWindow {
    pub handle: usize,
    pub title: String,
    pub app_id: String,
    pub executable: String,
    /// Process creation time, `0` when unknown.
    pub started: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DockItem {
    pub pin: Pin,
    pub windows: Vec<usize>,
    pub pinned: bool,
    /// Earliest process start of its windows, `0` when unknown.
    pub started: u64,
    /// The pin key in lower case, computed once: the identity of its button's motion and clicks.
    pub key: String,
}

impl DockItem {
    pub fn new(pin: Pin, pinned: bool) -> Self {
        let key = lower(&pin.key);
        Self { pin, windows: Vec::new(), pinned, started: 0, key }
    }
}

fn lower(s: &str) -> String {
    s.to_lowercase()
}

fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

pub fn is_explorer(app_id: &str, executable: &str) -> bool {
    app_id.eq_ignore_ascii_case("Microsoft.Windows.Explorer") || file_name(executable).eq_ignore_ascii_case("explorer.exe")
}

/// A pin that starts File Explorer however it was made (app id, explorer.exe target, shell: folder, its name).
pub fn is_explorer_pin(pin: &Pin) -> bool {
    is_explorer(&pin.app_id, &pin.executable)
        || is_explorer("", &pin.target)
        || matches!(pin.name.as_str(), "파일 탐색기" | "File Explorer" | "Explorer" | "탐색기")
}

/// Whether `window` belongs to `item` (`merge_items`' rule): the same app id or program, every File Explorer window
/// to a pinned File Explorer, or a running-only app's program and id.
pub fn belongs(item: &DockItem, window: &AppWindow) -> bool {
    let same_id = !item.pin.app_id.is_empty() && !window.app_id.is_empty() && lower(&item.pin.app_id) == lower(&window.app_id);
    let same_exe = !item.pin.executable.is_empty() && lower(&item.pin.executable) == lower(&window.executable);
    let explorer = item.pinned && is_explorer(&window.app_id, &window.executable) && is_explorer_pin(&item.pin);
    same_id || same_exe || explorer || (!item.pinned && lower(&item.pin.executable) == lower(&window.executable) && item.pin.app_id == window.app_id)
}

/// Builds the row: pins in saved order, then running apps that are not pinned in their kept slots
/// (newcomers by process start). `rank` is the saved dock order (`i32::MAX` for none);
/// `runtime_order` keeps unpinned apps in the slot they first got.
pub fn merge_items(
    pins: &[Pin],
    windows: &[AppWindow],
    rank: &dyn Fn(&str) -> i32,
    runtime_order: &mut Vec<String>,
) -> Vec<DockItem> {
    let mut next: Vec<DockItem> =
        pins.iter().map(|p| DockItem::new(p.clone(), true)).collect();
    for window in windows {
        let mut owner = next.iter().position(|item| {
            let same_id = !item.pin.app_id.is_empty()
                && !window.app_id.is_empty()
                && lower(&item.pin.app_id) == lower(&window.app_id);
            let same_exe = !item.pin.executable.is_empty() && lower(&item.pin.executable) == lower(&window.executable);
            // A pinned File Explorer owns every File Explorer window, as on the Windows taskbar.
            let explorer = item.pinned && is_explorer(&window.app_id, &window.executable) && is_explorer_pin(&item.pin);
            same_id || same_exe || explorer
        });
        if owner.is_none() {
            owner = next.iter().position(|item| {
                !item.pinned
                    && lower(&item.pin.executable) == lower(&window.executable)
                    && item.pin.app_id == window.app_id
            });
        }
        let index = owner.unwrap_or_else(|| {
            let key = if window.app_id.is_empty() { window.executable.clone() } else { window.app_id.clone() };
            let pin = Pin {
                key,
                name: window.title.clone(),
                app_id: window.app_id.clone(),
                executable: window.executable.clone(),
                ..Pin::default()
            };
            next.push(DockItem::new(pin, false));
            next.len() - 1
        });
        let item = &mut next[index];
        item.windows.push(window.handle);
        if window.started != 0 && (item.started == 0 || window.started < item.started) {
            item.started = window.started;
        }
    }
    // Saved order first (unknown keys keep their place at the end), then pinned before running-only apps.
    next.sort_by_key(|item| rank(&item.pin.key));
    let (mut row, unpinned): (Vec<_>, Vec<_>) = next.into_iter().partition(|item| item.pinned);
    let present: Vec<String> = unpinned.iter().map(|i| lower(&i.pin.key)).collect();
    runtime_order.retain(|key| present.contains(key));
    let mut newcomers: Vec<&DockItem> =
        unpinned.iter().filter(|i| !runtime_order.contains(&lower(&i.pin.key))).collect();
    newcomers.sort_by_key(|i| if i.started == 0 { u64::MAX } else { i.started });
    runtime_order.extend(newcomers.iter().map(|i| lower(&i.pin.key)));
    let mut unpinned = unpinned;
    unpinned.sort_by_key(|i| runtime_order.iter().position(|k| *k == lower(&i.pin.key)).unwrap_or(usize::MAX));
    row.extend(unpinned);
    row
}

/// Glyph of a `DockStatusItems` key; `None` for an unknown key (`Dock.cpp:64-75`).
pub fn shortcut_glyph(key: &str) -> Option<&'static str> {
    Some(match key {
        "bluetooth" => "bluetooth",
        "buds" => "earbuds",
        "calendar" => "calendar",
        "capture" => "screenshot",
        "manager" => "task-manager",
        "settings" => "home",
        "touch-keyboard" => "keyboard",
        "cast" => "cast",
        "desktop" => "show-desktop",
        _ => return None,
    })
}

/// The dock's `settings.json` values (`Dock::ReadSettings`) with their clamps.
#[derive(Debug, Clone, PartialEq)]
pub struct DockSettings {
    pub hover_grow: bool,
    /// `Animations` (Windows' own animation effects are asked for where motion starts).
    pub animations: bool,
    pub running_dots: bool,
    pub seconds: bool,
    pub notice_badge: bool,
    pub charge_animation: bool,
    pub window_drop: bool,
    pub duo_status: bool,
    pub search_button: bool,
    pub desktops_button: bool,
    pub behind_dock: bool,
    pub system_start: bool,
    /// Windows' task view for the desktops key and Win+Tab instead of the overview.
    pub native_task_view: bool,
    /// Windows' Alt+Tab instead of the strip.
    pub native_alt_tab: bool,
    /// Windows' search for the search key and Win+S instead of this app's search (`NativeSearch`).
    pub native_search: bool,
    /// New notifications pop up (`NotificationPopups`).
    pub notification_popups: bool,
    /// Galaxy Buds connecting pops up its card (`BudsConnectionPopups`).
    pub buds_popups: bool,
    /// All apps keeps the Start menu's folders (`GroupAppsByStartMenu`) and the automatic ones (`AutoFolderApps`).
    pub group_by_start_menu: bool,
    pub auto_folders: bool,
    /// Windows shows its own toasts in replace mode (`NativeNotifications`).
    pub native_notifications: bool,
    /// The sound a new notification plays, when the setting is on.
    pub notification_sound: Option<String>,
    pub secondary_open_windows_only: bool,
    /// 0 date and time, 1 time only, 2 date only.
    pub clock_mode: u8,
    pub spacing: f32,
    pub edge_gap: f32,
    pub start_gap: f32,
    pub apps_left: bool,
    pub start_logo: bool,
    pub desktop_strip: bool,
    /// Known keys, once each, four at most.
    pub extras: Vec<String>,
    /// Replace mode with Windows' auto-hide on: hold auto-hide off so the tray stays live (the taskbar's band then
    /// stays reserved). Off (the default): auto-hide stays, windows get the whole screen while the dock is away, and
    /// the tray shows what was last read (`DockReplaceLiveTray`, new in the Rust port).
    pub replace_live_tray: bool,
    /// The edge the dock sits on (`DockEdge`, clamped; Dex keeps it at the bottom without changing the saved value).
    pub edge: crate::layout::Edge,
    /// The Dex bar (`DexDesktop` with UI 9.5 or later, `style::dexStyle`).
    pub dex: bool,
    /// What the dock's material style is made from (`style::Reload`): UI version, `UITheme` (0 follow Windows, 1
    /// light, 2 dark), `SeparateDockTheme` with `DockTheme`, `DockOutline`.
    pub ui_version: i32,
    pub ui_theme: i32,
    pub dock_theme: Option<i32>,
    pub dock_outline: bool,
    /// Which monitors get a dock (`DockMonitor`): empty for all, `@primary`, or a device name.
    pub monitor_selection: String,
    /// The top status bar (`TopStatusBar`, and always with Dex, whose status lives there).
    pub top_bar: bool,
    /// The Dynamic Island at the top centre (`DynamicIsland`), in its squircle style (`SquircleIsland`).
    pub island: bool,
    pub squircle_island: bool,
}

impl Default for DockSettings {
    fn default() -> Self {
        Self::from_json(&Value::Null)
    }
}

impl DockSettings {
    /// The dock's material style. The dock follows the app's theme, as the panels (the same frosted glass: a pale dock
    /// on a dark desktop stood out grey); a theme of its own (`SeparateDockTheme` with `DockTheme`) still wins.
    pub fn theme_style(&self, windows: WindowsLook) -> ThemeStyle {
        let follow = |mode: i32| mode == 2 || (mode != 1 && windows.apps_dark);
        ThemeStyle {
            version: self.ui_version,
            fluid: self.ui_version >= 100,
            dark: follow(self.ui_theme),
            // Light panels are white frosted glass: dark words on them (the ink's light-glass branch).
            day: !follow(self.ui_theme),
            dock_dark: follow(self.dock_theme.unwrap_or(self.ui_theme)),
            dock_outline: self.dock_outline,
            ..ThemeStyle::default()
        }
    }

    /// Dark words on the dock (`Glass95.DockForeground`, then `Dock::UseInk`'s threshold). With Windows'
    /// transparency effects off the plate sits on an opaque fill, dark or light with the shell's mode, so the screen
    /// there is known without sampling: 30 % of the plate's tint over it.
    pub fn dark_ink(style: ThemeStyle, windows: WindowsLook) -> bool {
        if style.fluid {
            return style.day;
        }
        if windows.transparency {
            return !style.dock_dark;
        }
        // ponytail: the opaque fill's brightness is taken as black or near white with the shell's mode; sample it if
        // a Windows build turns out to use a mid grey.
        let behind = if windows.system_dark { 0.0 } else { 0.9 };
        let own = if style.dock_dark { 0.1 } else { 0.9 };
        0.7 * behind + 0.3 * own >= 0.55
    }

    pub fn from_json(settings: &Value) -> Self {
        let flag = |key: &str, default: bool| settings.get(key).and_then(Value::as_bool).unwrap_or(default);
        let number = |key: &str, default: i64, lo: i64, hi: i64| {
            let n = settings.get(key).and_then(Value::as_f64).map_or(default, |v| v as i64);
            n.clamp(lo, hi)
        };
        let mut extras: Vec<String> = Vec::new();
        if let Some(list) = settings.get("DockStatusItems").and_then(Value::as_array) {
            for entry in list {
                let Some(key) = entry.as_str() else { continue };
                if extras.len() < 4 && shortcut_glyph(key).is_some() && !extras.iter().any(|e| e == key) {
                    extras.push(key.to_owned());
                }
            }
        }
        let core = serde_json::from_value::<otb_core::Settings>(if settings.is_object() { settings.clone() } else { serde_json::json!({}) }).ok();
        Self {
            hover_grow: flag("Hover", true),
            animations: flag("Animations", true),
            running_dots: flag("RunningDots", true),
            seconds: flag("Seconds", true),
            notice_badge: flag("NotificationBadge", true),
            charge_animation: flag("ChargeAnimation", true),
            window_drop: flag("DockWindowDrop", true),
            duo_status: flag("DuoStatusIcon", false),
            search_button: flag("DockSearchButton", true),
            desktops_button: flag("DockDesktopsButton", true),
            behind_dock: flag("MaximizedBehindDock", false),
            system_start: flag("NativeStartButton", false),
            native_task_view: flag("NativeTaskView", false),
            native_alt_tab: flag("NativeAltTab", false),
            native_search: flag("NativeSearch", false),
            notification_popups: flag("NotificationPopups", true),
            buds_popups: flag("BudsConnectionPopups", true),
            group_by_start_menu: flag("GroupAppsByStartMenu", false),
            auto_folders: flag("AutoFolderApps", false),
            native_notifications: flag("NativeNotifications", false),
            notification_sound: flag("NotificationSoundEnabled", false)
                .then(|| settings.get("NotificationSoundFile").and_then(Value::as_str).map(str::to_owned))
                .flatten()
                .filter(|f| !f.is_empty()),
            secondary_open_windows_only: flag("SecondaryDockOpenWindowsOnly", false),
            clock_mode: number("DockClockMode", 0, 0, 2) as u8,
            spacing: number("DockSpacing", 12, 0, 16) as f32,
            edge_gap: number("DockEdgeGap", 12, 0, 40) as f32,
            start_gap: number("DockStartGap", 12, 0, 40) as f32,
            apps_left: flag("DockAppsLeft", false),
            start_logo: flag("StartIconWindows", false),
            desktop_strip: flag("ShowDesktopButton", false),
            extras,
            replace_live_tray: flag("DockReplaceLiveTray", false),
            edge: crate::layout::Edge::from_setting(core.as_ref().map_or(3, |s| s.effective_dock_edge(true))),
            dex: core.as_ref().is_some_and(|s| s.effective_ui_version(true) >= 95 && s.dex_desktop),
            ui_version: core.as_ref().map_or(95, |s| s.effective_ui_version(true)),
            ui_theme: core.as_ref().map_or(0, |s| s.ui_theme),
            dock_theme: core.as_ref().filter(|s| s.separate_dock_theme).map(|s| s.dock_theme),
            dock_outline: core.as_ref().is_some_and(|s| s.dock_outline),
            island: flag("DynamicIsland", false),
            squircle_island: flag("SquircleIsland", false),
            top_bar: flag("TopStatusBar", false) || core.as_ref().is_some_and(|s| s.effective_ui_version(true) >= 95 && s.dex_desktop),
            monitor_selection: settings.get("DockMonitor").and_then(Value::as_str).unwrap_or_default().to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pin(key: &str, app_id: &str, exe: &str) -> Pin {
        Pin { key: key.into(), name: key.into(), app_id: app_id.into(), executable: exe.into(), ..Pin::default() }
    }

    fn win(handle: usize, app_id: &str, exe: &str, started: u64) -> AppWindow {
        AppWindow { handle, title: exe.into(), app_id: app_id.into(), executable: exe.into(), started }
    }

    #[test]
    fn windows_join_pins_and_unpinned_apps_keep_their_slots() {
        let pins = [pin("a", "App.A", ""), pin("b", "", r"C:\x\b.exe")];
        let rank = |k: &str| match k {
            "b" => 0,
            "a" => 1,
            _ => i32::MAX,
        };
        let mut order = Vec::new();
        let windows = [
            win(1, "app.a", r"C:\x\a.exe", 5),
            win(2, "", r"C:\X\B.EXE", 9),
            win(3, "", r"C:\y\late.exe", 300),
            win(4, "", r"C:\y\early.exe", 100),
            win(5, "", r"C:\y\late.exe", 400),
        ];
        let row = merge_items(&pins, &windows, &rank, &mut order);
        let keys: Vec<&str> = row.iter().map(|i| i.pin.key.as_str()).collect();
        assert_eq!(keys, ["b", "a", r"C:\y\early.exe", r"C:\y\late.exe"], "saved order, then newcomers by start");
        assert_eq!(row[1].windows, [1], "app id matches case-insensitively");
        assert_eq!(row[3].windows, [3, 5], "one item per unpinned app");
        assert_eq!(row[3].started, 300);
        assert!(row[0].pinned && !row[2].pinned);

        // A later app does not push earlier ones; a closed app frees its slot.
        let windows = [windows[2].clone(), win(6, "", r"C:\y\new.exe", 50), windows[3].clone()];
        let row = merge_items(&pins, &windows, &rank, &mut order);
        let keys: Vec<&str> = row.iter().skip(2).map(|i| i.pin.key.as_str()).collect();
        assert_eq!(keys, [r"C:\y\early.exe", r"C:\y\late.exe", r"C:\y\new.exe"]);
    }

    #[test]
    fn pinned_explorer_owns_every_explorer_window() {
        let explorer = Pin { name: "File Explorer".into(), key: "fe".into(), target: "shell:::{CLSID}".into(), ..Pin::default() };
        let windows = [win(1, "", r"C:\Windows\explorer.exe", 1), win(2, "Microsoft.Windows.Explorer", "", 2)];
        let row = merge_items(&[explorer], &windows, &|_| i32::MAX, &mut Vec::new());
        assert_eq!(row.len(), 1);
        assert_eq!(row[0].windows, [1, 2]);
    }

    #[test]
    fn settings_are_clamped_and_extras_cleaned() {
        let s = DockSettings::from_json(&json!({
            "DockClockMode": 9, "DockSpacing": -4, "DockEdgeGap": 99.7, "DockStartGap": 20,
            "DockSearchButton": false,
            "DockStatusItems": ["calendar", "nope", "calendar", "cast", "buds", "desktop", "settings", 5]
        }));
        assert_eq!((s.clock_mode, s.spacing, s.edge_gap, s.start_gap), (2, 0.0, 40.0, 20.0));
        assert!(!s.search_button && s.desktops_button && s.hover_grow && !s.apps_left);
        assert_eq!(s.extras, ["calendar", "cast", "buds", "desktop"], "known keys once each, four at most");
        assert_eq!(DockSettings::default().spacing, 12.0);
        assert!(!s.replace_live_tray, "screen space by default");
        assert!(DockSettings::from_json(&json!({"DockReplaceLiveTray": true})).replace_live_tray);
        use crate::layout::Edge;
        assert_eq!(s.edge, Edge::Bottom);
        assert_eq!(DockSettings::from_json(&json!({"DockEdge": 0})).edge, Edge::Left);
        let dex = DockSettings::from_json(&json!({"DockEdge": 2, "UIVersion": 100, "DexDesktop": true}));
        assert_eq!((dex.edge, dex.dex), (Edge::Bottom, true), "Dex");
        assert!(!s.dex && !DockSettings::from_json(&json!({"UIVersion": 90, "DexDesktop": true})).dex, "Dex needs UI 9.5");
    }

    #[test]
    fn the_dock_follows_the_app_theme_and_its_ink_reads_on_the_fill() {
        let dark = WindowsLook { apps_dark: true, system_dark: true, transparency: true };
        let follows = DockSettings::default().theme_style(dark);
        assert!(follows.dark && follows.dock_dark, "dark app, dark dock");
        assert!(!DockSettings::dark_ink(follows, dark), "light words on the dark dock");
        let pale = DockSettings::from_json(&json!({"SeparateDockTheme": true, "DockTheme": 1})).theme_style(dark);
        assert!(pale.dark && !pale.dock_dark, "a pale dock chosen on its own");
        assert!(!DockSettings::default().theme_style(WindowsLook::default()).dock_dark, "light app, pale dock");
        let chosen = DockSettings::from_json(&json!({"SeparateDockTheme": true, "DockTheme": 0, "DockOutline": true})).theme_style(dark);
        assert!(chosen.dock_dark && chosen.dock_outline, "a dock theme of its own follows Windows");
        assert!(DockSettings::from_json(&json!({"DockTheme": 1})).theme_style(dark).dock_dark, "DockTheme alone is ignored: the app's");
        // Blurred desktop: words dark on the pale dock. Transparency off on a dark shell: the plate sits on black.
        assert!(DockSettings::dark_ink(pale, dark));
        assert!(!DockSettings::dark_ink(pale, WindowsLook { transparency: false, ..dark }));
        assert!(DockSettings::dark_ink(pale, WindowsLook { transparency: false, ..WindowsLook::default() }));
        let darker = DockSettings::from_json(&json!({"SeparateDockTheme": true, "DockTheme": 2})).theme_style(WindowsLook::default());
        assert!(DockSettings::dark_ink(darker, WindowsLook { transparency: false, ..WindowsLook::default() }), "a 30 % dark plate on a light fill still reads light");
        assert!(!DockSettings::dark_ink(darker, WindowsLook { transparency: false, ..dark }), "and on black, dark");
    }
}
