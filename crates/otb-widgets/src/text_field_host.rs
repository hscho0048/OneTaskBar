//! Win32 host for [`TextField`]: IMM32 composition, candidate placement and clipboard
//! (`native/src/ui/TextField.cpp:25-215`, §9 Phase 3 #3).
//!
//! Call [`handle_message`] from the window procedure before default handling. It returns `None` when the
//! message is not for the field; otherwise the outcome says whether the text changed (the caller then redraws
//! and raises its own "changed" notification).

use std::ffi::c_void;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, POINT};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Input::Ime::{
    CANDIDATEFORM, CFS_CANDIDATEPOS, CFS_POINT, COMPOSITIONFORM, CPS_CANCEL, GCS_COMPSTR, GCS_RESULTSTR, HIMC,
    ImmGetCompositionStringW, ImmGetContext, ImmNotifyIME, ImmReleaseContext, ImmSetCandidateWindow,
    ImmSetCompositionWindow, NI_COMPOSITIONSTR,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_BACK, VK_CONTROL, VK_DELETE, VK_END, VK_HOME, VK_LEFT, VK_RIGHT, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    WM_CHAR, WM_IME_CHAR, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION, WM_KEYDOWN,
};

use crate::text_field::TextField;

const CF_UNICODETEXT: u32 = 13;
/// Upper bound for one clipboard read (characters); a one-line field never needs more.
const MAX_CLIPBOARD_UNITS: usize = 64 * 1024;

/// Result of a handled message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostOutcome {
    /// Text, selection or composition changed and the field should repaint.
    pub changed: bool,
}

/// RAII `HIMC` borrowed from a window.
struct ImeContext {
    window: HWND,
    himc: HIMC,
}

impl ImeContext {
    fn open(window: HWND) -> Option<Self> {
        // SAFETY: `window` is the caller's live window; the context is released in `Drop`.
        let himc = unsafe { ImmGetContext(window) };
        (!himc.0.is_null()).then_some(Self { window, himc })
    }

    fn string(&self, which: u32) -> String {
        // SAFETY: sizes the buffer first, then reads exactly that many bytes into a `u16` buffer.
        unsafe {
            let bytes = ImmGetCompositionStringW(self.himc, windows::Win32::UI::Input::Ime::IME_COMPOSITION_STRING(which), None, 0);
            if bytes <= 0 {
                return String::new();
            }
            let mut buf = vec![0u16; bytes as usize / 2];
            let got = ImmGetCompositionStringW(
                self.himc,
                windows::Win32::UI::Input::Ime::IME_COMPOSITION_STRING(which),
                Some(buf.as_mut_ptr().cast::<c_void>()),
                (buf.len() * 2) as u32,
            );
            buf.truncate(got.max(0) as usize / 2);
            String::from_utf16_lossy(&buf)
        }
    }

    /// Anchors the composition and candidate windows under the caret (`TextField.cpp:112-122`).
    fn place_candidates(&self, field: &TextField) {
        let scale = if field.draw_scale > 0.0 { field.draw_scale } else { 1.0 };
        let at = POINT {
            x: (field.caret_point.x * scale) as i32,
            y: ((field.caret_point.y + field.caret_height) * scale) as i32,
        };
        let comp = COMPOSITIONFORM { dwStyle: CFS_POINT, ptCurrentPos: at, rcArea: Default::default() };
        let cand = CANDIDATEFORM { dwIndex: 0, dwStyle: CFS_CANDIDATEPOS, ptCurrentPos: at, rcArea: Default::default() };
        // SAFETY: forms are fully initialised and outlive the calls.
        unsafe {
            let _ = ImmSetCompositionWindow(self.himc, &comp);
            let _ = ImmSetCandidateWindow(self.himc, &cand);
        }
    }
}

impl Drop for ImeContext {
    fn drop(&mut self) {
        // SAFETY: releases the context obtained in `open`.
        unsafe {
            let _ = ImmReleaseContext(self.window, self.himc);
        }
    }
}

/// Puts `text` on the clipboard as `CF_UNICODETEXT`. Returns `false` if the clipboard could not be written.
pub fn clipboard_set_text(window: HWND, text: &str) -> bool {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    // SAFETY: standard clipboard protocol; ownership of `mem` moves to the system only if `SetClipboardData` succeeds.
    unsafe {
        if OpenClipboard(Some(window)).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let mut ok = false;
        if let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let dst = GlobalLock(mem).cast::<u16>();
            if dst.is_null() {
                let _ = GlobalFree(Some(mem));
            } else {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
                let _ = GlobalUnlock(mem);
                if SetClipboardData(CF_UNICODETEXT, Some(HANDLE(mem.0))).is_ok() {
                    ok = true;
                } else {
                    let _ = GlobalFree(Some(mem));
                }
            }
        }
        let _ = CloseClipboard();
        ok
    }
}

/// Reads `CF_UNICODETEXT`, bounded by both the allocation size and [`MAX_CLIPBOARD_UNITS`].
pub fn clipboard_get_text(window: HWND) -> Option<String> {
    // SAFETY: the locked block is only read up to its reported size and unlocked before the clipboard closes.
    unsafe {
        OpenClipboard(Some(window)).ok()?;
        let mut out = None;
        if let Ok(handle) = GetClipboardData(CF_UNICODETEXT) {
            let mem = HGLOBAL(handle.0);
            let units = (GlobalSize(mem) / 2).min(MAX_CLIPBOARD_UNITS);
            let src = GlobalLock(mem).cast::<u16>();
            if !src.is_null() {
                let all = std::slice::from_raw_parts(src, units);
                let end = all.iter().position(|&u| u == 0).unwrap_or(all.len());
                out = Some(String::from_utf16_lossy(&all[..end]));
                let _ = GlobalUnlock(mem);
            }
        }
        let _ = CloseClipboard();
        out
    }
}

