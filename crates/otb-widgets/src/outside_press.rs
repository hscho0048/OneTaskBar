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

/// What a hook thread knows: where its popup is, and whom to tell.
struct Watch {
    /// The hook thread that serves it (several popups may be open, each with its own hook).
    thread: u32,
    id: u64,
    area: RECT,
    target: isize,
    message: u32,
}

static WATCHES: Mutex<Vec<Watch>> = Mutex::new(Vec::new());
static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 && crate::outside_click_hook::is_dismissing_message(wparam.0 as u32) {
        // SAFETY: for `HC_ACTION` + `WH_MOUSE_LL`, `lparam` points to a valid `MSLLHOOKSTRUCT`.
        let pt = unsafe { (*(lparam.0 as *const MSLLHOOKSTRUCT)).pt };
        // SAFETY: the calling (hook) thread's id.
        let me = unsafe { GetCurrentThreadId() };
        if let Some(watch) = WATCHES.lock().iter().find(|w| w.thread == me && w.target != 0) {
            let r = watch.area;
            if !(pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom) {
                // The point goes with it (as a mouse message's lParam), for an owner that keeps some places its own.
                let at = ((pt.y as u16 as isize) << 16) | pt.x as u16 as isize;
                // SAFETY: a stale window only makes the post fail.
                let _ = unsafe { PostMessageW(Some(HWND(watch.target as *mut _)), watch.message, WPARAM(0), LPARAM(at)) };
            }
        }
    }
    // SAFETY: passes the untouched event down the chain; the hook never swallows a press.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Watches for a press outside `area` (screen pixels) and posts `message` to `target` for each; one at a time.
pub struct OutsidePress {
    id: u64,
    thread: Arc<AtomicIsize>,
    worker: Option<JoinHandle<()>>,
}

impl OutsidePress {
    pub fn start(target: HWND, message: u32, area: RECT) -> Self {
        let key = NEXT.fetch_add(1, Ordering::Relaxed);
        let thread = Arc::new(AtomicIsize::new(0));
        let id = Arc::clone(&thread);
        let target = target.0 as isize;
        let worker = std::thread::Builder::new()
            .name("otb-outside-press".into())
            .spawn(move || {
                // SAFETY: the hook is installed and removed on this thread, whose loop delivers its events.
                unsafe {
                    let me = GetCurrentThreadId();
                    WATCHES.lock().push(Watch { thread: me, id: key, area, target, message });
                    id.store(me as isize, Ordering::Release);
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
        Self { id: key, thread, worker }
    }

    /// Another popup takes the watch (or none, `HWND::default()`: it rests and posts nothing), so one hook thread
    /// serves popups that open one at a time.
    pub fn retarget(&self, target: HWND, area: RECT) {
        if let Some(watch) = WATCHES.lock().iter_mut().find(|w| w.id == self.id) {
            (watch.target, watch.area) = (target.0 as isize, area);
        }
    }

    /// Whether it watches for a popup now.
    pub fn watching(&self) -> bool {
        WATCHES.lock().iter().any(|w| w.id == self.id && w.target != 0)
    }

    /// The popup moved or changed size.
    pub fn set_area(&self, area: RECT) {
        if let Some(watch) = WATCHES.lock().iter_mut().find(|w| w.id == self.id) {
            watch.area = area;
        }
    }
}

impl Drop for OutsidePress {
    fn drop(&mut self) {
        WATCHES.lock().retain(|w| w.id != self.id);
        // The thread may not have started its loop yet: ask until it has an id, then wait for it. A thread that has
        // an id but takes no message is gone already (the process is ending and took it, as when a thread-local owner
        // drops at exit): it is not waited for.
        if let Some(worker) = self.worker.take() {
            loop {
                let id = self.thread.load(Ordering::Acquire);
                if id != 0 {
                    // SAFETY: ends the hook thread's message loop.
                    if unsafe { PostThreadMessageW(id as u32, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok() {
                        let _ = worker.join();
                    }
                    break;
                }
                if worker.is_finished() {
                    let _ = worker.join();
                    break;
                }
                std::thread::yield_now();
            }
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
            let other = OutsidePress::start(HWND::default(), 0x8001, RECT { left: 0, top: 0, right: 5, bottom: 5 });
            while WATCHES.lock().len() < 2 {
                std::thread::yield_now();
            }
            press.set_area(RECT { left: 0, top: 0, right: 20, bottom: 20 });
            assert!(WATCHES.lock().iter().any(|w| w.id == press.id && w.area.right == 20), "each its own area");
            assert!(WATCHES.lock().iter().any(|w| w.id == other.id && w.area.right == 5));
            drop(press);
            drop(other);
            assert!(WATCHES.lock().is_empty());
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "no waiting on the hook thread");
    }
}
