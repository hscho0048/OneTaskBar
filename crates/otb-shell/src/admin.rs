//! Administrator-window support (`shell/AdminSupport.cpp`, C# AdminMode/AdminHelper). Windows keeps a normal program
//! from bringing forward, minimising or hearing the keys of an administrator window, so a small elevated helper
//! (`OneTaskBarHelper.exe`, the pipe server in [`crate::admin_pipe`]) does that while this app stays normal and keeps
//! its notification access.
//!
//! Turning it on asks Windows for consent once: an elevated run of this program copies the helper into Program Files
//! (only an administrator can replace it there) and registers an on-demand task that starts it with the user's full
//! rights. Only that Program Files copy ever runs elevated without a prompt, and it answers only this app's executable
//! (`--client-exe`, checked on every request with the caller's PID and start time).

use std::path::PathBuf;
use std::sync::atomic::{AtomicI8, AtomicU64, Ordering};

use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, ERROR_CANCELLED, GetLastError, HANDLE, HWND, WAIT_OBJECT_0};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, SHGetKnownFolderPath, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, GetWindowThreadProcessId, SW_HIDE, WM_APP};
use windows::core::{HSTRING, w};

use crate::admin_pipe::{AdminRequest, AdminResponse, DEFAULT_ADMIN_PIPE_NAME, current_process_user_sid_string, send_pipe_request};
use crate::outside::{self, Outcome};

const TASK: &str = "OneTaskBar.Native.Admin";
pub const HELPER_EXE: &str = "OneTaskBarHelper.exe";

/// The helper's keys arrive at the app's control window as this message (`admin::kRemoteKey`): wParam the key, lParam
/// the [`key`] bits; the answer's bit 0 swallows the key, bit 1 says the switcher is up.
pub const REMOTE_KEY: u32 = WM_APP + 96;

pub mod key {
    pub const DOWN: isize = 1;
    pub const ALT: isize = 2;
    pub const SHIFT: isize = 4;
    pub const CONTROL: isize = 8;
    pub const WIN: isize = 16;
}

static REGISTERED: AtomicI8 = AtomicI8::new(-1);
static STARTED_AT: AtomicU64 = AtomicU64::new(0);

/// `C:\Program Files\OneTaskBar Helper`.
pub fn helper_folder() -> Option<PathBuf> {
    // SAFETY: the returned buffer is copied and freed here.
    unsafe {
        let folder = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None).ok()?;
        let path = folder.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(folder.0 as *const _));
        path.map(|p| PathBuf::from(p).join("OneTaskBar Helper"))
    }
}

fn helper_path() -> Option<PathBuf> {
    helper_folder().map(|f| f.join(HELPER_EXE))
}

/// Whether the helper's task is registered (read once, and again after a change).
pub fn registered() -> bool {
    match REGISTERED.load(Ordering::Relaxed) {
        -1 => {
            let on = crate::logon::exists(TASK);
            REGISTERED.store(i8::from(on), Ordering::Relaxed);
            on
        }
        value => value == 1,
    }
}

fn token_elevated(process: HANDLE) -> Option<bool> {
    let mut token = HANDLE::default();
    // SAFETY: a query-only token, closed before returning.
    unsafe {
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let mut elevation = TOKEN_ELEVATION::default();
        let mut length = 0u32;
        let read = GetTokenInformation(token, TokenElevation, Some((&raw mut elevation).cast()), size_of::<TOKEN_ELEVATION>() as u32, &mut length);
        let _ = CloseHandle(token);
        read.ok().map(|()| elevation.TokenIsElevated != 0)
    }
}

/// This process runs elevated.
pub fn self_elevated() -> bool {
    // SAFETY: the pseudo handle needs no closing.
    token_elevated(unsafe { GetCurrentProcess() }).unwrap_or(false)
}

/// The process of `window` runs elevated. One this user cannot even open counts as elevated: that is what Windows
/// answers for one.
pub fn elevated(window: isize) -> bool {
    let mut pid = 0u32;
    // SAFETY: a stale window yields pid 0.
    unsafe { GetWindowThreadProcessId(HWND(window as *mut _), Some(&mut pid)) };
    if pid == 0 {
        return false;
    }
    // SAFETY: a limited query handle, closed before returning.
    unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(process) => {
                let answer = token_elevated(process);
                let denied = GetLastError() == ERROR_ACCESS_DENIED;
                let _ = CloseHandle(process);
                answer.unwrap_or(denied)
            }
            Err(e) => e.code() == ERROR_ACCESS_DENIED.to_hresult(),
        }
    }
}

fn ask(request: &AdminRequest) -> bool {
    let Some(helper) = helper_path() else { return false };
    // The helper brings the window forward; it may take the foreground from this app.
    // SAFETY: a plain permission grant.
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    matches!(send_pipe_request(DEFAULT_ADMIN_PIPE_NAME, &helper, request), Ok(AdminResponse::Ok))
}

/// True when `window` is an administrator window and the helper brought it forward.
pub fn activate(window: isize) -> bool {
    if !registered() || !elevated(window) {
        return false;
    }
    if ask(&AdminRequest::Activate { hwnd: window as u64 }) {
        return true;
    }
    ensure_running();
    false
}

/// True when `window` is an administrator window and the helper minimised it.
pub fn minimize(window: isize) -> bool {
    registered() && elevated(window) && ask(&AdminRequest::Minimize { hwnd: window as u64 })
}

/// Starts the helper's task if the support is on (at most once in 30 s).
pub fn ensure_running() {
    if !registered() {
        return;
    }
    // SAFETY: a plain tick read.
    let now = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
    let last = STARTED_AT.load(Ordering::Relaxed);
    if last != 0 && now.saturating_sub(last) < 30_000 {
        return;
    }
    STARTED_AT.store(now, Ordering::Relaxed);
    if !crate::logon::start(TASK) {
        tracing::warn!("administrator helper did not start");
    }
}

