//! The search window (`native/src/launcher/SearchPanel.cpp`, the C# SearchWindow, non-Dex): "검색" with "앱 화면" and
//! close at the top, the question field at the bottom, and between them cards: with no question the recommended apps,
//! recent searches and topic settings; with one the matching apps, settings and controls, files (Windows' index, a
//! walk of the user's folders when it finds nothing; on a thread 260 ms after the typing stops) and the web. Arrow
//! keys move between results and Enter opens one; what was opened goes into the recent searches.
//!
//! Matching reuses `otb-search` (folded once per catalog). The cards are laid out in one pass (C++ inserted each
//! card's face at the front of the list, quadratic in the results). ponytail: the pictures card's thumbnails (pictures
//! show as files), the scroll bar, the Fluid arrival and the file icons come later.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use otb_core::{Color, Point, Rect};
use otb_search::catalog::{Catalog, CatalogApp, RecentAppUse};
use otb_search::history::SearchHistory;
use otb_search::index::FoundFile;
use otb_search::settings_catalog::{SearchSettingAction, SearchSettingSpec};
use otb_storage::DataStore;
use otb_widgets::TextField;
use otb_widgets::text::TextAlign;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_NULL};
use windows::core::Result as WinResult;

use crate::panel::{Painter, PanelContent, now_ms};

pub const RADIUS: f32 = 32.0;
const LEFT: f32 = 24.0;
const TOP: f32 = 20.0;
const BOTTOM: f32 = 16.0;
const HEADER: f32 = 36.0;
const HEADER_GAP: f32 = 12.0;
const FIELD_HEIGHT: f32 = 44.0;
const FIELD_GAP: f32 = 10.0;
const CARD_RADIUS: f32 = 28.0;
const PAD: f32 = 16.0;
const CARD_GAP: f32 = 12.0;
const TITLE_GAP: f32 = 16.0;

const APP_SCREEN: i32 = 10;
const CLOSE: i32 = 11;
const FIELD: i32 = 12;
const CLEAR_FIELD: i32 = 13;
const CLEAR_HISTORY: i32 = 14;
const APP_IDS: i32 = 2000;
const SETTING_IDS: i32 = 3000;
const RECENT_IDS: i32 = 4000;
const RECENT_REMOVE_IDS: i32 = 5000;
const WEB_ID: i32 = 6000;
const FILE_IDS: i32 = 7000;

/// What the search window asks of its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchRequest {
    /// "앱 화면": the app drawer takes its place.
    AppScreen,
    /// A setting that is One TaskBar's own.
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Title,
    App(usize),
    Setting(usize),
    Recent(usize),
    RecentRemove(usize),
    ClearRecent,
    Web,
    File(usize),
    Text(f32),
    Separator,
}

/// One thing in the cards, in content coordinates (before scrolling).
#[derive(Debug, Clone)]
struct Item {
    kind: Kind,
    id: i32,
    rect: Rect,
    text: String,
    detail: String,
}

/// Files found for a question, handed back from the search thread.
type FileResult = Arc<parking_lot::Mutex<Option<(u64, Vec<FoundFile>)>>>;

pub struct Search {
    store: DataStore,
    window: isize,
    field: Rc<RefCell<TextField>>,
    catalog: Catalog,
    recent: Vec<RecentAppUse>,
    history: SearchHistory,
    query: String,
    apps: Vec<CatalogApp>,
    settings: Vec<&'static SearchSettingSpec>,
    files: Vec<FoundFile>,
    files_ready: bool,
    /// The question whose files are being looked for (a newer one cancels it), its turn and the thread's answer.
    file_turn: u64,
    file_cancel: Option<Arc<AtomicBool>>,
    file_due: Option<Instant>,
    file_result: FileResult,
    cards: Vec<Rect>,
    items: Vec<Item>,
    navigation: Vec<i32>,
    selected: Option<i32>,
    content_height: f32,
    scroll: f32,
    view_height: f32,
    icons: otb_dock::paint::DockIcons,
    requests: Vec<SearchRequest>,
    close: bool,
    blink_at: Option<Instant>,
}

