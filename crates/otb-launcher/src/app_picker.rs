//! "다른 앱 고르기" (`desktop/AppPicker.cpp`) and the full-screen corners' list (`FullscreenCorners`): a search field
//! over the installed apps (Data\apps.json), A to Z. [`AppList`] is the list both draw; [`AppPicker`] is the 400 × 560
//! sheet a desktop widget opens. A press picks the app; Escape, the close key or a press elsewhere leaves without one.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use otb_core::{Point, Rect};
use otb_search::catalog::{Catalog, CatalogApp};
use otb_widgets::TextField;
use otb_widgets::text::TextAlign;
use windows::Win32::Foundation::HWND;
use windows::core::Result as WinResult;

use crate::panel::{Painter, PanelContent, now_ms};

const ROW: f32 = 46.0;
const FIELD: f32 = 40.0;

/// The searchable list of installed apps; the owner gives it a press id range from `base`.
pub struct AppList {
    field: Rc<RefCell<TextField>>,
    apps: Vec<CatalogApp>,
    catalog: Catalog,
    shown: Vec<CatalogApp>,
    scroll: f32,
    view: f32,
    icons: otb_dock::paint::DockIcons,
    window: isize,
    blink_at: Option<Instant>,
}

impl Default for AppList {
    fn default() -> Self {
        Self {
            field: Rc::new(RefCell::new(TextField::new(80))),
            apps: Vec::new(),
            catalog: Catalog::default(),
            shown: Vec::new(),
            scroll: 0.0,
            view: 0.0,
            icons: otb_dock::paint::DockIcons::with_capacity(48),
            window: 0,
            blink_at: None,
        }
    }
}

impl AppList {
    pub fn field(&self) -> Rc<RefCell<TextField>> {
        Rc::clone(&self.field)
    }

    pub fn bind(&mut self, window: HWND) {
        self.window = window.0 as isize;
        self.icons.set_wake(window);
    }

    /// Reads the apps and takes the keyboard into an empty field.
    pub fn open(&mut self) {
        let json = otb_storage::DataStore::from_env().load_value("apps.json").ok().flatten().map(|v| v.to_string()).unwrap_or_default();
        self.catalog = Catalog::from_apps_json(&json).unwrap_or_default();
        self.apps = self.catalog.apps().to_vec();
        self.apps.sort_by_cached_key(|a| a.name.to_lowercase());
        let mut field = self.field.borrow_mut();
        otb_widgets::text_field_host::set_focus(&mut field, HWND(self.window as *mut _), true, now_ms());
        field.clear(now_ms());
        drop(field);
        self.changed();
        self.blink_at = Some(Instant::now() + Duration::from_millis(u64::from(TextField::blink_milliseconds())));
    }

    /// Gives the keyboard back.
    pub fn close(&mut self) {
        otb_widgets::text_field_host::set_focus(&mut self.field.borrow_mut(), HWND(self.window as *mut _), false, now_ms());
        self.blink_at = None;
    }

    /// The device pictures and the list go (read again at the next opening).
    pub fn release(&mut self) {
        self.icons = otb_dock::paint::DockIcons::with_capacity(48);
        self.icons.set_wake(HWND(self.window as *mut _));
        (self.apps, self.shown, self.catalog) = (Vec::new(), Vec::new(), Catalog::default());
    }

    /// The field changed: the list follows from its top.
    pub fn changed(&mut self) {
        let query = self.field.borrow().shown().trim().to_owned();
        self.shown = if query.is_empty() { self.apps.clone() } else { self.catalog.match_apps(&query).into_iter().cloned().collect() };
        self.scroll = 0.0;
    }

    pub fn poll(&mut self) -> bool {
        self.icons.take_arrived()
    }

    pub fn due(&self) -> Option<Instant> {
        self.blink_at
    }

    /// The caret blinks.
    pub fn tick(&mut self) {
        let now = Instant::now();
        if self.blink_at.is_some_and(|t| now >= t) {
            self.blink_at = Some(now + Duration::from_millis(u64::from(TextField::blink_milliseconds())));
        }
    }

    pub fn wheel(&mut self, delta: i16) {
        self.scroll -= f32::from(delta) / 120.0 * ROW * 2.0;
    }

    /// The app id of the row pressed as `base + row`.
    pub fn chosen(&self, base: i32, id: i32) -> Option<String> {
        usize::try_from(id - base).ok().and_then(|i| self.shown.get(i)).map(|a| a.app_id.clone())
    }

