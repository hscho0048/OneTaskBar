//! Quick settings' "배치 편집" (`native/src/launcher/QuickEdit.cpp`, C# QuickGridSurface.SetEditing /
//! QuickWidgetBoard / QuickWidgetFrame / QuickWidgetPicker): every widget gets an outline, a "−" that hides it and a
//! curve at its corner that resizes it; dragging moves it, snapping to the four columns and pushing the others down.
//! The group's "편집" reorders its toggles or drags one out; "항목 추가" lists what is hidden; "배치 초기화" puts the
//! defaults back. Escape cancels a drag, then closes the list, then leaves editing. Changes are written to the C#
//! files when a drag ends or a key is pressed. ponytail: the list's search field comes with the text field host;
//! "그룹에 넣기" with the toggles' context menu; the board does not scroll by itself under a drag yet.

use otb_core::{Color, Point, Rect};
use otb_storage::QuickSlot;
use otb_widgets::text::TextAlign;
use windows::Win32::UI::WindowsAndMessaging::{WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE};
use windows::core::Result as WinResult;

use super::{LEFT, Quick, RIGHT};
use crate::panel::Painter;
use crate::quick_model::{self, MAXIMUM_ROW};

pub(super) const HINT_HEIGHT: f32 = 66.0;
pub(super) const REMOVE: i32 = 400;
pub(super) const CONTENT_EDIT: i32 = 450;
pub(super) const ADD_ITEM: i32 = 451;
pub(super) const RESET_BOARD: i32 = 452;
pub(super) const PICK_BOX: i32 = 490;
pub(super) const PICK: i32 = 500;
const GRIP: &str = "M7,28 C17,26 26,17 28,7";

/// A widget being moved or resized, or a toggle dragged in the group.
#[derive(Debug, Clone, Default)]
pub(super) struct Drag {
    pub key: String,
    pub sizing: bool,
    pub member: bool,
    pub moved: bool,
    pub origin: Point,
    pub at: Point,
    pub original: QuickSlot,
    pub before: Vec<QuickSlot>,
}

fn inside(r: Rect, p: Point) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

pub(super) fn remove_rect(frame: Rect) -> Rect {
    Rect::from_ltrb(frame.left, frame.top, frame.left + 23.0, frame.top + 23.0)
}

fn grip_rect(frame: Rect) -> Rect {
    Rect::from_ltrb(frame.right - 32.0, frame.bottom - 32.0, frame.right, frame.bottom)
}

fn contents_rect(frame: Rect) -> Rect {
    let (x, y) = ((frame.left + frame.right) / 2.0, (frame.top + frame.bottom) / 2.0);
    Rect::from_ltrb(x - 27.0, y - 14.0, x + 27.0, y + 14.0)
}

/// `QuickWidgetBoard.Snap`: a size changes once the pointer is .6 of a cell past it.
pub(super) fn snap(requested: f32, previous: i32, maximum: i32) -> i32 {
    let mut size = previous;
    while size < maximum && requested >= size as f32 + 0.6 {
        size += 1;
    }
    while size > 1 && requested <= size as f32 - 0.6 {
        size -= 1;
    }
    size.clamp(1, maximum)
}

const WHITE: Color = Color { r: 0xF4 as f32 / 255.0, g: 0xF8 as f32 / 255.0, b: 0xF5 as f32 / 255.0, a: 1.0 };

impl Quick {
    pub(super) fn title_of(key: &str) -> String {
        if let Some(spec) = quick_model::find(key) {
            return otb_i18n::t(spec.title);
        }
        otb_i18n::t(match key {
            "brightness" => "밝기",
            "volume" => "음량",
            "media" => "미디어 플레이어",
            _ => "기능 토글",
        })
    }

    pub(super) fn set_editing(&mut self, value: bool) {
        self.end_drag(true);
        if self.contents {
            self.set_contents(false);
        }
        if value {
            self.expanded = false;
        }
        self.editing = value;
        self.picking = false;
    }

