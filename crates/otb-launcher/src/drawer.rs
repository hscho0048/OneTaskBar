//! All apps (`native/src/launcher/AppDrawer.cpp`, the C# DrawerWindow, non-Dex): a 720 x 680 glass panel with the
//! "앱" title and the close pill (and "숨긴 앱 N개" when some are hidden), the apps and folders of the app screen
//! (`apps-layout.json`, else the catalog by name) in up to six columns scrolled by the wheel, folders opening in
//! place, the search field (typing hands over to search) and the app count below.
//!
//! A right click on a tile opens its menu (`DrawerWindow.AppMenu`, the shared tile menu with hiding and new folders).
//!
//! An open folder's name is typed in place (a press on it, or "폴더 이름 변경"; `folder_name.rs`).
//!
//! ponytail: dragging tiles and the arrival motion come later.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use otb_core::{Color, Point, Rect};
use otb_storage::{DataStore, StartNode};
use otb_widgets::TextField;
use otb_widgets::text::TextAlign;
use windows::Win32::Foundation::HWND;
use windows::core::Result as WinResult;

use crate::panel::{Painter, PanelContent, now_ms};
use crate::start::tile_file;

pub const RADIUS: f32 = 32.0;
const LEFT: f32 = 24.0;
const TOP: f32 = 20.0;
const BOTTOM: f32 = 16.0;
const HEADER: f32 = 42.0;
const HEADER_GAP: f32 = 20.0;
const SEARCH_WIDTH: f32 = 420.0;
const SEARCH_HEIGHT: f32 = 44.0;
const CELL_HEIGHT: f32 = 112.0;
const COLUMNS: usize = 6;

const SEARCH: i32 = 1;
const CLOSE: i32 = 2;
const FOLDER_BACK: i32 = 3;
const HIDDEN_TOGGLE: i32 = 4;
const FOLDER_NAME: i32 = 5;
const TILES: i32 = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrawerRequest {
    /// The search window, with what was typed (empty: a press on the field).
    Search(String),
}

pub struct Drawer {
    store: DataStore,
    window: isize,
    tiles: Vec<StartNode>,
    hidden: Vec<String>,
    show_hidden: bool,
    folder: Option<String>,
    scroll: f32,
    scroll_most: f32,
    field: Rc<RefCell<TextField>>,
    icons: otb_dock::paint::DockIcons,
    requests: Vec<DrawerRequest>,
    close: bool,
    blink_at: Option<Instant>,
    /// A tile's menu to show (the tile and the screen point), then the one showing.
    ask: Option<(usize, windows::Win32::Foundation::POINT)>,
    tile_menu: Option<crate::tile_menu::TileMenu>,
    naming: crate::folder_name::FolderName,
}

/// Every app (not folder) in `nodes`, folders' included.
fn leaves(nodes: &[StartNode]) -> usize {
    nodes.iter().map(|n| if n.is_folder() { leaves(n.children.as_deref().unwrap_or_default()) } else { 1 }).sum()
}

impl Drawer {
    pub fn new(store: DataStore) -> Self {
        Self {
            store,
            window: 0,
            tiles: Vec::new(),
            hidden: Vec::new(),
            show_hidden: false,
            folder: None,
            scroll: 0.0,
            scroll_most: 0.0,
            field: Rc::new(RefCell::new(TextField::new(120))),
            icons: otb_dock::paint::DockIcons::with_capacity(160),
            requests: Vec::new(),
            close: false,
            blink_at: None,
            ask: None,
            tile_menu: None,
            naming: Default::default(),
        }
    }

    /// Keeps a name being typed (Enter, another press, leaving).
    fn commit_name(&mut self) {
        if self.naming.active() && self.naming.commit(&self.field, &self.store, "apps-layout.json") {
            self.reload_tiles();
        }
    }

    pub fn take_requests(&mut self) -> Vec<DrawerRequest> {
        std::mem::take(&mut self.requests)
    }

    pub fn count(&self) -> usize {
        leaves(&self.tiles)
    }

