//! The Start menu (`native/src/launcher/StartMenu.cpp`, the C# StartWindow): a glass panel above the dock with the
//! search field (what is typed is handed to the search window), the pinned apps (six columns, eighteen to a page,
//! folders that open in place), "모든 앱  ›", the recent items heading, and a footer (the user's folder, documents,
//! the phone, settings, power). It opens with the Launcher motion.
//!
//! The recent items are the documents Windows recorded (`otb_shell::recent`, read on a worker at each opening), the
//! newest eight in two columns with their icon and when they were opened.
//!
//! An open folder's name is typed in place (a press on it, or "폴더 이름 변경"; `folder_name.rs`).
//!
//! ponytail: the recent items' own page ("더 보기"), file thumbnails (the file's icon instead), the Phone Link pane and
//! dragging tiles come later.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use otb_core::{Color, Point, Rect};
use otb_storage::{DataStore, StartNode};
use otb_widgets::TextField;
use otb_widgets::text::TextAlign;
use windows::Win32::Foundation::HWND;
use windows::core::Result as WinResult;

use crate::panel::{Painter, PanelContent, now_ms};

const WIDTH: f32 = 940.0;
const PHONE_WIDTH: f32 = 278.0;
const MIN_HEIGHT: f32 = 620.0;
pub const RADIUS: f32 = 32.0;
const LEFT: f32 = 24.0;
const TOP: f32 = 23.0;
const BOTTOM_MARGIN: f32 = 16.0;
const SEARCH_HEIGHT: f32 = 44.0;
const SEARCH_GAP: f32 = 22.0;
const FOOTER_HEIGHT: f32 = 52.0;
const FOOTER_GAP: f32 = 14.0;
const HEADING: f32 = 34.0;
const GRID_GAP: f32 = 7.0;
const TILE_HEIGHT: f32 = 91.0;
const RECENT_HEADING_TOP: f32 = 14.0;
const RECENT_HEADING_GAP: f32 = 9.0;
const PAGINATION: f32 = 28.0;
const COLUMNS: usize = 6;
const PER_PAGE: usize = 18;

const SEARCH: i32 = 1;
const ALL_APPS: i32 = 2;
const FOLDER_BACK: i32 = 3;
const FOLDER_NAME: i32 = 4;
const USER: i32 = 10;
const TOOLS: i32 = 11;
const TILES: i32 = 100;
const RECENT: i32 = 60;
const RECENT_SHOWN: usize = 8;
const RECENT_ROW: f32 = 59.0;

/// What the Start menu asks of its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartRequest {
    /// "모든 앱  ›".
    AllApps,
    /// The search window, with what was typed (empty: a press on the field).
    Search(String),
    /// One TaskBar's settings.
    Settings,
}

/// A menu Start shows next: the power key's, or a tile's.
enum Ask {
    Power(windows::Win32::Foundation::POINT),
    Tile(usize, windows::Win32::Foundation::POINT),
}

fn cursor() -> windows::Win32::Foundation::POINT {
    let mut at = windows::Win32::Foundation::POINT::default();
    // SAFETY: plain cursor read.
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at) };
    at
}

const POWER_LOCK: i32 = 1;
const POWER_SLEEP: i32 = 2;
const POWER_SHUT_DOWN: i32 = 3;
const POWER_RESTART: i32 = 4;

/// The file the shell starts for a tile: `shell:AppsFolder\<AUMID>` for a packaged app, else its target or program.
pub fn tile_file(node: &StartNode) -> String {
    if let Some(id) = node.app_id.as_deref().filter(|id| !id.is_empty() && !id.contains('\\')) {
        return format!("shell:AppsFolder\\{id}");
    }
    node.target.clone().filter(|t| !t.is_empty()).or_else(|| node.executable.clone()).or_else(|| node.app_id.clone()).unwrap_or_default()
}

fn known_folder(id: &windows::core::GUID) -> Option<String> {
    use windows::Win32::UI::Shell::{KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    // SAFETY: the returned string is read once and freed.
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(path.0 as *const _));
        text
    }
}