    pub(super) fn set_contents(&mut self, value: bool) {
        self.end_drag(true);
        self.contents = value && self.editing;
        self.expanded = self.contents;
        self.group_scroll = 0.0;
    }

    pub(super) fn draw_edit_hint(&self, p: &mut Painter<'_, '_>, top: f32) -> WinResult<()> {
        let hint = otb_i18n::t("메뉴 드래그 · 모서리로 크기 조절 · 기능 토글 안의 편집");
        let (ink, soft) = (p.ink(), p.muted());
        p.label(&hint, 10.5, 400, TextAlign::Leading, Rect::from_ltrb(LEFT + 3.0, top + 2.0, p.width - RIGHT, top + 18.0), soft)?;
        let mut x = LEFT + 3.0;
        for (id, name) in [(ADD_ITEM, "항목 추가"), (RESET_BOARD, "배치 초기화")] {
            let name = otb_i18n::t(name);
            let w = p.text_width(&name, 12.0, 400) + 24.0;
            let key = Rect::from_ltrb(x, top + 24.0, x + w, top + 54.0);
            p.press(id, key, |p| {
                p.card(key, 15.0)?;
                p.label(&name, 12.0, 400, TextAlign::Center, key, ink)
            })?;
            x += w + 6.0;
        }
        Ok(())
    }

    /// The outline, the resize curve, the "−" and the group's "편집" over a widget in edit mode.
    pub(super) fn draw_edit_frame(&self, p: &mut Painter<'_, '_>, slot: &QuickSlot, index: usize, rect: Rect) -> WinResult<()> {
        let (w, h) = (rect.width(), rect.height());
        let corner = if slot.columns == 1 || slot.rows == 1 { w.min(h) / 2.0 } else { 32.0f32.min(w.min(h) / 2.0) };
        let inset = Rect::from_ltrb(rect.left + 1.0, rect.top + 1.0, rect.right - 1.0, rect.bottom - 1.0);
        p.outline(inset, corner - 1.0, 2.0, Color::from_rgba8(255, 255, 255, 0x88))?;
        let grip = grip_rect(rect);
        p.curve(GRIP, Point::new(grip.left, grip.top), 3.0, WHITE)?;
        let remove = remove_rect(rect);
        let minus = |p: &mut Painter<'_, '_>| {
            p.fill(remove, 11.5, WHITE)?;
            p.label("−", 14.0, 600, TextAlign::Center, remove, Color::from_rgba8(0xF6, 0x6C, 0x77, 0xFF))
        };
        // While the group's contents are edited the other widgets take nothing.
        if self.contents {
            minus(p)?;
        } else {
            p.press(REMOVE + index as i32, remove, minus)?;
        }
        if slot.key == "toggles" && !self.contents {
            let edit = contents_rect(rect);
            let word = otb_i18n::t("편집");
            p.press(CONTENT_EDIT, edit, |p| {
                p.fill(edit, 14.0, Color::from_rgba8(0x2D, 0x35, 0x3A, 0xC7))?;
                p.label(&word, 12.0, 400, TextAlign::Center, edit, WHITE)
            })?;
        }
        Ok(())
    }

