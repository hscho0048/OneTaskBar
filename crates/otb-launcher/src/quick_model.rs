//! The quick settings board as the C# app keeps it (`native/src/launcher/QuickModel.cpp`, `QuickToggles.cpp` specs):
//! `QuickWidgetLayout` (`quick-layout-9.json`, four columns) and `QuickToggleOrder` (`quick-toggle-order-9.json`,
//! the toggle group's order and which toggles stand outside it). Keys, positions and the files' shapes are kept as
//! they are, so a layout saved by the C# or C++ app reads the same.

use otb_storage::{DataStore, QuickSlot, QuickToggleOrder};

pub const LAYOUT_FILE: &str = "quick-layout-9.json";
pub const ORDER_FILE: &str = "quick-toggle-order-9.json";
pub const COLUMNS: i32 = 4;
pub const MAXIMUM_HEIGHT: i32 = 5;
pub const MAXIMUM_ROW: i32 = 96;

/// A toggle or shortcut: its key, icon, title and the `settings.json` switch it stands for (with that switch's
/// default).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spec {
    pub key: &'static str,
    pub icon: &'static str,
    pub title: &'static str,
    pub preference: Option<&'static str>,
    pub standard: bool,
}

const fn spec(key: &'static str, icon: &'static str, title: &'static str, preference: Option<&'static str>, standard: bool) -> Spec {
    Spec { key, icon, title, preference, standard }
}

/// `QuickActionCatalog.BaseSpecs`, then `QuickSettingCatalog.All` with the `PreferenceData` defaults.
pub const SPECS: &[Spec] = &[
    spec("mute", "volume", "음소거", None, false),
    spec("theme", "moon", "다크 모드", None, false),
    spec("dnd", "dnd", "방해 금지", None, false),
    spec("efficiency", "leaf", "전력 절약", None, false),
    spec("awake", "window", "화면 유지", None, false),
    spec("wifi", "wifi", "Wi-Fi", None, false),
    spec("bluetooth", "bluetooth", "블루투스", None, false),
    spec("animations", "play", "독 애니메이션", Some("Animations"), true),
    spec("startup", "startup", "자동 실행", None, false),
    spec("slider-scroll", "scroll", "스크롤 조절", Some("QuickSliderScroll"), false),
    spec("buds", "headphones", "Galaxy Buds", None, false),
    spec("devices", "devices", "주변 기기 연결", None, false),
    spec("windows", "windows-settings", "Windows 설정", None, false),
    spec("capture", "screenshot", "화면 캡처", None, false),
    spec("manager", "task-manager", "작업 관리자", None, false),
    spec("ai-select", "smart-select", "AI 셀렉트", None, false),
    spec("quick-share", "quick-share", "퀵 쉐어", None, false),
    spec("second-screen", "second-screen", "세컨드 스크린", None, false),
    spec("storage-share", "storage-share", "저장공간 공유", None, false),
    spec("camera-share", "camera-share", "카메라 공유", None, false),
    spec("night-light", "night-light", "야간 모드", None, false),
    spec("media-screen", "play", "전체화면 미디어", None, false),
    spec("timer", "timer", "타이머", None, false),
    spec("stopwatch", "stopwatch", "스톱워치", None, false),
    spec("blur", "pref-blur", "동적 블러", Some("Blur"), true),
    spec("charge-motion", "pref-charge-motion", "충전 애니메이션", Some("ChargeAnimation"), true),
    spec("hover", "pref-hover", "호버 확대", Some("Hover"), true),
    spec("running-dots", "pref-running-dots", "실행 앱 표시", Some("RunningDots"), true),
    spec("seconds", "pref-seconds", "시계 초 표시", Some("Seconds"), true),
    spec("notification-popups", "pref-notification-popups", "알림 팝업", Some("NotificationPopups"), true),
    spec("buds-popup", "pref-buds-popup", "버즈 연결 팝업", Some("BudsConnectionPopups"), true),
    spec("dock-theme", "pref-dock-theme", "독 색 모드 분리", Some("SeparateDockTheme"), false),
    spec("solid-dock", "pref-solid-dock", "독 단색 배경", Some("DockSolidBackground"), false),
    spec("duo", "pref-duo", "듀오 상태 아이콘", Some("DuoStatusIcon"), false),
    spec("numbers", "pref-numbers", "밝기·음량 수치", Some("SliderValueNumbers"), false),
    spec("window-drop", "pref-window-drop", "드래그 분할·팝업", Some("DockWindowDrop"), true),
    spec("cover", "pref-cover", "큰 미디어 커버", Some("NowBarLargeCover"), false),
    spec("charge-sound", "pref-charge-sound", "충전 연결음", Some("ChargeSoundEnabled"), false),
    spec("emergency-exit", "pref-emergency-exit", "긴급 종료 단축키", Some("EmergencyExit"), true),
    spec("native-start", "pref-native-start", "Windows 시작 키", Some("NativeStartKey"), true),
    spec("native-search", "pref-native-search", "Windows 검색", Some("NativeSearch"), false),
    spec("native-switcher", "pref-native-switcher", "Windows Alt+Tab", Some("NativeAltTab"), false),
    spec("native-center", "pref-native-center", "Windows 알림센터", Some("NativeNotifications"), false),
    spec("native-quick", "pref-native-quick", "Windows 빠른 설정", Some("NativeQuickSettings"), false),
    spec("native-button", "pref-native-button", "Windows 시작 버튼", Some("NativeStartButton"), false),
    spec("notification-sync", "pref-notification-sync", "알림 연동", Some("NotificationIntegration"), true),
];