    fn is_hidden(&self, node: &StartNode) -> bool {
        !node.is_folder() && self.hidden.iter().any(|h| h.eq_ignore_ascii_case(&node.key))
    }

    /// What shows now: the open folder's or the top level's, hidden apps left out unless they are asked for.
    fn current(&self) -> Vec<StartNode> {
        let list: &[StartNode] = match &self.folder {
            Some(key) => self.tiles.iter().find(|t| &t.key == key).and_then(|f| f.children.as_deref()).unwrap_or_default(),
            None => &self.tiles,
        };
        list.iter().filter(|n| self.show_hidden || !self.is_hidden(n)).cloned().collect()
    }

    fn hidden_present(&self) -> usize {
        fn count(d: &Drawer, nodes: &[StartNode]) -> usize {
            nodes.iter().map(|n| if n.is_folder() { count(d, n.children.as_deref().unwrap_or_default()) } else { usize::from(d.is_hidden(n)) }).sum()
        }
        count(self, &self.tiles)
    }

    fn icon(&mut self, p: &mut Painter<'_, '_>, node: &StartNode, rect: Rect) {
        let pixels = (rect.width() * p.scale()).round() as u32;
        let file = tile_file(node);
        if let Some(bitmap) = self.icons.bitmap_for(&p.dc, &node.key, || file, pixels) {
            p.bitmap(&bitmap, rect);
        }
    }

    fn draw_tile(&mut self, p: &mut Painter<'_, '_>, node: &StartNode, cell: Rect, dim: bool) -> WinResult<()> {
        let cx = (cell.left + cell.right) / 2.0;
        let icon = Rect::from_ltrb(cx - 24.0, cell.top + 10.0, cx + 24.0, cell.top + 58.0);
        let ink = p.ink();
        p.faded(if dim { 0.45 } else { 1.0 }, |p| {
            if node.is_folder() {
                p.fill(icon, 14.0, otb_theme::wash_color(p.look, 0x32 as f32 / 255.0))?;
                let children: Vec<StartNode> = node.children.iter().flatten().take(4).cloned().collect();
                for (i, child) in children.iter().enumerate() {
                    let (cx, cy) = (icon.left + 13.0 + (i % 2) as f32 * 22.0, icon.top + 13.0 + (i / 2) as f32 * 22.0);
                    self.icon(p, child, Rect::from_ltrb(cx - 8.0, cy - 8.0, cx + 8.0, cy + 8.0));
                }
            } else {
                self.icon(p, node, icon);
            }
            let name = node.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| otb_i18n::t(if node.is_folder() { "폴더" } else { "앱" }));
            p.paragraph(&name, 12.0, 400, TextAlign::Center, Rect::from_ltrb(cell.left + 4.0, icon.bottom + 8.0, cell.right - 4.0, icon.bottom + 42.0), ink)
        })
    }
    /// The installed apps were read again and a file changed (`AppsChanged`): the screen is read again.
    pub fn apps_changed(&mut self) {
        self.reload_tiles();
    }

    /// The app screen as stored now (else the catalog by name) and the hidden apps; an open folder that is gone closes.
    fn reload_tiles(&mut self) {
        self.tiles = self.store.load_typed::<Vec<StartNode>>("apps-layout.json").ok().flatten().unwrap_or_default();
        if self.tiles.is_empty() {
            // No app screen saved yet: the catalog by name.
            let mut apps: Vec<otb_storage::CatalogApp> = self.store.load_typed("apps.json").ok().flatten().unwrap_or_default();
            apps.sort_by_key(|a| a.name.to_lowercase());
            self.tiles = apps.into_iter().map(|a| StartNode { key: a.app_id.to_lowercase(), name: Some(a.name), app_id: Some(a.app_id), ..Default::default() }).collect();
        }
        self.hidden = self.store.hidden_apps().unwrap_or_default();
        if self.folder.as_ref().is_some_and(|key| !self.tiles.iter().any(|t| &t.key == key)) {
            self.folder = None;
        }
    }
}

impl PanelContent for Drawer {
    fn bind(&mut self, window: HWND) {
        self.window = window.0 as isize;
        self.icons.set_wake(window);
    }