    /// The hidden widgets and toggles, four to a row in a box over the board (`QuickWidgetPicker`).
    pub(super) fn draw_picker(&mut self, p: &mut Painter<'_, '_>, bottom: f32) -> WinResult<()> {
        self.pickable = self.board.items.iter().filter(|s| s.hidden).map(|s| s.key.clone()).collect();
        let lines = self.pickable.len().div_ceil(4);
        self.pick_rows = lines as f32 * 98.0;
        let any = !self.pickable.is_empty();
        let view = if any { 360.0f32.min(98.0f32.max(self.pick_rows)) } else { 40.0 };
        self.pick_view = view;
        self.pick_scroll = self.pick_scroll.clamp(0.0, (self.pick_rows - view).max(0.0));
        let height = 12.0 + 40.0 + view + 10.0;
        let left = (p.width - 336.0) / 2.0;
        let top = 40.0f32.max(bottom + 4.0 - height);
        self.pick_box = Rect::from_ltrb(left, top, left + 336.0, top + height);
        p.fill(self.pick_box, 26.0, Color::from_rgba8(0x1B, 0x23, 0x30, 0xF4))?;
        p.outline(Rect::from_ltrb(left + 0.5, top + 0.5, left + 335.5, top + height - 0.5), 26.0, 1.0, Color::from_rgba8(255, 255, 255, 0x38))?;
        // Presses inside stay here.
        p.spot(PICK_BOX, self.pick_box);
        let (ink, soft) = (p.ink(), p.muted());
        let (x, mut y) = (left + 8.0, top + 12.0);
        p.label(&otb_i18n::t("항목 추가"), 17.0, 600, TextAlign::Leading, Rect::from_ltrb(x + 8.0, y + 2.0, x + 300.0, y + 32.0), ink)?;
        y += 40.0;
        if !any {
            return p.label(&otb_i18n::t("추가할 수 있는 항목이 없습니다"), 13.0, 400, TextAlign::Leading, Rect::from_ltrb(x + 8.0, y, x + 312.0, y + 30.0), soft);
        }
        let keys = self.pickable.clone();
        let scroll = self.pick_scroll;
        let dark = Color::from_rgba8(25, 34, 30, 255);
        p.clipped(Rect::from_ltrb(left, y, left + 336.0, y + view), |p| {
            for (i, key) in keys.iter().enumerate() {
                let (item_left, item_top) = (x + (i % 4) as f32 * 80.0, y + (i / 4) as f32 * 98.0 - scroll);
                if item_top + 96.0 < y || item_top > y + view {
                    continue;
                }
                let item = Rect::from_ltrb(item_left + 1.0, item_top + 1.0, item_left + 79.0, item_top + 97.0);
                let glyph = quick_model::find(key).map_or(
                    match key.as_str() {
                        "brightness" => "brightness",
                        "volume" => "volume",
                        "media" => "play",
                        _ => "apps",
                    },
                    |s| s.icon,
                );
                let title = Self::title_of(key);
                p.press(PICK + i as i32, item, |p| {
                    let (cx, cy) = ((item.left + item.right) / 2.0, item.top + 7.0 + 21.5);
                    p.circle(Point::new(cx, cy), 21.5, WHITE)?;
                    p.named(glyph, Point::new(cx, cy), 24.0, dark, None)?;
                    p.label(&title, 11.5, 400, TextAlign::Center, Rect::from_ltrb(item.left + 1.0, cy + 27.5, item.right - 1.0, cy + 59.5), ink)
                })?;
            }
            Ok(())
        })
    }

    /// Pointer messages in edit mode before the buttons: a press outside the list closes it; a press on a widget
    /// (not its "−" or "편집") starts a drag; the drag follows and ends.
    pub(super) fn edit_pointer(&mut self, message: u32, at: Point) -> bool {
        if self.picking {
            if message == WM_LBUTTONDOWN && !inside(self.pick_box, at) {
                self.picking = false;
                return true;
            }
            return false;
        }
        if self.drag.is_some() {
            if message == WM_MOUSEMOVE {
                self.drag_to(at);
            } else if message == WM_LBUTTONUP {
                self.drag_to(at);
                self.end_drag(false);
            }
            return true;
        }
        if message != WM_LBUTTONDOWN || at.y < self.view.top || at.y >= self.view.bottom {
            return false;
        }
        let mut next = Drag::default();
        if self.contents {
            if let Some((key, _)) = self.member_rects.iter().rev().find(|(_, r)| inside(*r, at)) {
                (next.key, next.member) = (key.clone(), true);
            }
        } else if let Some((key, rect)) = self.frames.iter().rev().find(|(_, r)| inside(*r, at)).cloned() {
            if inside(remove_rect(rect), at) || (key == "toggles" && inside(contents_rect(rect), at)) {
                return false;
            }
            let Some(saved) = self.board.find(&key).cloned() else { return false };
            next.sizing = inside(grip_rect(rect), at);
            (next.key, next.original, next.before) = (key, saved, self.board.items.clone());
        }
        if next.key.is_empty() {
            return false;
        }
        next.origin = Point::new(at.x, at.y + self.scroll);
        next.at = at;
        self.drag = Some(next);
        true
    }

