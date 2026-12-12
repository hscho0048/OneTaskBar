//! CLI argument compatibility (`OneTaskBarNative.exe --guard <pid>`, `Takeover.cpp:255`),
//! pre-exit crash dump event signaling, emergency chord detector (`Ctrl+Shift+Tab+1`),
//! and Win32 runtime `GuardSystem` adapter.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use otb_core::text::to_wide_null;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, HWND, LPARAM, LRESULT, RECT, SetLastError, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{
    CreateEventW, GetExitCodeProcess, GetProcessTimes, OpenMutexW, OpenProcess,
    PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    QueryFullProcessImageNameW, SYNCHRONIZATION_ACCESS_RIGHTS, SetEvent, TerminateProcess,
    WaitForMultipleObjects, WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_1, VK_CONTROL, VK_SHIFT, VK_TAB};
use windows::Win32::UI::Shell::{ABM_REMOVE, ABM_SETSTATE, APPBARDATA, SHAppBarMessage};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, FindWindowExW, FindWindowW, GA_ROOT, GWL_EXSTYLE, GWL_STYLE,
    GetAncestor, GetClassNameW, GetMessageW, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW,
    GetWindowThreadProcessId, HC_ACTION, IsWindow, IsWindowVisible, KBDLLHOOKSTRUCT,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, LWA_COLORKEY, MSG, RemovePropW, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetLayeredWindowAttributes,
    SetWindowLongPtrW, SetWindowPos, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WS_EX_LAYERED, WS_EX_TRANSPARENT, WS_THICKFRAME,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::UI::Accessibility::{CUIAutomation8, IUIAutomation, IUIAutomation2};
use windows::core::{Interface, PCSTR, PCWSTR, PWSTR, w};

use crate::lease::{AppBarLeaseEntry, GuardSystem, LeaseKind, WindowLeaseEntry};
use crate::rules::WindowSignature;

const DWMWA_TRANSITIONS_FORCEDISABLED: u32 = 3;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardCliOptions {
    pub watched_pid: u32,
    pub watched_start_100ns: Option<u64>,
    pub lease_path: Option<PathBuf>,
    pub dump_dir: Option<PathBuf>,
    pub crash_event: Option<String>,
    /// The app's single-instance mutex (`--instance`); `None` keeps the C++ name.
    pub instance: Option<String>,
}

/// The main app's single-instance mutex name (`Takeover.cpp:276`); an isolated test copy adds a suffix.
pub const DEFAULT_INSTANCE: &str = "Local\\OneTaskBar.Native";

/// A usable `--instance` value: a `Local\\` name of at most 128 characters with no further backslash.
pub fn valid_instance_name(name: &str) -> bool {
    name.len() <= 128 && name.strip_prefix("Local\\").is_some_and(|rest| !rest.is_empty() && !rest.contains('\\'))
}

static INSTANCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Sets the mutex name the guard checks for a newly started copy (only used with `OpenMutexW`); first call wins.
pub fn set_instance_name(name: &str) {
    let _ = INSTANCE.set(name.to_owned());
}

/// Parses `--guard <pid>` (`OneTaskBarNative.exe --guard <pid>`, `Takeover.cpp:255`) plus optional flags.
pub fn parse_guard_cli(args: &[String]) -> Option<GuardCliOptions> {
    let mut watched_pid = None;
    let mut watched_start_100ns = None;
    let mut lease_path = None;
    let mut dump_dir = None;
    let mut crash_event = None;
    let mut instance = None;

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--guard" => {
                if let Some(val) = args.get(i + 1)
                    && let Ok(pid) = val.parse::<u32>()
                {
                    watched_pid = Some(pid);
                    i += 2;
                    continue;
                }
            }
            "--watched-start" => {
                if let Some(val) = args.get(i + 1)
                    && let Ok(st) = val.parse::<u64>()
                {
                    watched_start_100ns = Some(st);
                    i += 2;
                    continue;
                }
            }
            "--lease" => {
                if let Some(val) = args.get(i + 1) {
                    lease_path = Some(PathBuf::from(val));
                    i += 2;
                    continue;
                }
            }
            "--dump-dir" => {
                if let Some(val) = args.get(i + 1) {
                    dump_dir = Some(PathBuf::from(val));
                    i += 2;
                    continue;
                }
            }
            "--instance" => {
                if let Some(val) = args.get(i + 1) {
                    if valid_instance_name(val) {
                        instance = Some(val.clone());
                    }
                    i += 2;
                    continue;
                }
            }
            "--crash-event" => {
                if let Some(val) = args.get(i + 1) {
                    crash_event = Some(val.clone());
                    i += 2;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }

    watched_pid.map(|pid| GuardCliOptions {
        watched_pid: pid,
        watched_start_100ns,
        lease_path,
        dump_dir,
        crash_event,
        instance,
    })
}

