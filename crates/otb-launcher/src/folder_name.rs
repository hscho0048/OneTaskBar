//! The open folder's name typed in place (`FolderName.cpp`, the C# folderName box: 18 semibold, at most 48
//! characters), in Start and all apps. The panel's one text field is borrowed for it: while a folder is being named the
//! search box shows its placeholder and typing does not go to the search. Enter or leaving keeps the name; Escape
//! leaves it as it was.

use std::cell::RefCell;

use otb_core::{Color, Rect};
use otb_widgets::TextField;
use otb_widgets::text::TextAlign;
use windows::Win32::Foundation::HWND;
use windows::core::Result as WinResult;

use crate::panel::{Painter, now_ms};

const MAX_CHARS: usize = 48;

/// The folder being named (its key), if any.
#[derive(Default)]
pub struct FolderName {
    key: Option<String>,
}

impl FolderName {
    pub fn active(&self) -> bool {
        self.key.is_some()
    }

    /// Takes the keyboard with `name` selected ("폴더 이름 변경", or a press on the name).
    pub fn begin(&mut self, field: &RefCell<TextField>, window: isize, key: &str, name: &str) {
        self.key = Some(key.to_owned());
        let mut field = field.borrow_mut();
        otb_widgets::text_field_host::set_focus(&mut field, HWND(window as *mut _), true, now_ms());
        field.set_text(name, now_ms());
        field.select_all();
    }

    /// Keeps a changed name in `file` (true when it was written), and gives the field back to the search.
    pub fn commit(&mut self, field: &RefCell<TextField>, store: &otb_storage::DataStore, file: &str) -> bool {
        let Some(key) = self.key.take() else { return false };
        let name: String = field.borrow().shown().trim().chars().take(MAX_CHARS).collect();
        field.borrow_mut().clear(now_ms());
        store.rename_folder(file, &key, &name).unwrap_or(false)
    }

    /// Escape: the name stays as it was.
    pub fn cancel(&mut self, field: &RefCell<TextField>) {
        if self.key.take().is_some() {
            field.borrow_mut().clear(now_ms());
        }
    }

    /// The name field over the folder's heading (with a line under it).
    pub fn draw(&self, p: &mut Painter<'_, '_>, field: &RefCell<TextField>, rect: Rect, ink: Color, soft: Color) -> WinResult<()> {
        p.text_field(&mut field.borrow_mut(), rect, 16.0, ink, &otb_i18n::t("폴더 이름"), soft)?;
        p.fill(Rect::from_ltrb(rect.left, rect.bottom - 4.0, rect.right, rect.bottom - 2.5), 0.75, Color::new(0x8D as f32 / 255.0, 0xB7 as f32 / 255.0, 1.0, 1.0))
    }

    /// The search box while the field is borrowed: its placeholder only.
    pub fn draw_placeholder(p: &mut Painter<'_, '_>, rect: Rect, soft: Color) -> WinResult<()> {
        p.label(&otb_i18n::t("앱, 설정 및 파일 검색"), 14.0, 400, TextAlign::Leading, rect, soft)
    }
}
