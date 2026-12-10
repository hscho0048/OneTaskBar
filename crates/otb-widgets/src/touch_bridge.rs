//! `WM_POINTER*` -> [`TouchInput`] bridge (`native/src/ui/TouchInput.cpp:175-200`, §9 Phase 3 #3).
//!
//! Call [`handle_window_message`] first thing in a window procedure; when it returns `true` the message was
//! consumed. Emitted mouse events are queued, so the caller drains `TouchInput::drain()` after it returns.

use otb_core::Point;
use windows::Win32::UI::Input::Pointer::{
    GetPointerType, POINTER_FLAG_CANCELED, POINTER_FLAG_INCONTACT, POINTER_FLAG_PRIMARY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    PT_TOUCH, WM_CANCELMODE,
    WM_CAPTURECHANGED, WM_POINTERCAPTURECHANGED, WM_POINTERDOWN, WM_POINTERENTER, WM_POINTERLEAVE,
    WM_POINTERUP, WM_POINTERUPDATE,
};

use crate::touch_input::{PointerEventKind, PointerSample, TouchInput, TouchScroll};

#[inline]
fn pointer_id(wparam: usize) -> u32 {
    (wparam & 0xFFFF) as u32
}

#[inline]
fn pointer_flags(wparam: usize) -> u32 {
    ((wparam >> 16) & 0xFFFF) as u32
}

/// `GET_X_LPARAM` / `GET_Y_LPARAM`: signed 16-bit screen coordinates.
#[inline]
fn screen_point(lparam: isize) -> Point {
    Point::new(f32::from(lparam as i16), f32::from((lparam >> 16) as i16))
}

/// Pure translation of one pointer message. `is_touch` is `Some(true/false)` when the pointer type is known and
/// `None` when it could not be queried. Returns `None` for messages the adapter must ignore.
pub fn sample_from_message(
    msg: u32,
    wparam: usize,
    lparam: isize,
    is_touch: Option<bool>,
    known_contact: bool,
    now_ms: u64,
    dpi_scale: f32,
) -> Option<PointerSample> {
    if !matches!(
        msg,
        WM_POINTERDOWN
            | WM_POINTERUPDATE
            | WM_POINTERUP
            | WM_POINTERENTER
            | WM_POINTERLEAVE
            | WM_POINTERCAPTURECHANGED
    ) {
        return None;
    }
    if matches!(is_touch, Some(false)) || (is_touch.is_none() && !known_contact) {
        return None;
    }
    let flags = pointer_flags(wparam);
    let in_contact = flags & POINTER_FLAG_INCONTACT.0 != 0;
    let kind = if msg == WM_POINTERCAPTURECHANGED || flags & POINTER_FLAG_CANCELED.0 != 0 {
        PointerEventKind::CaptureChanged
    } else if msg == WM_POINTERLEAVE {
        if in_contact {
            return None;
        }
        PointerEventKind::Cancel
    } else if msg == WM_POINTERDOWN {
        PointerEventKind::Down
    } else if msg == WM_POINTERUP {
        PointerEventKind::Up
    } else {
        PointerEventKind::Update
    };
    Some(PointerSample {
        kind,
        id: pointer_id(wparam),
        primary: flags & POINTER_FLAG_PRIMARY.0 != 0,
        in_contact,
        screen_point: screen_point(lparam),
        time_ms: now_ms,
        dpi_scale,
    })
}

/// One window-procedure message. `window` is the raw `HWND`, used to ignore `WM_CAPTURECHANGED` handovers to itself.
#[derive(Debug, Clone, Copy)]
pub struct WindowMessage {
    pub window: isize,
    pub msg: u32,
    pub wparam: usize,
    pub lparam: isize,
}

