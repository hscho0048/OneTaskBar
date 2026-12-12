//! The app's hidden top-level window (`native/src/shell/AppControl.cpp`): `--stop` closes it, a sign-out reaches it,
//! and broadcasts the dock must hear arrive here (TaskbarCreated, time and locale changes, waking from sleep, the
//! keyboard hook's input-switch notice). The window procedure only records what happened; the loop acts on it.

use std::cell::Cell;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Shell::{
    ABM_NEW, ABM_REMOVE, ABN_FULLSCREENAPP, APPBARDATA, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
    SHAppBarMessage, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EVENT_OBJECT_SHOW, EVENT_OBJECT_STATECHANGE, FindWindowW, GetClassNameW,
    GetWindowThreadProcessId, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, PBT_APMRESUMEAUTOMATIC, PostQuitMessage, RegisterClassW,
    RegisterWindowMessageW, WM_APP, WM_CLOSE, WM_ENDSESSION, WM_INPUTLANGCHANGE, WM_POWERBROADCAST, WM_SETTINGCHANGE,
    WM_TIMECHANGE, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP, WM_DISPLAYCHANGE, WM_THEMECHANGED, WM_DPICHANGED,
};
use windows::core::{HSTRING, PCWSTR, Result as WinResult, w};

/// The keyboard hook's notice (`AppControl.cpp` `kKeyMessage`).
pub const NOTICE: u32 = WM_APP + 91;

pub const TASKBAR_CREATED: u32 = 1;
pub const TIME_CHANGED: u32 = 2;
pub const INPUT_CHANGED: u32 = 4;
/// Settings, display, theme or DPI changed, or a taskbar window showed or changed state: check the hold.
pub const SHELL_CHANGED: u32 = 8;
/// Win+Tab, taken from Windows by the keyboard hook: the overview.
pub const TASK_VIEW: u32 = 16;

/// Another start asked for the widget gallery (`--open-panel widgets`, the desktop's right-click entry).
pub const OPEN_WIDGETS: u32 = 32;
/// Another start asked for the settings window (`--settings`).
pub const OPEN_SETTINGS: u32 = 64;
/// The messages another start posts for those (`AppControl::kWidgetsMessage` / `kSettingsMessage`).
pub const WIDGETS_MESSAGE: u32 = WM_APP + 93;
pub const SETTINGS_MESSAGE: u32 = WM_APP + 94;
/// Another start named a panel (`--open-panel <name>`); wParam is its place in [`PANELS`].
pub const PANEL_MESSAGE: u32 = WM_APP + 95;
/// A panel was asked for by name.
pub const OPEN_PANEL: u32 = 128;
/// Win+S, taken from Windows by the keyboard hook: this app's search.
pub const OPEN_SEARCH: u32 = 256;
/// The panels `--open-panel` knows (each toggles: named again, it closes). "widgets" is the widget gallery.
pub const PANELS: [&str; 11] = ["widgets", "quick", "notices", "start", "apps", "overview", "calendar", "search", "fullscreen", "settings", "icon-editor"];

/// The appbar notice message (`ABN_FULLSCREENAPP` arrives through it).
pub const APPBAR: u32 = WM_APP + 92;

thread_local! {
    /// A full-screen app came (true) or went (false) since the last look; `None` for no change.
    static FULLSCREEN: Cell<Option<bool>> = const { Cell::new(None) };
    static EVENTS: Cell<u32> = const { Cell::new(0) };
    /// The Alt+Tab keys the hook sent since the last look, in order: (command, value).
    static SWITCH: std::cell::RefCell<Vec<(usize, isize)>> = const { std::cell::RefCell::new(Vec::new()) };
    static TASKBAR_MESSAGE: Cell<u32> = const { Cell::new(0) };
    static PANEL_NAMES: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The full-screen state reported since the last call, if any.
pub fn take_fullscreen() -> Option<bool> {
    FULLSCREEN.with(Cell::take)
}

/// Whether a full-screen app (a game, a video, a presentation) is in front now (`SHQueryUserNotificationState`).
pub fn fullscreen_now() -> bool {
    // SAFETY: a plain state query.
    unsafe { SHQueryUserNotificationState() }.is_ok_and(|state| matches!(state, QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE))
}

/// Registers the control window as an appbar that reserves nothing, only to hear `ABN_FULLSCREENAPP`
/// (`Dock::Reserve`'s notices); removed in `Drop`.
pub struct FullscreenWatch {
    window: HWND,
}

impl FullscreenWatch {
    pub fn start(window: HWND) -> Self {
        let mut data = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: window, uCallbackMessage: APPBAR, ..Default::default() };
        // SAFETY: registers this app's own window; no area is asked for.
        unsafe { SHAppBarMessage(ABM_NEW, &mut data) };
        Self { window }
    }
}

