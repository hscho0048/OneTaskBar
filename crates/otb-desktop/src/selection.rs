//! Picking several widgets and moving them together (`WidgetSelection.cpp`). A drag across the empty desktop selects
//! the widgets its rectangle crosses, as it does the desktop's icons (Explorer draws the rectangle); Ctrl+click adds or
//! removes one. The drag is followed through raw mouse input, which observes without holding up the system's pointer:
//! only button changes are looked at, and a short timer follows the pointer while the button is down on the desktop.
//! A selected group moves as one (snapped by the grabbed widget), drops one widget at a time into free places, and has
//! its own menu (colour, let go, remove).

use std::cell::RefCell;

use serde_json::Value;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT, RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEMOUSE,
    RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use otb_widgets::glass_menu::GlassMenuItem;

use crate::editing::{Area, find_free};
use crate::widgets::DesktopWidgets;

const CLASS: windows::core::PCWSTR = w!("OneTaskBar.Rust.WidgetSelection");
const FOLLOW: usize = 7;
const STEP: f32 = 24.0;
/// The menu's widget id for a group (no row has it).
pub(crate) const GROUP: &str = "\u{0}group";
const GROUP_LET_GO: i32 = 1;
const GROUP_REMOVE: i32 = 2;
/// The colours, as the single widget's menu.
const COLOUR_AUTO: i32 = 300;

/// What the watcher saw, for the owner's turn.
#[derive(Debug, Clone, Copy)]
enum Seen {
    Down(POINT),
    Up,
    Follow,
}

thread_local! {
    static SEEN: RefCell<Vec<Seen>> = const { RefCell::new(Vec::new()) };
}

fn class_of(window: HWND) -> String {
    let mut name = [0u16; 80];
    // SAFETY: a plain class name read into the buffer.
    let n = unsafe { GetClassNameW(window, &mut name) } as usize;
    String::from_utf16_lossy(&name[..n])
}

/// The desktop's icon view (the list inside SHELLDLL_DefView).
fn is_desktop_list(window: HWND) -> bool {
    // SAFETY: a plain parent read.
    !window.is_invalid() && class_of(window) == "SysListView32" && unsafe { GetParent(window) }.is_ok_and(|p| class_of(p) == "SHELLDLL_DefView")
}

/// A press on an icon starts an icon drag, not a selection.
fn on_icon(at: POINT) -> bool {
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Accessibility::{AccessibleObjectFromPoint, IAccessible};
    let mut found: Option<IAccessible> = None;
    let mut child = VARIANT::default();
    // SAFETY: an accessibility query at a screen point; the VARIANTs are owned here.
    unsafe {
        if AccessibleObjectFromPoint(at, &mut found, &mut child).is_err() {
            return false;
        }
        let Some(found) = found else { return false };
        // ROLE_SYSTEM_LISTITEM
        found.get_accRole(&child).is_ok_and(|role| i32::try_from(&role).is_ok_and(|r| r == 0x22))
    }
}

fn left_down() -> bool {
    // SAFETY: plain key-state reads.
    unsafe {
        let swapped = GetSystemMetrics(SM_SWAPBUTTON) != 0;
        GetAsyncKeyState(i32::from(if swapped { VK_RBUTTON.0 } else { VK_LBUTTON.0 })) < 0
    }
}

