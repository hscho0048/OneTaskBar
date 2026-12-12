//! The tile menus of Start (`StartWindow.PinMenu`, store start-pins.json) and all apps (`DrawerWindow.AppMenu`, store
//! apps-layout.json) on the glass menu (`FolderMenu.cpp`, `AppMenu.cpp`):
//! - a folder: "폴더 이름 변경", "폴더 풀기 · 앱 유지";
//! - an app: 새로 열기, 관리자 권한으로 실행, 시작 화면 / 독에 고정 (해제), 작업 관리자 열기, 창 닫기; in all apps then
//!   "모든 앱에서 숨기기 / 다시 표시" and, at the top level, "새 폴더 만들기"; inside an open folder "폴더 밖으로 꺼내기",
//!   else "폴더로 묶기" with a submenu of the other tiles ("<folder>에 추가" / "<app>와 새 폴더").
//!
//! Entries that change data need the C# app to be off; every change goes through the data store's locked, atomic
//! edit that keeps keys it does not know.

use otb_storage::{DataStore, PinRow, StartNode};
use otb_widgets::glass_menu::GlassMenuItem;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};

const OPEN: i32 = 1;
const ADMIN: i32 = 2;
const START_PIN: i32 = 3;
const DOCK_PIN: i32 = 4;
const TASK_MANAGER: i32 = 5;
const CLOSE_WINDOWS: i32 = 6;
const RENAME: i32 = 10;
const DISSOLVE: i32 = 11;
const HIDE: i32 = 12;
const CREATE: i32 = 13;
const EXTRACT: i32 = 14;
const GROUP: i32 = 15;
const GROUP_TARGETS: i32 = 100;

/// Where the menu is: the store's file and top-level tiles, the open folder, and (all apps) what is hidden.
pub struct TilePlace<'a> {
    pub file: &'static str,
    pub top: &'a [StartNode],
    pub open_folder: Option<&'a str>,
    pub drawer: bool,
    pub hidden: &'a dyn Fn(&str) -> bool,
    pub name: &'a dyn Fn(&StartNode) -> String,
}

/// What the menu was made for, kept until its choice comes.
pub struct TileMenu {
    file: &'static str,
    node: StartNode,
    targets: Vec<String>,
    on_start: bool,
    on_dock: bool,
    hidden: bool,
    windows: Vec<usize>,
}

/// What a choice changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TileChange {
    None,
    /// The store changed: the panel reads it again.
    Changed,
    /// The hidden apps changed.
    HiddenChanged,
    /// A folder to name (made just now, or asked): opened, its name taking the keyboard.
    Rename(String),
}

fn same(a: &str, b: &str) -> bool {
    !a.is_empty() && a.eq_ignore_ascii_case(b)
}

fn row(node: &StartNode) -> PinRow {
    PinRow { key: node.key.clone(), name: node.name.clone(), app_id: node.app_id.clone(), target: node.target.clone(), executable: node.executable.clone(), ..PinRow::default() }
}

/// A new folder's key (`NewFolderKey`): "folder:" and a fresh GUID's 32 hex digits.
fn new_folder_key() -> String {
    // SAFETY: plain GUID creation.
    let id = unsafe { windows::Win32::System::Com::CoCreateGuid() }.unwrap_or_default();
    format!("folder:{:032x}", id.to_u128())
}

impl TileMenu {
    /// The menu for `node` at `place`: its items and what its choice needs.
    pub fn build(store: &DataStore, place: &TilePlace<'_>, node: &StartNode) -> (Vec<GlassMenuItem>, Self) {
        let writable = store.writable();
        let item = |id, text: &str, glyph: Option<&'static str>, enabled| GlassMenuItem { glyph, enabled, ..GlassMenuItem::action(id, otb_i18n::t(text)) };
        let mut menu = Self { file: place.file, node: node.clone(), targets: Vec::new(), on_start: false, on_dock: false, hidden: false, windows: Vec::new() };
        if node.is_folder() {
            return (vec![item(RENAME, "폴더 이름 변경", None, writable), item(DISSOLVE, "폴더 풀기 · 앱 유지", None, writable)], menu);
        }
        menu.on_start = store.is_start_pinned(&node.key).unwrap_or(false);
        let pins: Vec<PinRow> = store.load_typed("dock-pins.json").ok().flatten().unwrap_or_default();
        menu.on_dock = pins.iter().any(|p| same(&p.key, &node.key));
        let (app_id, program) = (node.app_id.clone().unwrap_or_default(), node.target.clone().filter(|t| !t.is_empty()).or_else(|| node.executable.clone()).unwrap_or_default());
        menu.windows = otb_dock::app_windows::list_app_windows(false)
            .into_iter()
            .filter(|w| same(&w.app_id, &app_id) || node.executable.as_deref().is_some_and(|e| same(&w.executable, e)))
            .map(|w| w.handle)
            .collect();
        // `AdminLaunch.Prepare`: a program or shortcut; packaged apps (an AppUserModelID with "!") cannot be elevated.
        let elevatable = !program.is_empty() && !app_id.contains('!');
        let mut items = vec![
            item(OPEN, "새로 열기", Some("window"), true),
            item(ADMIN, "관리자 권한으로 실행", Some("shield"), elevatable),
            item(START_PIN, if menu.on_start { "시작 화면에서 고정 해제" } else { "시작 화면에 고정" }, Some("pin"), writable),
            item(DOCK_PIN, if menu.on_dock { "독에서 고정 해제" } else { "독에 고정" }, Some("pin"), writable),
            item(TASK_MANAGER, "작업 관리자 열기", Some("window"), true),
        ];
        if !menu.windows.is_empty() {
            items.push(item(CLOSE_WINDOWS, "창 닫기", Some("close"), true));
        }
        let mut extra = Vec::new();
        menu.hidden = place.drawer && (place.hidden)(&node.key);
        if place.drawer {
            extra.push(item(HIDE, if menu.hidden { "모든 앱에 다시 표시" } else { "모든 앱에서 숨기기" }, None, writable));
            if place.open_folder.is_none() {
                extra.push(GlassMenuItem::separator());
                extra.push(item(CREATE, "새 폴더 만들기", None, writable));
            }
        }
        if place.open_folder.is_some() {
            if !extra.is_empty() {
                extra.push(GlassMenuItem::separator());
            }
            extra.push(item(EXTRACT, "폴더 밖으로 꺼내기", None, writable));
        } else {
            // "폴더로 묶기": every other top-level tile, a folder to add to or an app to make a new folder with.
            let mut group = item(GROUP, "폴더로 묶기", None, writable);
            for other in place.top.iter().filter(|o| o.key != node.key) {
                let name = (place.name)(other);
                let words = if other.is_folder() { format!("{name}에 추가") } else { format!("{name}와 새 폴더") };
                group.children.push(GlassMenuItem::action(GROUP_TARGETS + menu.targets.len() as i32, otb_i18n::t(&words)));
                menu.targets.push(other.key.clone());
            }
            group.enabled = writable && !group.children.is_empty();
            if !extra.is_empty() {
                extra.push(GlassMenuItem::separator());
            }
            extra.push(group);
        }
        if !extra.is_empty() {
            items.push(GlassMenuItem::separator());
            items.extend(extra);
        }
        (items, menu)
    }

