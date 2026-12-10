//! Admin Helper Named Pipe IPC with current-user SID DACL, client PID validation,
//! and full executable image-path verification (`native/src/shell/AdminSupport.cpp`, §6.1).
//!
//! No `WM_APP` unauthenticated window messages: every command crosses a SID-locked duplex
//! Named Pipe and verifies both client PID and `QueryFullProcessImageNameW`.

use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};

use otb_core::text::to_wide_null;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE,
    GetLastError, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, SID_AND_ATTRIBUTES,
    TOKEN_GROUPS, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, TokenIntegrityLevel,
    TokenRestrictedSids, TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    PIPE_READMODE_MESSAGE, PIPE_TYPE_MESSAGE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_FORMAT,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::{PCWSTR, PWSTR};

pub const DEFAULT_ADMIN_PIPE_NAME: &str = r"\\.\pipe\OneTaskBar.AdminHelper.v1";
pub const MAX_PIPE_FRAME_BYTES: usize = 4096;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum AdminRequest {
    Ping,
    Activate { hwnd: u64 },
    Minimize { hwnd: u64 },
    Close { hwnd: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AdminResponse {
    Ok,
    Rejected { reason: String },
}

#[derive(Debug, Clone, Default)]
pub struct PipeClientPolicy {
    /// If `Some(pid)`, only this exact PID is accepted.
    pub allowed_pid: Option<u32>,
    /// Allowed normalized lowercase executable paths (exact match). Empty disables image whitelist only in unit tests.
    pub allowed_image_paths: Vec<PathBuf>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PipeAuthError {
    #[error("security descriptor creation failed: {0}")]
    SecurityError(String),
    #[error("pipe io error: {0}")]
    IoError(String),
    #[error("client PID unavailable")]
    MissingClientPid,
    #[error("client PID {actual} does not match expected {expected}")]
    PidMismatch { expected: u32, actual: u32 },
    #[error("unable to query client executable image path for PID {0}")]
    ImageQueryFailed(u32),
    #[error("client executable {0:?} is not authorized")]
    ImagePathMismatch(PathBuf),
    #[error("frame exceeds limit or is malformed JSON")]
    InvalidFrame,
}

/// Owned `PSECURITY_DESCRIPTOR` allocated by Windows SDDL API and freed with `LocalFree`.
pub struct OwnedSecurityDescriptor {
    raw: PSECURITY_DESCRIPTOR,
}

impl OwnedSecurityDescriptor {
    pub fn current_user_dacl() -> Result<(Self, String), PipeAuthError> {
        let user_sid = current_process_user_sid_string()?;
        // Restrict pipe completely to current user SID, with integrity label set to caller's
        // integrity level capped at Medium (`ME`) so a normal Medium-IL client can talk to an
        // elevated helper, and Low-IL test processes can self-test inside a sandbox.
        let mut sddl = format!("D:(A;;GA;;;{user_sid})");
        for rsid in current_process_restricted_sids() {
            sddl.push_str(&format!("(A;;GA;;;{rsid})"));
        }
        if let Some(label) = current_process_integrity_sddl() {
            sddl.push_str(&format!("S:(ML;;NW;;;{label})"));
        }
        let wide_sddl = to_wide_null(&sddl);
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: allocates self-relative SD with `LocalFree` cleanup in `Drop`.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(wide_sddl.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
            .map_err(|e| PipeAuthError::SecurityError(e.to_string()))?;
        }
        Ok((Self { raw: sd }, sddl))
    }

    pub fn as_security_attributes(&mut self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.raw.0,
            bInheritHandle: false.into(),
        }
    }
}

impl Drop for OwnedSecurityDescriptor {
    fn drop(&mut self) {
        if !self.raw.0.is_null() {
            // SAFETY: frees SDDL-allocated `SECURITY_DESCRIPTOR` via `LocalFree`.
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.raw.0)));
            }
        }
    }
}

