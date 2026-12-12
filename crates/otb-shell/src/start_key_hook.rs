//! `WH_KEYBOARD_LL` host for [`StartKeyState`] (`native/src/shell/StartKey.cpp:96-193`).
//!
//! The hook runs on its own thread with its own message loop, so a busy UI thread (icon decoding, layout) can never
//! stall global keyboard input or make Windows drop the hook after `LowLevelHooksTimeout`.
//!
//! The hook only posts commands to the UI window; every key still reaches Windows except the swallowed solo
//! Win release, which is replaced by an unused key (`0xE8`) plus a synthetic Win-up so nothing can stay held.

use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;

use parking_lot::Mutex;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, PostMessageW,
    PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN,
    WM_QUIT, WM_SYSKEYDOWN, WM_USER,
};
use windows::Win32::System::Threading::GetCurrentThreadId;

use crate::start_key::{
    KeyReaction, is_input_switch, ModifierState, StartKeyCommand, StartKeyState, VK_CONTROL, VK_ESCAPE, VK_LEFT, VK_LWIN, VK_MENU,
    VK_RIGHT, VK_RWIN, VK_SHIFT, VK_UNUSED_MASK,
};

/// Marks the keys sent from here so the hook ignores them (`kOwn`).
const OWN_MARK: usize = 0x4F54_424B;
const VK_VOLUME_MUTE: u32 = 0xAD;
const VK_VOLUME_UP: u32 = 0xAF;

/// `wParam` of the posted message; `lParam` is the reverse flag, accept flag or the key.
pub const CMD_START: usize = 0;
pub const CMD_SEARCH: usize = 1;
pub const CMD_SWITCH_CYCLE: usize = 2;
pub const CMD_SWITCH_FINISH: usize = 3;
pub const CMD_SWITCH_NAVIGATE: usize = 4;
pub const CMD_TASK_VIEW: usize = 5;
/// A key that may have switched the input language or IME mode went up: the owner reads its letter again.
pub const CMD_INPUT_CHANGED: usize = 6;

static VOLUME_KEY_AT: AtomicU64 = AtomicU64::new(0);

struct Hooked {
    state: StartKeyState,
    target: isize,
    notice: u32,
}

/// The one installed hook's state, shared by the hook thread and the UI thread's setters.
static ACTIVE: Mutex<Option<Hooked>> = Mutex::new(None);

/// `GetTickCount64` of the last volume key press, `0` for never.
pub fn volume_key_at() -> u64 {
    VOLUME_KEY_AT.load(Ordering::Relaxed)
}

/// Runs `f` on the installed state (setters from the UI thread); `None` when no hook is installed.
pub fn with_state<R>(f: impl FnOnce(&mut StartKeyState) -> R) -> Option<R> {
    ACTIVE.lock().as_mut().map(|h| f(&mut h.state))
}

pub struct StartKeyHook {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl StartKeyHook {
    /// Starts the hook thread posting `notice` to `window`; one per process.
    pub fn install(window: HWND, notice: u32) -> Option<Self> {
        let mut active = ACTIVE.lock();
        if active.is_some() {
            return None;
        }
        let mut state = StartKeyState::default();
        state.take_start = true;
        state.take_search = true;
        *active = Some(Hooked { state, target: window.0 as isize, notice });
        drop(active);
        let (ready, started) = mpsc::channel();
        let thread = std::thread::Builder::new().name("otb-start-key".into()).spawn(move || hook_thread(ready)).ok();
        match (thread, started.recv().ok().flatten()) {
            (Some(thread), Some(thread_id)) => Some(Self { thread_id, thread: Some(thread) }),
            (thread, _) => {
                if let Some(thread) = thread {
                    let _ = thread.join();
                }
                *ACTIVE.lock() = None;
                None
            }
        }
    }
}

/// Installs the hook on this thread and pumps its messages until `WM_QUIT`; sends its thread id, or `None`.
fn hook_thread(ready: mpsc::Sender<Option<u32>>) {
    // SAFETY: global low-level hook owned by this thread, removed before it returns.
    let Ok(hook) = (unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), None, 0) }) else {
        let _ = ready.send(None);
        return;
    };
    let mut msg = MSG::default();
    // SAFETY: creates this thread's message queue before its id is handed out, so `WM_QUIT` can always be posted.
    unsafe {
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
    }
    // SAFETY: plain thread id read.
    let _ = ready.send(Some(unsafe { GetCurrentThreadId() }));
    // SAFETY: standard message loop for the hook; `GetMessageW` returns 0 on `WM_QUIT` and -1 on error.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnhookWindowsHookEx(hook);
    }
}