    fn drag_to(&mut self, at: Point) {
        let (step, row_step, scroll) = (self.step, self.row_step, self.scroll);
        let Some(drag) = self.drag.as_mut() else { return };
        drag.at = at;
        let (dx, dy) = (at.x - drag.origin.x, at.y + scroll - drag.origin.y);
        if dx.abs() > 4.0 || dy.abs() > 4.0 {
            drag.moved = true;
        }
        if drag.member || step <= 0.0 {
            return;
        }
        let Some(previous) = self.board.find(&drag.key).cloned() else { return };
        let original = &drag.original;
        let (mut w, mut h, mut column, mut row) = (original.columns, original.rows, original.x, original.y);
        let mut upright = false;
        if drag.sizing {
            w = snap(original.columns as f32 + dx / step, previous.columns, 4);
            h = snap(original.rows as f32 + dy / row_step, previous.rows, 5);
            if drag.key == "media" {
                (w, h) = (w.max(2), h.max(2));
            }
            if quick_model::slider(&drag.key) {
                upright = h > 1 && (w == 1 || (dy / row_step).abs() > (dx / step).abs());
                if upright {
                    w = 1;
                } else {
                    h = 1;
                }
            }
            column = column.min(4 - w);
        } else {
            column = (column + (dx / step).round() as i32).clamp(0, 4 - w);
            row = (row + (dy / row_step).round() as i32).clamp(0, MAXIMUM_ROW);
        }
        if (previous.x, previous.y, previous.columns, previous.rows) == (column, row, w, h) {
            return;
        }
        let (key, sizing, before) = (drag.key.clone(), drag.sizing, drag.before.clone());
        self.board.items = before;
        if sizing {
            self.board.resize(&key, w, h, upright);
        } else {
            self.board.move_to(&key, column, row);
        }
    }

    /// The drag ends: a widget's new place is saved (or the board put back when cancelled); a toggle dropped on
    /// another moves beside it, dropped on the board it comes out of the group to that cell.
    pub(super) fn end_drag(&mut self, cancelled: bool) {
        let Some(done) = self.drag.take() else { return };
        if !done.member {
            if cancelled {
                self.board.items = done.before;
            } else if done.moved {
                self.board.save(&self.store);
            }
            return;
        }
        if cancelled || !done.moved {
            return;
        }
        if !inside(self.group, done.at) {
            if done.at.y >= self.view.top && done.at.y < self.view.bottom {
                self.extract_member(&done.key, Some(done.at));
            }
            return;
        }
        let target = self.member_rects.iter().find(|(key, r)| *key != done.key && inside(*r, done.at)).map(|(k, r)| (k.clone(), done.at.x > (r.left + r.right) / 2.0));
        if let Some((key, after)) = target
            && let Some(next) = self.order.moved(&done.key, &key, after)
            && next.save(&self.store)
        {
            self.order = next;
            self.members = self.order.members().into_iter().map(str::to_owned).collect();
        }
    }