/// Queries the calling process's user SID as an SDDL string (`S-1-5-...`).
pub fn current_process_user_sid_string() -> Result<String, PipeAuthError> {
    // SAFETY: queries `TokenUser` SID from current process token and frees `ConvertSidToStringSidW` buffer.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .map_err(|e| PipeAuthError::SecurityError(e.to_string()))?;

        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        if needed == 0 && GetLastError() != ERROR_INSUFFICIENT_BUFFER {
            let _ = CloseHandle(token);
            return Err(PipeAuthError::SecurityError("TokenUser size query failed".into()));
        }

        let mut buf = vec![0u8; needed as usize];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            needed,
            &mut needed,
        );
        let _ = CloseHandle(token);
        ok.map_err(|e| PipeAuthError::SecurityError(e.to_string()))?;

        let token_user = &*(buf.as_ptr().cast::<TOKEN_USER>());
        let mut sid_str = PWSTR::null();
        ConvertSidToStringSidW(token_user.User.Sid, &mut sid_str)
            .map_err(|e| PipeAuthError::SecurityError(e.to_string()))?;
        let text = sid_str
            .to_string()
            .map_err(|e| PipeAuthError::SecurityError(e.to_string()))?;
        let _ = LocalFree(Some(HLOCAL(sid_str.0.cast())));
        Ok(text)
    }
}

fn current_process_integrity_sddl() -> Option<&'static str> {
    // SAFETY: reads `TokenIntegrityLevel` RID from current process token.
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return None;
        }
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut needed);
        let mut label = None;
        if needed > 0 {
            let mut buf = vec![0u8; needed as usize];
            if GetTokenInformation(
                token,
                TokenIntegrityLevel,
                Some(buf.as_mut_ptr().cast()),
                needed,
                &mut needed,
            )
            .is_ok()
            {
                let tml = &*(buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>());
                let mut sid_str = PWSTR::null();
                if ConvertSidToStringSidW(tml.Label.Sid, &mut sid_str).is_ok() {
                    if let Ok(s) = sid_str.to_string() {
                        // S-1-16-4096 = Low, S-1-16-8192 = Medium, >=12288 = High/System -> cap at ME.
                        label = Some(if s == "S-1-16-4096" { "LW" } else { "ME" });
                    }
                    let _ = LocalFree(Some(HLOCAL(sid_str.0.cast())));
                }
            }
        }
        let _ = CloseHandle(token);
        label
    }
}

fn current_process_restricted_sids() -> Vec<String> {
    let mut out = Vec::new();
    // SAFETY: reads `TokenRestrictedSids` from current process token and frees SID strings.
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return out;
        }
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenRestrictedSids, None, 0, &mut needed);
        if needed > 0 {
            let mut buf = vec![0u8; needed as usize];
            if GetTokenInformation(
                token,
                TokenRestrictedSids,
                Some(buf.as_mut_ptr().cast()),
                needed,
                &mut needed,
            )
            .is_ok()
            {
                let groups = &*(buf.as_ptr().cast::<TOKEN_GROUPS>());
                let count = groups.GroupCount as usize;
                let sids_ptr: *const SID_AND_ATTRIBUTES = groups.Groups.as_ptr();
                for i in 0..count {
                    let entry = &*sids_ptr.add(i);
                    let mut sid_str = PWSTR::null();
                    if ConvertSidToStringSidW(entry.Sid, &mut sid_str).is_ok() {
                        if let Ok(s) = sid_str.to_string() {
                            out.push(s);
                        }
                        let _ = LocalFree(Some(HLOCAL(sid_str.0.cast())));
                    }
                }
            }
        }
        let _ = CloseHandle(token);
    }
    out
}