/// Edge-triggered emergency exit chord detector (`Ctrl+Shift+Tab+1`, `Takeover.cpp:196-212`).
#[derive(Debug, Default)]
pub struct EmergencyChordDetector {
    latched: bool,
}

impl EmergencyChordDetector {
    pub fn on_key(&mut self, is_down: bool, ctrl: bool, shift: bool, tab: bool, key_one: bool) -> bool {
        if !is_down {
            self.latched = false;
            return false;
        }
        if ctrl && shift && tab && key_one && !self.latched {
            self.latched = true;
            return true;
        }
        false
    }
}

/// Queries `QueryFullProcessImageNameW` + `GetProcessTimes` (`start_100ns`) for `pid`.
pub fn query_process_info(pid: u32) -> Option<(String, String, u64)> {
    if pid == 0 {
        return None;
    }
    // SAFETY: queries image path and creation time with read-only `PROCESS_QUERY_LIMITED_INFORMATION`.
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return None;
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let path_ok = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok()
            && len > 0;
        let mut created = Default::default();
        let mut exit = Default::default();
        let mut kernel = Default::default();
        let mut user = Default::default();
        let time_ok = GetProcessTimes(h, &mut created, &mut exit, &mut kernel, &mut user).is_ok();
        let _ = CloseHandle(h);
        if !path_ok || !time_ok {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let exe_name = full.rsplit(['\\', '/']).next().unwrap_or(&full).to_owned();
        let start = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        Some((exe_name, full, start))
    }
}

fn query_window_band(hwnd: HWND) -> u32 {
    type GetWindowBandFn = unsafe extern "system" fn(HWND, *mut u32) -> i32;
    // SAFETY: resolves documented runtime `GetWindowBand` ordinal in loaded `user32.dll`.
    unsafe {
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else {
            return 1;
        };
        let Some(sym) = GetProcAddress(user32, PCSTR(c"GetWindowBand".as_ptr().cast())) else {
            return 1;
        };
        let func: GetWindowBandFn = std::mem::transmute(sym);
        let mut band = 1u32;
        if func(hwnd, &mut band) != 0 {
            band
        } else {
            1
        }
    }
}

fn check_covers_monitor(hwnd: HWND) -> bool {
    let mut rect = RECT::default();
    // SAFETY: reads bounding rect and monitor work area read-only.
    unsafe {
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return false;
        }
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut info).as_bool() {
            return false;
        }
        rect.left <= info.rcMonitor.left
            && rect.top <= info.rcMonitor.top
            && rect.right >= info.rcMonitor.right
            && rect.bottom >= info.rcMonitor.bottom
    }
}

fn checked_set_window_long(hwnd: HWND, index: windows::Win32::UI::WindowsAndMessaging::WINDOW_LONG_PTR_INDEX, value: isize) -> bool {
    // SAFETY: clears `GetLastError` before `SetWindowLongPtrW` to detect real Win32 failures (`0` vs non-zero error).
    unsafe {
        SetLastError(windows::Win32::Foundation::NO_ERROR);
        let prev = SetWindowLongPtrW(hwnd, index, value);
        prev != 0 || GetLastError() == windows::Win32::Foundation::NO_ERROR
    }
}

/// Forces a non-client/frame recalculation after `GWL_STYLE` / `GWL_EXSTYLE` was restored.
fn refresh_frame(hwnd: HWND) -> bool {
    // SAFETY: position/size/z-order untouched; only `SWP_FRAMECHANGED` is requested.
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        )
        .is_ok()
    }
}

