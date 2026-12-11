//! The windows the taskbar shows (`native/src/shell/AppWindows.cpp` `ListAppWindows`): visible, unowned app windows
//! with a title, not this process's, not cloaked (on this virtual desktop), with their app id, program and process
//! start time. A UWP window counts as the app inside its ApplicationFrameHost frame.

use std::collections::HashMap;

use windows::Win32::Foundation::{CloseHandle, FILETIME, HWND, LPARAM, PROPERTYKEY};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GW_OWNER, GWL_EXSTYLE, GetClassNameW, GetWindow, GetWindowLongPtrW, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PWSTR};

use crate::state::AppWindow;

/// `PKEY_AppUserModel_ID` (`propkey.h`).
const PKEY_APP_USER_MODEL_ID: PROPERTYKEY =
    PROPERTYKEY { fmtid: windows::core::GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3), pid: 5 };
/// `DWM_CLOAKED_APP`: cloaked by its own app (other virtual desktops cloak with the shell bit instead).
const DWM_CLOAKED_APP: u32 = 1;

/// What the taskbar test looks at for one window.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowFacts {
    pub visible: bool,
    pub ex_style: u32,
    pub owned: bool,
    /// `DWMWA_CLOAKED` bits, `0` when not cloaked or unreadable.
    pub cloaked: u32,
    pub title_len: i32,
    pub own_process: bool,
}

/// Whether the taskbar shows a window (`Eligible`): `WS_EX_APPWINDOW` overrides the tool, owned and no-activate
/// tests; a cloaked window counts only on another desktop when `all_desktops` (then only the app's own cloak hides it).
pub fn eligible(f: &WindowFacts, all_desktops: bool) -> bool {
    let app = f.ex_style & WS_EX_APPWINDOW.0 != 0;
    let cloaked = if all_desktops { f.cloaked & DWM_CLOAKED_APP != 0 } else { f.cloaked != 0 };
    // Tool, owned and no-activate windows are not taskbar windows unless they ask to be.
    let helper = f.ex_style & WS_EX_TOOLWINDOW.0 != 0 || f.owned || f.ex_style & WS_EX_NOACTIVATE.0 != 0;
    f.visible
        && (app || !helper)
        && !cloaked
        && f.title_len > 0
        && !f.own_process
}

fn facts(window: HWND) -> WindowFacts {
    // SAFETY: plain reads on a window handed out by `EnumWindows`.
    unsafe {
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&raw mut cloaked).cast(), size_of::<u32>() as u32);
        let mut process = 0u32;
        GetWindowThreadProcessId(window, Some(&mut process));
        WindowFacts {
            visible: IsWindowVisible(window).as_bool(),
            ex_style: GetWindowLongPtrW(window, GWL_EXSTYLE) as u32,
            owned: GetWindow(window, GW_OWNER).is_ok_and(|o| !o.is_invalid()),
            cloaked,
            title_len: GetWindowTextLengthW(window),
            own_process: process == GetCurrentProcessId(),
        }
    }
}

fn app_id_of(window: HWND) -> String {
    // SAFETY: the property store and its PROPVARIANT are released before returning.
    unsafe {
        let Ok(store) = SHGetPropertyStoreForWindow::<IPropertyStore>(window) else { return String::new() };
        let Ok(mut value) = store.GetValue(&PKEY_APP_USER_MODEL_ID) else { return String::new() };
        let text = if value.vt() == VT_LPWSTR { value.Anonymous.Anonymous.Anonymous.pwszVal.to_string().unwrap_or_default() } else { String::new() };
        let _ = PropVariantClear(&mut value);
        text
    }
}

/// Program path, process start time (FILETIME ticks) and process app id of `process`.
fn process_facts(process: u32) -> (String, u64, String) {
    // SAFETY: a query-only handle, closed before returning; buffers sized for the calls.
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process) else { return Default::default() };
        let mut path = [0u16; 520];
        let mut size = path.len() as u32;
        let executable = if QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut size).is_ok() {
            String::from_utf16_lossy(&path[..size as usize])
        } else {
            String::new()
        };
        let (mut created, mut exited, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let started = if GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user).is_ok() {
            (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime)
        } else {
            0
        };
        // Packaged apps often keep their AppUserModelID on the process rather than on the window.
        let mut id = [0u16; 130];
        let mut length = id.len() as u32;
        let app_id = if GetApplicationUserModelId(handle, &mut length, Some(PWSTR(id.as_mut_ptr()))).is_ok() && length > 1 {
            String::from_utf16_lossy(&id[..(length - 1) as usize])
        } else {
            String::new()
        };
        let _ = CloseHandle(handle);
        (executable, started, app_id)
    }
}