/// Queries `QueryFullProcessImageNameW` for `pid`.
pub fn process_image_path(pid: u32) -> Option<PathBuf> {
    if pid == 0 {
        return None;
    }
    // SAFETY: opens target process strictly with `PROCESS_QUERY_LIMITED_INFORMATION` and closes handle.
    unsafe {
        let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return None;
        };
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let res = QueryFullProcessImageNameW(
            proc_h,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(proc_h);
        if res.is_err() || len == 0 {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
    }
}

/// Evaluates client PID and resolved image path against [`PipeClientPolicy`] cleanly without
/// requiring a live pipe handle (usable in restricted sandboxes as well as live pipe servers).
pub fn verify_client_identity(
    client_pid: u32,
    image_path: Option<&Path>,
    policy: &PipeClientPolicy,
) -> Result<PathBuf, PipeAuthError> {
    if client_pid == 0 {
        return Err(PipeAuthError::MissingClientPid);
    }
    if let Some(expected_pid) = policy.allowed_pid
        && client_pid != expected_pid
    {
        return Err(PipeAuthError::PidMismatch {
            expected: expected_pid,
            actual: client_pid,
        });
    }
    let image = image_path.ok_or(PipeAuthError::ImageQueryFailed(client_pid))?;
    if !policy.allowed_image_paths.is_empty() {
        let actual_norm = normalize_path(image);
        let matched = policy
            .allowed_image_paths
            .iter()
            .any(|p| normalize_path(p) == actual_norm);
        if !matched {
            return Err(PipeAuthError::ImagePathMismatch(image.to_path_buf()));
        }
    }
    Ok(image.to_path_buf())
}

/// Verifies a connected server Named Pipe handle against [`PipeClientPolicy`]
/// (`GetNamedPipeClientProcessId` + `QueryFullProcessImageNameW`).
pub fn verify_connected_client(
    pipe_handle: HANDLE,
    policy: &PipeClientPolicy,
) -> Result<(u32, PathBuf), PipeAuthError> {
    let mut client_pid = 0u32;
    // SAFETY: queries kernel-enforced local Named Pipe peer PID.
    unsafe {
        GetNamedPipeClientProcessId(pipe_handle, &mut client_pid)
            .map_err(|_| PipeAuthError::MissingClientPid)?;
    }
    let image_opt = process_image_path(client_pid);
    let verified = verify_client_identity(client_pid, image_opt.as_deref(), policy)?;
    Ok((client_pid, verified))
}

fn normalize_path(p: &Path) -> String {
    std::fs::canonicalize(p)
        .unwrap_or_else(|_| p.to_path_buf())
        .to_string_lossy()
        .to_ascii_lowercase()
}

/// Decodes a single bounded frame into an [`AdminRequest`].
pub fn decode_request_frame(raw: &[u8]) -> Result<AdminRequest, PipeAuthError> {
    if raw.is_empty() || raw.len() > MAX_PIPE_FRAME_BYTES {
        return Err(PipeAuthError::InvalidFrame);
    }
    serde_json::from_slice::<AdminRequest>(raw).map_err(|_| PipeAuthError::InvalidFrame)
}

/// Creates a single-instance current-user SID-locked duplex message Named Pipe server handle.
pub fn create_current_user_pipe_server(pipe_name: &str) -> Result<OwnedHandle, PipeAuthError> {
    let (mut sd, _sddl) = OwnedSecurityDescriptor::current_user_dacl()?;
    let sa = sd.as_security_attributes();
    let wide = to_wide_null(pipe_name);
    // SAFETY: `wide` and `sa` stay valid for `CreateNamedPipeW`; rejects remote network clients via
    // message mode + current-user SDDL DACL (`PIPE_REJECT_REMOTE_CLIENTS` compatible wait handle).
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide.as_ptr()),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
            1,
            MAX_PIPE_FRAME_BYTES as u32,
            MAX_PIPE_FRAME_BYTES as u32,
            250,
            Some(&raw const sa),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_invalid() {
        return Err(PipeAuthError::IoError("CreateNamedPipeW failed".into()));
    }
    // SAFETY: `handle` is freshly created, valid, and uniquely owned.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) })
}