/// Restores only the bits in `managed` from `original`, preserving every other live bit.
fn merge_style_bits(current: isize, original: isize, managed: isize) -> isize {
    (current & !managed) | (original & managed)
}

/// Real Win32 runtime adapter for `otb-guard-bin` / recovery checks.
pub struct Win32GuardSystem;

impl GuardSystem for Win32GuardSystem {
    fn is_process_alive(&self, pid: u32, start_time_100ns: u64) -> bool {
        if pid == 0 {
            return false;
        }
        // SAFETY: queries `GetExitCodeProcess` & `GetProcessTimes` using `PROCESS_QUERY_LIMITED_INFORMATION`.
        unsafe {
            let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return false;
            };
            let mut code = 0u32;
            let mut created = Default::default();
            let mut exit = Default::default();
            let mut kernel = Default::default();
            let mut user = Default::default();
            let exit_ok = GetExitCodeProcess(h, &mut code).is_ok();
            let time_ok = GetProcessTimes(h, &mut created, &mut exit, &mut kernel, &mut user).is_ok();
            let _ = CloseHandle(h);
            let still_active = exit_ok && code == 259; // STILL_ACTIVE
            if !still_active {
                return false;
            }
            if start_time_100ns == 0 || !time_ok {
                return true;
            }
            let raw = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
            raw == start_time_100ns
        }
    }

    fn other_instance_running(&self) -> bool {
        let name = to_wide_null(INSTANCE.get().map_or(DEFAULT_INSTANCE, String::as_str));
        // SAFETY: checks whether a newly launched main instance owns the singleton mutex (`Takeover.cpp:276`).
        unsafe {
            let Ok(h) = OpenMutexW(
                SYNCHRONIZATION_ACCESS_RIGHTS(PROCESS_SYNCHRONIZE.0),
                false,
                PCWSTR(name.as_ptr()),
            ) else {
                return false;
            };
            let _ = CloseHandle(h);
            true
        }
    }

    fn window_signature(&self, hwnd_raw: usize) -> Option<(u32, u64, WindowSignature)> {
        let hwnd = HWND(hwnd_raw as *mut _);
        // SAFETY: inspects window class, PID, process image, start timestamp, band, children, and monitor cover.
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                return None;
            }
            let mut cls_buf = [0u16; 128];
            let cls_len = GetClassNameW(hwnd, &mut cls_buf);
            let class_name = String::from_utf16_lossy(&cls_buf[..cls_len as usize]);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let (exe_name, exe_full_path, start_100ns) =
                query_process_info(pid).unwrap_or_default();
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            let is_root = GetAncestor(hwnd, GA_ROOT) == hwnd;
            let visible = IsWindowVisible(hwnd).as_bool();
            let band = query_window_band(hwnd);
            let has_desktop_xaml_child = FindWindowExW(
                Some(hwnd),
                None,
                w!("Windows.UI.Composition.DesktopWindowContentBridge"),
                None,
            )
            .is_ok_and(|c| !c.is_invalid());
            let has_direct_ui_child =
                FindWindowExW(Some(hwnd), None, w!("DirectUIHWND"), None)
                    .is_ok_and(|c| !c.is_invalid());
            let title_non_empty = GetWindowTextLengthW(hwnd) > 0;
            let covers_monitor = check_covers_monitor(hwnd);
            let automation_id = shell_automation_id(hwnd, &class_name, &exe_name);

            Some((
                pid,
                start_100ns,
                WindowSignature {
                    class_name,
                    exe_name,
                    exe_full_path,
                    is_root,
                    visible,
                    style,
                    band,
                    has_desktop_xaml_child,
                    has_direct_ui_child,
                    automation_id,
                    title_non_empty,
                    covers_monitor,
                },
            ))
        }
    }

    fn restore_window(&mut self, entry: &WindowLeaseEntry) -> bool {
        let hwnd = HWND(entry.hwnd as *mut _);
        // SAFETY: restores ONLY the attributes modified by each `LeaseKind` and checks Win32/DWM return codes.
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                return true;
            }

            match entry.kind {
                LeaseKind::RoundedCorner => {
                    let mut ok = true;
                    if let Some(border) = entry.dwm_border {
                        ok &= DwmSetWindowAttribute(
                            hwnd,
                            windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(DWMWA_BORDER_COLOR as i32),
                            (&border as *const i32).cast(),
                            std::mem::size_of::<i32>() as u32,
                        )
                        .is_ok();
                    }
                    if let Some(corner) = entry.dwm_corner {
                        ok &= DwmSetWindowAttribute(
                            hwnd,
                            windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(DWMWA_WINDOW_CORNER_PREFERENCE as i32),
                            (&corner as *const i32).cast(),
                            std::mem::size_of::<i32>() as u32,
                        )
                        .is_ok();
                    }
                    ok
                }
                LeaseKind::MediaFlightTarget => {
                    let off: i32 = 0;
                    DwmSetWindowAttribute(
                        hwnd,
                        windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(DWMWA_TRANSITIONS_FORCEDISABLED as i32),
                        (&off as *const i32).cast(),
                        std::mem::size_of::<i32>() as u32,
                    )
                    .is_ok()
                }
                LeaseKind::BrowserFullscreen => {
                    let mut ok = true;
                    if let Some(orig_style) = entry.style {
                        // Only `WS_THICKFRAME` is toggled by the app; keep any other live style bit.
                        let cur = GetWindowLongPtrW(hwnd, GWL_STYLE);
                        let managed = WS_THICKFRAME.0 as isize;
                        ok &= checked_set_window_long(hwnd, GWL_STYLE, merge_style_bits(cur, orig_style, managed));
                    }
                    if let Some(border) = entry.dwm_border {
                        ok &= DwmSetWindowAttribute(
                            hwnd,
                            windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(DWMWA_BORDER_COLOR as i32),
                            (&border as *const i32).cast(),
                            std::mem::size_of::<i32>() as u32,
                        )
                        .is_ok();
                    }
                    if let Some(corner) = entry.dwm_corner {
                        ok &= DwmSetWindowAttribute(
                            hwnd,
                            windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(DWMWA_WINDOW_CORNER_PREFERENCE as i32),
                            (&corner as *const i32).cast(),
                            std::mem::size_of::<i32>() as u32,
                        )
                        .is_ok();
                    }
                    ok &= refresh_frame(hwnd);
                    ok
                }
                LeaseKind::Taskbar | LeaseKind::Overflow | LeaseKind::Osd | LeaseKind::Toast => {
                    // Drop the guard-owned mask properties so a stale mask can't re-apply after recovery.
                    let _ = RemovePropW(hwnd, w!("OneTaskBar.TaskbarMask.v1"));
                    let _ = RemovePropW(hwnd, w!("OneTaskBar.TaskbarMaskColor.v1"));
                    // Restore only the layered/transparent bits the app added; keep other live ex-style bits.
                    let cur_ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                    let managed_ex = (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as isize;
                    let mut ok = checked_set_window_long(
                        hwnd,
                        GWL_EXSTYLE,
                        merge_style_bits(cur_ex, entry.ex_style, managed_ex),
                    );
                    if (entry.ex_style & (WS_EX_LAYERED.0 as isize)) != 0 {
                        let flags = entry.layered_flags & (LWA_ALPHA.0 | LWA_COLORKEY.0);
                        ok &= SetLayeredWindowAttributes(
                            hwnd,
                            windows::Win32::Foundation::COLORREF(entry.color_ref),
                            entry.alpha,
                            LAYERED_WINDOW_ATTRIBUTES_FLAGS(if flags != 0 {
                                flags
                            } else {
                                LWA_ALPHA.0
                            }),
                        )
                        .is_ok();
                    }
                    if let Some(orig_style) = entry.style {
                        ok &= checked_set_window_long(hwnd, GWL_STYLE, orig_style);
                    }
                    ok &= refresh_frame(hwnd);
                    ok
                }
            }
        }
    }

    fn set_taskbar_state(&mut self, state: u32) -> bool {
        // SAFETY: sets `data.hWnd = FindWindowW("Shell_TrayWnd", None)` matching `Takeover.cpp:74`.
        unsafe {
            let Ok(tray) = FindWindowW(w!("Shell_TrayWnd"), None) else {
                return false;
            };
            if tray.is_invalid() {
                return false;
            }
            let mut data = APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: tray,
                lParam: windows::Win32::Foundation::LPARAM(state as isize),
                ..Default::default()
            };
            let _ = SHAppBarMessage(ABM_SETSTATE, &mut data);
            true
        }
    }

    fn remove_appbar(&mut self, entry: &AppBarLeaseEntry) -> bool {
        // SAFETY: unregisters crashed appbar entry via `ABM_REMOVE`.
        unsafe {
            let mut data = APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: HWND(entry.hwnd as *mut _),
                uEdge: entry.edge,
                ..Default::default()
            };
            let _ = SHAppBarMessage(ABM_REMOVE, &mut data);
            true
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchedOutcome {
    Exited(Option<u32>),
    CrashSignaledWhileAlive,
}

/// Waits on BOTH `pid` and optional `crash_event_name`. If the event is signaled BEFORE the watched process exits,
/// calls `on_crash_alive(pid)` while the process is STILL LIVE (`MiniDumpWriteDump` needs live memory), then
/// signals `<crash_event_name>.Done` so the app can finish exiting, and keeps waiting for the REAL exit: a
/// stray/early signal never ends the guard while the app is alive.
///
/// `expected_start_100ns` (from `--watched-start`) is verified with `GetProcessTimes`; a mismatch means the PID
/// was reused and returns `None` without watching an unrelated process.
pub fn watch_process_until_exit_or_crash<F>(
    pid: u32,
    expected_start_100ns: Option<u64>,
    crash_event_name: Option<&str>,
    mut on_crash_alive: F,
) -> Option<u32>
where
    F: FnMut(u32),
{
    // SAFETY: waits on target process + optional named event handles using documented Win32 synchronization APIs.
    unsafe {
        let proc_h =
            OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        if let Some(expected) = expected_start_100ns {
            let mut created = Default::default();
            let mut exit = Default::default();
            let mut kernel = Default::default();
            let mut user = Default::default();
            let times_ok = GetProcessTimes(proc_h, &mut created, &mut exit, &mut kernel, &mut user).is_ok();
            let actual = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
            if !times_ok || actual != expected {
                let _ = CloseHandle(proc_h);
                return None;
            }
        }

        let event_h = crash_event_name.and_then(|name| {
            let wide = to_wide_null(name);
            CreateEventW(None, true, false, PCWSTR(wide.as_ptr())).ok()
        });

        if let Some(ev) = event_h {
            let handles = [proc_h, ev];
            let signaled = WaitForMultipleObjects(&handles, false, u32::MAX);
            if signaled.0 == WAIT_OBJECT_0.0 + 1 {
                on_crash_alive(pid);
                if let Some(name) = crash_event_name {
                    let done = to_wide_null(&format!("{name}.Done"));
                    if let Ok(done_h) = CreateEventW(None, true, false, PCWSTR(done.as_ptr())) {
                        let _ = SetEvent(done_h);
                        let _ = CloseHandle(done_h);
                    }
                }
                let _ = WaitForSingleObject(proc_h, u32::MAX);
            }
            let _ = CloseHandle(ev);
        } else {
            let _ = WaitForSingleObject(proc_h, u32::MAX);
        }

        let mut code = 0u32;
        let ok = GetExitCodeProcess(proc_h, &mut code).is_ok();
        let _ = CloseHandle(proc_h);
        ok.then_some(code)
    }
}

thread_local! {
    /// Never released: a COM object let go by a thread-local destructor at process exit would be released after COM
    /// and its DLL are gone.
    static AUTOMATION: RefCell<Option<std::mem::ManuallyDrop<IUIAutomation>>> = const { RefCell::new(None) };
}

/// `AutomationId` of a shell flyout host (`NotificationCenter`, `ControlCenter`, ...) so the rules can tell it from a
/// fullscreen app. Only `Windows.UI.Core.CoreWindow` of the shell hosts is asked, with short UIA timeouts so a hung
/// shell process cannot hang the guard.
fn shell_automation_id(hwnd: HWND, class_name: &str, exe_name: &str) -> String {
    let shell_host = exe_name.eq_ignore_ascii_case("ShellExperienceHost.exe") || exe_name.eq_ignore_ascii_case("ShellHost.exe");
    if class_name != "Windows.UI.Core.CoreWindow" || !shell_host {
        return String::new();
    }
    AUTOMATION.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            // SAFETY: MTA init for this thread (an existing STA is fine too); never uninitialised, the guard thread lives as long as the process.
            let automation = unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                CoCreateInstance::<_, IUIAutomation>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()
            };
            if let Some(limits) = automation.as_ref().and_then(|a| a.cast::<IUIAutomation2>().ok()) {
                // SAFETY: plain timeout setters.
                unsafe {
                    let _ = limits.SetConnectionTimeout(500);
                    let _ = limits.SetTransactionTimeout(500);
                }
            }
            *slot = automation.map(std::mem::ManuallyDrop::new);
        }
        let Some(automation) = slot.as_ref() else {
            return String::new();
        };
        // SAFETY: UIA read on a live window; a failure yields an empty id.
        unsafe { automation.ElementFromHandle(hwnd).and_then(|e| e.CurrentAutomationId()) }
            .map(|b| b.to_string())
            .unwrap_or_default()
    })
}

