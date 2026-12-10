//! Elevated Named Pipe helper (`OneTaskBarHelper.exe`) with SID DACL and PID/image-path verification
//! (`native/src/shell/AdminSupport.cpp`, §6.1). Never executed elevated during unit tests.

use std::path::{Path, PathBuf};

use otb_shell::{
    AdminRequest, AdminResponse, DEFAULT_ADMIN_PIPE_NAME, PipeClientPolicy, accept_and_handle_one,
    create_current_user_pipe_server,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    IsWindow, PostMessageW, SW_MINIMIZE, SW_RESTORE, SetForegroundWindow, ShowWindow, WM_CLOSE,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperOptions {
    pub pipe_name: String,
    pub client_pid: Option<u32>,
    pub expected_client_exe: Option<PathBuf>,
}

pub fn parse_helper_cli(args: &[String]) -> HelperOptions {
    let mut pipe_name = DEFAULT_ADMIN_PIPE_NAME.to_owned();
    let mut client_pid = None;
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
        expected_client_exe,
    }
}

fn dispatch_admin_request(req: &AdminRequest, _pid: u32, _img: &Path) -> AdminResponse {
    match req {
        AdminRequest::Ping => AdminResponse::Ok,
        AdminRequest::Activate { hwnd } => {
            let h = HWND(*hwnd as *mut _);
            // SAFETY: checks `IsWindow` before restoring & focusing target HWND in elevated context.
            let ok = unsafe {
                IsWindow(Some(h)).as_bool() && {
                    let _ = ShowWindow(h, SW_RESTORE);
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
            // SAFETY: checks `IsWindow` before minimizing target HWND.
            let ok = unsafe {
                IsWindow(Some(h)).as_bool() && ShowWindow(h, SW_MINIMIZE).as_bool()
            };
            if ok {
                AdminResponse::Ok
            } else {
                AdminResponse::Rejected {
                    reason: "invalid window".into(),
                }
            }
        }
        AdminRequest::Close { hwnd } => {
            let h = HWND(*hwnd as *mut _);
            // SAFETY: checks `IsWindow` before posting `WM_CLOSE`.
            let ok = unsafe {
                IsWindow(Some(h)).as_bool() && PostMessageW(Some(h), WM_CLOSE, Default::default(), Default::default()).is_ok()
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

    let mut allowed_images = Vec::new();
    if let Some(ref exe) = opts.expected_client_exe {
        allowed_images.push(exe.clone());
    } else if let Ok(self_exe) = std::env::current_exe()
        && let Some(dir) = self_exe.parent()
    {
        allowed_images.push(dir.join("OneTaskBarNative.exe"));
        allowed_images.push(dir.join("OneTaskBar.exe"));
    }

    let policy = PipeClientPolicy {
        allowed_pid: opts.client_pid,
        allowed_image_paths: allowed_images,
    };

    loop {
        match create_current_user_pipe_server(&opts.pipe_name) {
            Ok(server) => {
                if let Err(err) = accept_and_handle_one(server, &policy, dispatch_admin_request) {
                    tracing::warn!(error = %err, "rejected unauthorized or invalid pipe request");
                }
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to create admin pipe server");
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_helper_cli_and_handles_ping_request() {
        let args = vec![
            "OneTaskBarHelper.exe".into(),
            "--pipe".into(),
            r"\\.\pipe\OneTaskBar.Custom".into(),
            "--client-pid".into(),
            "4242".into(),
            "--client-exe".into(),
            r"C:\Program Files\OneTaskBar\OneTaskBarNative.exe".into(),
        ];
        let opts = parse_helper_cli(&args);
        assert_eq!(opts.pipe_name, r"\\.\pipe\OneTaskBar.Custom");
        assert_eq!(opts.client_pid, Some(4242));
        assert_eq!(
            opts.expected_client_exe,
            Some(PathBuf::from(r"C:\Program Files\OneTaskBar\OneTaskBarNative.exe"))
        );
        assert_eq!(
            dispatch_admin_request(&AdminRequest::Ping, 4242, Path::new("C:\\app.exe")),
            AdminResponse::Ok
        );
    }
}