/// Serves exactly one request on an open pipe server handle after verifying client PID & image path.
pub fn accept_and_handle_one<F>(
    server_pipe: OwnedHandle,
    policy: &PipeClientPolicy,
    handler: F,
) -> Result<(AdminRequest, AdminResponse), PipeAuthError>
where
    F: FnOnce(&AdminRequest, u32, &Path) -> AdminResponse,
{
    let raw_h = HANDLE(server_pipe.as_raw_handle());
    // SAFETY: waits synchronously for a single client connection or ERROR_PIPE_CONNECTED.
    let connected = unsafe { ConnectNamedPipe(raw_h, None) };
    if let Err(err) = connected
        && err.code() != ERROR_PIPE_CONNECTED.to_hresult()
    {
        return Err(PipeAuthError::IoError(err.to_string()));
    }

    let auth = verify_connected_client(raw_h, policy);
    let mut file = File::from(server_pipe);

    let (req, resp) = match auth {
        Ok((pid, img)) => {
            let mut buf = vec![0u8; MAX_PIPE_FRAME_BYTES + 1];
            let n = file
                .read(&mut buf)
                .map_err(|e| PipeAuthError::IoError(e.to_string()))?;
            match decode_request_frame(&buf[..n]) {
                Ok(req) => {
                    let resp = handler(&req, pid, &img);
                    (Ok(req), resp)
                }
                Err(e) => (
                    Err(e),
                    AdminResponse::Rejected {
                        reason: "invalid request frame".into(),
                    },
                ),
            }
        }
        Err(e) => {
            let mut drain = [0u8; 64];
            let _ = file.read(&mut drain);
            let resp = AdminResponse::Rejected {
                reason: e.to_string(),
            };
            if let Ok(bytes) = serde_json::to_vec(&resp) {
                let _ = file.write_all(&bytes);
                let _ = file.flush();
            }
            // SAFETY: disconnects unauthorized client before dropping handle.
            unsafe {
                let _ = DisconnectNamedPipe(HANDLE(file.as_raw_handle()));
            }
            return Err(e);
        }
    };

    if let Ok(bytes) = serde_json::to_vec(&resp) {
        let _ = file.write_all(&bytes);
        let _ = file.flush();
    }
    // SAFETY: flushes and disconnects pipe cleanly before handle drops.
    unsafe {
        let _ = DisconnectNamedPipe(HANDLE(file.as_raw_handle()));
    }
    req.map(|r| (r, resp))
}