/// On a worker: starts the helper if the support is on and tells it the control window its keys go to (Alt+Tab over
/// an administrator window). Needs COM on the worker.
pub fn connect(control: isize) {
    if !registered() {
        return;
    }
    let spawned = std::thread::Builder::new().name("admin-helper".into()).spawn(move || {
        // SAFETY: COM for the Task Scheduler on this worker.
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        for attempt in 0..20 {
            if ask(&AdminRequest::Attach { hwnd: control as u64 }) {
                return;
            }
            if attempt == 0 {
                STARTED_AT.store(0, Ordering::Relaxed);
                ensure_running();
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        tracing::warn!("administrator helper did not answer");
    });
    if spawned.is_err() {
        tracing::warn!("no worker for the administrator helper");
    }
}

/// Turns the support on or off (`admin::Set`) and returns the line to show. Blocks while Windows asks: a worker's,
/// with COM.
pub fn set(on: bool) -> &'static str {
    let outcome = outside::run(if on { "--admin-elevate on" } else { "--admin-elevate off" }, 190);
    // What counts is what Windows now reports.
    REGISTERED.store(-1, Ordering::Relaxed);
    STARTED_AT.store(0, Ordering::Relaxed);
    if registered() == on {
        return if on { "관리자 권한 창 지원을 켰습니다" } else { "관리자 권한 창 지원을 껐습니다" };
    }
    match outcome {
        Outcome::Cancelled => "Windows 확인을 취소해 변경하지 않았습니다",
        Outcome::TimedOut => "Windows 확인이 끝나지 않아 변경하지 않았습니다",
        _ => "관리자 권한 설정을 저장하지 못했습니다",
    }
}

/// In the copy outside the package (`--admin-elevate on|off --done <token>`): asks Windows to run this program
/// elevated with `--admin-register on|off <this user's SID>` and answers the caller.
pub fn run_elevate(args: &[String]) {
    let on = outside::word(args, "--admin-elevate").as_deref() == Some("on");
    let mut outcome = Outcome::Failed;
    if let (Ok(exe), Ok(sid)) = (std::env::current_exe(), current_process_user_sid_string()) {
        let file = HSTRING::from(exe.as_os_str());
        let parameters = HSTRING::from(format!("--admin-register {} {sid}", if on { "on" } else { "off" }));
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI,
            lpVerb: w!("runas"),
            lpFile: windows::core::PCWSTR(file.as_ptr()),
            lpParameters: windows::core::PCWSTR(parameters.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        // SAFETY: `info` and its strings outlive the call; the process handle is closed here.
        unsafe {
            match ShellExecuteExW(&mut info) {
                Ok(()) if !info.hProcess.is_invalid() => {
                    let mut code = 1u32;
                    if WaitForSingleObject(info.hProcess, 180_000) == WAIT_OBJECT_0 {
                        let _ = GetExitCodeProcess(info.hProcess, &mut code);
                    }
                    let _ = CloseHandle(info.hProcess);
                    if code == 0 {
                        outcome = Outcome::Done;
                    }
                }
                Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => outcome = Outcome::Cancelled,
                _ => {}
            }
        }
    }
    outside::finish(args, outcome);
}

/// The elevated run (`--admin-register on|off <sid>`): 0 done, 1 not done, 2 not elevated, 3 another account's SID
/// (a standard user typing an administrator's password would otherwise register the task for that account).
pub fn run_register(args: &[String]) -> i32 {
    let Some(at) = args.iter().position(|a| a == "--admin-register") else { return 1 };
    if !self_elevated() {
        return 2;
    }
    let on = args.get(at + 1).is_some_and(|w| w == "on");
    let sid = current_process_user_sid_string().ok();
    if sid.is_none() || args.get(at + 2) != sid.as_ref() {
        return 3;
    }
    let done = sid.is_some_and(|sid| register(on, &sid));
    tracing::info!(on, done, "administrator helper registration");
    i32::from(!done)
}

fn register(on: bool, sid: &str) -> bool {
    let (Some(folder), Ok(exe)) = (helper_folder(), std::env::current_exe()) else { return false };
    let helper = folder.join(HELPER_EXE);
    // A running helper holds its file.
    crate::logon::stop(TASK);
    std::thread::sleep(std::time::Duration::from_millis(300));
    if on {
        let source = exe.with_file_name(HELPER_EXE);
        if std::fs::create_dir_all(&folder).is_err() || std::fs::copy(&source, &helper).is_err() {
            tracing::warn!(source = %source.display(), "helper not copied");
            return false;
        }
        let arguments = format!("--client-exe \"{}\"", exe.display());
        return crate::logon::put(TASK, &crate::logon::elevated_definition(sid, &helper.to_string_lossy(), &arguments));
    }
    let removed = crate::logon::remove(TASK);
    let _ = std::fs::remove_file(&helper);
    let _ = std::fs::remove_dir(&folder);
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_helper_lives_in_program_files_and_this_test_is_not_elevated_by_a_window() {
        let folder = helper_folder().expect("Program Files");
        assert!(folder.ends_with("OneTaskBar Helper"));
        assert!(!elevated(0), "no window, no process");
    }

    #[test]
    fn registration_refuses_without_elevation_or_with_another_sid() {
        let args: Vec<String> = ["x", "--admin-register", "on", "S-1-5-21-0"].iter().map(|s| (*s).to_owned()).collect();
        let code = run_register(&args);
        assert!(code == 2 || code == 3, "never registers here: {code}");
    }
}