fn open(target: &str, parameters: Option<&str>) {
    if target.is_empty() {
        return;
    }
    let target = windows::core::HSTRING::from(target);
    let parameters = parameters.map(windows::core::HSTRING::from);
    // SAFETY: opens a file, page or program with the shell; the strings outlive the call.
    unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(
            None,
            windows::core::w!("open"),
            &target,
            parameters.as_ref().map_or(windows::core::PCWSTR::null(), |p| windows::core::PCWSTR(p.as_ptr())),
            None,
            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        )
    };
}

impl Search {
    pub fn new(store: DataStore) -> Self {
        Self {
            store,
            window: 0,
            field: Rc::new(RefCell::new(TextField::new(120))),
            catalog: Catalog::default(),
            recent: Vec::new(),
            history: SearchHistory::new(),
            query: String::new(),
            apps: Vec::new(),
            settings: Vec::new(),
            files: Vec::new(),
            files_ready: false,
            file_turn: 0,
            file_cancel: None,
            file_due: None,
            file_result: FileResult::default(),
            cards: Vec::new(),
            items: Vec::new(),
            navigation: Vec::new(),
            selected: None,
            content_height: 0.0,
            scroll: 0.0,
            view_height: 0.0,
            icons: otb_dock::paint::DockIcons::with_capacity(96),
            requests: Vec::new(),
            close: false,
            blink_at: None,
        }
    }

    pub fn take_requests(&mut self) -> Vec<SearchRequest> {
        std::mem::take(&mut self.requests)
    }

    /// The question to open with (from Start or all apps), typed into the field.
    pub fn set_query(&mut self, text: &str) {
        self.field.borrow_mut().set_text(text, now_ms());
        self.rebuild();
    }

    /// The apps shown now (previews).
    pub fn app_count(&self) -> usize {
        self.apps.len()
    }

    fn save_history(&self) {
        let _ = self.store.save_json("search-history.json", self.history.items());
    }

    /// The question changed (`Rebuild`): apps and settings at once, the files after a pause.
    fn rebuild(&mut self) {
        let shown = self.field.borrow().shown();
        let trimmed = shown.trim_matches([' ', '\t']).to_owned();
        let changed = trimmed != self.query;
        self.query = trimmed;
        self.selected = None;
        if self.query.is_empty() {
            self.apps = self.catalog.recommend(&self.recent, 12).into_iter().cloned().collect();
            self.settings = otb_search::settings_catalog::SEARCH_SETTINGS.iter().take(6).collect();
        } else {
            self.apps = self.catalog.match_apps(&self.query).into_iter().cloned().collect();
            self.settings = otb_search::settings_catalog::match_settings(&self.query, 40);
        }
        if changed {
            self.files.clear();
            self.files_ready = false;
            if let Some(cancel) = self.file_cancel.take() {
                cancel.store(true, Ordering::Release);
            }
            self.file_turn += 1;
            self.file_due = (!self.query.is_empty()).then(|| Instant::now() + Duration::from_millis(260));
            self.scroll = 0.0;
        }
    }

    /// The files of the question on a thread of its own (`FindFiles`); a newer question cancels it.
    fn start_file_search(&mut self) {
        self.file_due = None;
        if self.query.is_empty() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.file_cancel = Some(Arc::clone(&cancel));
        let (turn, text, out, target) = (self.file_turn, self.query.clone(), Arc::clone(&self.file_result), self.window);
        let _ = std::thread::Builder::new().name("otb-file-search".into()).spawn(move || {
            let home = std::env::var("USERPROFILE").unwrap_or_default();
            let roots: Vec<std::path::PathBuf> = ["Desktop", "Documents", "Downloads", "Pictures", "Videos", "Music"].iter().map(|f| std::path::Path::new(&home).join(f)).collect();
            let found = otb_search::index::find_files(&otb_shell::search_impl::Win32WindowsIndex, &otb_shell::search_impl::Win32FileWalker, &text, &home, &roots, &cancel);
            if cancel.load(Ordering::Acquire) {
                return;
            }
            *out.lock() = Some((turn, found));
            // SAFETY: a stale window only makes the post fail.
            let _ = unsafe { PostMessageW(Some(HWND(target as *mut _)), WM_NULL, WPARAM(0), LPARAM(0)) };
        });
    }