fn open(target: &str) {
    if target.is_empty() {
        return;
    }
    let target = windows::core::HSTRING::from(target);
    // SAFETY: opens a folder or page with the shell.
    unsafe { windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), &target, None, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL) };
}

pub struct Start {
    store: DataStore,
    window: isize,
    tiles: Vec<StartNode>,
    /// The catalog's names (`apps.json`) by app id, shown in place of a stored one that differs.
    names: std::collections::HashMap<String, String>,
    /// The folder open in place (its key), if any.
    folder: Option<String>,
    page: usize,
    field: Rc<RefCell<TextField>>,
    icons: otb_dock::paint::DockIcons,
    requests: Vec<StartRequest>,
    close: bool,
    blink_at: Option<Instant>,
    ask: Option<Ask>,
    /// The tile menu showing, until its choice.
    tile_menu: Option<crate::tile_menu::TileMenu>,
    /// The power menu is showing.
    power_menu: bool,
    /// The recent documents, and the worker's answer for the opening.
    recent: Vec<otb_shell::recent::RecentItem>,
    recent_found: std::sync::Arc<std::sync::Mutex<Option<Vec<otb_shell::recent::RecentItem>>>>,
    naming: crate::folder_name::FolderName,
}

impl Start {
    pub fn new(store: DataStore) -> Self {
        Self {
            store,
            window: 0,
            tiles: Vec::new(),
            names: std::collections::HashMap::new(),
            folder: None,
            page: 0,
            field: Rc::new(RefCell::new(TextField::new(120))),
            icons: otb_dock::paint::DockIcons::with_capacity(160),
            requests: Vec::new(),
            close: false,
            blink_at: None,
            ask: None,
            tile_menu: None,
            power_menu: false,
            recent: Vec::new(),
            recent_found: std::sync::Arc::default(),
            naming: Default::default(),
        }
    }

    /// Keeps a name being typed (Enter, another press, leaving).
    fn commit_name(&mut self) {
        if self.naming.active() && self.naming.commit(&self.field, &self.store, "start-pins.json") {
            self.reload_tiles();
        }
    }