static CHORD_TARGET_PID: AtomicU32 = AtomicU32::new(0);
static CHORD_TARGET_START: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static CHORD: RefCell<EmergencyChordDetector> = RefCell::new(EmergencyChordDetector::default());
}

/// Terminates the watched app (after a PID-reuse check) so the guard's wait ends and lease recovery runs.
fn terminate_watched_process() {
    let pid = CHORD_TARGET_PID.load(Ordering::Relaxed);
    let expected_start = CHORD_TARGET_START.load(Ordering::Relaxed);
    if pid == 0 {
        return;
    }
    if expected_start != 0 && query_process_info(pid).is_none_or(|(_, _, start)| start != expected_start) {
        return;
    }
    // SAFETY: opens the verified watched process with `PROCESS_TERMINATE` only and closes the handle.
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
            let _ = TerminateProcess(h, 1);
            let _ = CloseHandle(h);
        }
    }
}

unsafe extern "system" fn chord_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 {
        // SAFETY: for `HC_ACTION` + `WH_KEYBOARD_LL`, `lparam` points to a valid `KBDLLHOOKSTRUCT`.
        let vk = unsafe { (*(lparam.0 as *const KBDLLHOOKSTRUCT)).vkCode };
        let msg = wparam.0 as u32;
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        if is_down || msg == WM_KEYUP || msg == WM_SYSKEYUP {
            // The current key's async state is not updated yet inside an LL hook, so OR in the event's own vk.
            // SAFETY: `GetAsyncKeyState` is a read-only keyboard state query.
            let held = |k: u16| unsafe { GetAsyncKeyState(i32::from(k)) } < 0;
            let ctrl = held(VK_CONTROL.0);
            let shift = held(VK_SHIFT.0);
            let tab = vk == u32::from(VK_TAB.0) || held(VK_TAB.0);
            let one = vk == u32::from(VK_1.0) || held(VK_1.0);
            if CHORD.with(|c| c.borrow_mut().on_key(is_down, ctrl, shift, tab, one)) {
                terminate_watched_process();
            }
        }
    }
    // SAFETY: forwards to the next hook in the chain with the original arguments.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Installs the global `Ctrl+Shift+Tab+1` escape hatch (`Takeover.cpp:196-212`) on its own message-loop thread.