    /// The cards (`LayoutCards`), one pass: each card's box and the things inside it.
    fn layout(&mut self, p: &mut Painter<'_, '_>, width: f32) {
        self.cards.clear();
        self.items.clear();
        self.navigation.clear();
        let inner = width - PAD * 2.0;
        let title_h = 22.0;
        let mut y = 0.0;
        let mut card = |s: &mut Self, p: &mut Painter<'_, '_>, title: String, body: &mut dyn FnMut(&mut Self, &mut Painter<'_, '_>, f32) -> f32| {
            let top = y;
            s.items.push(Item { kind: Kind::Title, id: 0, rect: Rect::from_ltrb(PAD, top + PAD, width - PAD, top + PAD + title_h), text: title, detail: String::new() });
            let bottom = body(s, p, top + PAD + title_h + TITLE_GAP) + PAD;
            s.cards.push(Rect::from_ltrb(0.0, top, width, bottom));
            y = bottom + CARD_GAP;
        };
        if !self.apps.is_empty() {
            let title = otb_i18n::t(if self.query.is_empty() { "추천 앱" } else { "검색된 앱" });
            card(self, p, title, &mut |s, _p, top| {
                let across = ((inner / 98.0) as usize).max(1);
                for i in 0..s.apps.len() {
                    let (x, cy) = (PAD + (i % across) as f32 * 98.0 + 2.0, top + (i / across) as f32 * 106.0 + 2.0);
                    s.items.push(Item { kind: Kind::App(i), id: APP_IDS + i as i32, rect: Rect::from_ltrb(x, cy, x + 94.0, cy + 102.0), text: s.apps[i].name.clone(), detail: String::new() });
                    s.navigation.push(APP_IDS + i as i32);
                }
                top + s.apps.len().div_ceil(across) as f32 * 106.0
            });
        }
        if self.query.is_empty() {
            card(self, p, otb_i18n::t("최근 검색"), &mut |s, p, top| {
                let entries: Vec<String> = s.history.items().to_vec();
                if entries.is_empty() {
                    s.items.push(Item { kind: Kind::Text(12.0), id: 0, rect: Rect::from_ltrb(PAD, top, width - PAD, top + 18.0), text: otb_i18n::t("검색 결과를 열면 여기에 최근 검색이 표시됩니다"), detail: String::new() });
                    return top + 18.0;
                }
                let word = otb_i18n::t("모두 삭제");
                let action = p.text_width(&word, 13.0, 400) + 16.0 + 1.3;
                let head = top - TITLE_GAP - title_h;
                s.items.push(Item { kind: Kind::ClearRecent, id: CLEAR_HISTORY, rect: Rect::from_ltrb(width - PAD - action, head, width - PAD, head + 22.0), text: word, detail: String::new() });
                let (mut x, mut row) = (PAD, top);
                for (i, text) in entries.iter().enumerate() {
                    let label = 260.0f32.min(p.text_width(text, 13.0, 400) + 16.0);
                    let chip = label + 24.0 + 5.0;
                    if x + chip > width - PAD && x > PAD {
                        x = PAD;
                        row += 42.0;
                    }
                    s.items.push(Item { kind: Kind::Recent(i), id: RECENT_IDS + i as i32, rect: Rect::from_ltrb(x, row, x + chip, row + 34.0), text: text.clone(), detail: String::new() });
                    s.items.push(Item { kind: Kind::RecentRemove(i), id: RECENT_REMOVE_IDS + i as i32, rect: Rect::from_ltrb(x + label, row + 5.0, x + label + 24.0, row + 29.0), text: String::new(), detail: String::new() });
                    s.navigation.push(RECENT_IDS + i as i32);
                    x += chip + 8.0;
                }
                row + 34.0 + 8.0
            });
        }
        if !self.settings.is_empty() {
            let title = otb_i18n::t(if self.query.is_empty() { "주제별 설정" } else { "설정 및 제어판" });
            card(self, p, title, &mut |s, p, top| {
                let (mut x, mut row) = (PAD, top);
                for i in 0..s.settings.len() {
                    let name = otb_i18n::t(s.settings[i].name);
                    let chip = 13.0 + 18.0 + 7.0 + p.text_width(&name, 13.0, 400) + 13.0;
                    if x + chip > width - PAD && x > PAD {
                        x = PAD;
                        row += 36.0 + 7.0;
                    }
                    s.items.push(Item { kind: Kind::Setting(i), id: SETTING_IDS + i as i32, rect: Rect::from_ltrb(x, row, x + chip, row + 36.0), text: name, detail: String::new() });
                    s.navigation.push(SETTING_IDS + i as i32);
                    x += chip + 8.0;
                }
                row + 36.0 + 7.0
            });
        }
        if !self.query.is_empty() {
            card(self, p, otb_i18n::t("내 파일"), &mut |s, _p, top| {
                if !s.files_ready {
                    s.items.push(Item { kind: Kind::Text(12.0), id: 0, rect: Rect::from_ltrb(PAD, top, width - PAD, top + 18.0), text: otb_i18n::t("파일과 사진을 찾고 있습니다…"), detail: String::new() });
                    return top + 18.0;
                }
                if s.files.is_empty() {
                    s.items.push(Item { kind: Kind::Text(13.0), id: 0, rect: Rect::from_ltrb(PAD, top, width - PAD, top + 18.0), text: otb_i18n::t("일치하는 파일이 없습니다"), detail: String::new() });
                    return top + 18.0;
                }
                let mut row = top;
                for (i, file) in s.files.iter().enumerate() {
                    let folder = file.path.rsplit_once('\\').map_or(String::new(), |(f, _)| f.to_owned());
                    s.items.push(Item { kind: Kind::File(i), id: FILE_IDS + i as i32, rect: Rect::from_ltrb(PAD, row + 2.0, width - PAD, row + 54.0), text: file.name.clone(), detail: folder });
                    s.navigation.push(FILE_IDS + i as i32);
                    row += 56.0;
                    s.items.push(Item { kind: Kind::Separator, id: 0, rect: Rect::from_ltrb(PAD, row, width - PAD, row + 0.5), text: String::new(), detail: String::new() });
                    row += 0.5;
                }
                row
            });
            card(self, p, otb_i18n::t("웹"), &mut |s, _p, top| {
                let text = if otb_search::url::looks_like_site(&s.query) { otb_i18n::t(&format!("{} 열기", s.query)) } else { otb_i18n::t(&format!("웹에서 {} 검색", s.query)) };
                s.items.push(Item { kind: Kind::Web, id: WEB_ID, rect: Rect::from_ltrb(PAD, top, width - PAD, top + 41.0), text, detail: String::new() });
                s.navigation.push(WEB_ID);
                top + 41.0
            });
        }
        self.content_height = y;
    }

