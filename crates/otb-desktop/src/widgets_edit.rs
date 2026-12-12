//! Editing the desktop widgets (`WidgetEditing.cpp`, C# DesktopWidgetStore and DesktopWidgets Drag / Resize / Remove /
//! Add / Arrange): a press that moves 6 pixels drags the widget on the placement grid and against its neighbours'
//! edges, to the monitor under the pointer; a drop over another widget moves it to the nearest free place, and the
//! place is saved. A right click offers its sizes, its colour, what a click opens, its background, tidying and removal.
//! Every change goes to desktop-widgets.json through the store's locked edit (never while the C# app runs), and the
//! widgets are laid out again from the file at the end of the turn.

use serde_json::{Value, json};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, HWND_TOP, SWP_NOACTIVATE, SetWindowPos};

use otb_widgets::glass_menu::GlassMenuItem;

use crate::editing::{Area, LIMIT, find_free};
use crate::layout::{FILE, STEP};
use crate::tiles::span;
use crate::widgets::DesktopWidgets;

/// Menu ids: the sizes 100.., what a click opens 200.., the colours 300...
const ARRANGE: i32 = 1;
const REMOVE: i32 = 2;
const ADD: i32 = 3;
const BARE: i32 = 9;
const SIZES: i32 = 100;
const OPEN_DEFAULT: i32 = 200;
const OPEN_FILE: i32 = 202;
const OPEN_NONE: i32 = 203;
const OPEN_KEEP: i32 = 204;
const OPEN_APP: i32 = 205;
const COLOUR_AUTO: i32 = 300;

fn span_label(span: &str) -> String {
    span.replacen('x', "×", 1)
}

/// Edits the rows of desktop-widgets.json under the store's locks; false when nothing could be written.
pub(crate) fn edit_rows(change: impl FnOnce(&mut Vec<Value>)) -> bool {
    let edited = otb_storage::DataStore::from_env().edit_json_value(
        FILE,
        || Value::Array(Vec::new()),
        |file| {
            let Value::Array(rows) = file else { return Ok(false) };
            change(rows);
            Ok(true)
        },
    );
    if let Err(e) = &edited {
        tracing::warn!(target: "widgets", "widgets not saved: {e}");
    }
    edited.unwrap_or(false)
}

fn row_id(row: &Value) -> &str {
    row.get("Id").and_then(Value::as_str).unwrap_or_default()
}

fn writable() -> bool {
    otb_storage::DataStore::from_env().writable()
}

impl DesktopWidgets {
    /// The other widgets on `index`'s monitor.
    fn others(&self, index: usize) -> Vec<Area> {
        let screen = self.widgets[index].screen;
        self.widgets.iter().enumerate().filter(|&(i, w)| i != index && w.screen == screen).map(|(_, w)| w.area()).collect()
    }

    fn work_area(&self, screen: usize) -> (f32, f32) {
        let s = &self.screens[screen].screen;
        (s.width, s.height)
    }

    /// Puts a widget at (`x`, `y`) DIPs on its monitor and draws it there (its blurred backdrop made again).
    pub(crate) fn move_to(&mut self, index: usize, x: f32, y: f32) {
        let view = self.view;
        let s = self.screens[self.widgets[index].screen].screen.clone();
        let widget = &mut self.widgets[index];
        widget.x = x;
        widget.y = y;
        widget.px = s.work.left + (x * s.scale).round() as i32;
        widget.py = s.work.top + (y * s.scale).round() as i32;
        let (pw, ph) = ((widget.width * s.scale).round() as i32, (widget.height * s.scale).round() as i32);
        if (pw, ph) != (widget.pw, widget.ph) {
            widget.release();
        }
        (widget.pw, widget.ph) = (pw, ph);
        let mut at = POINT { x: widget.px, y: widget.py };
        // SAFETY: the widget's own window, moved within the desktop view.
        unsafe {
            windows::Win32::Graphics::Gdi::MapWindowPoints(None, Some(view), std::slice::from_mut(&mut at));
            let _ = SetWindowPos(widget.window, Some(HWND_TOP), at.x, at.y, pw, ph, SWP_NOACTIVATE);
        }
        widget.at = at;
        widget.blurred = None;
        self.paint(index);
    }