    /// Reads the recent documents on a worker and wakes the window with them.
    fn read_recent(&mut self) {
        let (slot, window, data) = (std::sync::Arc::clone(&self.recent_found), self.window, self.store.data_dir().to_path_buf());
        let spawned = std::thread::Builder::new().name("start-recent".into()).spawn(move || {
            let _com = otb_gfx::ComApartment::sta();
            let found = otb_shell::recent::read(RECENT_SHOWN, &data);
            if let Ok(mut slot) = slot.lock() {
                *slot = Some(found);
            }
            // SAFETY: a stale window only makes the post fail.
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(HWND(window as *mut _)), windows::Win32::UI::WindowsAndMessaging::WM_NULL, Default::default(), Default::default()) };
        });
        if spawned.is_err() {
            tracing::warn!("no worker for the recent items");
        }
    }

    /// A recent document's row (`DrawRecent`): its icon at 30 in a 58 column, the name and "최근 열람 · M월 d일  H:mm".
    fn draw_recent(&mut self, p: &mut Painter<'_, '_>, index: usize, button: Rect) -> WinResult<()> {
        let Some(item) = self.recent.get(index).cloned() else { return Ok(()) };
        let (ink, soft) = (p.ink(), p.muted());
        let inner = Rect::from_ltrb(button.left + 9.0, button.top + 9.0, button.right - 9.0, button.bottom - 9.0);
        let cy = (inner.top + inner.bottom) / 2.0;
        let path = item.path.to_string_lossy().into_owned();
        let source = path.clone();
        if let Some(icon) = self.icons.bitmap_for(&p.dc, &path, move || source, (30.0 * p.scale()).round() as u32) {
            p.bitmap(&icon, Rect::from_ltrb(inner.left, cy - 15.0, inner.left + 30.0, cy + 15.0));
        }
        let text_left = inner.left + 58.0;
        p.label(&item.name, 12.0, 400, TextAlign::Leading, Rect::from_ltrb(text_left, cy - 17.0, inner.right, cy + 1.0), ink)?;
        p.label(&opened_at(item.when), 10.0, 400, TextAlign::Leading, Rect::from_ltrb(text_left, cy + 1.0, inner.right, cy + 16.0), soft)
    }

    /// The pins as stored now (after a menu changed them); an open folder that is gone closes.
    fn reload_tiles(&mut self) {
        self.tiles = self.store.load_typed::<Vec<StartNode>>("start-pins.json").ok().flatten().unwrap_or_default();
        if self.folder.as_ref().is_some_and(|key| !self.tiles.iter().any(|t| &t.key == key)) {
            self.folder = None;
        }
    }

    pub fn take_requests(&mut self) -> Vec<StartRequest> {
        std::mem::take(&mut self.requests)
    }

    /// How many tiles it shows at the top level (previews).
    pub fn count(&self) -> usize {
        self.tiles.len()
    }

    /// The tiles shown now: the open folder's, else the top level.
    fn current(&self) -> &[StartNode] {
        if let Some(key) = &self.folder
            && let Some(folder) = self.tiles.iter().find(|t| &t.key == key)
        {
            return folder.children.as_deref().unwrap_or_default();
        }
        &self.tiles
    }

    fn name_of(&self, node: &StartNode) -> String {
        if node.is_folder() {
            return node.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| otb_i18n::t("폴더"));
        }
        node.app_id.as_ref().and_then(|id| self.names.get(id)).cloned().or_else(|| node.name.clone()).unwrap_or_default()
    }

    fn icon(&mut self, p: &mut Painter<'_, '_>, node: &StartNode, rect: Rect) {
        let pixels = (rect.width() * p.scale()).round() as u32;
        let file = tile_file(node);
        if let Some(bitmap) = self.icons.bitmap_for(&p.dc, &node.key, || file.clone(), pixels) {
            p.bitmap(&bitmap, rect);
        }
    }

    /// A folder's face (`DrawFolderIcon`): a faint squircle with its first four apps (nine for a category).
    fn folder_icon(&mut self, p: &mut Painter<'_, '_>, node: &StartNode, rect: Rect) -> WinResult<()> {
        p.fill(rect, rect.width() * 0.3, otb_theme::wash_color(p.look, 0x32 as f32 / 255.0))?;
        let category = node.key.starts_with("folder:auto:");
        let columns = if category { 3 } else { 2 };
        let size = rect.width();
        let inner = size * if category { 0.84 } else { 0.8 };
        let cell = inner / columns as f32;
        let small = size * if category { 0.25 } else { 0.325 };
        let (left, top) = (rect.left + (size - inner) / 2.0, rect.top + (size - inner) / 2.0);
        let children: Vec<StartNode> = node.children.iter().flatten().take(columns * columns).cloned().collect();
        for (i, child) in children.iter().enumerate() {
            let cx = left + (i % columns) as f32 * cell + cell / 2.0;
            let cy = top + (i / columns) as f32 * cell + cell / 2.0;
            self.icon(p, child, Rect::from_ltrb(cx - small / 2.0, cy - small / 2.0, cx + small / 2.0, cy + small / 2.0));
        }
        Ok(())
    }

    /// The search field (`LauncherField`): a 44-high pill with the search glyph and the field's words.
    fn draw_field(&mut self, p: &mut Painter<'_, '_>, field: Rect) -> WinResult<()> {
        let focused = self.field.borrow().focused();
        p.fill(field, 22.0, otb_theme::wash_color(p.look, 0x20 as f32 / 255.0))?;
        let line = if focused { Color::new(0x8D as f32 / 255.0, 0xB7 as f32 / 255.0, 1.0, 1.0) } else { Color::new(0x7F as f32 / 255.0, 0x8B as f32 / 255.0, 0x9B as f32 / 255.0, 0x50 as f32 / 255.0) };
        p.outline(Rect::from_ltrb(field.left + 0.5, field.top + 0.5, field.right - 0.5, field.bottom - 0.5), 21.5, 1.0, line)?;
        let ink = p.ink();
        p.named("search", Point::new(field.left + 27.0, (field.top + field.bottom) / 2.0), 18.0, ink, None)?;
        let words = Rect::from_ltrb(field.left + 46.0, field.top, field.right - 40.0, field.bottom);
        let muted = p.muted();
        if self.naming.active() {
            crate::folder_name::FolderName::draw_placeholder(p, words, muted)?;
        } else {
            p.text_field(&mut self.field.borrow_mut(), words, 14.0, ink, &otb_i18n::t("앱, 설정 및 파일 검색"), muted)?;
        }
        p.spot(SEARCH, field);
        Ok(())
    }

    fn draw_tile(&mut self, p: &mut Painter<'_, '_>, node: &StartNode, button: Rect) -> WinResult<()> {
        let cx = (button.left + button.right) / 2.0;
        let icon = Rect::from_ltrb(cx - 20.0, button.top + 7.0, cx + 20.0, button.top + 47.0);
        if node.is_folder() {
            self.folder_icon(p, node, icon)?;
        } else {
            self.icon(p, node, icon);
        }
        let ink = p.ink();
        p.paragraph(&self.name_of(node), 11.0, 400, TextAlign::Center, Rect::from_ltrb(button.left + 4.0, icon.bottom + 7.0, button.right - 4.0, icon.bottom + 37.0), ink)
    }
}