/// `QuickToggleOrder.Preferred`.
const PREFERRED: &[&str] = &[
    "mute", "theme", "dnd", "efficiency", "wifi", "bluetooth", "manager", "slider-scroll", "numbers", "awake", "startup", "animations", "quick-share",
    "ai-select", "second-screen", "devices", "windows", "capture", "buds", "blur", "charge-motion", "hover", "running-dots", "seconds",
    "notification-popups", "buds-popup", "dock-theme", "solid-dock", "duo", "window-drop", "cover", "charge-sound", "emergency-exit", "native-start",
    "native-search", "native-switcher", "native-center", "native-quick", "native-button", "notification-sync", "storage-share", "camera-share",
];

pub fn find(key: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.key == key)
}

/// Every toggle key in `QuickToggleOrder.Defaults` order: the preferred ones, then the rest of the catalog.
pub fn order() -> Vec<&'static str> {
    let mut keys: Vec<&'static str> = Vec::new();
    for key in PREFERRED.iter().copied().chain(SPECS.iter().map(|s| s.key)) {
        if find(key).is_some() && !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

/// `QuickActionCatalog.DefaultOutside`: not in the toggle group until put there (and every settings switch).
pub fn default_outside(key: &str) -> bool {
    const OUTSIDE: &[&str] = &["devices", "windows", "capture", "buds", "slider-scroll", "bluetooth", "wifi", "night-light", "media-screen", "timer", "stopwatch"];
    OUTSIDE.contains(&key) || find(key).is_some_and(|s| s.icon.starts_with("pref-"))
}

pub fn slider(key: &str) -> bool {
    key == "brightness" || key == "volume"
}

fn minimum_columns(key: &str) -> i32 {
    if key == "media" { 2 } else { 1 }
}

/// `QuickWidgetLayout.Keys`: the group, the sliders, the player and every toggle.
fn known(key: &str) -> bool {
    matches!(key, "toggles" | "brightness" | "volume" | "media") || find(key).is_some()
}

fn slot(key: &str, x: i32, y: i32, columns: i32, rows: i32, hidden: bool) -> QuickSlot {
    QuickSlot { key: key.into(), x, y, columns, rows, hidden, ..Default::default() }
}

/// `QuickWidgetLayout.Defaults`.
pub fn defaults() -> Vec<QuickSlot> {
    let mut list = vec![
        slot("wifi", 0, 0, 2, 1, false),
        slot("bluetooth", 2, 0, 2, 1, false),
        slot("toggles", 0, 1, 4, 2, false),
        slot("brightness", 0, 3, 3, 1, false),
        slot("theme", 3, 3, 1, 1, false),
        slot("volume", 0, 4, 3, 1, false),
        slot("mute", 3, 4, 1, 1, false),
        slot("media", 0, 5, 4, 2, false),
        slot("devices", 0, 7, 2, 1, false),
        slot("buds", 2, 7, 2, 1, false),
        slot("windows", 0, 8, 2, 1, false),
        slot("capture", 2, 8, 2, 1, false),
        slot("manager", 2, 7, 2, 1, true),
        slot("ai-select", 0, 10, 2, 1, true),
        slot("quick-share", 2, 10, 2, 1, true),
        slot("second-screen", 0, 11, 2, 1, true),
        slot("storage-share", 0, 9, 2, 1, true),
        slot("camera-share", 0, 12, 2, 1, true),
        slot("night-light", 1, 9, 1, 1, true),
        slot("dnd", 0, 11, 1, 1, true),
        slot("efficiency", 1, 11, 1, 1, true),
        slot("awake", 2, 11, 1, 1, true),
        slot("animations", 3, 11, 1, 1, true),
        slot("startup", 0, 9, 1, 1, true),
        slot("slider-scroll", 1, 12, 1, 1, true),
    ];
    // The settings switches, hidden, four to a row from 13.
    let switches = [
        "blur", "charge-motion", "hover", "running-dots", "seconds", "notification-popups", "buds-popup", "dock-theme", "solid-dock", "duo", "numbers",
        "window-drop", "cover", "charge-sound", "emergency-exit", "native-start", "native-search", "native-switcher", "native-center", "native-quick",
        "native-button", "notification-sync",
    ];
    for (i, key) in switches.iter().enumerate() {
        let i = i as i32;
        list.push(slot(key, i % 4, 13 + i / 4, 1, 1, true));
    }
    list
}

fn overlaps(a: &QuickSlot, b: &QuickSlot) -> bool {
    !a.hidden && !b.hidden && a.x < b.x + b.columns && b.x < a.x + a.columns && a.y < b.y + b.rows && b.y < a.y + a.rows
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct QuickLayout {
    pub items: Vec<QuickSlot>,
    /// A presented copy (the idle media row shrunk, the group expanded): never saved.
    presentation: bool,
}

impl QuickLayout {
    /// The saved layout (cleaned as `QuickWidgetLayout.Restore`), else the defaults.
    pub fn load(store: &DataStore) -> Self {
        let saved: Vec<QuickSlot> = store.load_typed(LAYOUT_FILE).ok().flatten().unwrap_or_default();
        let mut layout = Self::default();
        if saved.is_empty() {
            layout.items = defaults();
        } else {
            layout.restore(&saved);
        }
        layout
    }

    pub fn save(&self, store: &DataStore) -> bool {
        !self.presentation && store.save_json(LAYOUT_FILE, &self.items).is_ok()
    }

    pub fn reset(&mut self) {
        self.items = defaults();
    }

    pub fn find(&self, key: &str) -> Option<&QuickSlot> {
        self.items.iter().find(|s| s.key == key)
    }

    fn minimum_rows(&self, key: &str) -> i32 {
        if key == "media" && !self.presentation { 2 } else { 1 }
    }

    pub fn restore(&mut self, saved: &[QuickSlot]) {
        let keys = defaults().len() as i32;
        let mut clean: Vec<QuickSlot> = Vec::new();
        for slot in saved.iter().take(48) {
            if !known(&slot.key) || clean.iter().any(|c| c.key == slot.key) {
                continue;
            }
            let mut slot = slot.clone();
            slot.columns = slot.columns.clamp(minimum_columns(&slot.key), 4);
            slot.rows = slot.rows.clamp(self.minimum_rows(&slot.key), MAXIMUM_HEIGHT);
            if slider(&slot.key) && slot.columns > 1 && slot.rows > 1 {
                slot.rows = 1;
            }
            slot.x = slot.x.clamp(0, 4 - slot.columns);
            slot.y = slot.y.clamp(0, MAXIMUM_ROW + keys * MAXIMUM_HEIGHT);
            clean.push(slot);
        }
        for slot in defaults() {
            if !clean.iter().any(|c| c.key == slot.key) {
                clean.push(slot);
            }
        }
        self.items = clean;
        self.pack("");
    }

    /// `QuickWidgetBoard.PresentLayout`: a copy with the idle media row shrunk and the toggle group expanded.
    pub fn presented(&self, media_idle: bool, expanded_rows: i32) -> Self {
        let mut shown = self.clone();
        let media = self.find("media").filter(|m| !m.hidden && m.columns == 4 && m.rows == 2).cloned();
        let compact = media_idle && media.is_some();
        if !compact && expanded_rows == 0 {
            return shown;
        }
        shown.presentation = true;
        if let Some(media) = media.filter(|_| compact) {
            shown.resize("media", 4, 1, false);
            for slot in &mut shown.items {
                if slot.y >= media.y + 2 {
                    slot.y -= 1;
                }
            }
        }
        if expanded_rows != 0 {
            shown.resize("toggles", 4, expanded_rows, false);
        }
        shown
    }

    pub fn move_to(&mut self, key: &str, x: i32, y: i32) -> bool {
        let Some(slot) = self.items.iter_mut().find(|s| s.key == key && !s.hidden) else { return false };
        let (x, y) = (x.clamp(0, 4 - slot.columns), y.clamp(0, MAXIMUM_ROW));
        if (slot.x, slot.y) == (x, y) {
            return false;
        }
        (slot.x, slot.y) = (x, y);
        self.pack(key);
        true
    }

    pub fn resize(&mut self, key: &str, columns: i32, rows: i32, vertical: bool) -> bool {
        let minimum = self.minimum_rows(key);
        let Some(slot) = self.items.iter_mut().find(|s| s.key == key && !s.hidden) else { return false };
        let mut columns = columns.clamp(minimum_columns(key), 4);
        let mut rows = rows.clamp(minimum, MAXIMUM_HEIGHT);
        if slider(key) {
            if vertical {
                columns = 1;
            } else {
                rows = 1;
            }
        }
        if (slot.columns, slot.rows) == (columns, rows) {
            return false;
        }
        (slot.columns, slot.rows) = (columns, rows);
        slot.x = slot.x.min(4 - columns);
        self.pack(key);
        true
    }

    pub fn set_hidden(&mut self, key: &str, hidden: bool) {
        let Some(slot) = self.items.iter_mut().find(|s| s.key == key) else { return };
        if slot.hidden == hidden {
            return;
        }
        slot.hidden = hidden;
        if !hidden {
            self.place_first(key);
        }
    }

    /// The first free place for a widget.
    pub fn place_first(&mut self, key: &str) {
        let Some(index) = self.items.iter().position(|s| s.key == key && !s.hidden) else { return };
        let bottom = self.items.iter().enumerate().filter(|(i, o)| *i != index && !o.hidden).map(|(_, o)| o.y + o.rows).max().unwrap_or(0);
        let columns = self.items[index].columns;
        for y in 0..=bottom {
            for x in 0..=COLUMNS - columns {
                (self.items[index].x, self.items[index].y) = (x, y);
                let me = &self.items[index];
                if !self.items.iter().enumerate().any(|(i, o)| i != index && overlaps(me, o)) {
                    return;
                }
            }
        }
    }

    /// Widgets in reading order drop down past the ones already placed (`priority` first: the one just moved).
    fn pack(&mut self, priority: &str) {
        let mut placed: Vec<usize> = self.items.iter().position(|s| s.key == priority && !s.hidden).into_iter().collect();
        let mut rest: Vec<usize> = (0..self.items.len()).filter(|&i| !self.items[i].hidden && self.items[i].key != priority).collect();
        rest.sort_by_key(|&i| (self.items[i].y, self.items[i].x));
        for i in rest {
            while placed.iter().any(|&p| overlaps(&self.items[i], &self.items[p])) {
                self.items[i].y += 1;
            }
            placed.push(i);
        }
    }
}

/// The toggle group's order and the toggles standing outside it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QuickOrder {
    keys: Vec<String>,
    outside: Vec<String>,
}

impl QuickOrder {
    pub fn load(store: &DataStore) -> Self {
        Self::from_saved(store.load_typed::<QuickToggleOrder>(ORDER_FILE).ok().flatten())
    }

    pub fn from_saved(saved: Option<QuickToggleOrder>) -> Self {
        let defaults = order();
        let fresh_outside = || defaults.iter().filter(|k| default_outside(k)).map(|k| (*k).to_owned()).collect::<Vec<_>>();
        let Some(saved) = saved else {
            return Self { keys: defaults.iter().map(|k| (*k).to_owned()).collect(), outside: fresh_outside() };
        };
        // An older file is just the order.
        let (order, out, plain) = match saved {
            QuickToggleOrder::LegacyArray(order) => (order, Vec::new(), true),
            QuickToggleOrder::Object { order, outside, .. } => (order, outside, false),
        };
        let mut keys: Vec<String> = Vec::new();
        for key in order.iter().map(String::as_str).chain(defaults.iter().copied()) {
            if find(key).is_some() && !keys.iter().any(|k| k == key) {
                keys.push(key.to_owned());
            }
        }
        if plain {
            return Self { keys, outside: fresh_outside() };
        }
        let mut outside: Vec<String> = defaults.iter().filter(|k| default_outside(k) && !order.iter().any(|s| s == *k)).map(|k| (*k).to_owned()).collect();
        for key in out {
            if find(&key).is_some() && !outside.contains(&key) {
                outside.push(key);
            }
        }
        Self { keys, outside }
    }

    /// The group's toggles in order.
    pub fn members(&self) -> Vec<&str> {
        self.keys.iter().filter(|k| !self.outside.contains(k)).map(String::as_str).collect()
    }

    pub fn contains(&self, key: &str) -> bool {
        find(key).is_some() && !self.outside.iter().any(|k| k == key)
    }

    /// `source` before or after `target`; the new order to save, if it changed.
    pub fn moved(&self, source: &str, target: &str, after: bool) -> Option<Self> {
        let mut next = self.keys.clone();
        let from = next.iter().position(|k| k == source)?;
        if source == target {
            return None;
        }
        let key = next.remove(from);
        let to = next.iter().position(|k| k == target)?;
        next.insert(to + usize::from(after), key);
        (next != self.keys).then(|| Self { keys: next, outside: self.outside.clone() })
    }

    /// Out of the group.
    pub fn extracted(&self, key: &str) -> Option<Self> {
        self.contains(key).then(|| {
            let mut outside = self.outside.clone();
            outside.push(key.to_owned());
            Self { keys: self.keys.clone(), outside }
        })
    }

    /// Back into the group, at its end.
    pub fn regrouped(&self, key: &str) -> Option<Self> {
        if find(key).is_none() || !self.outside.iter().any(|k| k == key) {
            return None;
        }
        let mut keys: Vec<String> = self.keys.iter().filter(|k| *k != key).cloned().collect();
        keys.push(key.to_owned());
        Some(Self { keys, outside: self.outside.iter().filter(|k| *k != key).cloned().collect() })
    }

    pub fn save(&self, store: &DataStore) -> bool {
        let file = QuickToggleOrder::Object { order: self.keys.clone(), outside: self.outside.clone(), extra: Default::default() };
        store.save_json(ORDER_FILE, &file).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(items: Vec<QuickSlot>) -> QuickLayout {
        let mut l = QuickLayout::default();
        l.restore(&items);
        l
    }

    #[test]
    fn the_board_cleans_what_was_saved_and_packs_it() {
        // Unknown and repeated keys go; sizes are clamped; the rest of the defaults follow.
        let l = layout(vec![slot("wifi", 3, 0, 2, 1, false), slot("nope", 0, 0, 1, 1, false), slot("wifi", 0, 5, 1, 1, false), slot("volume", 0, 1, 3, 3, false)]);
        assert_eq!(l.items.len(), defaults().len());
        let wifi = l.find("wifi").unwrap();
        assert_eq!((wifi.x, wifi.y, wifi.columns), (2, 0, 2), "kept inside four columns");
        let volume = l.find("volume").unwrap();
        assert_eq!(volume.rows, 1, "a wide slider is one row");
        // Nothing visible overlaps after packing.
        let shown: Vec<_> = l.items.iter().filter(|s| !s.hidden).collect();
        for (i, a) in shown.iter().enumerate() {
            for b in &shown[i + 1..] {
                assert!(!overlaps(a, b), "{} over {}", a.key, b.key);
            }
        }
    }

    #[test]
    fn moving_pushes_the_others_down_and_presenting_shrinks_the_idle_player() {
        let mut l = QuickLayout { items: defaults(), presentation: false };
        assert!(l.move_to("theme", 0, 0));
        let wifi = l.find("wifi").unwrap();
        assert!(wifi.y >= 1, "the moved one keeps its place, wifi drops: {}", wifi.y);
        let base = QuickLayout { items: defaults(), presentation: false };
        let shown = base.presented(true, 0);
        assert_eq!(shown.find("media").map(|m| m.rows), Some(1));
        assert_eq!(shown.find("devices").map(|d| d.y), Some(6), "rows under it come up one");
        assert!(!shown.save(&DataStore::from_env()), "a presented copy is never saved");
        assert_eq!(base.presented(false, 0), base);
        assert!(l.resize("volume", 1, 3, true) && l.find("volume").map(|v| (v.columns, v.rows)) == Some((1, 3)));
        l.set_hidden("manager", false);
        assert!(!l.find("manager").unwrap().hidden);
    }

    #[test]
    fn the_toggle_group_keeps_its_order_and_who_stands_outside() {
        let fresh = QuickOrder::from_saved(None);
        assert_eq!(fresh.members()[..4], ["mute", "theme", "dnd", "efficiency"]);
        assert!(!fresh.contains("wifi") && !fresh.contains("blur"), "wifi and the switches start outside");
        let legacy = QuickOrder::from_saved(Some(QuickToggleOrder::LegacyArray(vec!["dnd".into(), "bogus".into(), "mute".into()])));
        assert_eq!(legacy.members()[..2], ["dnd", "mute"]);
        let saved = QuickOrder::from_saved(Some(QuickToggleOrder::Object { order: vec!["wifi".into(), "mute".into()], outside: vec!["theme".into()], extra: Default::default() }));
        assert!(saved.contains("wifi"), "a default-outside toggle saved in the order joins the group");
        assert!(!saved.contains("theme"));
        let moved = fresh.moved("dnd", "mute", false).unwrap();
        assert_eq!(moved.members()[..3], ["dnd", "mute", "theme"]);
        let out = moved.extracted("mute").unwrap();
        assert!(!out.contains("mute"));
        let back = out.regrouped("mute").unwrap();
        assert_eq!(back.members().last(), Some(&"mute"));
        assert!(fresh.moved("dnd", "dnd", true).is_none());
    }
}