    /// A press moving: past 6 pixels (and only when the file can be written) the widget follows the pointer, snapped,
    /// to the monitor under it.
    pub(crate) fn drag(&mut self, index: usize) {
        let Some((grabbed, start, moving)) = self.widgets[index].grabbed else { return };
        let mut pointer = POINT::default();
        // SAFETY: a plain pointer read.
        let _ = unsafe { GetCursorPos(&mut pointer) };
        let (dx, dy) = (pointer.x - grabbed.x, pointer.y - grabbed.y);
        if !moving {
            if dx.abs() <= 6 && dy.abs() <= 6 || !writable() {
                return;
            }
            self.widgets[index].grabbed = Some((grabbed, start, true));
            if self.widgets[index].selected {
                self.mark_group();
            }
        }
        // A selected group moves as one.
        if self.widgets[index].selected && self.selection().len() > 1 {
            self.drag_group(index, POINT { x: start.x + dx, y: start.y + dy }, pointer);
            return;
        }
        let screens: Vec<_> = self.screens.iter().map(|s| s.screen.clone()).collect();
        let target = crate::screens::at(&screens, pointer);
        if target != self.widgets[index].screen {
            self.widgets[index].screen = target;
            self.widgets[index].release();
        }
        let s = &self.screens[target].screen;
        let corner = (start.x + dx, start.y + dy);
        let mut moved = self.widgets[index].area();
        moved.x = (corner.0 - s.work.left) as f32 / s.scale;
        moved.y = (corner.1 - s.work.top) as f32 / s.scale;
        let (width, height) = self.work_area(target);
        let (x, y) = crate::editing::snap(moved, &self.others(index), width, height);
        let widget = &self.widgets[index];
        if x != widget.x || y != widget.y || widget.canvas.is_none() {
            self.move_to(index, x, y);
        }
    }

    /// A drop: a widget left over another moves to the nearest free place; then its place (and monitor) is saved.
    pub(crate) fn drop_widget(&mut self, index: usize) {
        if self.widgets[index].selected && self.selection().len() > 1 {
            self.drop_group();
            return;
        }
        let at = self.widgets[index].area();
        let blocked = self.others(index);
        if blocked.iter().any(|o| at.touches(o)) {
            let (width, height) = self.work_area(self.widgets[index].screen);
            let free = find_free(at, &blocked, width, height);
            self.move_to(index, free.x, free.y);
        }
        self.save_places(&[index]);
    }

    /// Writes the places (and monitors) of `changed`.
    pub(crate) fn save_places(&mut self, changed: &[usize]) {
        let places: Vec<(String, String, f32, f32)> =
            changed.iter().map(|&i| &self.widgets[i]).map(|w| (w.row.id.clone(), self.screens[w.screen].screen.id.clone(), w.x, w.y)).collect();
        let saved = edit_rows(|rows| {
            for row in rows.iter_mut() {
                if let Some((_, monitor, x, y)) = places.iter().find(|(id, ..)| id == row_id(row)) {
                    row["Monitor"] = json!(monitor);
                    row["X"] = json!(x);
                    row["Y"] = json!(y);
                }
            }
        });
        if !saved {
            tracing::warn!(target: "widgets", "places not saved");
        }
    }

    /// Tidies every monitor's widgets into columns along its right edge ("위젯 정리"); false when nothing could be
    /// written.
    pub fn arrange(&mut self) -> bool {
        if !writable() || self.widgets.is_empty() {
            return false;
        }
        for screen in 0..self.screens.len() {
            let members: Vec<usize> = (0..self.widgets.len()).filter(|&i| self.widgets[i].screen == screen).collect();
            let areas: Vec<Area> = members.iter().map(|&i| self.widgets[i].area()).collect();
            let (width, height) = self.work_area(screen);
            for (&i, (x, y)) in members.iter().zip(crate::editing::arrange(&areas, width, height)) {
                self.move_to(i, x, y);
            }
            self.save_places(&members);
        }
        true
    }

    /// A new size is a new tile at the nearest free place from where it was.
    pub(crate) fn resize(&mut self, index: usize, size: &str) {
        let Some((columns, rows)) = crate::catalog::span(size) else { return };
        let (w, h) = (span(columns), span(rows));
        let (width, height) = self.work_area(self.widgets[index].screen);
        let widget = &self.widgets[index];
        let mut wanted = Area { x: widget.x.clamp(0.0, (width - w).max(0.0)), y: widget.y.clamp(0.0, (height - h).max(0.0)), w, h };
        let blocked = self.others(index);
        if blocked.iter().any(|o| wanted.touches(o)) {
            wanted = find_free(wanted, &blocked, width, height);
        }
        let (id, key) = (widget.row.id.clone(), format!("{}:{size}", widget.tile.family));
        self.rebuild_pending |= edit_rows(|rows| {
            for row in rows.iter_mut().filter(|r| row_id(r) == id) {
                row["Key"] = json!(key);
                row["X"] = json!(wanted.x);
                row["Y"] = json!(wanted.y);
                row["Width"] = json!(w);
                row["Height"] = json!(h);
            }
        });
    }