pub(crate) fn ctrl_down() -> bool {
    // SAFETY: a plain key-state read.
    unsafe { GetAsyncKeyState(i32::from(VK_CONTROL.0)) < 0 }
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_TIMER && w.0 == FOLLOW {
        SEEN.with(|s| s.borrow_mut().push(Seen::Follow));
        return LRESULT(0);
    }
    if message == WM_INPUT {
        let mut input = RAWINPUT::default();
        let mut size = size_of::<RAWINPUT>() as u32;
        // SAFETY: reads this message's raw input into a buffer of its size.
        let read = unsafe { GetRawInputData(HRAWINPUT(l.0 as *mut _), RID_INPUT, Some((&raw mut input).cast()), &mut size, size_of::<RAWINPUTHEADER>() as u32) };
        if read != u32::MAX && input.header.dwType == RIM_TYPEMOUSE.0 {
            // SAFETY: a mouse record, as the header says.
            let flags = u32::from(unsafe { input.data.mouse.Anonymous.Anonymous.usButtonFlags });
            // SAFETY: a plain metrics read.
            let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
            let (down, up) = if swapped { (RI_MOUSE_RIGHT_BUTTON_DOWN, RI_MOUSE_RIGHT_BUTTON_UP) } else { (RI_MOUSE_LEFT_BUTTON_DOWN, RI_MOUSE_LEFT_BUTTON_UP) };
            if flags & up != 0 {
                SEEN.with(|s| s.borrow_mut().push(Seen::Up));
            } else if flags & down != 0 {
                let mut at = POINT::default();
                // SAFETY: a plain pointer read.
                let _ = unsafe { GetCursorPos(&mut at) };
                SEEN.with(|s| s.borrow_mut().push(Seen::Down(at)));
            }
        }
    }
    // SAFETY: default handling (WM_INPUT needs it for its cleanup).
    unsafe { DefWindowProcW(window, message, w, l) }
}

const RI_MOUSE_LEFT_BUTTON_DOWN: u32 = 0x0001;
const RI_MOUSE_LEFT_BUTTON_UP: u32 = 0x0002;
const RI_MOUSE_RIGHT_BUTTON_DOWN: u32 = 0x0004;
const RI_MOUSE_RIGHT_BUTTON_UP: u32 = 0x0008;

/// The message-only window raw mouse input reaches; removed with its registration on drop.
pub(crate) struct Watcher {
    window: HWND,
}

impl Watcher {
    pub(crate) fn start() -> Option<Self> {
        // SAFETY: a message-only window of this module's class; the raw input registration names it.
        unsafe {
            let instance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok()?;
            let class = WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance.into(), lpszClassName: CLASS, ..Default::default() };
            RegisterClassW(&class);
            let window = CreateWindowExW(WINDOW_EX_STYLE(0), CLASS, None, WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(instance.into()), None).ok()?;
            let mouse = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 2, dwFlags: RIDEV_INPUTSINK, hwndTarget: window };
            if RegisterRawInputDevices(&[mouse], size_of::<RAWINPUTDEVICE>() as u32).is_err() {
                tracing::warn!(target: "widgets", "desktop selection unavailable");
                let _ = DestroyWindow(window);
                return None;
            }
            Some(Self { window })
        }
    }

    fn follow(&self, on: bool) {
        // SAFETY: a timer on this watcher's own window.
        unsafe {
            if on {
                SetTimer(Some(self.window), FOLLOW, 33, None);
            } else {
                let _ = KillTimer(Some(self.window), FOLLOW);
            }
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let mouse = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 2, dwFlags: RIDEV_REMOVE, hwndTarget: HWND::default() };
        // SAFETY: undoes the registration and the window made in `start`.
        unsafe {
            let _ = RegisterRawInputDevices(&[mouse], size_of::<RAWINPUTDEVICE>() as u32);
            let _ = DestroyWindow(self.window);
        }
        SEEN.with(|s| s.borrow_mut().clear());
    }
}

impl DesktopWidgets {
    pub(crate) fn selection(&self) -> Vec<usize> {
        (0..self.widgets.len()).filter(|&i| self.widgets[i].selected).collect()
    }

    pub(crate) fn select(&mut self, index: usize, on: bool) {
        let id = self.widgets[index].row.id.clone();
        if on {
            self.chosen.insert(id);
        } else {
            self.chosen.remove(&id);
        }
        if self.widgets[index].selected != on {
            self.widgets[index].selected = on;
            self.paint(index);
        }
    }

    pub(crate) fn clear_selection(&mut self) {
        self.chosen.clear();
        for index in 0..self.widgets.len() {
            if self.widgets[index].selected {
                self.widgets[index].selected = false;
                self.paint(index);
            }
        }
    }