    fn text_field(&self) -> Option<Rc<RefCell<TextField>>> {
        Some(Rc::clone(&self.field))
    }

    fn text_changed(&mut self) {
        if self.naming.active() {
            return;
        }
        let mut field = self.field.borrow_mut();
        if !field.composing() && !field.committed().is_empty() {
            let text = field.committed().to_owned();
            field.clear(now_ms());
            drop(field);
            self.requests.push(DrawerRequest::Search(text));
            self.close = true;
        }
    }

    fn load(&mut self) {
        self.reload_tiles();
        (self.show_hidden, self.folder, self.scroll, self.close) = (false, None, 0.0, false);
        otb_widgets::text_field_host::set_focus(&mut self.field.borrow_mut(), HWND(self.window as *mut _), true, now_ms());
        self.field.borrow_mut().clear(now_ms());
        self.blink_at = Some(Instant::now() + Duration::from_millis(u64::from(TextField::blink_milliseconds())));
    }

    /// A right click on a tile: its menu.
    fn context(&mut self, id: i32) {
        let index = (id - TILES) as usize;
        if id >= TILES && index < self.current().len() {
            let mut at = windows::Win32::Foundation::POINT::default();
            // SAFETY: plain cursor read.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at) };
            self.ask = Some((index, at));
        }
    }

    fn take_menu(&mut self) -> Option<(Vec<otb_widgets::glass_menu::GlassMenuItem>, windows::Win32::Foundation::POINT)> {
        let (index, at) = self.ask.take()?;
        let node = self.current().get(index)?.clone();
        let hidden = |key: &str| self.hidden.iter().any(|h| h.eq_ignore_ascii_case(key));
        let name = |n: &StartNode| n.name.clone().unwrap_or_default();
        let place = crate::tile_menu::TilePlace { file: "apps-layout.json", top: &self.tiles, open_folder: self.folder.as_deref(), drawer: true, hidden: &hidden, name: &name };
        let (items, menu) = crate::tile_menu::TileMenu::build(&self.store, &place, &node);
        self.tile_menu = Some(menu);
        Some((items, at))
    }

    fn menu_chosen(&mut self, id: i32) {
        let Some(menu) = self.tile_menu.take() else { return };
        match menu.apply(&self.store, id) {
            crate::tile_menu::TileChange::None => {}
            // The folder opens with its name ready to type.
            crate::tile_menu::TileChange::Rename(folder) => {
                self.reload_tiles();
                self.folder = Some(folder.clone());
                let name = self.tiles.iter().find(|t| t.key == folder).and_then(|t| t.name.clone()).unwrap_or_default();
                self.naming.begin(&self.field, self.window, &folder, &name);
            }
            _ => self.reload_tiles(),
        }
    }

    fn left(&mut self) {
        self.commit_name();
        otb_widgets::text_field_host::set_focus(&mut self.field.borrow_mut(), HWND(self.window as *mut _), false, now_ms());
        self.blink_at = None;
    }

    fn released(&mut self) {
        self.icons = otb_dock::paint::DockIcons::with_capacity(160);
        self.icons.set_wake(HWND(self.window as *mut _));
    }

    fn poll(&mut self) -> bool {
        self.icons.take_arrived()
    }

    fn preferred(&self) -> (f32, f32) {
        (720.0, 680.0)
    }

    fn due(&self) -> Option<Instant> {
        self.blink_at
    }