    /// Carries out `choice` (0: the menu was put away).
    pub fn apply(self, store: &DataStore, choice: i32) -> TileChange {
        let changed = |r: otb_core::Result<bool>| {
            if let Err(e) = &r {
                tracing::warn!(%e, "tile menu change not saved");
            }
            if r.unwrap_or(false) { TileChange::Changed } else { TileChange::None }
        };
        let node = &self.node;
        let program = node.target.clone().filter(|t| !t.is_empty()).or_else(|| node.executable.clone()).unwrap_or_default();
        match choice {
            OPEN => {
                otb_dock::actions::launch(crate::start::tile_file(node), false);
                TileChange::None
            }
            ADMIN => {
                otb_dock::actions::launch(program, true);
                TileChange::None
            }
            START_PIN => changed(store.set_start_pinned(&row(node), !self.on_start)),
            DOCK_PIN => changed(store.set_dock_pinned(&row(node), !self.on_dock).map(|()| true)),
            TASK_MANAGER => {
                otb_dock::actions::launch("taskmgr.exe".into(), false);
                TileChange::None
            }
            CLOSE_WINDOWS => {
                for &window in &self.windows {
                    // ponytail: a plain WM_CLOSE (as the dock's preview); C++ asks the admin helper for an elevated window.
                    // SAFETY: a stale window only makes the post fail.
                    let _ = unsafe { PostMessageW(Some(HWND(window as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                }
                TileChange::None
            }
            RENAME => TileChange::Rename(node.key.clone()),
            DISSOLVE => changed(store.dissolve_folder(self.file, &node.key)),
            HIDE => match store.set_hidden_app(&node.key, !self.hidden) {
                Ok(()) => TileChange::HiddenChanged,
                Err(e) => {
                    tracing::warn!(%e, "hidden apps not saved");
                    TileChange::None
                }
            },
            CREATE => {
                let key = new_folder_key();
                match store.create_folder(self.file, &node.key, &key) {
                    Ok(true) => TileChange::Rename(key),
                    other => changed(other),
                }
            }
            EXTRACT => changed(store.extract_from_folder(self.file, &node.key)),
            GROUP_TARGETS.. => match self.targets.get((choice - GROUP_TARGETS) as usize) {
                Some(target) => changed(store.combine_in_folder(self.file, &node.key, target, &new_folder_key())),
                None => TileChange::None,
            },
            _ => TileChange::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouping_makes_a_folder_and_hiding_is_kept_apart() {
        let dir = tempfile::tempdir().expect("temp");
        let store = DataStore::with_dirs(dir.path().join("Data"), dir.path().join("Native"));
        let app = |key: &str| StartNode { key: key.into(), name: Some(key.into()), app_id: Some(key.into()), ..Default::default() };
        store.save_json("apps-layout.json", &vec![app("a"), app("b"), app("c")]).expect("layout");
        let top: Vec<StartNode> = store.load_typed("apps-layout.json").expect("read").expect("some");
        let place = TilePlace { file: "apps-layout.json", top: &top, open_folder: None, drawer: true, hidden: &|_| false, name: &|n: &StartNode| n.key.clone() };
        let (items, menu) = TileMenu::build(&store, &place, &top[0]);
        let group = items.iter().find(|i| i.id == GROUP).expect("group");
        assert_eq!(group.children.len(), 2, "the other tiles");
        assert_eq!(menu.apply(&store, GROUP_TARGETS), TileChange::Changed);
        let after: Vec<StartNode> = store.load_typed("apps-layout.json").expect("read").expect("some");
        assert_eq!(after.len(), 2);
        assert!(after.iter().any(|n| n.is_folder() && n.children.as_ref().is_some_and(|c| c.len() == 2)));
        let (_, menu) = TileMenu::build(&store, &place, &top[2]);
        assert_eq!(menu.apply(&store, HIDE), TileChange::HiddenChanged);
        assert_eq!(store.hidden_apps().expect("hidden"), vec!["c".to_string()]);
    }

    #[test]
    fn folder_keys_are_fresh() {
        let (a, b) = (new_folder_key(), new_folder_key());
        assert!(a.starts_with("folder:") && a.len() == "folder:".len() + 32 && a != b);
    }
}