impl PanelContent for Start {
    fn bind(&mut self, window: HWND) {
        self.window = window.0 as isize;
        self.icons.set_wake(window);
    }

    fn text_field(&self) -> Option<Rc<RefCell<TextField>>> {
        Some(Rc::clone(&self.field))
    }

    /// What is typed goes to the search window (as soon as it is no longer being composed).
    fn text_changed(&mut self) {
        if self.naming.active() {
            return;
        }
        let mut field = self.field.borrow_mut();
        if !field.composing() && !field.committed().is_empty() {
            let text = field.committed().to_owned();
            field.clear(now_ms());
            drop(field);
            self.requests.push(StartRequest::Search(text));
            self.close = true;
        }
    }

    fn load(&mut self) {
        self.reload_tiles();
        let catalog: Vec<otb_storage::CatalogApp> = self.store.load_typed("apps.json").ok().flatten().unwrap_or_default();
        self.names = catalog.into_iter().map(|a| (a.app_id, a.name)).collect();
        (self.folder, self.page, self.close) = (None, 0, false);
        let window = HWND(self.window as *mut _);
        otb_widgets::text_field_host::set_focus(&mut self.field.borrow_mut(), window, true, now_ms());
        self.field.borrow_mut().clear(now_ms());
        self.blink_at = Some(Instant::now() + std::time::Duration::from_millis(u64::from(TextField::blink_milliseconds())));
        self.read_recent();
    }

    fn key(&mut self, vk: u16) -> bool {
        if self.naming.active() && vk == windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN.0 {
            self.commit_name();
            return true;
        }
        false
    }

    fn left(&mut self) {
        self.commit_name();
        let window = HWND(self.window as *mut _);
        otb_widgets::text_field_host::set_focus(&mut self.field.borrow_mut(), window, false, now_ms());
        self.blink_at = None;
    }

    fn released(&mut self) {
        self.icons = otb_dock::paint::DockIcons::with_capacity(160);
        self.icons.set_wake(HWND(self.window as *mut _));
    }

    fn poll(&mut self) -> bool {
        let found = self.recent_found.lock().ok().and_then(|mut slot| slot.take());
        let fresh = found.is_some();
        if let Some(found) = found {
            self.recent = found;
        }
        self.icons.take_arrived() | fresh
    }

    fn preferred(&self) -> (f32, f32) {
        // `PreferredHomeHeight`: the content's height with room for four rows of recent items (an open folder keeps
        // the home's).
        let list = &self.tiles;
        let shown = list.len().min(PER_PAGE);
        let rows = shown.div_ceil(COLUMNS) as f32;
        let mut body = HEADING + GRID_GAP + rows * TILE_HEIGHT + if list.len() > PER_PAGE { PAGINATION } else { 0.0 };
        body += RECENT_HEADING_TOP + HEADING + RECENT_HEADING_GAP + 4.0 * (56.0 + 3.0) + 3.0;
        let height = MIN_HEIGHT.max((TOP + SEARCH_HEIGHT + SEARCH_GAP + body + FOOTER_GAP + FOOTER_HEIGHT + BOTTOM_MARGIN).ceil());
        (WIDTH - PHONE_WIDTH, height)
    }