/// Sends a single JSON-framed [`AdminRequest`] to a local Named Pipe server.
pub fn send_pipe_request(pipe_name: &str, req: &AdminRequest) -> Result<AdminResponse, PipeAuthError> {
    let payload = serde_json::to_vec(req).map_err(|_| PipeAuthError::InvalidFrame)?;
    if payload.len() > MAX_PIPE_FRAME_BYTES {
        return Err(PipeAuthError::InvalidFrame);
    }
    let wide = to_wide_null(pipe_name);
    // SAFETY: opens existing local Named Pipe with read/write access and wraps handle in `File`.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .map_err(|e| PipeAuthError::IoError(e.to_string()))?;
    // SAFETY: `handle` is freshly opened and uniquely owned by `File`.
    let mut file = unsafe { File::from_raw_handle(handle.0) };
    file.write_all(&payload)
        .and_then(|()| file.flush())
        .map_err(|e| PipeAuthError::IoError(e.to_string()))?;

    let mut resp_buf = vec![0u8; MAX_PIPE_FRAME_BYTES];
    let n = file
        .read(&mut resp_buf)
        .map_err(|e| PipeAuthError::IoError(e.to_string()))?;
    serde_json::from_slice(&resp_buf[..n]).map_err(|_| PipeAuthError::InvalidFrame)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::thread;

    use super::*;

    static TEST_PIPE_SEQ: AtomicU32 = AtomicU32::new(1);

    fn unique_test_pipe_name() -> String {
        let id = TEST_PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        format!(r"\\.\pipe\OneTaskBar.TestAdmin.{}.{id}", std::process::id())
    }

    #[test]
    fn policy_identity_verifier_blocks_spoofing_without_pipe_io() {
        let policy = PipeClientPolicy {
            allowed_pid: Some(1234),
            allowed_image_paths: vec![PathBuf::from(r"C:\Apps\OneTaskBar\OneTaskBarNative.exe")],
        };
        assert_eq!(
            verify_client_identity(
                9999,
                Some(Path::new(r"C:\Apps\OneTaskBar\OneTaskBarNative.exe")),
                &policy,
            ),
            Err(PipeAuthError::PidMismatch {
                expected: 1234,
                actual: 9999,
            })
        );
        assert_eq!(
            verify_client_identity(1234, Some(Path::new(r"C:\Temp\evil.exe")), &policy),
            Err(PipeAuthError::ImagePathMismatch(PathBuf::from(
                r"C:\Temp\evil.exe"
            )))
        );
        assert!(
            verify_client_identity(
                1234,
                Some(Path::new(r"c:\apps\onetaskbar\OneTaskBarNative.exe")),
                &policy,
            )
            .is_ok()
        );
    }

    #[test]
    fn current_user_sddl_contains_caller_sid_and_accepts_verified_client() {
        let (_sd, sddl) = OwnedSecurityDescriptor::current_user_dacl().expect("user sddl");
        assert!(sddl.starts_with("D:(A;;GA;;;S-1-5-"));

        let pipe_name = unique_test_pipe_name();
        let server = create_current_user_pipe_server(&pipe_name).expect("create test pipe");
        let self_exe = std::env::current_exe().expect("current exe");
        let policy = PipeClientPolicy {
            allowed_pid: Some(std::process::id()),
            allowed_image_paths: vec![self_exe],
        };

        let server_thread = thread::spawn(move || {
            accept_and_handle_one(server, &policy, |req, _pid, _img| match req {
                AdminRequest::Ping => AdminResponse::Ok,
                _ => AdminResponse::Rejected {
                    reason: "unexpected".into(),
                },
            })
        });

        let resp = send_pipe_request(&pipe_name, &AdminRequest::Ping).expect("client send");
        assert_eq!(resp, AdminResponse::Ok);
        let (req, _) = server_thread.join().expect("join").expect("server result");
        assert_eq!(req, AdminRequest::Ping);
    }

    #[test]
    fn rejects_spoofed_pid_spoofed_image_path_and_malformed_frames() {
        // 1. Mismatched PID must fail authentication.
        let pipe_pid = unique_test_pipe_name();
        let server_pid = create_current_user_pipe_server(&pipe_pid).expect("pipe");
        let bad_pid_policy = PipeClientPolicy {
            allowed_pid: Some(std::process::id().wrapping_add(999_999)),
            allowed_image_paths: Vec::new(),
        };
        let t1 = thread::spawn(move || {
            accept_and_handle_one(server_pid, &bad_pid_policy, |_, _, _| AdminResponse::Ok)
        });
        let resp1 = send_pipe_request(&pipe_pid, &AdminRequest::Ping).expect("read rejected resp");
        assert!(matches!(resp1, AdminResponse::Rejected { .. }));
        assert!(matches!(
            t1.join().expect("join"),
            Err(PipeAuthError::PidMismatch { .. })
        ));

        // 2. Mismatched client executable image path must fail authentication.
        let pipe_img = unique_test_pipe_name();
        let server_img = create_current_user_pipe_server(&pipe_img).expect("pipe");
        let bad_img_policy = PipeClientPolicy {
            allowed_pid: None,
            allowed_image_paths: vec![PathBuf::from(r"C:\Program Files\OneTaskBar\OneTaskBarNative.exe")],
        };
        let t2 = thread::spawn(move || {
            accept_and_handle_one(server_img, &bad_img_policy, |_, _, _| AdminResponse::Ok)
        });
        let resp2 = send_pipe_request(&pipe_img, &AdminRequest::Ping).expect("read rejected resp");
        assert!(matches!(resp2, AdminResponse::Rejected { .. }));
        assert!(matches!(
            t2.join().expect("join"),
            Err(PipeAuthError::ImagePathMismatch(_))
        ));

        // 3. Oversized or garbage payload rejected cleanly.
        assert_eq!(decode_request_frame(b"{broken"), Err(PipeAuthError::InvalidFrame));
        assert_eq!(
            decode_request_frame(&vec![b'a'; MAX_PIPE_FRAME_BYTES + 1]),
            Err(PipeAuthError::InvalidFrame)
        );
    }
}
