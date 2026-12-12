//! What a click on an app does (`Dock::ClickItem`, `native/src/dock/Dock.cpp:1402-1455`; `ActivateWindow` and
//! `LaunchApp`, `native/src/shell/AppWindows.cpp:136-230`).
//!
//! Programs start through `ShellExecuteExW` with the stored path only (no command line is put together); a packaged
//! app starts as `shell:AppsFolder\<AUMID>`. Starting runs on its own thread: the shell takes a few hundred ms.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_SHIFT};
use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, SW_MINIMIZE, SW_RESTORE, SW_SHOWNORMAL,
    SetForegroundWindow, ShowWindowAsync,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::state::DockItem;

thread_local! {
    /// The window the media flight folded into the capsule (0 for none), told by the owner each turn.
    static FLIGHT_KEPT: Cell<isize> = const { Cell::new(0) };
    /// Windows to open through the flight (`restoringWindow`), for the owner's turn.
    static FLIGHT_RESTORES: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
}

/// The owner tells which window the flight keeps a picture of.
pub fn set_flight_kept(window: Option<HWND>) {
    FLIGHT_KEPT.with(|k| k.set(window.map_or(0, |w| w.0 as isize)));
}

/// The windows asked to open since the last look that the flight should open out of the capsule.
pub fn take_flight_restores() -> Vec<isize> {
    FLIGHT_RESTORES.with(|r| std::mem::take(&mut *r.borrow_mut()))
}

pub fn flight_restores_pending() -> bool {
    FLIGHT_RESTORES.with(|r| !r.borrow().is_empty())
}

/// A second press while an app is still opening its first window must not start it twice.
const LAUNCH_GUARD: Duration = Duration::from_secs(6);

/// The file the shell starts for a pin: `shell:AppsFolder\<AUMID>` for a packaged app, else its target or program.
pub fn launch_file(item: &DockItem) -> String {
    let pin = &item.pin;
    if !pin.app_id.is_empty() && !pin.app_id.contains('\\') {
        return format!("shell:AppsFolder\\{}", pin.app_id);
    }
    if pin.target.is_empty() { pin.executable.clone() } else { pin.target.clone() }
}

/// The folder of an `.exe` started directly; `None` for shortcuts, `shell:` entries and others.
fn program_folder(file: &str) -> Option<&str> {
    if !file.to_ascii_lowercase().ends_with(".exe") || file.starts_with("shell:") {
        return None;
    }
    // The separator stays: "C:" alone would mean drive C's current folder, not its root.
    let cut = file.rfind(['\\', '/'])?;
    Some(&file[..=cut])
}