    /// The caret's blink.
    fn due(&self) -> Option<Instant> {
        self.blink_at
    }

    fn time_changed(&mut self) -> bool {
        self.blink_at = self.blink_at.map(|_| Instant::now() + std::time::Duration::from_millis(u64::from(TextField::blink_milliseconds())));
        true
    }

    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let right = p.width - LEFT;
        let (ink, soft) = (p.ink(), p.muted());
        self.draw_field(p, Rect::from_ltrb(LEFT, TOP, right, TOP + SEARCH_HEIGHT))?;
        let mut y = TOP + SEARCH_HEIGHT + SEARCH_GAP;
        if let Some(key) = self.folder.clone() {
            let back = Rect::from_ltrb(LEFT, y, LEFT + 40.0, y + 40.0);
            p.press(FOLDER_BACK, back, |p| p.named("back", Point::new(LEFT + 20.0, y + 20.0), 20.0, ink, None))?;
            let name = self.tiles.iter().find(|t| t.key == key).map(|t| self.name_of(t)).unwrap_or_default();
            let heading = Rect::from_ltrb(LEFT + 46.0, y, right, y + 40.0);
            if self.naming.active() {
                let soft = p.muted();
                self.naming.draw(p, &self.field, heading, ink, soft)?;
            } else {
                p.press(FOLDER_NAME, heading, |p| p.label(&name, 16.0, 600, TextAlign::Leading, heading, ink))?;
            }
            y += 40.0;
        } else {
            p.label(&otb_i18n::t("고정됨"), 16.0, 600, TextAlign::Leading, Rect::from_ltrb(LEFT + 8.0, y, right - 8.0, y + HEADING), ink)?;
            let all = otb_i18n::t("모든 앱  ›");
            let pill = p.text_width(&all, 13.0, 400) + 24.0;
            let action = Rect::from_ltrb(right - 8.0 - pill, y + 1.5, right - 8.0, y + 32.5);
            p.press(ALL_APPS, action, |p| {
                p.card(action, 15.5)?;
                p.label(&all, 13.0, 400, TextAlign::Center, action, ink)
            })?;
            y += HEADING;
        }
        y += GRID_GAP;
        let cell = (right - LEFT) / COLUMNS as f32;
        let list: Vec<StartNode> = self.current().to_vec();
        let first = self.page * PER_PAGE;
        for (i, node) in list.iter().enumerate().skip(first).take(PER_PAGE) {
            let slot = i - first;
            let x = LEFT + (slot % COLUMNS) as f32 * cell;
            let top = y + (slot / COLUMNS) as f32 * TILE_HEIGHT;
            let button = Rect::from_ltrb(x + 1.0, top + 1.0, x + cell - 1.0, top + TILE_HEIGHT - 1.0);
            p.press(TILES + i as i32, button, |p| self.draw_tile(p, node, button))?;
        }
        if list.is_empty() {
            p.paragraph(&otb_i18n::t("앱을 우클릭해 시작 화면에 고정해 보세요."), 12.0, 400, TextAlign::Leading, Rect::from_ltrb(LEFT, y, right, y + 40.0), soft)?;
        }
        let shown = list.len().saturating_sub(first).min(PER_PAGE);
        y += shown.div_ceil(COLUMNS) as f32 * TILE_HEIGHT;
        if list.len() > PER_PAGE {
            let pages = list.len().div_ceil(PER_PAGE);
            p.label(&format!("{} / {pages}", self.page + 1), 11.0, 400, TextAlign::Center, Rect::from_ltrb(LEFT, y, right, y + PAGINATION), soft)?;
            y += PAGINATION;
        }
        if self.folder.is_none() {
            y += RECENT_HEADING_TOP;
            p.label(&otb_i18n::t("최근 항목"), 16.0, 600, TextAlign::Leading, Rect::from_ltrb(LEFT + 8.0, y, right - 8.0, y + HEADING), ink)?;
            y += HEADING + RECENT_HEADING_GAP;
            if self.recent.is_empty() {
                p.paragraph(&otb_i18n::t("Windows에서 기록한 최근 항목이 여기에 표시됩니다."), 12.0, 400, TextAlign::Leading, Rect::from_ltrb(LEFT + 9.0, y + 12.0, right - 9.0, y + 40.0), soft)?;
            }
            let half = (right - LEFT) / 2.0;
            for i in 0..self.recent.len().min(RECENT_SHOWN) {
                let (x, top) = (LEFT + (i % 2) as f32 * half, y + (i / 2) as f32 * RECENT_ROW);
                let button = Rect::from_ltrb(x + 1.0, top + 1.0, x + half - 1.0, top + RECENT_ROW - 1.0);
                p.press(RECENT + i as i32, button, |p| self.draw_recent(p, i, button))?;
            }
        }
        let footer = p.height - BOTTOM_MARGIN - FOOTER_HEIGHT;
        let user = Rect::from_ltrb(LEFT, footer, LEFT + 44.0, footer + FOOTER_HEIGHT);
        p.press(USER, user, |p| p.named("user", Point::new(LEFT + 22.0, footer + FOOTER_HEIGHT / 2.0), 20.0, ink, None))?;
        for (i, glyph) in ["folder", "phone", "home", "power"].into_iter().enumerate() {
            let x = right - 160.0 + i as f32 * 40.0;
            let tool = Rect::from_ltrb(x, footer + 6.0, x + 40.0, footer + 46.0);
            p.press(TOOLS + i as i32, tool, |p| p.named(glyph, Point::new(x + 20.0, footer + FOOTER_HEIGHT / 2.0), 20.0, ink, None))?;
        }
        Ok(())
    }

    fn wheel(&mut self, delta: i16, _at: Point) -> bool {
        let pages = self.current().len().div_ceil(PER_PAGE).max(1);
        let next = if delta < 0 { (self.page + 1).min(pages - 1) } else { self.page.saturating_sub(1) };
        let moved = next != self.page;
        self.page = next;
        moved
    }

    fn back(&mut self) -> bool {
        if self.naming.active() {
            self.naming.cancel(&self.field);
            return true;
        }
        if self.folder.take().is_some() {
            self.page = 0;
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
                    let name = self.tiles.iter().find(|t| t.key == key).map(|t| self.name_of(t)).unwrap_or_default();
                    self.naming.begin(&self.field, self.window, &key, &name);
                }
            }
            SEARCH => {
                self.requests.push(StartRequest::Search(String::new()));
                self.close = true;
            }
            ALL_APPS => {
                self.requests.push(StartRequest::AllApps);
                self.close = true;
            }
            FOLDER_BACK => {
                self.folder = None;
                self.page = 0;
            }
            USER | TOOLS => {
                let folder = if id == USER { windows::Win32::UI::Shell::FOLDERID_Profile } else { windows::Win32::UI::Shell::FOLDERID_Documents };
                open(&known_folder(&folder).unwrap_or_default());
                self.close = true;
            }
            _ if id == TOOLS + 1 => {
                open("ms-settings:mobile-devices-addphone-direct");
                self.close = true;
            }
            _ if id == TOOLS + 2 => {
                self.requests.push(StartRequest::Settings);
                self.close = true;
            }
            _ if id == TOOLS + 3 => self.ask = Some(Ask::Power(cursor())),
            _ if (RECENT..RECENT + RECENT_SHOWN as i32).contains(&id) => {
                if let Some(item) = self.recent.get((id - RECENT) as usize) {
                    open(&item.path.to_string_lossy());
                    self.close = true;
                }
            }
            TILES.. => {
                let Some(node) = self.current().get((id - TILES) as usize).cloned() else { return };
                if node.is_folder() {
                    (self.folder, self.page) = (Some(node.key.clone()), 0);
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

    /// A right click on a tile: its menu (`Context`).
    fn context(&mut self, id: i32) {
        if id >= TILES && ((id - TILES) as usize) < self.current().len() {
            self.ask = Some(Ask::Tile((id - TILES) as usize, cursor()));
        }
    }

    fn take_menu(&mut self) -> Option<(Vec<otb_widgets::glass_menu::GlassMenuItem>, windows::Win32::Foundation::POINT)> {
        use otb_widgets::glass_menu::GlassMenuItem;
        match self.ask.take()? {
            // The C# power menu: lock, sleep, shut down, restart.
            Ask::Power(at) => {
                self.power_menu = true;
                let item = |id, text: &str, glyph| GlassMenuItem { glyph: Some(glyph), ..GlassMenuItem::action(id, otb_i18n::t(text)) };
                Some((vec![item(POWER_LOCK, "잠금", "lock"), item(POWER_SLEEP, "절전", "moon"), item(POWER_SHUT_DOWN, "전원 끄기", "power"), item(POWER_RESTART, "다시 시작", "rotation")], at))
            }
            Ask::Tile(index, at) => {
                let node = self.current().get(index)?.clone();
                let names = &self.names;
                let name = |n: &StartNode| n.app_id.as_ref().and_then(|id| names.get(id)).cloned().or_else(|| n.name.clone()).unwrap_or_default();
                let place = crate::tile_menu::TilePlace { file: "start-pins.json", top: &self.tiles, open_folder: self.folder.as_deref(), drawer: false, hidden: &|_| false, name: &name };
                let (items, menu) = crate::tile_menu::TileMenu::build(&self.store, &place, &node);
                self.tile_menu = Some(menu);
                Some((items, at))
            }
        }
    }

    fn menu_chosen(&mut self, id: i32) {
        if std::mem::take(&mut self.power_menu) {
            use crate::system_actions::{PowerAction, run};
            let action = match id {
                POWER_LOCK => PowerAction::Lock,
                POWER_SLEEP => PowerAction::Sleep,
                POWER_SHUT_DOWN => PowerAction::ShutDown,
                POWER_RESTART => PowerAction::Restart,
                _ => return,
            };
            self.close = true;
            run(action);
            return;
        }
        let Some(menu) = self.tile_menu.take() else { return };
        match menu.apply(&self.store, id) {
            crate::tile_menu::TileChange::None => {}
            // The folder opens with its name ready to type (`EditName`).
            crate::tile_menu::TileChange::Rename(folder) => {
                self.reload_tiles();
                (self.folder, self.page) = (Some(folder.clone()), 0);
                let name = self.tiles.iter().find(|t| t.key == folder).map(|t| self.name_of(t)).unwrap_or_default();
                self.naming.begin(&self.field, self.window, &folder, &name);
            }
            _ => self.reload_tiles(),
        }
    }
}

/// "최근 열람 · M월 d일  H:mm" in local time.
fn opened_at(when: std::time::SystemTime) -> String {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let ticks = when.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() / 100) as u64 + 116_444_736_000_000_000;
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: conversions between locals.
    unsafe {
        if FileTimeToSystemTime(&file, &mut utc).is_err() || SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_err() {
            return otb_i18n::t("최근 열람");
        }
    }
    format!("{} · {}  {}:{:02}", otb_i18n::t("최근 열람"), otb_shell::i18n::format_date(&local, "M월 d일"), local.wHour, local.wMinute)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_start_their_app_and_folders_name_themselves() {
        let packaged = StartNode { key: "a".into(), app_id: Some("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into()), ..Default::default() };
        assert_eq!(tile_file(&packaged), "shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App");
        let program = StartNode { key: "b".into(), app_id: Some("C:\\x\\y.exe".into()), target: Some("C:\\link.lnk".into()), ..Default::default() };
        assert_eq!(tile_file(&program), "C:\\link.lnk", "a path-like id starts its target");
        let mut start = Start::new(DataStore::from_env());
        let folder = StartNode { key: "folder:1".into(), children: Some(vec![packaged.clone()]), ..Default::default() };
        assert_eq!(start.name_of(&folder), otb_i18n::t("폴더"));
        start.tiles = vec![folder, packaged];
        start.pressed(TILES);
        assert_eq!(start.folder.as_deref(), Some("folder:1"), "a folder opens in place");
        assert_eq!(start.current().len(), 1);
        assert!(start.back() && start.folder.is_none(), "Escape goes back out of it first");
    }
}

