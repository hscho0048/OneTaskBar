//! Elevated Named Pipe helper (`OneTaskBarHelper.exe`) with SID DACL and PID/StartTime/image-path
//! verification (`native/src/shell/AdminSupport.cpp`, §6.1). Never executed elevated during unit tests.

use std::time::Duration;
use std::path::{Path, PathBuf};

use otb_shell::{
    AdminRequest, AdminResponse, DEFAULT_ADMIN_PIPE_NAME, PipeClientPolicy,
    create_current_user_pipe_server, process_identity_info, serve_one_on_persistent_pipe,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    IsIconic, IsWindow, PostMessageW, SW_MINIMIZE, SW_RESTORE, SetForegroundWindow, ShowWindow,
    WM_CLOSE,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperOptions {
    pub pipe_name: String,
    pub client_pid: Option<u32>,
    pub client_start_time_100ns: Option<u64>,
    pub expected_client_exe: Option<PathBuf>,
}

pub fn parse_helper_cli(args: &[String]) -> HelperOptions {
    let mut pipe_name = DEFAULT_ADMIN_PIPE_NAME.to_owned();
    let mut client_pid = None;
    let mut client_start_time_100ns = None;
    let mut expected_client_exe = None;

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--pipe" if i + 1 < args.len() => {
                pipe_name = args[i + 1].clone();
                i += 2;
            }
            "--client-pid" if i + 1 < args.len() => {
                client_pid = args[i + 1].parse().ok();
                i += 2;
            }
            "--client-start" if i + 1 < args.len() => {
                client_start_time_100ns = args[i + 1].parse().ok();
                i += 2;
            }
            "--client-exe" if i + 1 < args.len() => {
                expected_client_exe = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            _ => i += 1,
        }
    }

    HelperOptions {
        pipe_name,
        client_pid,
        client_start_time_100ns,
        expected_client_exe,
    }
}

/// Resolves default authorized OneTaskBar executables (`%LOCALAPPDATA%\OneTaskBar\App\Native\...` +
/// sibling exe next to helper). Never falls back to an empty fail-open list.
pub fn default_allowed_client_paths(
    local_app_data: Option<&Path>,
    self_exe_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut allowed = Vec::new();
    if let Some(local) = local_app_data {
        let base = local.join("OneTaskBar").join("App");
        allowed.push(base.join("Native").join("OneTaskBarNative.exe"));
        allowed.push(base.join("OneTaskBarNative.exe"));
    }
    if let Some(dir) = self_exe_dir {
        allowed.push(dir.join("OneTaskBarNative.exe"));
        allowed.push(dir.join("OneTaskBar.exe"));
    }
    allowed
}