/// Starts `file` (verb `runas` for administrator) on a thread of its own.
// ponytail: no "start the shortcut's program directly" fallback (`LinkTarget`) yet; add with the launcher port.
pub fn launch(file: String, elevated: bool) {
    if file.is_empty() {
        return;
    }
    let spawned = std::thread::Builder::new().name("otb-launch".into()).spawn(move || {
        // SAFETY: STA for the shell call on this thread, released before it ends; the strings outlive the call.
        unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let path = HSTRING::from(file.as_str());
            // A program started directly starts in its own folder (some find their files relative to it); the
            // shell picks the folder for shortcuts and packaged apps.
            let folder = program_folder(&file).map(HSTRING::from);
            let mut info = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
                lpVerb: if elevated { w!("runas") } else { PCWSTR::null() },
                lpFile: PCWSTR(path.as_ptr()),
                lpDirectory: folder.as_ref().map_or(PCWSTR::null(), |f| PCWSTR(f.as_ptr())),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            if let Err(e) = ShellExecuteExW(&mut info) {
                tracing::warn!("launch failed: {file}: {e}");
            }
            if com.is_ok() {
                CoUninitialize();
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("launch thread: {e}");
    }
}

/// Brings `window` to the front, restoring it if minimised; joins the foreground thread's input when refused.
// ponytail: no Task Manager restart path yet.
pub fn activate_window(window: HWND) {
    // The window the flight folded opens out of the capsule again: the owner does that on its turn.
    // SAFETY: a plain window query.
    if window.0 as isize == FLIGHT_KEPT.with(Cell::get) && window.0 as isize != 0 && unsafe { IsIconic(window) }.as_bool() {
        FLIGHT_RESTORES.with(|r| r.borrow_mut().push(window.0 as isize));
        return;
    }
    bring_forward(window);
}

/// [`activate_window`] without the flight's way back (the owner's fallback when the flight declines).
pub fn bring_forward(window: HWND) {
    // An administrator window comes forward only through the elevated helper, when that support is on.
    if otb_shell::admin::activate(window.0 as isize) {
        return;
    }
    // SAFETY: plain window calls; the input attachment is undone before returning.
    unsafe {
        if IsIconic(window).as_bool() {
            let _ = ShowWindowAsync(window, SW_RESTORE);
        }
        if SetForegroundWindow(window).as_bool() && GetForegroundWindow() == window {
            return;
        }
        let front = GetForegroundWindow();
        let ours = GetCurrentThreadId();
        let theirs = if front.is_invalid() { 0 } else { GetWindowThreadProcessId(front, None) };
        let attached = theirs != 0 && theirs != ours && AttachThreadInput(ours, theirs, true).as_bool();
        let _ = BringWindowToTop(window);
        let _ = SetForegroundWindow(window);
        if attached {
            let _ = AttachThreadInput(ours, theirs, false);
        }
    }
}

/// `MediaCard::OpenApp`: the playing app's window comes forward (out of the capsule when the flight folded it), else
/// the app starts.
pub fn open_app(app_id: &str) {
    let wanted = app_id.to_lowercase();
    if wanted.is_empty() {
        return;
    }
    let found = crate::app_windows::list_app_windows(false).into_iter().find(|w| {
        let exe = std::path::Path::new(&w.executable).file_name().map(|f| f.to_string_lossy().to_lowercase()).unwrap_or_default();
        w.app_id.to_lowercase() == wanted || exe == wanted
    });
    match found {
        Some(w) => activate_window(HWND(w.handle as *mut _)),
        None if wanted.contains('\\') || wanted.ends_with(".exe") => launch(app_id.to_owned(), false),
        None => launch(format!("shell:AppsFolder\\{app_id}"), false),
    }
}

/// What a click on `item` should do, given the window in front now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemClick {
    Launch { file: String, elevated: bool },
    /// Still opening from a press moments ago.
    AlreadyLaunching,
    Minimize(usize),
    Activate(usize),
}

/// `Dock::ClickItem` as a decision: Ctrl+Shift starts as administrator; no window starts it (once per 6 s);
/// its one window in front minimises; with several in front the next one comes forward; else the first one does.
pub fn decide_click(item: &DockItem, front: usize, elevate: bool, launching: &mut HashMap<String, Instant>, now: Instant) -> ItemClick {
    if elevate {
        let program = if item.pin.target.is_empty() { &item.pin.executable } else { &item.pin.target };
        if !program.is_empty() {
            return ItemClick::Launch { file: program.clone(), elevated: true };
        }
    }
    if item.windows.is_empty() {
        if launching.get(&item.key).is_some_and(|at| now.duration_since(*at) < LAUNCH_GUARD) {
            return ItemClick::AlreadyLaunching;
        }
        launching.insert(item.key.clone(), now);
        return ItemClick::Launch { file: launch_file(item), elevated: false };
    }
    launching.remove(&item.key);
    match item.windows.iter().position(|w| *w == front) {
        Some(_) if item.windows.len() == 1 => ItemClick::Minimize(front),
        Some(at) => ItemClick::Activate(item.windows[(at + 1) % item.windows.len()]),
        None => ItemClick::Activate(item.windows[0]),
    }
}

/// Runs a click on `item` (`Dock::ClickItem`).
pub fn click_item(item: &DockItem, launching: &mut HashMap<String, Instant>) {
    // SAFETY: plain key-state and foreground reads.
    let (elevate, front) = unsafe {
        ((GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 && (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0, GetForegroundWindow())
    };
    match decide_click(item, front.0 as usize, elevate, launching, Instant::now()) {
        ItemClick::Launch { file, elevated } => launch(file, elevated),
        ItemClick::AlreadyLaunching => {}
        ItemClick::Minimize(window) => {
            if !otb_shell::admin::minimize(window as isize) {
                // SAFETY: a stale handle only makes the call fail.
                let _ = unsafe { ShowWindowAsync(HWND(window as *mut _), SW_MINIMIZE) };
            }
        }
        ItemClick::Activate(window) => activate_window(HWND(window as *mut _)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Pin;

    #[test]
    fn clicks_launch_once_minimise_cycle_and_elevate() {
        let mut launching = HashMap::new();
        let t0 = Instant::now();
        let mut app = DockItem::new(Pin { key: "Code".into(), executable: r"C:\Code\code.exe".into(), ..Default::default() }, true);
        assert_eq!(decide_click(&app, 0, false, &mut launching, t0), ItemClick::Launch { file: r"C:\Code\code.exe".into(), elevated: false });
        assert_eq!(decide_click(&app, 0, false, &mut launching, t0 + Duration::from_secs(1)), ItemClick::AlreadyLaunching);
        assert!(matches!(decide_click(&app, 0, false, &mut launching, t0 + Duration::from_secs(7)), ItemClick::Launch { .. }));
        app.windows = vec![10];
        assert_eq!(decide_click(&app, 10, false, &mut launching, t0), ItemClick::Minimize(10));
        assert_eq!(decide_click(&app, 99, false, &mut launching, t0), ItemClick::Activate(10));
        app.windows = vec![10, 11, 12];
        assert_eq!(decide_click(&app, 12, false, &mut launching, t0), ItemClick::Activate(10), "wraps to the first");
        assert_eq!(decide_click(&app, 10, false, &mut launching, t0), ItemClick::Activate(11));
        assert_eq!(decide_click(&app, 10, true, &mut launching, t0), ItemClick::Launch { file: r"C:\Code\code.exe".into(), elevated: true });
        let packaged = DockItem::new(Pin { key: "calc".into(), app_id: "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into(), ..Default::default() }, true);
        assert_eq!(launch_file(&packaged), "shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App");
        assert_eq!(program_folder(r"C:\Code\Code.EXE"), Some(r"C:\Code\"));
        assert_eq!(program_folder(r"C:\tool.exe"), Some(r"C:\"));
        assert_eq!(program_folder(r"C:\Links\code.lnk"), None);
        assert_eq!(program_folder("shell:AppsFolder\\x!App"), None);
        assert_eq!(program_folder("code.exe"), None);
    }
}