/// Feeds a window message into `touch`. Returns `true` when the message was consumed.
pub fn handle_window_message(
    touch: &mut TouchInput,
    message: WindowMessage,
    now_ms: u64,
    dpi_scale: f32,
    scroll_mode: TouchScroll,
) -> bool {
    let WindowMessage { window, msg, wparam, lparam } = message;
    if msg == WM_CANCELMODE && touch.active() {
        touch.cancel();
        return true;
    }
    if msg == WM_CAPTURECHANGED && touch.active() && !touch.panning() && lparam != window {
        touch.cancel();
    }
    let id = pointer_id(wparam);
    let known = touch.active_contact() == Some(id) || touch.is_recent(id, now_ms);
    if msg == WM_POINTERCAPTURECHANGED && touch.active_contact() == Some(id) {
        touch.cancel();
        return true;
    }
    let is_touch = if matches!(
        msg,
        WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP | WM_POINTERENTER | WM_POINTERLEAVE | WM_POINTERCAPTURECHANGED
    ) {
        let mut ty = Default::default();
        // SAFETY: read-only query of the pointer type for the id carried by the message.
        unsafe { GetPointerType(id, &mut ty) }.ok().map(|()| ty == PT_TOUCH)
    } else {
        None
    };
    match sample_from_message(msg, wparam, lparam, is_touch, known, now_ms, dpi_scale) {
        Some(sample) => {
            touch.feed(sample, scroll_mode);
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn w(id: u32, flags: u32) -> usize {
        ((flags as usize) << 16) | id as usize
    }

    const fn wm(msg: u32, wparam: usize) -> WindowMessage {
        WindowMessage { window: 0, msg, wparam, lparam: 0 }
    }

    #[test]
    fn decodes_down_and_filters_non_touch_and_unknown_pointers() {
        let flags = POINTER_FLAG_PRIMARY.0 | POINTER_FLAG_INCONTACT.0;
        let lparam = (-20i16 as u16 as isize) << 16 | 300;
        let s = sample_from_message(WM_POINTERDOWN, w(7, flags), lparam, Some(true), false, 5, 1.5).expect("down");
        assert_eq!((s.kind, s.id, s.primary, s.in_contact), (PointerEventKind::Down, 7, true, true));
        assert_eq!((s.screen_point.x, s.screen_point.y), (300.0, -20.0));

        assert!(sample_from_message(WM_POINTERDOWN, w(7, flags), 0, Some(false), true, 5, 1.0).is_none(), "pen/mouse");
        assert!(sample_from_message(WM_POINTERUPDATE, w(7, flags), 0, None, false, 5, 1.0).is_none(), "unknown id");
        assert!(sample_from_message(WM_POINTERUPDATE, w(7, flags), 0, None, true, 5, 1.0).is_some());
        assert!(sample_from_message(0x0200, w(7, flags), 0, Some(true), true, 5, 1.0).is_none(), "WM_MOUSEMOVE");
    }

    #[test]
    fn leave_cancels_only_out_of_contact_and_cancel_flag_wins() {
        let leave_out = sample_from_message(WM_POINTERLEAVE, w(1, 0), 0, Some(true), true, 0, 1.0).expect("leave");
        assert_eq!(leave_out.kind, PointerEventKind::Cancel);
        assert!(
            sample_from_message(WM_POINTERLEAVE, w(1, POINTER_FLAG_INCONTACT.0), 0, Some(true), true, 0, 1.0).is_none()
        );
        let cancelled =
            sample_from_message(WM_POINTERUP, w(1, POINTER_FLAG_CANCELED.0), 0, Some(true), true, 0, 1.0).expect("c");
        assert_eq!(cancelled.kind, PointerEventKind::CaptureChanged);
    }

    #[test]
    fn window_message_drives_touch_input_end_to_end() {
        let mut touch = TouchInput::new();
        let flags = POINTER_FLAG_PRIMARY.0 | POINTER_FLAG_INCONTACT.0;
        // Pointer id 9 is not a real pointer, so the type query fails and an unknown id is ignored.
        assert!(!handle_window_message(&mut touch, wm(WM_POINTERDOWN, w(9, flags)), 1, 1.0, TouchScroll::None));
        assert!(!touch.active());
        assert!(!handle_window_message(&mut touch, wm(WM_CANCELMODE, 0), 1, 1.0, TouchScroll::None));
    }
}
