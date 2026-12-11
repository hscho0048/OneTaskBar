//! Pointer state of the three pieces and their button motion (`Dock::AppsMessage/StartMessage/StatusMessage`
//! mouse cases, `native/src/dock/Dock.cpp:1525-1823`). Pure: the window handlers feed hits in, act on the returned
//! [`DockAction`], and step [`DockMotion`] on the frame clock while [`DockMotion::step`] says it is moving.
//!
//! Status buttons keep their motion in a map keyed by [`StatusHit`] (the C++ fixed `statusPress[10]` is gone), and a
//! settled button drops its state, as the apps row's presses do.

use std::collections::HashMap;

use otb_gfx::{ButtonPress, DockPress, Tween};

use crate::layout::{ItemHit, StatusHit};
use crate::state::DockItem;

/// What a pointer event asks the dock to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockAction {
    /// A click released on the button it started on.
    Click(ItemHit),
    StartClick,
    StatusClick(StatusHit),
    /// Right click on an app.
    AppMenu(usize),
    /// The pointer arrived on (true) or left (false) the "more" key: the 220 ms overflow timer.
    MoreHover(bool),
    /// The pinned tray's "···" key was clicked: the owner opens the system tray panel.
    TrayMore,
}

/// Motion settings (`style::Reload`): the UI version the motions follow, whether they run, and the hover growth.
#[derive(Debug, Clone, Copy)]
pub struct MotionStyle {
    pub version: i32,
    pub enabled: bool,
    pub hover_grow: bool,
}

impl Default for MotionStyle {
    fn default() -> Self {
        Self { version: 95, enabled: true, hover_grow: true }
    }
}

/// The key a button's motion and clicks are tied to (`Dock::PressKey`): the app's lower-case pin key, or a fixed
/// name. Keys, not row positions, so a row that changes under a held press never clicks another app.
pub fn press_key(hit: ItemHit, items: &[DockItem]) -> Option<&str> {
    match hit {
        ItemHit::Search => Some("#search"),
        ItemHit::Desktops => Some("#desktops"),
        ItemHit::More => Some("#more"),
        ItemHit::DexStart => Some("#dex-start"),
        ItemHit::DexApps => Some("#dex-apps"),
        ItemHit::ShowDesktop => Some("#show"),
        ItemHit::App(i) => items.get(i).map(|item| item.key.as_str()),
        ItemHit::None => None,
    }
}

#[derive(Debug, Clone)]
pub struct DockMotion {
    style: MotionStyle,
    presses: HashMap<String, DockPress>,
    hover_key: Option<String>,
    pressed_key: Option<String>,
    start_press: DockPress,
    start_grow: Tween,
    start_hover: bool,
    start_down: bool,
    status_presses: HashMap<StatusHit, ButtonPress>,
    status_hover: StatusHit,
    status_down: StatusHit,
    /// Set by anything that changed what is drawn; [`DockMotion::take_changed`] reads and clears it.
    changed: bool,
}

impl DockMotion {
    pub fn style(&self) -> MotionStyle {
        self.style
    }

    pub fn new(style: MotionStyle) -> Self {
        Self {
            style,
            presses: HashMap::new(),
            hover_key: None,
            pressed_key: None,
            start_press: DockPress::default(),
            start_grow: Tween::default(),
            start_hover: false,
            start_down: false,
            status_presses: HashMap::new(),
            status_hover: StatusHit::None,
            status_down: StatusHit::None,
            changed: false,
        }
    }

    /// True once after a pointer event changed hover or press state (a move within one button changes nothing:
    /// the owner then has nothing to repaint).
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    fn press_at(&mut self, key: Option<&str>) -> Option<&mut DockPress> {
        let key = key?;
        if !self.presses.contains_key(key) {
            self.presses.insert(key.to_owned(), DockPress::default());
        }
        self.presses.get_mut(key)
    }

    // --- apps -------------------------------------------------------------------------------------------------

