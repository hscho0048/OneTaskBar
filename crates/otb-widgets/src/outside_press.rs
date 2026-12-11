//! A press anywhere outside an area, for a popup that closes on it (`OutsideClick`, the island's card): a
//! low-level mouse hook on a thread of its own, so the system's mouse never waits for the owner's UI thread to
//! pump (it may be drawing or waiting for the compositor). The press is posted to the owner's window; the hook
//! lives exactly as long as this value.

use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::thread::JoinHandle;

use parking_lot::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, MSG, MSLLHOOKSTRUCT, PostMessageW, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, WH_MOUSE_LL, WM_QUIT,
};

/// What the hook thread knows: where the popup is, and whom to tell.
struct Watch {
    area: RECT,
    target: isize,
    message: u32,
}

static WATCH: Mutex<Option<Watch>> = Mutex::new(None);

unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 && crate::outside_click_hook::is_dismissing_message(wparam.0 as u32) {
        // SAFETY: for `HC_ACTION` + `WH_MOUSE_LL`, `lparam` points to a valid `MSLLHOOKSTRUCT`.
        let pt = unsafe { (*(lparam.0 as *const MSLLHOOKSTRUCT)).pt };
        if let Some(watch) = WATCH.lock().as_ref() {
            let r = watch.area;
            if !(pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom) {
                // SAFETY: a stale window only makes the post fail.
                let _ = unsafe { PostMessageW(Some(HWND(watch.target as *mut _)), watch.message, WPARAM(0), LPARAM(0)) };
            }
        }
    }
    // SAFETY: passes the untouched event down the chain; the hook never swallows a press.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Watches for a press outside `area` (screen pixels) and posts `message` to `target` for each; one at a time.
pub struct OutsidePress {
    thread: Arc<AtomicIsize>,
    worker: Option<JoinHandle<()>>,
}

impl OutsidePress {
    pub fn start(target: HWND, message: u32, area: RECT) -> Self {
        *WATCH.lock() = Some(Watch { area, target: target.0 as isize, message });
        let thread = Arc::new(AtomicIsize::new(0));
        let id = Arc::clone(&thread);
        let worker = std::thread::Builder::new()
            .name("otb-outside-press".into())
            .spawn(move || {
                // SAFETY: the hook is installed and removed on this thread, whose loop delivers its events.
                unsafe {
                    id.store(GetCurrentThreadId() as isize, Ordering::Release);
                    let Ok(installed) = SetWindowsHookExW(WH_MOUSE_LL, Some(hook), None, 0) else { return };
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    let _ = UnhookWindowsHookEx(installed);
                }
            })
            .ok();
        Self { thread, worker }
    }

    /// The popup moved or changed size.
    pub fn set_area(&self, area: RECT) {
        if let Some(watch) = WATCH.lock().as_mut() {
            watch.area = area;
        }
    }
}

impl Drop for OutsidePress {
    fn drop(&mut self) {
        *WATCH.lock() = None;
        // The thread may not have started its loop yet: ask until it has an id, then wait for it.
        if let Some(worker) = self.worker.take() {
            loop {
                let id = self.thread.load(Ordering::Acquire);
                // SAFETY: ends the hook thread's message loop.
                if id != 0 && unsafe { PostThreadMessageW(id as u32, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok() {
                    break;
                }
                if worker.is_finished() {
                    break;
                }
                std::thread::yield_now();
            }
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hook_thread_starts_and_stops_at_once() {
        let started = std::time::Instant::now();
        for _ in 0..3 {
            let press = OutsidePress::start(HWND::default(), 0x8000, RECT { left: 0, top: 0, right: 10, bottom: 10 });
            press.set_area(RECT { left: 0, top: 0, right: 20, bottom: 20 });
            assert!(WATCH.lock().as_ref().is_some_and(|w| w.area.right == 20));
            drop(press);
            assert!(WATCH.lock().is_none());
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "no waiting on the hook thread");
    }
}