/// On the chord the watched app is terminated, which ends the guard's wait and restores the taskbar/windows.
pub fn spawn_emergency_chord_thread(watched_pid: u32, watched_start_100ns: Option<u64>) -> std::io::Result<()> {
    CHORD_TARGET_PID.store(watched_pid, Ordering::Relaxed);
    CHORD_TARGET_START.store(watched_start_100ns.unwrap_or(0), Ordering::Relaxed);
    let (installed, result) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("otb-guard-chord".into())
        .spawn(move || {
            // SAFETY: installs a low-level hook on this thread, pumps its message loop and unhooks on exit.
            unsafe {
                let Ok(hook) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(chord_hook_proc), None, 0) else {
                    tracing::warn!("emergency chord hook unavailable");
                    let _ = installed.send(false);
                    return;
                };
                let _ = installed.send(true);
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    DispatchMessageW(&msg);
                }
                let _ = UnhookWindowsHookEx(hook);
            }
        })?;
    // Returns once the hook is in: the caller may then tell the app it is safe to change the shell.
    match result.recv() {
        Ok(true) => Ok(()),
        _ => Err(std::io::Error::other("emergency chord hook not installed")),
    }
}

/// The event the guard sets once its emergency chord is live (`<instance>.GuardReady`); the app waits for it before
/// it shows anything.
pub fn guard_ready_event_name(instance: &str) -> String {
    format!("{instance}.GuardReady")
}