    /// The app picker's answer for widget `id` (`DesktopWidgets::ChooseApp`): a click opens that app.
    pub fn set_open_app(&mut self, id: &str, app_id: &str) {
        self.set_field(id, "Open", &format!("app:{app_id}"));
    }

    /// The settings page's "위젯 추가 및 배치 편집": the gallery, opened at `at` (handled with the widgets' actions).
    pub fn request_gallery(&mut self, at: POINT) {
        self.actions.push(crate::widgets::Action::Gallery(at));
    }

    /// How many monitors the widgets know, and the one under `point` (screen pixels).
    pub fn screen_count(&self) -> usize {
        self.screens.len()
    }

    pub fn screen_at(&self, point: POINT) -> usize {
        crate::screens::at(&self.screens.iter().map(|s| s.screen.clone()).collect::<Vec<_>>(), point)
    }

    /// Adds `family` at `size` on monitor `screen`, at the free place nearest `near` (screen pixels: where the desktop
    /// menu opened), else from the top left; the gallery's words for what happened.
    pub fn add_widget(&mut self, family: &str, size: &str, screen: usize, near: Option<POINT>) -> String {
        if !writable() {
            return otb_i18n::t("C# One TaskBar이 실행 중이라 저장하지 않습니다");
        }
        if self.widgets.len() >= LIMIT {
            return otb_i18n::t(&format!("위젯은 {LIMIT}개까지 둘 수 있습니다"));
        }
        let (Some((columns, rows)), Some(s)) = (crate::catalog::span(size), self.screens.get(screen)) else { return String::new() };
        let (w, h) = (span(columns), span(rows));
        let (x, y) = near.map_or((STEP, STEP), |p| ((p.x - s.screen.work.left) as f32 / s.screen.scale, (p.y - s.screen.work.top) as f32 / s.screen.scale));
        let blocked: Vec<Area> = self.widgets.iter().filter(|o| o.screen == screen).map(|o| o.area()).collect();
        let chosen = find_free(Area { x, y, w, h }, &blocked, s.screen.width, s.screen.height);
        let monitor = s.screen.id.clone();
        let added = edit_rows(|rows| {
            if rows.len() < LIMIT {
                rows.push(json!({ "Id": crate::layout::new_id(), "Key": format!("{family}:{size}"), "Monitor": monitor, "X": chosen.x, "Y": chosen.y, "Width": w, "Height": h }));
            }
        });
        self.rebuild_pending |= added;
        match crate::catalog::find(family) {
            Some(kind) if added => otb_i18n::t(&format!("{} {} 위젯을 추가했습니다", kind.title, span_label(size))),
            _ => String::new(),
        }
    }

    fn remove(&mut self, id: &str) {
        self.rebuild_pending |= edit_rows(|rows| rows.retain(|r| row_id(r) != id));
    }

    /// Sets (or, when empty, removes) one field of a row.
    pub(crate) fn set_field(&mut self, id: &str, field: &str, value: &str) {
        self.rebuild_pending |= edit_rows(|rows| {
            for row in rows.iter_mut().filter(|r| row_id(r) == id) {
                if let Some(map) = row.as_object_mut() {
                    if value.is_empty() {
                        map.remove(field);
                    } else {
                        map.insert(field.to_owned(), json!(value));
                    }
                }
            }
        });
    }