impl Drop for StartKeyHook {
    fn drop(&mut self) {
        // SAFETY: wakes the hook thread's loop; it unhooks and returns.
        let posted = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            // Without the quit message the join would never end: leave the thread (and its hook) to process exit.
            match posted {
                Ok(()) => {
                    let _ = thread.join();
                }
                Err(e) => tracing::warn!("start key hook thread not stopped: {e}"),
            }
        }
        *ACTIVE.lock() = None;
    }
}

fn is_down(vk: u32) -> bool {
    // SAFETY: plain key-state read.
    unsafe { GetAsyncKeyState(vk as i32) < 0 }
}

fn modifiers() -> ModifierState {
    ModifierState {
        alt: is_down(VK_MENU),
        shift: is_down(VK_SHIFT),
        ctrl: is_down(VK_CONTROL),
        win: is_down(VK_LWIN) || is_down(VK_RWIN),
    }
}

fn key_input(vk: u32, up: bool, extended: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk as u16), wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: OWN_MARK },
        },
    }
}

fn send(inputs: &[INPUT]) -> bool {
    // SAFETY: `inputs` are fully initialised `INPUT` records.
    unsafe { SendInput(inputs, size_of::<INPUT>() as i32) as usize == inputs.len() }
}

/// Windows' own Start, past any solo-Win remapping: Ctrl+Esc.
pub fn system_start() {
    send(&[key_input(VK_CONTROL, false, false), key_input(VK_ESCAPE, false, false), key_input(VK_ESCAPE, true, false), key_input(VK_CONTROL, true, false)]);
}

/// Win+`key` (S search, A quick settings, N notification centre) for Windows itself.
pub fn system_chord(key: u32) {
    send(&[key_input(VK_LWIN, false, true), key_input(key, false, false), key_input(key, true, false), key_input(VK_LWIN, true, true)]);
}

/// Win+Alt+`key` (Game Bar's record start and stop is Win+Alt+R).
pub fn system_chord_with_alt(key: u32) {
    send(&[
        key_input(VK_LWIN, false, true),
        key_input(crate::start_key::VK_MENU, false, false),
        key_input(key, false, false),
        key_input(key, true, false),
        key_input(crate::start_key::VK_MENU, true, false),
        key_input(VK_LWIN, true, true),
    ]);
}

/// Win+Ctrl+`key` virtual-desktop shortcut; arrows need the extended flag.
pub fn desktop_chord(key: u32) -> bool {
    let arrow = key == VK_LEFT || key == VK_RIGHT;
    send(&[
        key_input(VK_LWIN, false, true),
        key_input(VK_CONTROL, false, false),
        key_input(key, false, arrow),
        key_input(key, true, arrow),
        key_input(VK_CONTROL, true, false),
        key_input(VK_LWIN, true, true),
    ])
}

fn post(target: isize, notice: u32, command: usize, value: isize) {
    // SAFETY: a stale window only makes the post fail.
    unsafe {
        let _ = PostMessageW(Some(HWND(target as *mut _)), notice, WPARAM(command), LPARAM(value));
    }
}

fn dispatch(target: isize, notice: u32, command: StartKeyCommand) {
    match command {
        StartKeyCommand::OpenStart => post(target, notice, CMD_START, 0),
        StartKeyCommand::OpenSearch => post(target, notice, CMD_SEARCH, 0),
        StartKeyCommand::OpenTaskView => post(target, notice, CMD_TASK_VIEW, 0),
        StartKeyCommand::SwitchCycle { reverse } => post(target, notice, CMD_SWITCH_CYCLE, isize::from(reverse)),
        StartKeyCommand::SwitchNavigate(vk) => post(target, notice, CMD_SWITCH_NAVIGATE, vk as isize),
        StartKeyCommand::SwitchFinish { accept } => post(target, notice, CMD_SWITCH_FINISH, isize::from(accept)),
    }
}