    /// The field at the top of `area`, the rows under it (ids `base + row`); `ink`, `soft` and `wash` from the owner.
    pub fn draw(&mut self, p: &mut Painter<'_, '_>, area: Rect, base: i32, ink: otb_core::Color, soft: otb_core::Color, wash: otb_core::Color) -> WinResult<()> {
        let field = Rect::from_ltrb(area.left, area.top, area.right, area.top + FIELD);
        p.fill(field, FIELD / 2.0, wash)?;
        p.named("search", Point::new(field.left + 22.0, field.top + FIELD / 2.0), 16.0, ink, None)?;
        p.text_field(&mut self.field.borrow_mut(), Rect::from_ltrb(field.left + 40.0, field.top, field.right - 14.0, field.bottom), 14.0, ink, &otb_i18n::t("앱 검색"), soft)?;
        let list = Rect::from_ltrb(area.left, field.bottom + 12.0, area.right, area.bottom);
        self.view = list.height();
        self.scroll = self.scroll.clamp(0.0, (self.shown.len() as f32 * ROW - self.view).max(0.0));
        let pixels = (32.0 * p.scale()).round() as u32;
        let first = (self.scroll / ROW) as usize;
        let rows = (self.view / ROW) as usize + 2;
        let most = (self.shown.len() as f32 * ROW - self.view).max(0.0);
        p.scrolled(list, (self.scroll > 0.5, self.scroll < most - 0.5), |p| {
            for (i, app) in self.shown.iter().enumerate().skip(first).take(rows) {
                let top = list.top + i as f32 * ROW - self.scroll;
                let row = Rect::from_ltrb(list.left, top, list.right, top + ROW);
                let source = app.source();
                let icon = self.icons.bitmap_for(&p.dc, &app.app_id, move || source, pixels);
                p.press(base + i as i32, row, |p| {
                    if let Some(bitmap) = &icon {
                        p.bitmap(bitmap, Rect::from_ltrb(row.left + 8.0, top + 7.0, row.left + 40.0, top + 39.0));
                    }
                    p.label(&app.name, 14.0, 400, TextAlign::Leading, Rect::from_ltrb(row.left + 52.0, top, row.right - 8.0, top + ROW), ink)
                })?;
            }
            Ok(())
        })?;
        if self.shown.is_empty() {
            p.label(&otb_i18n::t("찾는 앱이 없습니다"), 13.0, 400, TextAlign::Center, Rect::from_ltrb(list.left, list.top, list.right, list.top + ROW), soft)?;
        }
        Ok(())
    }
}

const CLOSE: i32 = 1;
const ROWS: i32 = 100;

/// The sheet a desktop widget opens: the picked app id for the owner, then it closes.
#[derive(Default)]
pub struct AppPicker {
    list: AppList,
    chosen: Option<String>,
    close: bool,
}

impl AppPicker {
    /// The app picked since the last look.
    pub fn take_chosen(&mut self) -> Option<String> {
        self.chosen.take()
    }
}

impl PanelContent for AppPicker {
    fn bind(&mut self, window: HWND) {
        self.list.bind(window);
    }

    fn load(&mut self) {
        (self.chosen, self.close) = (None, false);
        self.list.open();
    }

    fn left(&mut self) {
        self.list.close();
    }

    fn released(&mut self) {
        self.list.release();
    }

    fn poll(&mut self) -> bool {
        self.list.poll()
    }

    fn due(&self) -> Option<Instant> {
        self.list.due()
    }

    fn time_changed(&mut self) -> bool {
        self.list.tick();
        true
    }

    fn preferred(&self) -> (f32, f32) {
        (400.0, 560.0)
    }

    fn text_field(&self) -> Option<Rc<RefCell<TextField>>> {
        Some(self.list.field())
    }

    fn text_changed(&mut self) {
        self.list.changed();
    }

    fn wheel(&mut self, delta: i16, _at: Point) -> bool {
        self.list.wheel(delta);
        true
    }

    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let (ink, soft) = (p.ink(), p.muted());
        let wash = otb_theme::wash_color(p.look, 0.12);
        let close = Rect::from_ltrb(p.width - 20.0 - 66.0, 20.0, p.width - 20.0, 54.0);
        p.label(&otb_i18n::t("열 앱 고르기"), 21.0, 600, TextAlign::Leading, Rect::from_ltrb(20.0, 20.0, close.left - 8.0, 54.0), ink)?;
        p.press(CLOSE, close, |p| {
            p.fill(close, 17.0, otb_theme::wash_color(p.look, 0.14))?;
            p.label(&otb_i18n::t("닫기"), 13.0, 600, TextAlign::Center, close, ink)
        })?;
        let area = Rect::from_ltrb(20.0, 70.0, p.width - 20.0, p.height - 18.0);
        self.list.draw(p, area, ROWS, ink, soft, wash)
    }

    fn pressed(&mut self, id: i32) {
        if id == CLOSE {
            self.close = true;
        } else if let Some(app) = self.list.chosen(ROWS, id) {
            self.chosen = Some(app);
            self.close = true;
        }
    }

    fn wants_close(&mut self) -> bool {
        std::mem::take(&mut self.close)
    }
}