    /// The right-click menu of a widget (run by the owner, which hands the choice to [`Self::menu_chosen`]).
    pub(crate) fn open_menu(&mut self, index: usize) {
        if !writable() {
            return;
        }
        let widget = &self.widgets[index];
        let mark = |on: bool| on.then_some("next");
        let mut menu = Vec::new();
        let own = format!("{}x{}", widget.tile.columns, widget.tile.rows);
        if let Some(kind) = crate::catalog::find(&widget.tile.family) {
            let mut sizes = GlassMenuItem::action(5, otb_i18n::t("크기"));
            sizes.children = kind.spans.iter().enumerate().map(|(i, s)| GlassMenuItem { glyph: mark(*s == own), ..GlassMenuItem::action(SIZES + i as i32, span_label(s)) }).collect();
            menu.push(sizes);
        }
        let mut colours = GlassMenuItem::action(4, otb_i18n::t("색"));
        colours.children.push(GlassMenuItem { glyph: mark(widget.row.color.is_empty()), ..GlassMenuItem::action(COLOUR_AUTO, otb_i18n::t("자동")) });
        for (i, c) in crate::catalog::COLOURS.iter().enumerate() {
            colours.children.push(GlassMenuItem { glyph: mark(widget.row.color == c.name), ..GlassMenuItem::action(COLOUR_AUTO + 1 + i as i32, otb_i18n::t(c.title)) });
        }
        menu.push(colours);
        // What a click opens (the search and favourite-app widgets open their own things).
        if widget.tile.family != "search" && widget.tile.family != "apps" {
            let open = &widget.row.open;
            let name = |target: &str| crate::catalog::target_name(target, &|_| None);
            let mut item = GlassMenuItem::action(6, otb_i18n::t("클릭하면 열기"));
            let standard = crate::catalog::default_target(&widget.tile.family);
            item.children.push(GlassMenuItem { glyph: mark(open.is_empty()), ..GlassMenuItem::action(OPEN_DEFAULT, format!("{} ({})", otb_i18n::t("기본 앱"), name(&standard))) });
            if !open.is_empty() && open != "none" {
                item.children.push(GlassMenuItem { glyph: Some("next"), ..GlassMenuItem::action(OPEN_KEEP, name(open)) });
            }
            item.children.push(GlassMenuItem::action(OPEN_APP, otb_i18n::t("다른 앱 고르기")));
            item.children.push(GlassMenuItem::action(OPEN_FILE, otb_i18n::t("파일 고르기")));
            item.children.push(GlassMenuItem { glyph: mark(open == "none"), ..GlassMenuItem::action(OPEN_NONE, otb_i18n::t("열지 않음")) });
            menu.push(item);
        }
        menu.push(GlassMenuItem::action(BARE, otb_i18n::t(if widget.row.bare { "배경 표시" } else { "배경 제거" })));
        menu.push(GlassMenuItem::separator());
        menu.push(GlassMenuItem::action(ADD, otb_i18n::t("위젯 추가")));
        menu.push(GlassMenuItem::action(ARRANGE, otb_i18n::t("정리")));
        menu.push(GlassMenuItem::action(REMOVE, otb_i18n::t("제거")));
        let mut at = POINT::default();
        // SAFETY: a plain pointer read.
        let _ = unsafe { GetCursorPos(&mut at) };
        self.menu = Some((menu, at, widget.row.id.clone()));
    }

    /// A menu for the owner to run: its items, where, and (kept here) for which widget.
    pub fn take_menu(&mut self) -> Option<(Vec<GlassMenuItem>, POINT)> {
        self.menu.as_ref().map(|(items, at, _)| (items.clone(), *at))
    }

    /// The owner ran the menu: `choice` (0 for none) for the widget it was opened on.
    pub fn menu_chosen(&mut self, choice: i32) {
        let Some((_, at, id)) = self.menu.take() else { return };
        if id == crate::selection::GROUP {
            self.group_chosen(choice);
            return;
        }
        let Some(index) = self.widgets.iter().position(|w| w.row.id == id) else { return };
        match choice {
            ARRANGE => {
                self.arrange();
            }
            REMOVE => self.remove(&id),
            ADD => self.actions.push(crate::widgets::Action::Gallery(at)),
            BARE => {
                let next = !self.widgets[index].row.bare;
                self.rebuild_pending |= edit_rows(|rows| {
                    for row in rows.iter_mut().filter(|r| row_id(r) == id) {
                        row["Bare"] = json!(next);
                    }
                });
            }
            c if (SIZES..OPEN_DEFAULT).contains(&c) => {
                let size = crate::catalog::find(&self.widgets[index].tile.family).and_then(|k| k.spans.get((c - SIZES) as usize)).copied();
                if let Some(size) = size {
                    self.resize(index, size);
                }
            }
            OPEN_DEFAULT => self.set_field(&id, "Open", ""),
            OPEN_FILE => {
                if let Some(path) = choose_file() {
                    self.set_field(&id, "Open", &format!("exe:{path}"));
                }
            }
            OPEN_NONE => self.set_field(&id, "Open", "none"),
            OPEN_APP => self.actions.push(crate::widgets::Action::PickApp(id.clone())),
            c if c >= COLOUR_AUTO => {
                let name = crate::catalog::COLOURS.get((c - COLOUR_AUTO - 1).max(0) as usize).filter(|_| c > COLOUR_AUTO).map_or("", |k| k.name);
                self.set_field(&id, "Color", name);
            }
            _ => {}
        }
    }