    /// Handles what the watcher saw since the last turn.
    pub(crate) fn watch(&mut self) {
        let seen = SEEN.with(|s| std::mem::take(&mut *s.borrow_mut()));
        for event in seen {
            match event {
                Seen::Down(at) => {
                    // SAFETY: plain window reads at a screen point.
                    let (hit, process) = unsafe {
                        let hit = WindowFromPoint(at);
                        let mut process = 0;
                        GetWindowThreadProcessId(hit, Some(&mut process));
                        (hit, process)
                    };
                    // Presses on the widgets, the menus and the rest of the app are theirs.
                    // SAFETY: a plain id read.
                    if process == unsafe { windows::Win32::System::Threading::GetCurrentProcessId() } {
                        continue;
                    }
                    // Ctrl keeps what is already chosen (a click elsewhere on the desktop lets it go).
                    if !ctrl_down() {
                        self.clear_selection();
                    }
                    if is_desktop_list(hit) && !on_icon(at) {
                        self.marquee = Some((at, false));
                        if let Some(w) = &self.watcher {
                            w.follow(true);
                        }
                    }
                }
                Seen::Follow if left_down() => {
                    let mut now = POINT::default();
                    // SAFETY: a plain pointer read.
                    let _ = unsafe { GetCursorPos(&mut now) };
                    self.marquee_to(now);
                }
                Seen::Follow | Seen::Up => self.end_marquee(),
            }
        }
    }

    /// The rectangle from where the button went down to the pointer selects the widgets it crosses.
    fn marquee_to(&mut self, now: POINT) {
        let Some((start, moved)) = self.marquee else { return };
        if !moved && (now.x - start.x).abs() <= 6 && (now.y - start.y).abs() <= 6 {
            return;
        }
        self.marquee = Some((start, true));
        let area = RECT { left: start.x.min(now.x), top: start.y.min(now.y), right: start.x.max(now.x) + 1, bottom: start.y.max(now.y) + 1 };
        for index in 0..self.widgets.len() {
            let w = &self.widgets[index];
            let crosses = w.px < area.right && area.left < w.px + w.pw && w.py < area.bottom && area.top < w.py + w.ph;
            self.select(index, crosses);
        }
    }

    fn end_marquee(&mut self) {
        if self.marquee.is_none() {
            return;
        }
        let mut now = POINT::default();
        // SAFETY: a plain pointer read.
        let _ = unsafe { GetCursorPos(&mut now) };
        self.marquee_to(now);
        self.marquee = None;
        if let Some(w) = &self.watcher {
            w.follow(false);
        }
    }

    /// Where each selected widget stood when the grab began.
    pub(crate) fn mark_group(&mut self) {
        for index in self.selection() {
            let w = &mut self.widgets[index];
            w.group_start = POINT { x: w.px, y: w.py };
        }
    }

    /// Every selected widget moves by what the grabbed one moves: it snaps against the others, the rest follow, all on
    /// the monitor under the pointer.
    pub(crate) fn drag_group(&mut self, grabbed: usize, corner: POINT, pointer: POINT) {
        let screens: Vec<_> = self.screens.iter().map(|s| s.screen.clone()).collect();
        let target = crate::screens::at(&screens, pointer);
        let screen = screens[target].clone();
        let group = self.selection();
        let (gx, gy) = (self.widgets[grabbed].group_start.x, self.widgets[grabbed].group_start.y);
        let offset = |i: usize, w: &crate::widgets::Widget| ((w.group_start.x - gx) as f32 / screen.scale, (w.group_start.y - gy) as f32 / screen.scale, i);
        let offsets: Vec<(f32, f32, usize)> = group.iter().map(|&i| offset(i, &self.widgets[i])).collect();
        let (gw, gh) = (self.widgets[grabbed].width, self.widgets[grabbed].height);
        let (mut low_x, mut low_y, mut high_x, mut high_y) = (0.0f32, 0.0f32, gw, gh);
        for &(dx, dy, i) in &offsets {
            low_x = low_x.min(dx);
            low_y = low_y.min(dy);
            high_x = high_x.max(dx + self.widgets[i].width);
            high_y = high_y.max(dy + self.widgets[i].height);
        }
        // The whole group snaps by the grabbed widget to the grid and to widgets outside the group.
        let mut xs = vec![STEP - low_x, screen.width - STEP - high_x];
        let mut ys = vec![STEP - low_y, screen.height - STEP - high_y];
        let gap = crate::tiles::GAP;
        for other in self.widgets.iter().filter(|o| !o.selected && o.screen == target) {
            let (l, t, r, b) = (other.x, other.y, other.x + other.width, other.y + other.height);
            xs.extend([l, r - gw, r + gap, l - gap - gw]);
            ys.extend([t, b - gh, b + gap, t - gap - gh]);
        }
        let closest = |value: f32, edges: &[f32]| {
            let (mut best, mut distance) = ((value / STEP).round() * STEP, 14.0f32);
            for &edge in edges {
                if (edge - value).abs() < distance {
                    distance = (edge - value).abs();
                    best = edge;
                }
            }
            best
        };
        let mut x = closest((corner.x - screen.work.left) as f32 / screen.scale, &xs);
        let mut y = closest((corner.y - screen.work.top) as f32 / screen.scale, &ys);
        // The group stays whole on the screen.
        x = x.clamp(-low_x, (-low_x).max(screen.width - high_x));
        y = y.clamp(-low_y, (-low_y).max(screen.height - high_y));
        for (dx, dy, i) in offsets {
            let changed = self.widgets[i].screen != target;
            if changed {
                self.widgets[i].screen = target;
                self.widgets[i].release();
            }
            if changed || self.widgets[i].x != x + dx || self.widgets[i].y != y + dy {
                self.move_to(i, x + dx, y + dy);
            }
        }
    }