    /// Pointer moved over the apps pill onto `hit`. The owner also calls this with the pointer's current hit after
    /// it replaces `items`, so the hover follows the app now under the pointer.
    pub fn apps_move(&mut self, hit: ItemHit, items: &[DockItem]) -> Option<DockAction> {
        let key = press_key(hit, items);
        if key == self.hover_key.as_deref() {
            return None;
        }
        self.changed = true;
        let MotionStyle { version, enabled, hover_grow } = self.style;
        let was_more = self.hover_key.as_deref() == Some("#more");
        let old = self.hover_key.take();
        if let Some(press) = self.press_at(old.as_deref()) {
            press.leave(version, enabled);
        }
        self.hover_key = key.map(str::to_owned);
        if hover_grow && let Some(press) = self.press_at(key) {
            press.enter(version, enabled);
        }
        match (was_more, hit == ItemHit::More) {
            (false, true) => Some(DockAction::MoreHover(true)),
            (true, false) => Some(DockAction::MoreHover(false)),
            _ => None,
        }
    }

    pub fn apps_leave(&mut self, items: &[DockItem]) -> Option<DockAction> {
        self.apps_move(ItemHit::None, items)
    }

    /// Left button down; the caller captures the pointer when this returns true.
    pub fn apps_down(&mut self, hit: ItemHit, items: &[DockItem]) -> bool {
        let key = press_key(hit, items);
        self.pressed_key = key.map(str::to_owned);
        self.changed = true;
        let MotionStyle { version, enabled, .. } = self.style;
        match self.press_at(key) {
            Some(press) => {
                press.down(version, enabled);
                true
            }
            None => false,
        }
    }

    /// Left button up at `hit`: a click when the button there is the one that was pressed (by key, in the row
    /// as it is now). `Click` carries the current index.
    pub fn apps_up(&mut self, hit: ItemHit, items: &[DockItem]) -> Option<DockAction> {
        let was = self.pressed_key.take()?;
        self.changed = true;
        let clicked = press_key(hit, items) == Some(was.as_str());
        let over = self.hover_key.as_deref() == Some(was.as_str());
        let MotionStyle { version, enabled, .. } = self.style;
        if let Some(press) = self.press_at(Some(&was)) {
            press.up(over, clicked, version, enabled);
        }
        clicked.then_some(DockAction::Click(hit))
    }

    /// The key of the apps button held down, if any.
    pub fn pressed_key(&self) -> Option<&str> {
        self.pressed_key.as_deref()
    }

    /// A held app became a drag (`Dock::DragStart`): its press and the hover are dropped, with no click to come.
    pub fn begin_drag(&mut self) {
        if let Some(key) = self.pressed_key.take() {
            self.presses.remove(&key);
        }
        self.hover_key = None;
        self.changed = true;
    }

    pub fn apps_right_up(&self, hit: ItemHit) -> Option<DockAction> {
        match hit {
            ItemHit::App(i) => Some(DockAction::AppMenu(i)),
            _ => None,
        }
    }

    /// Motion of the apps button stored under `key` (see [`press_key`]), `None` at rest.
    pub fn press(&self, key: &str) -> Option<&DockPress> {
        self.presses.get(key)
    }

    // --- start ------------------------------------------------------------------------------------------------

    pub fn start_move(&mut self) {
        if self.start_hover {
            return;
        }
        self.changed = true;
        self.start_hover = true;
        self.start_grow.start(1.09, 0.22, 1.0, self.style.enabled);
        self.start_press.enter(self.style.version, self.style.enabled);
    }

    pub fn start_leave(&mut self) {
        if !self.start_hover {
            return;
        }
        self.changed = true;
        self.start_hover = false;
        self.start_grow.start(1.0, 0.22, 1.0, self.style.enabled);
        self.start_press.leave(self.style.version, self.style.enabled);
    }

    pub fn start_down(&mut self) {
        self.changed = true;
        self.start_down = true;
        self.start_press.down(self.style.version, self.style.enabled);
    }

    /// Left button up; `inside` is whether it was released over the start piece.
    pub fn start_up(&mut self, inside: bool) -> Option<DockAction> {
        if !std::mem::replace(&mut self.start_down, false) {
            return None;
        }
        self.changed = true;
        self.start_press.up(inside, true, self.style.version, self.style.enabled);
        inside.then_some(DockAction::StartClick)
    }