    /// Opens a result (`OpenResult`): what was opened goes into the recent searches.
    fn open_result(&mut self, id: i32) {
        let launch = |s: &mut Self, fallback: &str| {
            let entry = if s.query.is_empty() { fallback.to_owned() } else { s.query.clone() };
            s.history.add(&entry);
            s.save_history();
            s.close = true;
        };
        match id {
            APP_IDS..SETTING_IDS => {
                let Some(app) = self.apps.get((id - APP_IDS) as usize).cloned() else { return };
                let file = if app.app_id.contains('\\') { app.app_id.clone() } else { format!("shell:AppsFolder\\{}", app.app_id) };
                launch(self, &app.name);
                otb_dock::actions::launch(file, false);
            }
            SETTING_IDS..RECENT_IDS => {
                let Some(setting) = self.settings.get((id - SETTING_IDS) as usize).copied() else { return };
                launch(self, setting.name);
                match setting.action {
                    SearchSettingAction::AppSettings => self.requests.push(SearchRequest::Settings),
                    SearchSettingAction::Uri(uri) => open(uri, None),
                    SearchSettingAction::ControlCommand { executable, arguments } => open(executable, (!arguments.is_empty()).then_some(arguments)),
                    SearchSettingAction::SystemMmc { msc_file } => open("mmc.exe", Some(msc_file)),
                }
            }
            RECENT_IDS..RECENT_REMOVE_IDS => {
                if let Some(text) = self.history.items().get((id - RECENT_IDS) as usize).cloned() {
                    self.set_query(&text);
                }
            }
            RECENT_REMOVE_IDS..WEB_ID => {
                if let Some(text) = self.history.items().get((id - RECENT_REMOVE_IDS) as usize).cloned() {
                    self.history.remove(&text);
                    self.save_history();
                }
            }
            WEB_ID => {
                let address = otb_search::url::web_address(&self.query);
                let query = self.query.clone();
                launch(self, &query);
                open(&address, None);
            }
            FILE_IDS.. => {
                let Some(file) = self.files.get((id - FILE_IDS) as usize).cloned() else { return };
                launch(self, &file.name);
                open(&file.path, None);
            }
            _ => {}
        }
    }