/// Mask key (`0xE8` down/up) and, after a swallowed solo Win-up, the matching synthetic Win-up
/// (`StartKey.cpp:156`: mask down, mask up, extended Win key-up).
fn emit(reaction: &KeyReaction) {
    if !reaction.emit_mask_key {
        return;
    }
    let mask = u32::from(VK_UNUSED_MASK);
    let mut inputs = vec![key_input(mask, false, false), key_input(mask, true, false)];
    if let Some(win) = reaction.release_win_vk {
        inputs.push(key_input(win, true, true));
    }
    send(&inputs);
}

fn handle(vk: u32, down: bool) -> bool {
    handle_with(vk, down, modifiers()).0
}

/// A key the administrator helper heard over an administrator window (`admin::kRemoteKey`), run as if this hook
/// had heard it: bit 0 of the answer swallows it there, bit 1 says the switcher is up.
pub fn remote_key(vk: u32, bits: isize) -> isize {
    use crate::admin::key;
    let mods = ModifierState { alt: bits & key::ALT != 0, shift: bits & key::SHIFT != 0, ctrl: bits & key::CONTROL != 0, win: bits & key::WIN != 0 };
    let (swallow, switching) = handle_with(vk, bits & key::DOWN != 0, mods);
    isize::from(swallow) | (isize::from(switching) << 1)
}

fn handle_with(vk: u32, down: bool, mods: ModifierState) -> (bool, bool) {
    if matches!(vk, VK_VOLUME_MUTE..=VK_VOLUME_UP) {
        // SAFETY: plain tick read.
        VOLUME_KEY_AT.store(unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }, Ordering::Relaxed);
    }
    let switched = is_input_switch(vk, down, mods);
    // A setter holding the state for a moment lets this key pass untouched rather than wait in the hook.
    let taken = ACTIVE.try_lock().and_then(|mut slot| {
        let hooked = slot.as_mut()?;
        let reaction = hooked.state.on_key(vk, down, mods);
        Some((reaction, hooked.target, hooked.notice, hooked.state.switching()))
    });
    let Some((reaction, target, notice, switching)) = taken else {
        return (false, false);
    };
    // Only a post: the owner schedules the read (the IME has not handled this key yet).
    if switched {
        post(target, notice, CMD_INPUT_CHANGED, 0);
    }
    emit(&reaction);
    for command in reaction.commands {
        dispatch(target, notice, command);
    }
    (reaction.swallow, switching)
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 {
        // SAFETY: `lparam` is a valid `KBDLLHOOKSTRUCT` for `HC_ACTION`.
        let data = unsafe { *(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if data.dwExtraInfo != OWN_MARK {
            let down = wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN;
            // A panic must never unwind into the OS: in debug the key then passes through; release builds abort
            // (`panic = "abort"`) and the guard restores the shell.
            if catch_unwind(AssertUnwindSafe(|| handle(data.vkCode, down))).unwrap_or(false) {
                return LRESULT(1);
            }
        }
    }
    // SAFETY: forwards down the hook chain.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

#[cfg(test)]
mod hook_thread_tests {
    use super::*;

    /// Puts a real global hook in for a moment, so it stays out of the default run.
    #[test]
    #[ignore = "installs a live WH_KEYBOARD_LL hook"]
    fn installs_on_its_own_thread_and_stops_cleanly() {
        let hook = StartKeyHook::install(HWND::default(), 0).expect("hook thread");
        assert!(StartKeyHook::install(HWND::default(), 0).is_none(), "one hook per process");
        assert_eq!(with_state(|s| s.take_start), Some(true));
        drop(hook);
        assert!(with_state(|_| ()).is_none());
        let again = StartKeyHook::install(HWND::default(), 0).expect("reinstall after drop");
        drop(again);
    }
}