fn dispatch_admin_request(req: &AdminRequest, _pid: u32, _img: &Path) -> AdminResponse {
    match req {
        AdminRequest::Ping => AdminResponse::Ok,
        AdminRequest::Activate { hwnd } => {
            let h = HWND(*hwnd as *mut _);
            // SAFETY: checks `IsWindow` and only restores if iconic (`IsIconic`) so maximized windows
            // are not un-maximized before bringing forward via `SetForegroundWindow`.
            let ok = unsafe {
                IsWindow(Some(h)).as_bool() && {
                    if IsIconic(h).as_bool() {
                        let _ = ShowWindow(h, SW_RESTORE);
                    }
                    SetForegroundWindow(h).as_bool()
                }
            };
            if ok {
                AdminResponse::Ok
            } else {
                AdminResponse::Rejected {
                    reason: "invalid or unactivatable window".into(),
                }
            }
        }
        AdminRequest::Minimize { hwnd } => {
            let h = HWND(*hwnd as *mut _);
            // SAFETY: checks `IsWindow`; `ShowWindow(SW_MINIMIZE)` returns previous visibility (not success/fail).
            let valid = unsafe { IsWindow(Some(h)).as_bool() };
            if !valid {
                return AdminResponse::Rejected {
                    reason: "invalid window".into(),
                };
            }
            // SAFETY: valid HWND confirmed above.
            unsafe {
                let _ = ShowWindow(h, SW_MINIMIZE);
            }
            AdminResponse::Ok
        }
        AdminRequest::Close { hwnd } => {
            let h = HWND(*hwnd as *mut _);
            // SAFETY: checks `IsWindow` before posting `WM_CLOSE`.
            let ok = unsafe {
                IsWindow(Some(h)).as_bool()
                    && PostMessageW(Some(h), WM_CLOSE, Default::default(), Default::default()).is_ok()
            };
            if ok {
                AdminResponse::Ok
            } else {
                AdminResponse::Rejected {
                    reason: "close rejected".into(),
                }
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let opts = parse_helper_cli(&args);

    let allowed_images = if let Some(ref exe) = opts.expected_client_exe {
        vec![exe.clone()]
    } else {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let self_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        default_allowed_client_paths(local.as_deref(), self_dir.as_deref())
    };

    let start_100ns = opts.client_start_time_100ns.or_else(|| {
        opts.client_pid
            .and_then(process_identity_info)
            .map(|(_, st)| st)
    });

    let policy = PipeClientPolicy {
        allowed_pid: opts.client_pid,
        allowed_start_time_100ns: start_100ns,
        allowed_image_paths: allowed_images,
    };

    let server = match create_current_user_pipe_server(&opts.pipe_name) {
        Ok(s) => s,
        Err(err) => {
            tracing::error!(error = %err, "failed to create persistent admin pipe server");
            return;
        }
    };

    if let (Some(pid), Some(start)) = (opts.client_pid, start_100ns) {
        spawn_client_watch(pid, start);
    }

    let mut failures = 0u32;
    loop {
        match serve_one_on_persistent_pipe(&server, &policy, dispatch_admin_request) {
            Ok(_) => failures = 0,
            Err(err) => {
                tracing::warn!(error = %err, "rejected unauthorized or invalid pipe request");
                failures = failures.saturating_add(1);
                // A failing accept (or a client probing the pipe) must not spin the CPU.
                std::thread::sleep(retry_delay(failures));
            }
        }
    }
}

/// Delay after the `failures`-th consecutive failed turn: 25 ms doubling to a 500 ms cap.
fn retry_delay(failures: u32) -> Duration {
    Duration::from_millis(25u64 << failures.saturating_sub(1).min(5)).min(Duration::from_millis(500))
}

/// The helper serves one client; once that process is gone (or its PID was reused) there is nobody to serve,
/// so exit instead of idling forever with an open pipe.
fn spawn_client_watch(pid: u32, start_100ns: u64) {
    let _ = std::thread::Builder::new().name("otb-helper-watch".into()).spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(5));
            if process_identity_info(pid).is_none_or(|(_, start)| start != start_100ns) {
                std::process::exit(0);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_delay_doubles_to_a_cap() {
        let ms: Vec<u128> = (1..=8).map(|n| retry_delay(n).as_millis()).collect();
        assert_eq!(ms, [25, 50, 100, 200, 400, 500, 500, 500]);
    }

    #[test]
    fn parses_helper_cli_includes_localappdata_native_and_handles_ping() {
        let args = vec![
            "OneTaskBarHelper.exe".into(),
            "--pipe".into(),
            r"\\.\pipe\OneTaskBar.Custom".into(),
            "--client-pid".into(),
            "4242".into(),
            "--client-start".into(),
            "123456789".into(),
            "--client-exe".into(),
            r"C:\Users\me\AppData\Local\OneTaskBar\App\Native\OneTaskBarNative.exe".into(),
        ];
        let opts = parse_helper_cli(&args);
        assert_eq!(opts.client_pid, Some(4242));
        assert_eq!(opts.client_start_time_100ns, Some(123_456_789));

        let defaults = default_allowed_client_paths(
            Some(Path::new(r"C:\Users\me\AppData\Local")),
            Some(Path::new(r"C:\Program Files\OneTaskBar Helper")),
        );
        assert!(defaults.contains(&PathBuf::from(
            r"C:\Users\me\AppData\Local\OneTaskBar\App\Native\OneTaskBarNative.exe"
        )));
        assert_eq!(
            dispatch_admin_request(&AdminRequest::Ping, 4242, Path::new("C:\\app.exe")),
            AdminResponse::Ok
        );
    }
}
