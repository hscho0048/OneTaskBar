//! The dock's own auto-hide (`native/src/dock/DockAutoHide.cpp`): with the Windows taskbar set to hide, the dock goes
//! away 900 ms after it stops being used (230 ms in, 160 ms out, fading while it moves 8 DIPs) and comes back when the
//! pointer touches a 2 px strip at the screen's edge.
//!
//! Unlike the C++ 150 ms check while shown, nothing polls: leaving the dock schedules one look 900 ms later (the
//! loop's `next_wake`); the pointer still near the dock pushes it on by 150 ms; coming back cancels it.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetWindowLongPtrW, LWA_ALPHA, MA_NOACTIVATE,
    PostMessageW, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetLayeredWindowAttributes, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, WM_APP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{Result as WinResult, w};

/// Posted to the apps window when the pointer touches the reveal strip.
pub const REVEAL: u32 = WM_APP + 77;
pub const HIDE_DELAY_MS: u64 = 900;
/// Next look while the pointer lingers near the dock (`InUse`'s margin).
pub const NEAR_RECHECK_MS: u64 = 150;

/// The area around the dock that still counts as using it (`InUse`): 12 px around the pieces, 56 px down from the
/// pills' top (the bar and a little below it).
pub fn near(start: &RECT, status: &RECT, scale: f32, pointer: POINT) -> bool {
    let m = (12.0 * scale) as i32;
    let area = RECT { left: start.left - m, top: status.top - m, right: status.right + m, bottom: status.top + (56.0 * scale) as i32 };
    pointer.x >= area.left && pointer.x < area.right && pointer.y >= area.top && pointer.y < area.bottom
}

unsafe extern "system" fn edge_procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            // SAFETY: the apps window kept in the user data at creation; a stale one only makes the post fail.
            unsafe {
                let target = GetWindowLongPtrW(window, GWLP_USERDATA);
                let _ = PostMessageW(Some(HWND(target as *mut _)), REVEAL, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        // SAFETY: default handling.
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

/// The 2 px strip at the screen's edge that brings the dock back: all but invisible (alpha 1), yet it takes the
/// pointer; never activated.
pub struct RevealEdge {
    window: HWND,
}

impl RevealEdge {
    pub fn create(apps: HWND) -> WinResult<Self> {
        // SAFETY: class registration (repeats fail harmlessly) and a popup window destroyed in `Drop`.
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("OneTaskBar.Native.RevealEdge");
            let kind = WNDCLASSW { lpfnWndProc: Some(edge_procedure), hInstance: instance.into(), lpszClassName: class, ..Default::default() };
            RegisterClassW(&kind);
            let window = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                w!("One TaskBar \u{b7} reveal edge"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            SetWindowLongPtrW(window, GWLP_USERDATA, apps.0 as isize);
            let _ = SetLayeredWindowAttributes(window, Default::default(), 1, LWA_ALPHA);
            Ok(Self { window })
        }
    }

    /// Shows the strip along the monitor's bottom (or top) edge.
    pub fn show(&self, monitor: &RECT, at_top: bool) {
        let top = if at_top { monitor.top } else { monitor.bottom - 2 };
        // SAFETY: places and shows this object's own window without activating it.
        unsafe {
            let _ = SetWindowPos(self.window, None, monitor.left, top, monitor.right - monitor.left, 2, SWP_NOACTIVATE);
            let _ = ShowWindow(self.window, SW_SHOWNOACTIVATE);
        }
    }

    pub fn hide(&self) {
        // SAFETY: hides this object's own window.
        let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
    }
}

impl Drop for RevealEdge {
    fn drop(&mut self) {
        // SAFETY: destroys the window made in `create`.
        let _ = unsafe { DestroyWindow(self.window) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_area_near_the_dock_counts_as_in_use() {
        let start = RECT { left: 100, top: 902, right: 140, bottom: 942 };
        let status = RECT { left: 700, top: 900, right: 900, bottom: 944 };
        let at = |x, y| near(&start, &status, 1.0, POINT { x, y });
        assert!(at(500, 920), "over the bar");
        assert!(at(89, 890), "12 px around");
        assert!(!at(87, 920), "left of the margin");
        assert!(!at(500, 880), "above the margin");
        assert!(!at(500, 957), "below 56 px from the top");
        assert!(at(500, 955));
    }
}