/// Legacy single-handle wait helper preserved for compatibility.
pub fn wait_for_watched_process(pid: u32) -> Option<u32> {
    watch_process_until_exit_or_crash(pid, None, None, |_| {})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_bit_merge_keeps_unmanaged_bits() {
        assert_eq!(merge_style_bits(0b1010, 0b0101, 0b0011), 0b1001);
    }

    #[test]
    fn watch_rejects_reused_pid_by_start_time() {
        let pid = std::process::id();
        let (_, _, start) = query_process_info(pid).expect("self info");
        assert_eq!(watch_process_until_exit_or_crash(pid, Some(start.wrapping_add(1)), None, |_| {}), None);
    }

    #[test]
    fn parses_guard_cli_with_crash_event_and_probes_live_window_signature() {
        let args = vec![
            "OneTaskBarNative.exe".into(),
            "--guard".into(),
            "9876".into(),
            "--lease".into(),
            "C:\\temp\\lease.json".into(),
            "--crash-event".into(),
            "Local\\OneTaskBar.CrashDump.9876".into(),
        ];
        let parsed = parse_guard_cli(&args).expect("guard cli");
        assert_eq!(parsed.watched_pid, 9876);
        assert_eq!(
            parsed.crash_event.as_deref(),
            Some("Local\\OneTaskBar.CrashDump.9876")
        );

        let info = query_process_info(std::process::id()).expect("self query_process_info");
        assert!(!info.0.is_empty());
        assert!(info.2 > 0);

        let mut chord = EmergencyChordDetector::default();
        assert!(!chord.on_key(true, true, true, true, false));
        assert!(chord.on_key(true, true, true, true, true));
        assert!(!chord.on_key(true, true, true, true, true));
        assert!(!chord.on_key(false, true, true, true, false));
        assert!(chord.on_key(true, true, true, true, true));
    }
}

#[cfg(test)]
mod instance_tests {
    use super::*;

    #[test]
    fn instance_names_are_checked_and_parsed() {
        assert!(valid_instance_name(DEFAULT_INSTANCE));
        assert!(valid_instance_name("Local\\OneTaskBar.Native.1a2b3c4d"));
        assert!(!valid_instance_name("Global\\OneTaskBar.Native"), "Local only");
        assert!(!valid_instance_name("Local\\a\\b"), "no nested path");
        assert!(!valid_instance_name("Local\\"));
        assert!(!valid_instance_name(&format!("Local\\{}", "x".repeat(130))));
        let args: Vec<String> = ["guard", "--guard", "42", "--instance", "Local\\OneTaskBar.Native.00ff00ff"].map(String::from).to_vec();
        assert_eq!(parse_guard_cli(&args).and_then(|o| o.instance).as_deref(), Some("Local\\OneTaskBar.Native.00ff00ff"));
        let bad: Vec<String> = ["guard", "--guard", "42", "--instance", "Global\\x"].map(String::from).to_vec();
        assert_eq!(parse_guard_cli(&bad).and_then(|o| o.instance), None, "an invalid name keeps the default");
    }
}