/// The app's process: a UWP `ApplicationFrameWindow` hosts its app's CoreWindow from another process.
fn app_process_of(window: HWND) -> u32 {
    struct Search {
        frame: u32,
        found: u32,
    }
    unsafe extern "system" fn child(window: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the `Search` on `app_process_of`'s stack for the length of the enumeration.
        let search = unsafe { &mut *(data.0 as *mut Search) };
        let mut owner = 0u32;
        // SAFETY: plain read on a child window handed out by `EnumChildWindows`.
        unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
        if owner != search.frame {
            search.found = owner;
            return BOOL(0);
        }
        BOOL(1)
    }
    // SAFETY: plain window reads; the child enumeration runs synchronously over a stack value.
    unsafe {
        let mut process = 0u32;
        GetWindowThreadProcessId(window, Some(&mut process));
        let mut class = [0u16; 64];
        let n = GetClassNameW(window, &mut class);
        if String::from_utf16_lossy(&class[..n.max(0) as usize]) == "ApplicationFrameWindow" {
            let mut search = Search { frame: process, found: 0 };
            let _ = EnumChildWindows(Some(window), Some(child), LPARAM((&raw mut search) as isize));
            if search.found != 0 {
                process = search.found;
            }
        }
        process
    }
}

/// What each listed window's process was found to be (app id, program, start time), by window handle: a refresh then
/// costs only the enumeration and cheap per-window reads; windows no longer listed are dropped.
#[derive(Debug, Default)]
pub struct AppWindowCache {
    /// Per window: (app id, program, start time) and how many reads it has had.
    known: HashMap<usize, ((String, String, u64), u8)>,
    /// Windows read in full (for measurements).
    pub reads: u64,
}

/// Reads before an empty app id is taken as final (apps such as Electron's set it after showing the window).
const EMPTY_ID_READS: u8 = 3;

impl AppWindowCache {
    /// The facts for `handle`, from the cache once settled, else read with `resolve`. Only settled answers are
    /// kept for good: a UWP frame not yet hosting its app (`ApplicationFrameHost.exe`) is read every time, and an
    /// empty app id is read again up to [`EMPTY_ID_READS`] times.
    pub fn facts(&mut self, handle: usize, resolve: impl FnOnce() -> (String, String, u64)) -> (String, String, u64) {
        if let Some((facts, reads)) = self.known.get(&handle)
            && settled(facts, *reads)
        {
            return facts.clone();
        }
        self.reads += 1;
        let facts = resolve();
        let reads = self.known.get(&handle).map_or(0, |(_, n)| *n).saturating_add(1);
        self.known.insert(handle, (facts.clone(), reads));
        facts
    }
}

fn settled((app_id, executable, _): &(String, String, u64), reads: u8) -> bool {
    let frame_host = executable.rsplit(['\\', '/']).next().is_some_and(|f| f.eq_ignore_ascii_case("ApplicationFrameHost.exe"));
    !frame_host && (!app_id.is_empty() || reads >= EMPTY_ID_READS)
}

/// The taskbar's windows, in Z order (`ListAppWindows`).
pub fn list_app_windows(all_desktops: bool) -> Vec<AppWindow> {
    list_app_windows_cached(all_desktops, &mut AppWindowCache::default())
}