/// Moves focus in or out. Leaving mid-composition keeps the half-typed syllable (the field commits it) and
/// cancels the IME's own copy so a late `WM_IME_COMPOSITION` cannot insert it twice.
pub fn set_focus(field: &mut TextField, window: HWND, focused: bool, now_ms: u64) {
    let composing = field.composing();
    field.set_focus(focused, now_ms);
    if !focused && composing && let Some(ime) = ImeContext::open(window) {
        // SAFETY: valid context; `CPS_CANCEL` discards the IME-side composition.
        unsafe {
            let _ = ImmNotifyIME(ime.himc, NI_COMPOSITIONSTR, CPS_CANCEL, 0);
        }
    }
}

fn key_down(vk: u16) -> bool {
    // SAFETY: read-only keyboard state query.
    unsafe { GetKeyState(i32::from(vk)) < 0 }
}

/// Handles one window message for a focused field. `None` = not handled.
pub fn handle_message(
    field: &mut TextField,
    window: HWND,
    msg: u32,
    wparam: usize,
    lparam: isize,
    now_ms: u64,
) -> Option<HostOutcome> {
    if !field.focused() {
        return None;
    }
    let yes = |changed| Some(HostOutcome { changed });
    match msg {
        WM_IME_STARTCOMPOSITION => {
            if let Some(ime) = ImeContext::open(window) {
                ime.place_candidates(field);
            }
            yes(false) // no default composition window: the text is drawn inside the field
        }
        WM_IME_COMPOSITION => {
            let ime = ImeContext::open(window)?;
            let flags = lparam as u32;
            let result = (flags & GCS_RESULTSTR.0 != 0).then(|| ime.string(GCS_RESULTSTR.0));
            let comp = (flags & GCS_COMPSTR.0 != 0).then(|| ime.string(GCS_COMPSTR.0));
            field.update_ime(result.as_deref(), comp.as_deref(), now_ms);
            ime.place_candidates(field);
            yes(true)
        }
        WM_IME_ENDCOMPOSITION => yes(field.clear_composition(now_ms)),
        WM_IME_CHAR => yes(false), // already taken from `GCS_RESULTSTR`
        WM_CHAR => {
            let unit = wparam as u16;
            if unit < 0x20 || unit == 0x7F {
                // Ctrl+A/C/V/X and Backspace are acted on in `WM_KEYDOWN`; just swallow the control char.
                return matches!(unit, 0x01 | 0x03 | 0x08 | 0x16 | 0x18).then_some(HostOutcome { changed: false });
            }
            field.insert_utf16_unit(unit, now_ms);
            yes(true)
        }
        WM_KEYDOWN => {
            if field.composing() {
                return None; // the IME owns the keys while composing
            }
            let shift = key_down(VK_SHIFT.0);
            let ctrl = key_down(VK_CONTROL.0);
            let vk = wparam as u16;
            match vk {
                v if v == VK_LEFT.0 => field.move_left(shift, now_ms),
                v if v == VK_RIGHT.0 => field.move_right(shift, now_ms),
                v if v == VK_HOME.0 => field.home(shift, now_ms),
                v if v == VK_END.0 => field.end(shift, now_ms),
                v if v == VK_BACK.0 => field.backspace(now_ms),
                v if v == VK_DELETE.0 => field.delete(now_ms),
                0x41 if ctrl => field.select_all(),
                0x43 | 0x58 if ctrl => {
                    // A password is never copied (`selected_text` is `None` when masked).
                    if let Some(sel) = field.selected_text() {
                        clipboard_set_text(window, &sel);
                        if vk == 0x58 {
                            field.erase_selection();
                        }
                    }
                }
                0x56 if ctrl => {
                    if let Some(text) = clipboard_get_text(window) {
                        field.paste(&text, now_ms);
                    }
                }
                _ => return None,
            }
            yes(true)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_everything_while_unfocused_and_unrelated_messages() {
        let mut f = TextField::new(10);
        let hwnd = HWND(std::ptr::null_mut());
        assert!(handle_message(&mut f, hwnd, WM_CHAR, 'a' as usize, 0, 0).is_none());
        f.set_focus(true, 0);
        assert!(handle_message(&mut f, hwnd, 0x0200, 0, 0, 0).is_none(), "WM_MOUSEMOVE");
        let out = handle_message(&mut f, hwnd, WM_CHAR, 'a' as usize, 0, 0).expect("char");
        assert!(out.changed);
        assert_eq!(f.committed(), "a");
        assert_eq!(handle_message(&mut f, hwnd, WM_CHAR, 0x08, 0, 0), Some(HostOutcome { changed: false }));
        assert!(handle_message(&mut f, hwnd, WM_CHAR, 0x0A, 0, 0).is_none());
        let end = handle_message(&mut f, hwnd, WM_IME_ENDCOMPOSITION, 0, 0, 0).expect("end");
        assert!(!end.changed);
    }
}