    /// A group dropped over other widgets moves, one widget at a time, to free places; then all places are saved.
    pub(crate) fn drop_group(&mut self) {
        let group = self.selection();
        let mut settled: Vec<usize> = Vec::new();
        for &index in &group {
            let at = self.widgets[index].area();
            let screen = self.widgets[index].screen;
            let blocked: Vec<Area> = self
                .widgets
                .iter()
                .enumerate()
                .filter(|&(i, o)| i != index && o.screen == screen && (!o.selected || settled.contains(&i)))
                .map(|(_, o)| o.area())
                .collect();
            if blocked.iter().any(|o| at.touches(o)) {
                let s = &self.screens[screen].screen;
                let free = find_free(at, &blocked, s.width, s.height);
                self.move_to(index, free.x, free.y);
            }
            settled.push(index);
        }
        self.save_places(&group);
    }

    /// The group's menu (`GroupMenu`): its colour, let go, remove them all.
    pub(crate) fn group_menu(&mut self) {
        if !otb_storage::DataStore::from_env().writable() {
            return;
        }
        let count = self.selection().len();
        let mut colours = GlassMenuItem::action(4, otb_i18n::t("색"));
        colours.children.push(GlassMenuItem::action(COLOUR_AUTO, otb_i18n::t("자동")));
        for (i, c) in crate::catalog::COLOURS.iter().enumerate() {
            colours.children.push(GlassMenuItem::action(COLOUR_AUTO + 1 + i as i32, otb_i18n::t(c.title)));
        }
        let menu = vec![
            colours,
            GlassMenuItem::action(GROUP_LET_GO, otb_i18n::t("선택 해제")),
            GlassMenuItem::action(GROUP_REMOVE, format!("{} ({count})", otb_i18n::t("선택한 위젯 제거"))),
        ];
        let mut at = POINT::default();
        // SAFETY: a plain pointer read.
        let _ = unsafe { GetCursorPos(&mut at) };
        self.menu = Some((menu, at, GROUP.to_owned()));
    }

    pub(crate) fn group_chosen(&mut self, choice: i32) {
        let ids: Vec<String> = self.selection().iter().map(|&i| self.widgets[i].row.id.clone()).collect();
        match choice {
            GROUP_LET_GO => self.clear_selection(),
            GROUP_REMOVE => {
                self.chosen.clear();
                self.rebuild_pending |= crate::widgets_edit::edit_rows(|rows| rows.retain(|r| !ids.iter().any(|id| r.get("Id").and_then(Value::as_str) == Some(id))));
            }
            c if c >= COLOUR_AUTO => {
                let name = crate::catalog::COLOURS.get((c - COLOUR_AUTO - 1).max(0) as usize).filter(|_| c > COLOUR_AUTO).map_or("", |k| k.name);
                for id in ids {
                    self.set_field(&id, "Color", name);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_desktop_list_needs_its_parent() {
        assert!(!super::is_desktop_list(windows::Win32::Foundation::HWND::default()));
    }
}