/// [`list_app_windows`] reusing what `cache` knows about windows already seen.
pub fn list_app_windows_cached(all_desktops: bool, cache: &mut AppWindowCache) -> Vec<AppWindow> {
    struct State<'a> {
        windows: Vec<AppWindow>,
        all: bool,
        cache: &'a mut AppWindowCache,
    }
    unsafe extern "system" fn each(window: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the `State` on `list_app_windows`' stack for the length of the enumeration.
        let state = unsafe { &mut *(data.0 as *mut State) };
        if !eligible(&facts(window), state.all) {
            return BOOL(1);
        }
        let mut title = vec![0u16; facts(window).title_len.max(0) as usize + 1];
        // SAFETY: the buffer holds the reported length plus the terminator.
        let n = unsafe { GetWindowTextW(window, &mut title) }.max(0) as usize;
        let handle = window.0 as usize;
        let (app_id, executable, started) = state.cache.facts(handle, || {
            let process = app_process_of(window);
            let (executable, started, process_app_id) = process_facts(process);
            let mut app_id = app_id_of(window);
            if app_id.is_empty() {
                app_id = process_app_id;
            }
            (app_id, executable, started)
        });
        state.windows.push(AppWindow { handle, title: String::from_utf16_lossy(&title[..n]), app_id, executable, started });
        BOOL(1)
    }
    let mut state = State { windows: Vec::new(), all: all_desktops, cache };
    // SAFETY: synchronous enumeration over a stack value.
    let _ = unsafe { EnumWindows(Some(each), LPARAM((&raw mut state) as isize)) };
    let State { windows, cache, .. } = state;
    cache.known.retain(|handle, _| windows.iter().any(|w| w.handle == *handle));
    windows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taskbar_test_follows_the_shell_rules() {
        let plain = WindowFacts { visible: true, title_len: 5, ..Default::default() };
        assert!(eligible(&plain, false));
        assert!(!eligible(&WindowFacts { visible: false, ..plain }, false));
        assert!(!eligible(&WindowFacts { title_len: 0, ..plain }, false));
        assert!(!eligible(&WindowFacts { own_process: true, ..plain }, false));
        let tool = WindowFacts { ex_style: WS_EX_TOOLWINDOW.0, ..plain };
        assert!(!eligible(&tool, false));
        assert!(eligible(&WindowFacts { ex_style: WS_EX_TOOLWINDOW.0 | WS_EX_APPWINDOW.0, ..plain }, false), "APPWINDOW wins");
        assert!(!eligible(&WindowFacts { owned: true, ..plain }, false));
        assert!(!eligible(&WindowFacts { ex_style: WS_EX_NOACTIVATE.0, ..plain }, false));
        // Cloaked by the shell (another virtual desktop): hidden here, shown when listing all desktops.
        let other_desktop = WindowFacts { cloaked: 2, ..plain };
        assert!(!eligible(&other_desktop, false));
        assert!(eligible(&other_desktop, true));
        assert!(!eligible(&WindowFacts { cloaked: DWM_CLOAKED_APP, ..plain }, true));
    }

    #[test]
    fn only_settled_facts_stay_cached() {
        let mut cache = AppWindowCache::default();
        let frame = || (String::new(), r"C:\Windows\System32\ApplicationFrameHost.exe".to_owned(), 1);
        let calculator = || ("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".to_owned(), r"C:\Calc\CalculatorApp.exe".to_owned(), 2);
        // A UWP frame before its app attached: not kept, so the next read finds the app.
        assert!(cache.facts(7, frame).0.is_empty());
        assert_eq!(cache.facts(7, calculator).0, "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App");
        assert_eq!(cache.facts(7, || unreachable!("settled")).0, "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App");
        // An empty app id is read again a few times (set late by some apps), then taken as final.
        let plain = || (String::new(), r"C:\Tool\tool.exe".to_owned(), 3);
        for _ in 0..EMPTY_ID_READS {
            cache.facts(9, plain);
        }
        assert_eq!(cache.reads, 2 + u64::from(EMPTY_ID_READS));
        cache.facts(9, || unreachable!("final after its reads"));
        // Late AUMID: the second read's id is kept.
        let mut cache = AppWindowCache::default();
        cache.facts(5, || (String::new(), r"C:\E\electron.exe".to_owned(), 4));
        assert_eq!(cache.facts(5, || ("Vendor.App".to_owned(), r"C:\E\electron.exe".to_owned(), 4)).0, "Vendor.App");
    }

    #[test]
    fn lists_live_windows_without_this_process() {
        let windows = list_app_windows(false);
        // A desktop session has some app window (the terminal running this test at least); none of ours.
        // SAFETY: plain process id read.
        let own = unsafe { GetCurrentProcessId() };
        for w in &windows {
            assert!(!w.title.is_empty());
            let mut process = 0u32;
            // SAFETY: plain read on a listed window.
            unsafe { GetWindowThreadProcessId(HWND(w.handle as *mut _), Some(&mut process)) };
            assert_ne!(process, own);
        }
        println!("{} windows; first: {:?}", windows.len(), windows.first().map(|w| (&w.executable, &w.app_id)));
        // A second read through the cache reads only unsettled windows again.
        let mut cache = AppWindowCache::default();
        let first = list_app_windows_cached(false, &mut cache);
        let full = cache.reads;
        let again = list_app_windows_cached(false, &mut cache);
        // Only windows not settled yet (no app id, or a UWP frame still alone) are read again.
        let unsettled = first.iter().filter(|w| !settled(&(w.app_id.clone(), w.executable.clone(), w.started), 1)).count() as u64;
        assert!(cache.reads <= full + unsettled, "cached");
        assert_eq!(first.len(), again.len());
    }
}