    /// `WM_CANCELMODE` / `WM_CAPTURECHANGED`: a held press is dropped without a click.
    pub fn start_cancel(&mut self) {
        if std::mem::replace(&mut self.start_down, false) {
            self.changed = true;
            self.start_press.up(false, true, self.style.version, self.style.enabled);
        }
    }

    /// The start glyph's size factor (hover growth times press) and lift.
    pub fn start_glyph(&self) -> (f32, f32, f32) {
        let grow = self.start_grow.value * self.start_press.cell.scale.value;
        (grow * self.start_press.scale(), self.start_press.lift * grow, self.start_press.cell.opacity.value)
    }

    // --- status -----------------------------------------------------------------------------------------------

    pub fn status_move(&mut self, hit: StatusHit) {
        if hit == self.status_hover {
            return;
        }
        self.changed = true;
        let MotionStyle { version, enabled, .. } = self.style;
        if self.status_hover != StatusHit::None {
            self.status_presses.entry(self.status_hover).or_default().leave(version, enabled);
        }
        self.status_hover = hit;
        if hit != StatusHit::None {
            self.status_presses.entry(hit).or_default().enter(version, enabled);
        }
    }

    pub fn status_leave(&mut self) {
        self.status_move(StatusHit::None);
    }

    /// Left button down; the caller captures the pointer when this returns true.
    pub fn status_down(&mut self, hit: StatusHit) -> bool {
        self.status_down = hit;
        if hit == StatusHit::None {
            return false;
        }
        self.changed = true;
        self.status_presses.entry(hit).or_default().down(self.style.version, self.style.enabled);
        true
    }

    /// Left button up at `hit` (`StatusHit::None` when released outside the pill).
    pub fn status_up(&mut self, hit: StatusHit) -> Option<DockAction> {
        let was = std::mem::replace(&mut self.status_down, StatusHit::None);
        if was == StatusHit::None {
            return None;
        }
        self.changed = true;
        self.status_presses.entry(was).or_default().up(was == hit, self.style.version, self.style.enabled);
        (was == hit).then_some(DockAction::StatusClick(hit))
    }

    pub fn status_cancel(&mut self) {
        let was = std::mem::replace(&mut self.status_down, StatusHit::None);
        if was != StatusHit::None {
            self.changed = true;
            self.status_presses.entry(was).or_default().up(false, self.style.version, self.style.enabled);
        }
    }

    /// Scale and opacity of a status button, `None` at rest.
    pub fn status_press(&self, hit: StatusHit) -> Option<&ButtonPress> {
        self.status_presses.get(&hit)
    }

    // --- frames -----------------------------------------------------------------------------------------------