    fn time_changed(&mut self) -> bool {
        self.blink_at = self.blink_at.map(|_| Instant::now() + Duration::from_millis(u64::from(TextField::blink_milliseconds())));
        true
    }

    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let right = p.width - LEFT;
        let (ink, soft) = (p.ink(), p.muted());
        p.label(&otb_i18n::t("앱"), 22.0, 600, TextAlign::Leading, Rect::from_ltrb(LEFT + 12.0, TOP, right - 12.0, TOP + HEADER), ink)?;
        let close_text = otb_i18n::t("닫기");
        let pill = p.text_width(&close_text, 13.0, 400) + 24.0;
        let close = Rect::from_ltrb(right - 12.0 - pill, TOP + 5.0, right - 12.0, TOP + 37.0);
        p.press(CLOSE, close, |p| {
            p.card(close, 16.0)?;
            p.label(&close_text, 13.0, 400, TextAlign::Center, close, ink)
        })?;
        let hidden = self.hidden_present();
        if hidden > 0 || self.show_hidden {
            let text = if self.show_hidden { otb_i18n::t("숨긴 앱 감추기") } else { otb_i18n::t(&format!("숨긴 앱 {hidden}개")) };
            let pill = p.text_width(&text, 13.0, 400) + 24.0;
            let toggle = Rect::from_ltrb(close.left - 8.0 - pill, TOP + 5.0, close.left - 8.0, TOP + 37.0);
            p.press(HIDDEN_TOGGLE, toggle, |p| {
                p.card(toggle, 16.0)?;
                p.label(&text, 13.0, 400, TextAlign::Center, toggle, ink)
            })?;
        }
        let list = self.current();
        let count = if self.folder.is_none() { leaves(&self.tiles) } else { list.len() };
        let count_text = format!("{count}{}", otb_i18n::t("개 앱"));
        let count_top = p.height - BOTTOM - 16.0;
        p.label(&count_text, 12.0, 400, TextAlign::Center, Rect::from_ltrb(LEFT, count_top, right, count_top + 16.0), soft)?;
        let search_w = 200.0f32.max(SEARCH_WIDTH.min(p.width - 112.0));
        let search_top = count_top - 8.0 - SEARCH_HEIGHT;
        let field = Rect::from_ltrb((p.width - search_w) / 2.0, search_top, (p.width + search_w) / 2.0, search_top + SEARCH_HEIGHT);
        let focused = self.field.borrow().focused();
        p.fill(field, 22.0, otb_theme::wash_color(p.look, 0x20 as f32 / 255.0))?;
        let line = if focused { Color::new(0x8D as f32 / 255.0, 0xB7 as f32 / 255.0, 1.0, 1.0) } else { Color::new(0x7F as f32 / 255.0, 0x8B as f32 / 255.0, 0x9B as f32 / 255.0, 0x50 as f32 / 255.0) };
        p.outline(Rect::from_ltrb(field.left + 0.5, field.top + 0.5, field.right - 0.5, field.bottom - 0.5), 21.5, 1.0, line)?;
        p.named("search", Point::new(field.left + 27.0, (field.top + field.bottom) / 2.0), 18.0, ink, None)?;
        let words = Rect::from_ltrb(field.left + 46.0, field.top, field.right - 40.0, field.bottom);
        if self.naming.active() {
            crate::folder_name::FolderName::draw_placeholder(p, words, soft)?;
        } else {
            p.text_field(&mut self.field.borrow_mut(), words, 14.0, ink, &otb_i18n::t("앱, 설정 및 파일 검색"), soft)?;
        }
        p.spot(SEARCH, field);
        let mut top = TOP + HEADER + HEADER_GAP;
        let bottom = search_top - 16.0;
        if let Some(key) = self.folder.clone() {
            let back = Rect::from_ltrb(LEFT + 6.0, top, LEFT + 42.0, top + 42.0);
            p.press(FOLDER_BACK, back, |p| p.named("back", Point::new(back.left + 18.0, top + 21.0), 20.0, ink, None))?;
            let name = self.tiles.iter().find(|t| t.key == key).and_then(|t| t.name.clone()).unwrap_or_else(|| otb_i18n::t("폴더"));
            let heading = Rect::from_ltrb(LEFT + 51.0, top + 1.0, right - 6.0, top + 41.0);
            if self.naming.active() {
                self.naming.draw(p, &self.field, heading, ink, soft)?;
            } else {
                p.press(FOLDER_NAME, heading, |p| p.label(&name, 16.0, 600, TextAlign::Leading, heading, ink))?;
            }
            top += 50.0;
        }
        let columns = COLUMNS.min(((p.width - 64.0) / 104.0).floor() as usize).max(1);
        let cell_w = 64.0f32.max((p.width - 64.0) / columns as f32);
        let grid_left = (p.width - cell_w * columns as f32) / 2.0;
        let rows = list.len().div_ceil(columns);
        self.scroll_most = (rows as f32 * CELL_HEIGHT - (bottom - top)).max(0.0);
        self.scroll = self.scroll.clamp(0.0, self.scroll_most);
        let scroll = self.scroll;
        let show_hidden = self.show_hidden;
        let most = self.scroll_most;
        p.scrolled(Rect::from_ltrb(0.0, top, p.width, bottom), (scroll > 0.5, scroll < most - 0.5), |p| {
            for (i, node) in list.iter().enumerate() {
                let x = grid_left + (i % columns) as f32 * cell_w;
                let y = top + (i / columns) as f32 * CELL_HEIGHT - scroll;
                if y + CELL_HEIGHT < top || y > bottom {
                    continue;
                }
                let cell = Rect::from_ltrb(x + 2.0, y + 2.0, x + cell_w - 2.0, y + CELL_HEIGHT - 2.0);
                let dim = show_hidden && self.is_hidden(node);
                p.press(TILES + i as i32, cell, |p| self.draw_tile(p, node, cell, dim))?;
            }
            Ok(())
        })
    }

    fn wheel(&mut self, delta: i16, _at: Point) -> bool {
        let next = (self.scroll - f32::from(delta) / 120.0 * 56.0).clamp(0.0, self.scroll_most);
        let moved = next != self.scroll;
        self.scroll = next;
        moved
    }

    fn back(&mut self) -> bool {
        if self.naming.active() {
            self.naming.cancel(&self.field);
            return true;
        }
        if self.folder.take().is_some() {
            self.scroll = 0.0;
            return true;
        }
        false
    }

    fn key(&mut self, vk: u16) -> bool {
        if self.naming.active() && vk == windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN.0 {
            self.commit_name();
            return true;
        }
        false
    }

    fn pressed(&mut self, id: i32) {
        if id != FOLDER_NAME {
            self.commit_name();
        }
        match id {
            FOLDER_NAME => {
                if let Some(key) = self.folder.clone()
                    && !self.naming.active()
                    && self.store.writable()
                {
                    let name = self.tiles.iter().find(|t| t.key == key).and_then(|t| t.name.clone()).unwrap_or_default();
                    self.naming.begin(&self.field, self.window, &key, &name);
                }
            }
            SEARCH => {
                self.requests.push(DrawerRequest::Search(String::new()));
                self.close = true;
            }
            CLOSE => self.close = true,
            FOLDER_BACK => (self.folder, self.scroll) = (None, 0.0),
            HIDDEN_TOGGLE => self.show_hidden = !self.show_hidden,
            TILES.. => {
                let Some(node) = self.current().get((id - TILES) as usize).cloned() else { return };
                if node.is_folder() {
                    (self.folder, self.scroll) = (Some(node.key.clone()), 0.0);
                    return;
                }
                otb_dock::actions::launch(tile_file(&node), false);
                self.close = true;
            }
            _ => {}
        }
    }

    fn wants_close(&mut self) -> bool {
        std::mem::take(&mut self.close)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_apps_stay_out_until_asked_for_and_folders_count_their_apps() {
        let mut d = Drawer::new(DataStore::from_env());
        let app = |k: &str| StartNode { key: k.into(), name: Some(k.into()), ..Default::default() };
        d.tiles = vec![app("a"), StartNode { key: "folder:x".into(), children: Some(vec![app("b"), app("c")]), ..Default::default() }, app("hid")];
        d.hidden = vec!["HID".into()];
        assert_eq!(d.count(), 4);
        assert_eq!(d.current().len(), 2, "the hidden app is left out");
        assert_eq!(d.hidden_present(), 1);
        d.pressed(HIDDEN_TOGGLE);
        assert_eq!(d.current().len(), 3);
        d.pressed(TILES + 1);
        assert_eq!(d.current().len(), 2, "the folder's own apps");
        assert!(d.back() && d.folder.is_none());
    }
}
