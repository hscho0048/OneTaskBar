//! `WH_MOUSE_LL` feeder for [`OutsideClickManager`] (`native/src/ui/OutsideClick.h`, §9 Phase 3 #3).
//!
//! One hook per UI thread. Low-level mouse hooks are delivered on the installing thread through its message
//! loop, so the `Rc`-based manager is only ever touched from that thread. The hook never swallows a click and
//! skips all work while no popup is registered.

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};

use otb_core::Point;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, HC_ACTION, HHOOK, MSLLHOOKSTRUCT, SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL,
    WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONDOWN, WM_XBUTTONDOWN,
};

use crate::outside_click::OutsideClickManager;

thread_local! {
    static TARGET: RefCell<Option<OutsideClickManager>> = const { RefCell::new(None) };
}

/// True for the button-down messages that dismiss popups.
#[inline]
pub fn is_dismissing_message(msg: u32) -> bool {
    matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN)
}

/// Routes one hook event to the thread's manager. Screen coordinates are physical pixels.
/// Returns how many popups were dismissed.
pub fn route_click(msg: u32, screen: Point) -> usize {
    if !is_dismissing_message(msg) {
        return 0;
    }
    // Clone out so callbacks may install/uninstall without a live `RefCell` borrow.
    let Some(mgr) = TARGET.with(|t| t.borrow().clone()) else {
        return 0;
    };
    if mgr.active_count() == 0 {
        return 0;
    }
    mgr.dispatch_click(screen)
}

unsafe extern "system" fn mouse_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 {
        // SAFETY: for `HC_ACTION` + `WH_MOUSE_LL`, `lparam` points to a valid `MSLLHOOKSTRUCT`.
        let pt = unsafe { (*(lparam.0 as *const MSLLHOOKSTRUCT)).pt };
        // A panic must never unwind across the FFI boundary into the OS.
        let _ = catch_unwind(AssertUnwindSafe(|| {
            route_click(wparam.0 as u32, Point::new(pt.x as f32, pt.y as f32));
        }));
    }
    // SAFETY: forwards the untouched event down the hook chain.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// RAII global mouse hook bound to the creating thread (unhooks and detaches the manager on drop).
pub struct OutsideClickHook {
    hook: HHOOK,
}

impl OutsideClickHook {
    /// Installs the hook for `manager` on the current (UI) thread. Fails if one is already installed here.
    pub fn install(manager: OutsideClickManager) -> windows::core::Result<Self> {
        if TARGET.with(|t| t.borrow().is_some()) {
            return Err(windows::core::Error::new(
                windows::Win32::Foundation::ERROR_ALREADY_EXISTS.to_hresult(),
                "OutsideClickHook already installed on this thread",
            ));
        }
        // SAFETY: installs a low-level hook for this thread; removed in `Drop`.
        let hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), None, 0) }?;
        TARGET.with(|t| *t.borrow_mut() = Some(manager));
        Ok(Self { hook })
    }
}

impl Drop for OutsideClickHook {
    fn drop(&mut self) {
        TARGET.with(|t| *t.borrow_mut() = None);
        // SAFETY: `hook` was returned by `SetWindowsHookExW` and is unhooked exactly once.
        unsafe {
            let _ = UnhookWindowsHookEx(self.hook);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use otb_core::Rect;
    use windows::Win32::UI::WindowsAndMessaging::{WM_LBUTTONUP, WM_MOUSEMOVE};

    use super::*;

    #[test]
    fn routes_only_button_downs_to_the_thread_manager() {
        let mgr = OutsideClickManager::new();
        let hits = Rc::new(Cell::new(0u32));
        let h = Rc::clone(&hits);
        let _tok = mgr.register(Rect::from_xywh(0.0, 0.0, 10.0, 10.0), true, None, Box::new(move || h.set(h.get() + 1)));

        // No target installed on this thread yet.
        assert_eq!(route_click(WM_LBUTTONDOWN, Point::new(500.0, 500.0)), 0);

        TARGET.with(|t| *t.borrow_mut() = Some(mgr.clone()));
        assert_eq!(route_click(WM_MOUSEMOVE, Point::new(500.0, 500.0)), 0);
        assert_eq!(route_click(WM_LBUTTONUP, Point::new(500.0, 500.0)), 0);
        assert_eq!(route_click(WM_LBUTTONDOWN, Point::new(5.0, 5.0)), 0, "inside popup");
        assert_eq!(route_click(WM_RBUTTONDOWN, Point::new(500.0, 500.0)), 1);
        assert_eq!(hits.get(), 1);
        TARGET.with(|t| *t.borrow_mut() = None);
    }
}