    /// Advances every motion; drops the ones that settled at rest. Returns which pieces still move
    /// (start, apps, status) — the frame clock keeps running while any is true.
    pub fn step(&mut self, seconds: f64) -> [bool; 3] {
        let enabled = self.style.enabled;
        let grow = self.style.hover_grow;
        let hovered = self.hover_key.as_deref();
        let mut apps = false;
        self.presses.retain(|key, press| {
            press.step(seconds, grow && hovered == Some(key.as_str()), enabled);
            apps |= press.moving();
            !press.at_rest()
        });
        self.start_press.step(seconds, grow && self.start_hover, enabled);
        self.start_grow.step(seconds);
        let start = self.start_press.moving() || self.start_grow.moving();
        let mut status = false;
        self.status_presses.retain(|_, press| {
            press.step(seconds);
            status |= press.moving();
            !press.at_rest()
        });
        [start, apps, status]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Pin;

    fn items() -> Vec<DockItem> {
        ["Edge", "Code"].iter().map(|k| DockItem::new(Pin { key: (*k).into(), ..Default::default() }, true)).collect()
    }

    fn settle(m: &mut DockMotion) {
        for _ in 0..200 {
            m.step(1.0 / 60.0);
        }
    }

    #[test]
    fn hover_press_click_and_settle_on_the_apps_row() {
        let items = items();
        let mut m = DockMotion::new(MotionStyle::default());
        assert_eq!(m.apps_move(ItemHit::App(0), &items), None);
        assert!(m.take_changed());
        assert_eq!(m.apps_move(ItemHit::App(0), &items), None);
        assert!(!m.take_changed(), "moving within one button changes nothing");
        settle(&mut m);
        let grown = m.press("edge").expect("hovered state").scale();
        assert!((grown - DockPress::HOVER).abs() < 1e-3, "{grown}");
        assert!(m.apps_down(ItemHit::App(0), &items));
        assert_eq!(m.apps_up(ItemHit::App(0), &items), Some(DockAction::Click(ItemHit::App(0))));
        // Released on another button: no click.
        m.apps_down(ItemHit::App(0), &items);
        assert_eq!(m.apps_up(ItemHit::App(1), &items), None);
        // Leaving lets the state settle and drop out entirely.
        m.apps_leave(&items);
        settle(&mut m);
        assert!(m.press("edge").is_none());
        assert_eq!(m.step(0.016), [false, false, false]);
    }

    #[test]
    fn a_row_that_changes_under_a_held_press_clicks_nothing() {
        let items = items();
        let mut m = DockMotion::new(MotionStyle::default());
        m.apps_move(ItemHit::App(0), &items);
        assert!(m.apps_down(ItemHit::App(0), &items));
        // Edge and Code swap places while the button is held: slot 0 is now Code.
        let swapped: Vec<DockItem> = items.iter().rev().cloned().collect();
        m.apps_move(ItemHit::App(0), &swapped);
        assert_eq!(m.apps_up(ItemHit::App(0), &swapped), None);
        // The hover followed the app now under the pointer; the old one settles back.
        settle(&mut m);
        assert!(m.press("edge").is_none());
        assert!((m.press("code").expect("hovered").scale() - DockPress::HOVER).abs() < 1e-3);
        // Pressed and released on the same app after the change: a click at its current index.
        m.apps_down(ItemHit::App(1), &swapped);
        assert_eq!(m.apps_up(ItemHit::App(1), &swapped), Some(DockAction::Click(ItemHit::App(1))));
    }

    #[test]
    fn more_key_reports_arrival_and_departure() {
        let items = items();
        let mut m = DockMotion::new(MotionStyle::default());
        assert_eq!(m.apps_move(ItemHit::More, &items), Some(DockAction::MoreHover(true)));
        assert_eq!(m.apps_move(ItemHit::More, &items), None);
        assert_eq!(m.apps_move(ItemHit::App(1), &items), Some(DockAction::MoreHover(false)));
        assert_eq!(m.apps_right_up(ItemHit::App(1)), Some(DockAction::AppMenu(1)));
        assert_eq!(m.apps_right_up(ItemHit::Search), None);
    }

    #[test]
    fn start_and_status_clicks_and_cancelled_presses() {
        let mut m = DockMotion::new(MotionStyle::default());
        m.start_move();
        m.start_down();
        assert_eq!(m.start_up(true), Some(DockAction::StartClick));
        m.start_down();
        m.start_cancel();
        assert_eq!(m.start_up(true), None, "a cancelled press is no click");
        settle(&mut m);
        assert!(m.start_glyph().0 > 1.05, "still hovered");
        m.start_leave();
        settle(&mut m);
        assert!((m.start_glyph().0 - 1.0).abs() < 1e-3);

        m.status_move(StatusHit::Clock);
        assert!(m.status_down(StatusHit::Clock));
        assert_eq!(m.status_up(StatusHit::Clock), Some(DockAction::StatusClick(StatusHit::Clock)));
        assert!(m.status_down(StatusHit::Power));
        assert_eq!(m.status_up(StatusHit::None), None, "released outside");
        assert!(!m.status_down(StatusHit::None));
        m.status_leave();
        settle(&mut m);
        assert!(m.status_press(StatusHit::Clock).is_none() && m.status_press(StatusHit::Power).is_none());
    }

    #[test]
    fn disabled_motion_arrives_at_once() {
        let items = items();
        let mut m = DockMotion::new(MotionStyle { enabled: false, ..Default::default() });
        m.apps_move(ItemHit::App(0), &items);
        m.step(0.0);
        assert!((m.press("edge").expect("state").scale() - DockPress::HOVER).abs() < 1e-3);
    }
}
