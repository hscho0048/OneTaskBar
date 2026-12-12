//! The status pill's input letter (한 / A, あ, 中 / 英, ENG, or the language's short name), read on demand
//! (`native/src/custom/InputIndicator.cpp` `ReadLabel`, without its 250 ms poll).
//!
//! A read is asked for when a key that may switch the input went up (the owner's keyboard hook), when the
//! foreground window changes, on `WM_INPUTLANGCHANGE` and when the dock shows. It runs on a worker that waits 40 ms
//! first (the hook sees the key before the IME does), asks the IME window with `SendMessageTimeoutW` (50 ms, never
//! on the UI thread) and posts `WM_NULL` to the status window when the letter changed.
//!
//! Known limits: a mode change made with the mouse on Windows' own IME indicator, or with Caps Lock on a Chinese IME
//! set to switch that way, shows on the next of those events.

use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use parking_lot::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Globalization::{GetLocaleInfoW, LOCALE_SABBREVLANGNAME};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::Ime::ImmGetDefaultIMEWnd;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardLayout, GetKeyboardLayoutList, HKL};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, PostMessageW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_NULL,
};

const KOREAN: u32 = 0x12;
const JAPANESE: u32 = 0x11;
const CHINESE: u32 = 0x04;
const ENGLISH: u32 = 0x09;
const WM_IME_CONTROL: u32 = 0x283;
/// The IME has not handled the switching key yet when the hook reports it.
const SETTLE: Duration = Duration::from_millis(40);

fn layouts() -> Vec<HKL> {
    // SAFETY: sized by the first call, filled by the second.
    unsafe {
        let count = GetKeyboardLayoutList(None).max(0) as usize;
        let mut list = vec![HKL::default(); count];
        let filled = GetKeyboardLayoutList(Some(&mut list)).max(0) as usize;
        list.truncate(filled);
        list
    }
}

fn primary(layout: HKL) -> u32 {
    (layout.0 as usize & 0x3FF) as u32
}

/// Width of the letter's column (`InputSlot`): 24 with more than one layout or an IME language, else none.
pub fn input_slot() -> f32 {
    let list = layouts();
    let ime = list.iter().any(|l| matches!(primary(*l), KOREAN | JAPANESE | CHINESE));
    if list.len() > 1 || ime { 24.0 } else { 0.0 }
}

/// The letter for an IME language whose native input is `open`, or for another language.
pub fn label_for(language: u32, open: bool, korean_installed: bool) -> Option<&'static str> {
    Some(match language & 0x3FF {
        KOREAN => {
            if open {
                "\u{d55c}"
            } else {
                "A"
            }
        }
        JAPANESE => {
            if open {
                "\u{3042}"
            } else {
                "A"
            }
        }
        CHINESE => {
            if open {
                "\u{4e2d}"
            } else {
                "\u{82f1}"
            }
        }
        ENGLISH => {
            if korean_installed {
                "A"
            } else {
                "ENG"
            }
        }
        _ => return None,
    })
}

/// Reads the letter for the window in front (`ReadLabel`); `None` keeps the last one (own window, busy IME).
fn read_label() -> Option<String> {
    // SAFETY: foreground and layout reads; the IME window is asked with a bounded, hang-aborting send.
    unsafe {
        let window = GetForegroundWindow();
        if window.is_invalid() {
            return None;
        }
        let mut process = 0u32;
        let thread = GetWindowThreadProcessId(window, Some(&mut process));
        if process == GetCurrentProcessId() {
            return None;
        }
        let language = (GetKeyboardLayout(thread).0 as usize & 0xFFFF) as u32;
        let primary_language = language & 0x3FF;
        let mut open = false;
        if matches!(primary_language, KOREAN | JAPANESE | CHINESE) {
            let ime = ImmGetDefaultIMEWnd(window);
            if !ime.is_invalid() {
                // Korean IMEs stay open in English mode: Hangul is the NATIVE bit of the conversion mode
                // (IMC_GETCONVERSIONMODE 1); the others report native input through IMC_GETOPENSTATUS (5).
                let query = if primary_language == KOREAN { 1 } else { 5 };
                let mut result = 0usize;
                if SendMessageTimeoutW(ime, WM_IME_CONTROL, WPARAM(query), LPARAM(0), SMTO_ABORTIFHUNG, 50, Some(&mut result)).0 == 0 {
                    return None;
                }
                open = if primary_language == KOREAN { result & 1 != 0 } else { result != 0 };
            }
        }
        let korean_installed = primary_language == ENGLISH && layouts().iter().any(|l| primary(*l) == KOREAN);
        if let Some(letter) = label_for(language, open, korean_installed) {
            return Some(letter.to_owned());
        }
        let mut name = [0u16; 16];
        let n = GetLocaleInfoW(language, LOCALE_SABBREVLANGNAME, Some(&mut name));
        Some(if n > 1 { String::from_utf16_lossy(&name[..(n - 1) as usize]) } else { "?".to_owned() })
    }
}

/// The read worker; lives while the dock is shown.
pub(crate) struct InputWatcher {
    requests: Option<mpsc::Sender<()>>,
    latest: Arc<Mutex<Option<String>>>,
    worker: Option<JoinHandle<()>>,
}

impl InputWatcher {
    /// Starts the worker, which posts `WM_NULL` to `status` when the letter changes, and asks for a first read.
    pub(crate) fn start(status: HWND) -> Self {
        let (requests, queue) = mpsc::channel::<()>();
        let latest: Arc<Mutex<Option<String>>> = Arc::default();
        let out = Arc::clone(&latest);
        let target = status.0 as isize;
        let worker = std::thread::Builder::new()
            .name("otb-dock-input".into())
            .spawn(move || {
                let mut shown = String::new();
                // Ends when the watcher drops its sender.
                while queue.recv().is_ok() {
                    std::thread::sleep(SETTLE);
                    // Several keys in a row are read once.
                    while queue.try_recv().is_ok() {}
                    let Some(letter) = read_label() else { continue };
                    if letter == shown {
                        continue;
                    }
                    shown.clone_from(&letter);
                    *out.lock() = Some(letter);
                    // SAFETY: a stale window only makes the post fail.
                    let _ = unsafe { PostMessageW(Some(HWND(target as *mut _)), WM_NULL, WPARAM(0), LPARAM(0)) };
                }
            })
            .ok();
        let watcher = Self { requests: worker.is_some().then_some(requests), latest, worker };
        watcher.request();
        watcher
    }

    /// Asks for a read (cheap; called from the UI thread).
    pub(crate) fn request(&self) {
        if let Some(requests) = &self.requests {
            let _ = requests.send(());
        }
    }

    /// The letter read since the last call, if it changed.
    pub(crate) fn take(&self) -> Option<String> {
        self.latest.lock().take()
    }
}

impl Drop for InputWatcher {
    fn drop(&mut self) {
        self.requests = None;
        if let Some(worker) = self.worker.take() {
            // At most one settle wait and one bounded IME query.
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_follow_language_and_ime_mode() {
        assert_eq!(label_for(0x0412, true, false), Some("\u{d55c}"));
        assert_eq!(label_for(0x0412, false, false), Some("A"));
        assert_eq!(label_for(0x0411, true, false), Some("\u{3042}"));
        assert_eq!(label_for(0x0804, false, false), Some("\u{82f1}"));
        assert_eq!(label_for(0x0409, false, true), Some("A"), "English beside Korean");
        assert_eq!(label_for(0x0409, false, false), Some("ENG"));
        assert_eq!(label_for(0x0407, false, false), None, "German uses the locale's short name");
    }
}