impl Drop for FullscreenWatch {
    fn drop(&mut self) {
        let mut data = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: self.window, ..Default::default() };
        // SAFETY: removes the registration made in `start`.
        unsafe { SHAppBarMessage(ABM_REMOVE, &mut data) };
    }
}

/// What happened since the last call (bits above).
/// The Alt+Tab keys since the last look (`CMD_SWITCH_*` and their values).
/// The panels named since the last look, by their place in [`PANELS`].
pub fn take_panels() -> Vec<usize> {
    PANEL_NAMES.with(|p| std::mem::take(&mut *p.borrow_mut()))
}

pub fn take_switch() -> Vec<(usize, isize)> {
    SWITCH.with(|s| std::mem::take(&mut *s.borrow_mut()))
}

pub fn take_events() -> u32 {
    EVENTS.with(|e| e.replace(0))
}

fn note(bit: u32) {
    EVENTS.with(|e| e.set(e.get() | bit));
}

/// `WM_SETTINGCHANGE` with "intl": the locale (time and date formats) changed.
fn is_intl(lparam: LPARAM) -> bool {
    if lparam.0 == 0 {
        return false;
    }
    // SAFETY: for WM_SETTINGCHANGE a non-zero lParam is a NUL-terminated wide string from the sender.
    unsafe { PCWSTR(lparam.0 as *const u16).to_string().is_ok_and(|s| s == "intl") }
}