    /// A toggle out of the group onto the board (at `at`, else its first free place).
    pub(super) fn extract_member(&mut self, key: &str, at: Option<Point>) {
        let Some(next) = self.order.extracted(key) else { return };
        if !next.save(&self.store) {
            return;
        }
        self.order = next;
        self.members = self.order.members().into_iter().map(str::to_owned).collect();
        let was_hidden = self.board.find(key).is_none_or(|s| s.hidden);
        if self.contents {
            self.set_contents(false);
        }
        self.board.set_hidden(key, false);
        if was_hidden {
            self.board.resize(key, 1, 1, false);
            self.board.place_first(key);
        }
        if let Some(at) = at
            && self.step > 0.0
        {
            let column = ((at.x - LEFT) / self.step).floor().max(0.0) as i32;
            let row = ((at.y - self.view.top + self.scroll) / self.row_step).floor().max(0.0) as i32;
            self.board.move_to(key, column, row);
        }
        self.board.save(&self.store);
    }

    /// The edit keys (`Pressed` from `kRemove` up); true when the id was one of them.
    pub(super) fn edit_pressed(&mut self, id: i32) -> bool {
        match id {
            PICK.. => {
                if let Some(key) = self.pickable.get((id - PICK) as usize).cloned() {
                    // A grouped toggle comes out of the group; anything else is shown again.
                    self.picking = false;
                    if self.order.contains(&key) {
                        self.extract_member(&key, None);
                    } else {
                        self.board.set_hidden(&key, false);
                        self.board.save(&self.store);
                    }
                }
            }
            PICK_BOX => {}
            CONTENT_EDIT => self.set_contents(true),
            ADD_ITEM => {
                self.picking = true;
                self.pick_scroll = 0.0;
            }
            RESET_BOARD => {
                if self.contents {
                    self.set_contents(false);
                }
                self.board.reset();
                self.board.save(&self.store);
            }
            REMOVE..CONTENT_EDIT => {
                if let Some(slot) = self.shown.get((id - REMOVE) as usize) {
                    let key = slot.key.clone();
                    self.board.set_hidden(&key, true);
                    self.board.save(&self.store);
                }
            }
            _ => return false,
        }
        true
    }

    /// Escape: the list closes, a drag is cancelled, editing ends; false when none was going on.
    pub(super) fn edit_back(&mut self) -> bool {
        if self.picking {
            self.picking = false;
        } else if self.drag.is_some() {
            self.end_drag(true);
        } else if self.editing {
            self.set_editing(false);
        } else {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_snap_past_six_tenths_of_a_cell() {
        assert_eq!(snap(2.5, 2, 4), 2);
        assert_eq!(snap(2.6, 2, 4), 3);
        assert_eq!(snap(9.0, 2, 4), 4);
        assert_eq!(snap(1.4, 2, 4), 1);
        assert_eq!(snap(1.5, 2, 4), 2);
        assert_eq!(snap(-3.0, 3, 5), 1);
    }

    #[test]
    fn dragging_a_widget_moves_it_by_whole_cells_and_escape_puts_it_back() {
        let mut q = Quick::new(otb_storage::DataStore::from_env(), super::super::QuickServices::default());
        q.board.items = crate::quick_model::defaults();
        (q.editing, q.step, q.row_step, q.view) = (true, 88.5, 70.0, Rect::from_ltrb(0.0, 100.0, 380.0, 600.0));
        q.frames = vec![("theme".into(), Rect::from_ltrb(283.0, 310.0, 343.0, 370.0))];
        assert!(q.edit_pointer(WM_LBUTTONDOWN, Point::new(300.0, 345.0)));
        q.drag_to(Point::new(300.0 - 3.0 * 88.5, 345.0));
        assert_eq!(q.board.find("theme").map(|s| (s.x, s.y)), Some((0, 3)), "three columns left");
        assert!(q.edit_back(), "Escape cancels the drag");
        assert_eq!(q.board.find("theme").map(|s| (s.x, s.y)), Some((3, 3)));
        assert!(q.edit_back() && !q.editing, "then leaves editing");
        assert!(!q.edit_back());
    }
}