    /// The settings page's "기본 배치로 바꾸기": the first run's arrangement again; false when nothing was saved.
    pub fn reset_default(&mut self) -> bool {
        let Some(first) = self.screens.first().map(|s| s.screen.clone()) else { return false };
        let rows = crate::layout::default_rows(&first.id, first.width, first.height, crate::layout::has_battery(), otb_system::weather::Weather::configured(), &mut crate::layout::new_id);
        if rows.is_empty() || !writable() {
            return false;
        }
        let saved = edit_rows(|file| *file = rows);
        self.rebuild_pending |= saved;
        saved
    }
}

impl DesktopWidgets {
    /// Checks on an isolated data folder only (`EditTest`): adds, resizes, drops over another, snaps, tidies and
    /// removes, a 1 or 0 per step; empty on the user's own data.
    pub fn edit_test(&mut self) -> String {
        if std::env::var_os("ONETASKBAR_DATA_FOLDER").is_none() {
            return String::new();
        }
        let mut report = String::new();
        let mut step = |ok: bool| report.push(if ok { '1' } else { '0' });
        let row = |id: &str| -> Value {
            let file = otb_storage::DataStore::from_env().load_value(FILE).ok().flatten().unwrap_or_default();
            file.as_array().and_then(|rows| rows.iter().find(|r| row_id(r) == id).cloned()).unwrap_or_default()
        };
        let count = self.widgets.len();
        step(count > 0 && writable());
        let before: Vec<String> = self.widgets.iter().map(|w| w.row.id.clone()).collect();
        self.add_widget("search", "2x1", 0, None);
        self.pump();
        let added = self.widgets.iter().map(|w| w.row.id.clone()).find(|id| !before.contains(id)).unwrap_or_default();
        step(self.widgets.len() == count + 1 && !added.is_empty());
        if let Some(i) = self.widgets.iter().position(|w| w.row.id == added) {
            self.resize(i, "4x1");
        }
        self.pump();
        let made = self.widgets.iter().position(|w| w.row.id == added);
        step(made.is_some_and(|i| self.widgets[i].width == span(4)) && row(&added)["Key"] == "search:4x1");
        if let (Some(made), Some(other)) = (made, self.widgets.iter().position(|w| before.first() == Some(&w.row.id))) {
            // Dropped on top of another widget: it moves to a free place, and that place is what is saved.
            let (ox, oy, oh) = (self.widgets[other].x, self.widgets[other].y, self.widgets[other].height);
            self.widgets[made].screen = self.widgets[other].screen;
            self.move_to(made, ox, oy);
            self.drop_widget(made);
            let area = self.widgets[made].area();
            let clear = self.others(made).iter().all(|o| !o.touches(&area));
            let saved = row(&added);
            step(clear && saved["X"].as_f64().is_some_and(|x| (x as f32 - area.x).abs() < 0.5) && saved["Y"].as_f64().is_some_and(|y| (y as f32 - area.y).abs() < 0.5));
            let mut moved = area;
            (moved.x, moved.y) = (ox + 5.0, oy + oh + crate::tiles::GAP + 5.0);
            let (width, height) = self.work_area(self.widgets[made].screen);
            let others = self.others(made);
            step(crate::editing::snap(moved, &others, width, height).0 == ox);
        }
        self.arrange();
        let right = self.widgets.iter().filter(|w| w.screen == 0).map(|w| w.x + w.width).fold(0.0f32, f32::max);
        let apart = (0..self.widgets.len()).all(|i| self.others(i).iter().all(|o| !o.touches(&self.widgets[i].area())));
        step(apart && (right - (self.screens[0].screen.width - STEP)).abs() < 0.5);
        self.remove(&added);
        self.pump();
        step(self.widgets.len() == count && row(&added).is_null());
        report
    }
}

/// The standard open dialog for one existing file (links not followed); its path.
fn choose_file() -> Option<String> {
    use windows::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_NODEREFERENCELINKS, OPENFILENAMEW};
    let mut path = [0u16; 260];
    let mut file = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        lpstrFile: windows::core::PWSTR(path.as_mut_ptr()),
        nMaxFile: path.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR | OFN_NODEREFERENCELINKS,
        ..Default::default()
    };
    // SAFETY: the dialog writes at most nMaxFile characters into the local buffer.
    if !unsafe { GetOpenFileNameW(&mut file) }.as_bool() {
        return None;
    }
    let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
    Some(String::from_utf16_lossy(&path[..end]))
}