unsafe extern "system" fn procedure(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let taskbar = TASKBAR_MESSAGE.with(Cell::get);
    match message {
        WM_CLOSE => {
            // SAFETY: ends this thread's loop.
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        WM_ENDSESSION if wparam.0 != 0 => {
            // SAFETY: ends this thread's loop.
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        WM_TIMECHANGE => note(TIME_CHANGED),
        WM_SETTINGCHANGE => {
            note(SHELL_CHANGED);
            if is_intl(lparam) {
                note(TIME_CHANGED);
            }
        }
        WM_DISPLAYCHANGE | WM_THEMECHANGED | WM_DPICHANGED => note(SHELL_CHANGED),
        WM_POWERBROADCAST => {
            if wparam.0 as u32 == PBT_APMRESUMEAUTOMATIC {
                note(TIME_CHANGED);
            }
            return LRESULT(1);
        }
        WM_INPUTLANGCHANGE => note(INPUT_CHANGED),
        WIDGETS_MESSAGE => {
            note(OPEN_WIDGETS);
            return LRESULT(0);
        }
        SETTINGS_MESSAGE => {
            note(OPEN_SETTINGS);
            return LRESULT(0);
        }
        PANEL_MESSAGE if wparam.0 < PANELS.len() => {
            PANEL_NAMES.with(|p| p.borrow_mut().push(wparam.0));
            note(OPEN_PANEL);
            return LRESULT(0);
        }
        APPBAR if wparam.0 as u32 == ABN_FULLSCREENAPP => {
            FULLSCREEN.with(|f| f.set(Some(lparam.0 != 0)));
            return LRESULT(0);
        }
        NOTICE if matches!(wparam.0, otb_shell::start_key_hook::CMD_SWITCH_CYCLE | otb_shell::start_key_hook::CMD_SWITCH_NAVIGATE | otb_shell::start_key_hook::CMD_SWITCH_FINISH) => {
            SWITCH.with(|s| s.borrow_mut().push((wparam.0, lparam.0)));
            note(TASK_VIEW);
            return LRESULT(0);
        }
        NOTICE if wparam.0 == otb_shell::start_key_hook::CMD_SEARCH => {
            note(OPEN_SEARCH);
            return LRESULT(0);
        }
        NOTICE if wparam.0 == otb_shell::start_key_hook::CMD_TASK_VIEW => {
            SWITCH.with(|s| s.borrow_mut().push((usize::MAX, 0)));
            note(TASK_VIEW);
            return LRESULT(0);
        }
        // The administrator helper heard a key over an administrator window: run it as the hook would.
        otb_shell::admin::REMOTE_KEY => return LRESULT(otb_shell::start_key_hook::remote_key(wparam.0 as u32, lparam.0)),
        NOTICE if wparam.0 == otb_shell::start_key_hook::CMD_INPUT_CHANGED => {
            note(INPUT_CHANGED);
            return LRESULT(0);
        }
        _ if taskbar != 0 && message == taskbar => {
            note(TASKBAR_CREATED);
            return LRESULT(0);
        }
        _ => {}
    }
    // SAFETY: default handling for everything else.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// Show and state-change events of Explorer's taskbar windows (out of context, on this thread's loop): a taskbar
/// Explorer showed again or restyled is checked against the hold. Filtered to Explorer's process; restarted with it.
pub struct TaskbarWatch {
    hooks: Vec<HWINEVENTHOOK>,
}

unsafe extern "system" fn taskbar_event(_hook: HWINEVENTHOOK, _event: u32, window: HWND, object: i32, _child: i32, _thread: u32, _time: u32) {
    // OBJID_WINDOW only, and only the taskbars' own windows.
    if object != 0 || window.is_invalid() {
        return;
    }
    let mut class = [0u16; 32];
    // SAFETY: class name of the window the event is about.
    let n = unsafe { GetClassNameW(window, &mut class) }.max(0) as usize;
    let name = String::from_utf16_lossy(&class[..n]);
    if name == "Shell_TrayWnd" || name == "Shell_SecondaryTrayWnd" {
        note(SHELL_CHANGED);
    }
}

impl TaskbarWatch {
    fn hook() -> Vec<HWINEVENTHOOK> {
        let mut pid = 0u32;
        // SAFETY: Explorer's process id, then out-of-context hooks filtered to it; removed in `Drop`.
        unsafe {
            if let Ok(bar) = FindWindowW(w!("Shell_TrayWnd"), None) {
                GetWindowThreadProcessId(bar, Some(&mut pid));
            }
            if pid == 0 {
                return Vec::new();
            }
            [EVENT_OBJECT_SHOW, EVENT_OBJECT_STATECHANGE]
                .into_iter()
                .map(|event| SetWinEventHook(event, event, None, Some(taskbar_event), pid, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS))
                .filter(|h| !h.is_invalid())
                .collect()
        }
    }

    pub fn start() -> Self {
        Self { hooks: Self::hook() }
    }
}

impl Drop for TaskbarWatch {
    fn drop(&mut self) {
        for hook in self.hooks.drain(..) {
            // SAFETY: removes the hooks made in `hook`.
            let _ = unsafe { UnhookWinEvent(hook) };
        }
    }
}

pub struct ControlWindow {
    window: HWND,
}

impl ControlWindow {
    /// A hidden top-level window (not message-only, so broadcasts such as TaskbarCreated reach it) of class `class`.
    pub fn create(class: &str) -> WinResult<Self> {
        let class = HSTRING::from(class);
        // SAFETY: class registration and window creation with owned strings; the window is destroyed in `Drop`.
        unsafe {
            TASKBAR_MESSAGE.with(|m| m.set(RegisterWindowMessageW(w!("TaskbarCreated"))));
            let instance = GetModuleHandleW(None)?;
            let kind = WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance.into(), lpszClassName: PCWSTR(class.as_ptr()), ..Default::default() };
            RegisterClassW(&kind);
            let window = CreateWindowExW(WS_EX_TOOLWINDOW, &class, w!("One TaskBar \u{b7} control"), WS_POPUP, 0, 0, 0, 0, None, None, Some(instance.into()), None)?;
            Ok(Self { window })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.window
    }
}

impl Drop for ControlWindow {
    fn drop(&mut self) {
        // SAFETY: destroys the window made in `create`.
        let _ = unsafe { DestroyWindow(self.window) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_what_the_loop_must_act_on() {
        let control = ControlWindow::create("OneTaskBar.Native.Control.test").expect("window");
        // SAFETY: direct calls of this window's procedure.
        unsafe {
            procedure(control.hwnd(), WM_TIMECHANGE, WPARAM(0), LPARAM(0));
            procedure(control.hwnd(), NOTICE, WPARAM(otb_shell::start_key_hook::CMD_INPUT_CHANGED), LPARAM(0));
            let intl: Vec<u16> = "intl".encode_utf16().chain(Some(0)).collect();
            procedure(control.hwnd(), WM_SETTINGCHANGE, WPARAM(0), LPARAM(intl.as_ptr() as isize));
            let taskbar = TASKBAR_MESSAGE.with(Cell::get);
            procedure(control.hwnd(), taskbar, WPARAM(0), LPARAM(0));
        }
        assert_eq!(take_events(), TIME_CHANGED | INPUT_CHANGED | TASKBAR_CREATED | SHELL_CHANGED, "intl settings also re-check the hold");
        assert_eq!(take_events(), 0);
        // A full-screen app's notice: the last state wins, read once.
        // SAFETY: direct calls of this window's procedure.
        unsafe {
            procedure(control.hwnd(), APPBAR, WPARAM(ABN_FULLSCREENAPP as usize), LPARAM(1));
            procedure(control.hwnd(), APPBAR, WPARAM(ABN_FULLSCREENAPP as usize), LPARAM(0));
            procedure(control.hwnd(), APPBAR, WPARAM(ABN_FULLSCREENAPP as usize), LPARAM(1));
        }
        assert_eq!(take_fullscreen(), Some(true));
        assert_eq!(take_fullscreen(), None);
    }
}