    /// Arrow keys between results (`Navigate`): left/right along the reading order, up/down to the nearest one in
    /// the row above or below.
    fn navigate(&mut self, vk: u16) -> bool {
        if self.navigation.is_empty() {
            return false;
        }
        let rect_of = |s: &Self, id: i32| s.items.iter().find(|i| i.id == id).map(|i| i.rect);
        let Some(current) = self.selected.filter(|s| self.navigation.contains(s)) else {
            self.selected = Some(self.navigation[0]);
            return true;
        };
        let at = self.navigation.iter().position(|i| *i == current).unwrap_or(0);
        let next = match vk {
            v if v == VK_RIGHT.0 => self.navigation.get(at + 1).copied(),
            v if v == VK_LEFT.0 => at.checked_sub(1).map(|i| self.navigation[i]),
            v if v == VK_DOWN.0 || v == VK_UP.0 => {
                let here = rect_of(self, current).unwrap_or(Rect::from_ltrb(0.0, 0.0, 0.0, 0.0));
                let down = v == VK_DOWN.0;
                self.navigation
                    .iter()
                    .filter_map(|id| rect_of(self, *id).map(|r| (*id, r)))
                    .filter(|(_, r)| if down { r.top > here.top + 1.0 } else { r.top < here.top - 1.0 })
                    .min_by(|a, b| {
                        let key = |r: &Rect| ((r.top - here.top).abs(), (r.left - here.left).abs());
                        key(&a.1).partial_cmp(&key(&b.1)).unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .map(|(id, _)| id)
            }
            _ => None,
        };
        if let Some(next) = next {
            self.selected = Some(next);
            // Kept in view.
            if let Some(r) = rect_of(self, next) {
                if r.top < self.scroll {
                    self.scroll = (r.top - 8.0).max(0.0);
                } else if r.bottom > self.scroll + self.view_height {
                    self.scroll = r.bottom - self.view_height + 8.0;
                }
            }
        }
        true
    }

    fn app_icon(&mut self, p: &mut Painter<'_, '_>, app: &CatalogApp, rect: Rect) {
        let pixels = (rect.width() * p.scale()).round() as u32;
        let file = if app.app_id.contains('\\') { app.app_id.clone() } else { format!("shell:AppsFolder\\{}", app.app_id) };
        if let Some(bitmap) = self.icons.bitmap_for(&p.dc, &app.app_id, || file, pixels) {
            p.bitmap(&bitmap, rect);
        }
    }
}

impl PanelContent for Search {
    fn bind(&mut self, window: HWND) {
        self.window = window.0 as isize;
        self.icons.set_wake(window);
    }

    fn text_field(&self) -> Option<Rc<RefCell<TextField>>> {
        Some(Rc::clone(&self.field))
    }

    fn text_changed(&mut self) {
        self.rebuild();
    }

    fn load(&mut self) {
        let apps = self.store.load_value("apps.json").ok().flatten().map(|v| v.to_string()).unwrap_or_default();
        self.catalog = Catalog::from_apps_json(&apps).unwrap_or_default();
        let recent = self.store.load_value("recent-apps.json").ok().flatten().map(|v| v.to_string()).unwrap_or_default();
        self.recent = Catalog::parse_recent_json(&recent).unwrap_or_default();
        let history = self.store.load_value("search-history.json").ok().flatten().map(|v| v.to_string()).unwrap_or_default();
        self.history = SearchHistory::from_json(&history).unwrap_or_default();
        let window = HWND(self.window as *mut _);
        otb_widgets::text_field_host::set_focus(&mut self.field.borrow_mut(), window, true, now_ms());
        self.field.borrow_mut().clear(now_ms());
        (self.query, self.scroll, self.close) = (String::from("\u{0}"), 0.0, false);
        self.rebuild();
        self.blink_at = Some(Instant::now() + Duration::from_millis(u64::from(TextField::blink_milliseconds())));
    }

    fn left(&mut self) {
        otb_widgets::text_field_host::set_focus(&mut self.field.borrow_mut(), HWND(self.window as *mut _), false, now_ms());
        if let Some(cancel) = self.file_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        (self.blink_at, self.file_due) = (None, None);
    }

    fn released(&mut self) {
        self.icons = otb_dock::paint::DockIcons::with_capacity(96);
        self.icons.set_wake(HWND(self.window as *mut _));
        // The catalog's folded copy goes too; it is read again at the next opening.
        self.catalog = Catalog::default();
    }

    fn poll(&mut self) -> bool {
        let mut changed = self.icons.take_arrived();
        if let Some((turn, found)) = self.file_result.lock().take()
            && turn == self.file_turn
        {
            (self.files, self.files_ready) = (found, true);
            changed = true;
        }
        changed
    }

    fn preferred(&self) -> (f32, f32) {
        (720.0, 680.0)
    }

    fn due(&self) -> Option<Instant> {
        [self.blink_at, self.file_due].into_iter().flatten().min()
    }

    fn time_changed(&mut self) -> bool {
        let now = Instant::now();
        if self.file_due.is_some_and(|t| now >= t) {
            self.start_file_search();
        }
        if self.blink_at.is_some_and(|t| now >= t) {
            self.blink_at = Some(now + Duration::from_millis(u64::from(TextField::blink_milliseconds())));
        }
        true
    }

    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let right = p.width - LEFT;
        let (head_left, head_right) = (LEFT + 4.0, right - 4.0);
        let (ink, soft) = (p.ink(), p.muted());
        p.label(&otb_i18n::t("검색"), 19.0, 600, TextAlign::Leading, Rect::from_ltrb(head_left, TOP, head_right, TOP + HEADER), ink)?;
        let close = Rect::from_ltrb(head_right - 40.0, TOP, head_right, TOP + HEADER);
        let wash = |p: &Painter<'_, '_>, a: u8| otb_theme::wash_color(p.look, f32::from(a) / 255.0);
        let close_face = wash(p, 0x1C);
        p.press(CLOSE, close, |p| {
            p.fill(close, 18.0, close_face)?;
            p.named("close", Point::new(close.left + 20.0, TOP + HEADER / 2.0), 19.0, ink, None)
        })?;
        let back = otb_i18n::t("앱 화면");
        let pill = p.text_width(&back, 13.0, 400) + 24.0;
        let screen = Rect::from_ltrb(head_right - 62.0 - pill, TOP, head_right - 62.0, TOP + HEADER);
        p.press(APP_SCREEN, screen, |p| {
            p.card(screen, HEADER / 2.0)?;
            p.label(&back, 13.0, 400, TextAlign::Center, screen, ink)
        })?;
        // The field, centred at the bottom.
        let field_w = 220.0f32.max(620.0f32.min(p.width - 76.0));
        let field_top = p.height - BOTTOM - FIELD_HEIGHT;
        let field = Rect::from_ltrb((p.width - field_w) / 2.0, field_top, (p.width + field_w) / 2.0, field_top + FIELD_HEIGHT);
        let focused = self.field.borrow().focused();
        p.fill(field, 22.0, wash(p, 0x20))?;
        let line = if focused { Color::new(0x8D as f32 / 255.0, 0xB7 as f32 / 255.0, 1.0, 1.0) } else { Color::new(0x7F as f32 / 255.0, 0x8B as f32 / 255.0, 0x9B as f32 / 255.0, 0x50 as f32 / 255.0) };
        p.outline(Rect::from_ltrb(field.left + 0.5, field.top + 0.5, field.right - 0.5, field.bottom - 0.5), 21.5, 1.0, line)?;
        p.named("search", Point::new(field.left + 27.0, field_top + FIELD_HEIGHT / 2.0), 18.0, ink, None)?;
        p.text_field(&mut self.field.borrow_mut(), Rect::from_ltrb(field.left + 46.0, field_top, field.right - 40.0, field_top + FIELD_HEIGHT), 14.0, ink, &otb_i18n::t("앱, 설정 및 파일 검색"), soft)?;
        p.spot(FIELD, field);
        if !self.field.borrow().shown().is_empty() {
            let clear = Rect::from_ltrb(field.right - 38.0, field_top + 9.0, field.right - 12.0, field_top + 35.0);
            p.press(CLEAR_FIELD, clear, |p| p.named("close", Point::new((clear.left + clear.right) / 2.0, field_top + FIELD_HEIGHT / 2.0), 15.0, ink, None))?;
        }
        // The cards, scrolled between the header and the field.
        let cards_w = 240.0f32.max(1000.0f32.min(p.width - 84.0));
        let (top, bottom) = (TOP + HEADER + HEADER_GAP, field_top - FIELD_GAP);
        self.layout(p, cards_w);
        self.view_height = bottom - top;
        self.scroll = self.scroll.clamp(0.0, (self.content_height - self.view_height).max(0.0));
        let left = (p.width - cards_w) / 2.0;
        let scroll = self.scroll;
        let at = |r: Rect| Rect::from_ltrb(left + r.left, top + r.top - scroll, left + r.right, top + r.bottom - scroll);
        let cards: Vec<Rect> = self.cards.iter().map(|r| at(*r)).collect();
        let items = self.items.clone();
        let selected = self.selected;
        let inactive = Color::from_rgba8(0x18, 0x26, 0x34, 0x47);
        let mark = (wash(p, 0x35), wash(p, 0xA0));
        let most = (self.content_height - self.view_height).max(0.0);
        p.scrolled(Rect::from_ltrb(0.0, top, p.width - LEFT, bottom), (scroll > 0.5, scroll < most - 0.5), |p| {
            for card in cards {
                p.card(card, CARD_RADIUS)?;
            }
            for item in &items {
                let r = at(item.rect);
                if r.bottom < top - 4.0 || r.top > bottom + 4.0 {
                    continue;
                }
                let chosen = item.id != 0 && Some(item.id) == selected;
                let highlight = |p: &mut Painter<'_, '_>, radius: f32| -> WinResult<()> {
                    if chosen {
                        p.fill(r, radius, mark.0)?;
                        p.outline(Rect::from_ltrb(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5), radius, 1.0, mark.1)?;
                    }
                    Ok(())
                };
                match item.kind {
                    Kind::Title => p.label(&item.text, 17.0, 600, TextAlign::Leading, r, ink)?,
                    Kind::Text(size) => p.paragraph(&item.text, size, 400, TextAlign::Leading, r, soft)?,
                    Kind::Separator => p.fill(r, 0.0, wash(p, 0x24))?,
                    Kind::App(i) => {
                        let app = self.apps[i].clone();
                        p.press(item.id, r, |p| {
                            highlight(p, 18.0)?;
                            let cx = (r.left + r.right) / 2.0;
                            let icon = Rect::from_ltrb(cx - 22.0, r.top + 7.0, cx + 22.0, r.top + 51.0);
                            self.app_icon(p, &app, icon);
                            p.paragraph(&item.text, 12.0, 400, TextAlign::Center, Rect::from_ltrb(r.left + 3.0, icon.bottom + 9.0, r.right - 3.0, icon.bottom + 43.0), ink)
                        })?;
                    }
                    Kind::Setting(i) => {
                        let glyph = self.settings[i].icon;
                        p.press(item.id, r, |p| {
                            p.fill(r, 18.0, inactive)?;
                            highlight(p, 18.0)?;
                            p.named(glyph, Point::new(r.left + 22.0, (r.top + r.bottom) / 2.0), 18.0, ink, None)?;
                            p.label(&item.text, 13.0, 400, TextAlign::Leading, Rect::from_ltrb(r.left + 38.0, r.top, r.right, r.bottom), ink)
                        })?;
                    }
                    Kind::Recent(_) => p.press(item.id, r, |p| {
                        p.fill(r, 17.0, inactive)?;
                        highlight(p, 17.0)?;
                        p.label(&item.text, 13.0, 400, TextAlign::Leading, Rect::from_ltrb(r.left + 12.0, r.top, r.right - 33.0, r.bottom), ink)
                    })?,
                    Kind::RecentRemove(_) => p.press(item.id, r, |p| p.named("close", Point::new((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0), 11.0, ink, None))?,
                    Kind::ClearRecent => p.press(item.id, r, |p| {
                        p.outline(r, r.height() / 2.0, 1.0, wash(p, 0x50))?;
                        p.label(&item.text, 13.0, 400, TextAlign::Center, r, ink)
                    })?,
                    Kind::Web => p.press(item.id, r, |p| {
                        p.fill(r, 18.0, inactive)?;
                        highlight(p, 18.0)?;
                        p.named("search", Point::new(r.left + 24.0, (r.top + r.bottom) / 2.0), 18.0, ink, None)?;
                        p.label(&item.text, 14.0, 400, TextAlign::Leading, Rect::from_ltrb(r.left + 42.0, r.top, r.right - 15.0, r.bottom), ink)
                    })?,
                    Kind::File(_) => p.press(item.id, r, |p| {
                        highlight(p, 18.0)?;
                        let cy = (r.top + r.bottom) / 2.0;
                        p.named("folder", Point::new(r.left + 26.0, cy), 22.0, ink, None)?;
                        p.label(&item.text, 13.0, 400, TextAlign::Leading, Rect::from_ltrb(r.left + 52.0, cy - 18.0, r.right - 12.0, cy), ink)?;
                        p.label(&item.detail, 11.0, 400, TextAlign::Leading, Rect::from_ltrb(r.left + 52.0, cy, r.right - 12.0, cy + 18.0), soft)
                    })?,
                }
            }
            Ok(())
        })
    }

    fn key(&mut self, vk: u16) -> bool {
        if vk == VK_RETURN.0 {
            // Enter opens the chosen result, else the first.
            if let Some(id) = self.selected.or_else(|| self.navigation.first().copied()) {
                self.open_result(id);
            }
            return true;
        }
        self.navigate(vk)
    }

    fn wheel(&mut self, delta: i16, _at: Point) -> bool {
        let next = (self.scroll - f32::from(delta) / 120.0 * 48.0).clamp(0.0, (self.content_height - self.view_height).max(0.0));
        let moved = next != self.scroll;
        self.scroll = next;
        moved
    }

    fn pressed(&mut self, id: i32) {
        match id {
            CLEAR_HISTORY => {
                self.history.clear();
                self.save_history();
                self.selected = None;
            }
            CLOSE => self.close = true,
            APP_SCREEN => {
                self.requests.push(SearchRequest::AppScreen);
                self.close = true;
            }
            FIELD => {
                otb_widgets::text_field_host::set_focus(&mut self.field.borrow_mut(), HWND(self.window as *mut _), true, now_ms());
                self.selected = None;
            }
            CLEAR_FIELD => {
                self.field.borrow_mut().clear(now_ms());
                self.rebuild();
            }
            _ => self.open_result(id),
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
    fn questions_find_apps_and_settings_and_arrows_walk_the_results() {
        let mut s = Search::new(DataStore::from_env());
        s.catalog = Catalog::from_pairs([("계산기", "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"), ("메모장", "C:\\Windows\\notepad.exe")]);
        s.set_query("계산");
        assert_eq!(s.apps.len(), 1);
        assert!(s.file_due.is_some(), "the files are looked for after a pause");
        s.set_query("");
        assert!(s.file_due.is_none());
        assert!(!s.settings.is_empty(), "topic settings without a question");
        s.navigation = vec![APP_IDS, APP_IDS + 1, SETTING_IDS];
        s.items = vec![
            Item { kind: Kind::App(0), id: APP_IDS, rect: Rect::from_ltrb(0.0, 0.0, 94.0, 102.0), text: String::new(), detail: String::new() },
            Item { kind: Kind::App(1), id: APP_IDS + 1, rect: Rect::from_ltrb(98.0, 0.0, 192.0, 102.0), text: String::new(), detail: String::new() },
            Item { kind: Kind::Setting(0), id: SETTING_IDS, rect: Rect::from_ltrb(0.0, 160.0, 120.0, 196.0), text: String::new(), detail: String::new() },
        ];
        s.view_height = 400.0;
        assert!(s.key(VK_RIGHT.0) && s.selected == Some(APP_IDS), "the first arrow chooses the first result");
        s.key(VK_RIGHT.0);
        assert_eq!(s.selected, Some(APP_IDS + 1));
        s.key(VK_DOWN.0);
        assert_eq!(s.selected, Some(SETTING_IDS), "down goes to the nearest one in the row below");
        s.key(VK_UP.0);
        assert_eq!(s.selected, Some(APP_IDS), "up to the nearest above (by its left)");
    }
}
