//! Admin Helper Named Pipe IPC with current-user SID DACL, PID + StartTime + full image-path
//! verification (`native/src/shell/AdminSupport.cpp`, §6.1).
//!
//! Security hardening:
//! - DACL grants strictly `GRGW` (never `GA` / `WRITE_DAC` / `FILE_CREATE_PIPE_INSTANCE`) to current user SID.
//! - Non-test builds enforce `S:(ML;;NW;;;ME)` (Medium Integrity minimum) and no relaxed restricted SIDs.
//! - Server pipe created with `FILE_FLAG_FIRST_PIPE_INSTANCE | PIPE_REJECT_REMOTE_CLIENTS` and kept open
//!   persistently across client sessions (`serve_one_on_persistent_pipe`) to eliminate pipe-squatting windows.
//! - `GetTokenInformation` buffers are 8-byte aligned (`Vec<u64>`) and bounds-checked before reading.
//! - Policy fails CLOSED if `allowed_image_paths` is empty.
//! - Unauthorized/malformed clients are disconnected immediately: no `read()`, no reply and no
//!   `FlushFileBuffers` (a server-side flush blocks until the client reads, so a silent client would hang the loop).

use std::fs::File;
use std::io::{Read, Write};
#[cfg(test)]
use std::mem::offset_of;
use std::mem::{ManuallyDrop, size_of};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};

use otb_core::text::to_wide_null;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, FILETIME, GetLastError, HANDLE, HLOCAL,
    INVALID_HANDLE_VALUE, LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
#[cfg(test)]
use windows::Win32::Security::{
    SID_AND_ATTRIBUTES, TOKEN_GROUPS, TOKEN_MANDATORY_LABEL, TokenIntegrityLevel, TokenRestrictedSids,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE,
    FlushFileBuffers, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    GetNamedPipeServerProcessId, PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE,
    PIPE_WAIT, SetNamedPipeHandleState, WaitNamedPipeW,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken, PROCESS_NAME_FORMAT,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::{PCWSTR, PWSTR};

pub const DEFAULT_ADMIN_PIPE_NAME: &str = r"\\.\pipe\OneTaskBar.AdminHelper.v1";
pub const MAX_PIPE_FRAME_BYTES: usize = 4096;

/// `FILE_GENERIC_READ | (FILE_GENERIC_WRITE & !FILE_APPEND_DATA)`. `FILE_APPEND_DATA` (0x4) equals
/// `FILE_CREATE_PIPE_INSTANCE`, which would let a client create extra server instances.
const PIPE_CLIENT_ACCESS: u32 = 0x0012_019B;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum AdminRequest {
    Ping,
    Activate { hwnd: u64 },
    Minimize { hwnd: u64 },
    Close { hwnd: u64 },
    /// The app's control window, where the helper sends Alt+Tab over an administrator window.
    Attach { hwnd: u64 },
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
    /// If `Some(ticks)`, verifies `GetProcessTimes` creation time (`100ns`) to block PID reuse.
    pub allowed_start_time_100ns: Option<u64>,
    /// Required whitelist of allowed executable paths (empty fails CLOSED).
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
    #[error("client process creation time mismatch (PID reuse detected)")]
    ProcessStartTimeMismatch,
    #[error("unable to query client executable image path for PID {0}")]
    ImageQueryFailed(u32),
    #[error("allowed_image_paths policy is empty (fail-closed)")]
    EmptyAllowedPolicy,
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
        // Least-privilege DACL: explicit mask, no `GA`/`WRITE_DAC`/`FILE_CREATE_PIPE_INSTANCE`.
        let mut sddl = format!("D:(A;;0x{PIPE_CLIENT_ACCESS:X};;;{user_sid})");

        #[cfg(test)]
        for rsid in current_process_restricted_sids() {
            sddl.push_str(&format!("(A;;0x{PIPE_CLIENT_ACCESS:X};;;{rsid})"));
        }

        // Production enforces Medium-IL minimum (`ME`). Tests inside a Low-IL sandbox match Low (`LW`).
        let integrity = current_process_integrity_sddl();
        sddl.push_str(&format!("S:(ML;;NW;;;{integrity})"));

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

    /// Runs `f` with `SECURITY_ATTRIBUTES` whose pointer cannot outlive `self`.
    pub fn with_security_attributes<R>(&self, f: impl FnOnce(&SECURITY_ATTRIBUTES) -> R) -> R {
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.raw.0,
            bInheritHandle: false.into(),
        };
        f(&sa)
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

/// Queries the calling process's user SID as an SDDL string (`S-1-5-...`) using an 8-byte aligned buffer.
pub fn current_process_user_sid_string() -> Result<String, PipeAuthError> {
    // SAFETY: queries `TokenUser` into an 8-byte aligned `Vec<u64>`, verifies length >= `size_of::<TOKEN_USER>()`.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .map_err(|e| PipeAuthError::SecurityError(e.to_string()))?;

        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        if (needed == 0 && GetLastError() != ERROR_INSUFFICIENT_BUFFER)
            || (needed as usize) < size_of::<TOKEN_USER>()
        {
            let _ = CloseHandle(token);
            return Err(PipeAuthError::SecurityError("TokenUser size query failed".into()));
        }

        let words = (needed as usize).div_ceil(size_of::<u64>());
        let mut buf = vec![0u64; words];
        let buf_bytes = buf.len() * size_of::<u64>();
        let ok = GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            buf_bytes as u32,
            &mut needed,
        );
        let _ = CloseHandle(token);
        ok.map_err(|e| PipeAuthError::SecurityError(e.to_string()))?;

        if (needed as usize) < size_of::<TOKEN_USER>() {
            return Err(PipeAuthError::SecurityError("TokenUser buffer too small".into()));
        }

        let token_user = &*(buf.as_ptr().cast::<TOKEN_USER>());
        let mut sid_str = PWSTR::null();
        ConvertSidToStringSidW(token_user.User.Sid, &mut sid_str)
            .map_err(|e| PipeAuthError::SecurityError(e.to_string()))?;
        let text = sid_str.to_string();
        let _ = LocalFree(Some(HLOCAL(sid_str.0.cast())));
        text.map_err(|e| PipeAuthError::SecurityError(e.to_string()))
    }
}

fn current_process_integrity_sddl() -> &'static str {
    #[cfg(not(test))]
    {
        "ME"
    }
    #[cfg(test)]
    {
        // SAFETY: reads `TokenIntegrityLevel` into 8-byte aligned `Vec<u64>` with size verification.
        unsafe {
            let mut token = HANDLE::default();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
                return "ME";
            }
            let mut needed = 0u32;
            let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut needed);
            let mut label = "ME";
            if (needed as usize) >= size_of::<TOKEN_MANDATORY_LABEL>() {
                let words = (needed as usize).div_ceil(size_of::<u64>());
                let mut buf = vec![0u64; words];
                if GetTokenInformation(
                    token,
                    TokenIntegrityLevel,
                    Some(buf.as_mut_ptr().cast()),
                    (buf.len() * size_of::<u64>()) as u32,
                    &mut needed,
                )
                .is_ok()
                    && (needed as usize) >= size_of::<TOKEN_MANDATORY_LABEL>()
                {
                    let tml = &*(buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>());
                    let mut sid_str = PWSTR::null();
                    if ConvertSidToStringSidW(tml.Label.Sid, &mut sid_str).is_ok() {
                        if let Ok(s) = sid_str.to_string()
                            && s == "S-1-16-4096"
                        {
                            label = "LW";
                        }
                        let _ = LocalFree(Some(HLOCAL(sid_str.0.cast())));
                    }
                }
            }
            let _ = CloseHandle(token);
            label
        }
    }
}

#[cfg(test)]
fn current_process_restricted_sids() -> Vec<String> {
    let mut out = Vec::new();
    // SAFETY: reads `TokenRestrictedSids` into aligned `Vec<u64>`, checking `GroupCount` and exact byte
    // bounds BEFORE reading `SID_AND_ATTRIBUTES` elements (avoids OOB `size_of::<TOKEN_GROUPS>()` ref UB).
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return out;
        }
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenRestrictedSids, None, 0, &mut needed);
        if (needed as usize) >= size_of::<u32>() {
            let words = (needed as usize).div_ceil(size_of::<u64>());
            let mut buf = vec![0u64; words];
            if GetTokenInformation(
                token,
                TokenRestrictedSids,
                Some(buf.as_mut_ptr().cast()),
                (buf.len() * size_of::<u64>()) as u32,
                &mut needed,
            )
            .is_ok()
                && (needed as usize) >= size_of::<u32>()
            {
                let count = std::ptr::read(buf.as_ptr().cast::<u32>()) as usize;
                let base_off = offset_of!(TOKEN_GROUPS, Groups);
                let required = count
                    .checked_mul(size_of::<SID_AND_ATTRIBUTES>())
                    .and_then(|n| base_off.checked_add(n));
                if let Some(req) = required
                    && count > 0
                    && req <= needed as usize
                {
                    let sids_ptr = buf.as_ptr().cast::<u8>().add(base_off).cast::<SID_AND_ATTRIBUTES>();
                    for i in 0..count {
                        let entry = std::ptr::read_unaligned(sids_ptr.add(i));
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
        }
        let _ = CloseHandle(token);
    }
    out
}

/// Queries `QueryFullProcessImageNameW` and `GetProcessTimes` (`creation_100ns`) for `pid`.
pub fn process_identity_info(pid: u32) -> Option<(PathBuf, u64)> {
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
        let path_ok = QueryFullProcessImageNameW(
            proc_h,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok()
            && len > 0;

        let mut created = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let time_ok = GetProcessTimes(proc_h, &mut created, &mut exit, &mut kernel, &mut user).is_ok();
        let _ = CloseHandle(proc_h);

        if !path_ok || !time_ok {
            return None;
        }
        let start_100ns = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        Some((PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])), start_100ns))
    }
}

pub fn process_image_path(pid: u32) -> Option<PathBuf> {
    process_identity_info(pid).map(|(p, _)| p)
}

/// Evaluates client PID, optional start timestamp (PID reuse check), and executable path against
/// [`PipeClientPolicy`]. Fails CLOSED when `policy.allowed_image_paths` is empty.
pub fn verify_client_identity(
    client_pid: u32,
    client_start_100ns: Option<u64>,
    image_path: Option<&Path>,
    policy: &PipeClientPolicy,
) -> Result<PathBuf, PipeAuthError> {
    if policy.allowed_image_paths.is_empty() {
        return Err(PipeAuthError::EmptyAllowedPolicy);
    }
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
    if let Some(expected_start) = policy.allowed_start_time_100ns
        && client_start_100ns != Some(expected_start)
    {
        return Err(PipeAuthError::ProcessStartTimeMismatch);
    }

    let image = image_path.ok_or(PipeAuthError::ImageQueryFailed(client_pid))?;
    let actual_norm = normalize_path(image);
    let matched = policy
        .allowed_image_paths
        .iter()
        .any(|p| normalize_path(p) == actual_norm);
    if !matched {
        return Err(PipeAuthError::ImagePathMismatch(image.to_path_buf()));
    }
    Ok(image.to_path_buf())
}

/// Verifies a connected server Named Pipe handle against [`PipeClientPolicy`].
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
    let identity = process_identity_info(client_pid);
    let (img_ref, start_opt) = match identity.as_ref() {
        Some((p, s)) => (Some(p.as_path()), Some(*s)),
        None => (None, None),
    };
    let verified = verify_client_identity(client_pid, start_opt, img_ref, policy)?;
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

/// Creates a first-instance, remote-rejected, current-user SID-locked duplex message Named Pipe server.
pub fn create_current_user_pipe_server(pipe_name: &str) -> Result<OwnedHandle, PipeAuthError> {
    let (sd, _sddl) = OwnedSecurityDescriptor::current_user_dacl()?;
    let wide = to_wide_null(pipe_name);
    // SAFETY: `wide` & `sa` stay live across `CreateNamedPipeW`. Enforces `FILE_FLAG_FIRST_PIPE_INSTANCE`
    // against squatting and `PIPE_REJECT_REMOTE_CLIENTS` against remote SMB clients.
    let handle = sd.with_security_attributes(|sa| unsafe {
        CreateNamedPipeW(
            PCWSTR(wide.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            MAX_PIPE_FRAME_BYTES as u32,
            MAX_PIPE_FRAME_BYTES as u32,
            250,
            Some(std::ptr::from_ref(sa)),
        )
    });
    if handle == INVALID_HANDLE_VALUE || handle.is_invalid() {
        return Err(PipeAuthError::IoError("CreateNamedPipeW failed".into()));
    }
    // SAFETY: `handle` is freshly created, valid, and uniquely owned.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) })
}

/// Serves one client turn WITHOUT closing the server pipe handle (eliminates close/recreate squatting
/// window, and disconnects unauthorized clients immediately without blocking on `read()`).
pub fn serve_one_on_persistent_pipe<F>(
    server_pipe: &OwnedHandle,
    policy: &PipeClientPolicy,
    handler: F,
) -> Result<(AdminRequest, AdminResponse), PipeAuthError>
where
    F: FnOnce(&AdminRequest, u32, &Path) -> AdminResponse,
{
    let raw_h = HANDLE(server_pipe.as_raw_handle());
    // SAFETY: waits for a client connection on the borrowed persistent pipe handle.
    let connected = unsafe { ConnectNamedPipe(raw_h, None) };
    if let Err(err) = connected
        && err.code() != ERROR_PIPE_CONNECTED.to_hresult()
    {
        return Err(PipeAuthError::IoError(err.to_string()));
    }

    let auth = verify_connected_client(raw_h, policy);
    // Wrap handle without taking ownership so the persistent server pipe stays open across sessions.
    // SAFETY: `raw_h.0` is an open valid handle owned by `server_pipe`; `ManuallyDrop` ensures it is NOT closed here.
    let mut borrowed = unsafe { ManuallyDrop::new(File::from_raw_handle(raw_h.0)) };

    let result = match auth {
        Ok((pid, img)) => {
            let mut buf = vec![0u8; MAX_PIPE_FRAME_BYTES + 1];
            match borrowed.read(&mut buf) {
                Ok(n) => match decode_request_frame(&buf[..n]) {
                    Ok(req) => {
                        let resp = handler(&req, pid, &img);
                        if let Ok(bytes) = serde_json::to_vec(&resp)
                            && borrowed.write_all(&bytes).is_ok()
                        {
                            // Only an authenticated client that just sent a request reaches this flush and it
                            // is waiting for the reply; flushing lets it read before the disconnect.
                            // SAFETY: `raw_h` is the open persistent server pipe.
                            unsafe {
                                let _ = FlushFileBuffers(raw_h);
                            }
                        }
                        Ok((req, resp))
                    }
                    // Malformed frame: drop the client without a reply (no flush => nothing can stall).
                    Err(e) => Err(e),
                },
                Err(e) => Err(PipeAuthError::IoError(e.to_string())),
            }
        }
        // Unauthenticated: never read, write or flush; just disconnect below.
        Err(e) => Err(e),
    };

    // SAFETY: disconnects the current client session while keeping `server_pipe` handle alive.
    unsafe {
        let _ = DisconnectNamedPipe(raw_h);
    }
    result
}

/// Opens the pipe with the minimal access mask. The single-instance server is briefly `ERROR_PIPE_BUSY` between
/// sessions (disconnected, not yet listening), so wait for it a bounded number of times.
fn open_pipe_client(wide: &[u16], flags: FILE_FLAGS_AND_ATTRIBUTES) -> windows::core::Result<HANDLE> {
    let mut attempt = 0;
    loop {
        // SAFETY: `wide` is a NUL-terminated pipe name that outlives the call.
        let opened = unsafe {
            CreateFileW(PCWSTR(wide.as_ptr()), PIPE_CLIENT_ACCESS, FILE_SHARE_NONE, None, OPEN_EXISTING, flags, None)
        };
        match opened {
            Err(e) if attempt < 5 && e.code() == ERROR_PIPE_BUSY.to_hresult() => {
                attempt += 1;
                // SAFETY: bounded wait for a pipe instance to become available.
                let _ = unsafe { WaitNamedPipeW(PCWSTR(wide.as_ptr()), 200) };
            }
            other => return other,
        }
    }
}

/// Sends a single JSON-framed [`AdminRequest`] to a local Named Pipe server.
///
/// The pipe is opened with identification-only impersonation (the server cannot act as the caller), message
/// read mode, and the server's PID must resolve to `expected_server_image` (blocks a squatting server).
pub fn send_pipe_request(
    pipe_name: &str,
    expected_server_image: &Path,
    req: &AdminRequest,
) -> Result<AdminResponse, PipeAuthError> {
    let payload = serde_json::to_vec(req).map_err(|_| PipeAuthError::InvalidFrame)?;
    if payload.len() > MAX_PIPE_FRAME_BYTES {
        return Err(PipeAuthError::InvalidFrame);
    }
    let wide = to_wide_null(pipe_name);
    let handle = open_pipe_client(&wide, FILE_FLAGS_AND_ATTRIBUTES(SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0))
        .map_err(|e| PipeAuthError::IoError(e.to_string()))?;
    // SAFETY: `handle` is freshly opened and uniquely owned by `File` (closed on every early return).
    let mut file = unsafe { File::from_raw_handle(handle.0) };

    let mut server_pid = 0u32;
    let mode = PIPE_READMODE_MESSAGE;
    // SAFETY: `handle` stays open for the calls; `server_pid`/`mode` outlive them.
    unsafe {
        GetNamedPipeServerProcessId(handle, &mut server_pid)
            .map_err(|e| PipeAuthError::IoError(e.to_string()))?;
        SetNamedPipeHandleState(handle, Some(&raw const mode), None, None)
            .map_err(|e| PipeAuthError::IoError(e.to_string()))?;
    }
    match process_image_path(server_pid) {
        Some(img) if normalize_path(&img) == normalize_path(expected_server_image) => {}
        _ => return Err(PipeAuthError::ImageQueryFailed(server_pid)),
    }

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
    fn policy_identity_verifier_fails_closed_and_blocks_spoofing_and_pid_reuse() {
        let empty_policy = PipeClientPolicy::default();
        assert_eq!(
            verify_client_identity(
                1234,
                Some(100),
                Some(Path::new(r"C:\Apps\OneTaskBarNative.exe")),
                &empty_policy,
            ),
            Err(PipeAuthError::EmptyAllowedPolicy)
        );

        let policy = PipeClientPolicy {
            allowed_pid: Some(1234),
            allowed_start_time_100ns: Some(9_000_001),
            allowed_image_paths: vec![PathBuf::from(r"C:\Apps\OneTaskBar\OneTaskBarNative.exe")],
        };
        assert_eq!(
            verify_client_identity(
                9999,
                Some(9_000_001),
                Some(Path::new(r"C:\Apps\OneTaskBar\OneTaskBarNative.exe")),
                &policy,
            ),
            Err(PipeAuthError::PidMismatch {
                expected: 1234,
                actual: 9999,
            })
        );
        assert_eq!(
            verify_client_identity(
                1234,
                Some(9_999_999),
                Some(Path::new(r"C:\Apps\OneTaskBar\OneTaskBarNative.exe")),
                &policy,
            ),
            Err(PipeAuthError::ProcessStartTimeMismatch)
        );
        assert_eq!(
            verify_client_identity(1234, Some(9_000_001), Some(Path::new(r"C:\Temp\evil.exe")), &policy),
            Err(PipeAuthError::ImagePathMismatch(PathBuf::from(
                r"C:\Temp\evil.exe"
            )))
        );
        assert!(
            verify_client_identity(
                1234,
                Some(9_000_001),
                Some(Path::new(r"c:\apps\onetaskbar\OneTaskBarNative.exe")),
                &policy,
            )
            .is_ok()
        );
    }

    #[test]
    fn sddl_uses_grgw_not_ga_and_serves_persistently_across_sessions() {
        let (_sd, sddl) = OwnedSecurityDescriptor::current_user_dacl().expect("user sddl");
        assert!(sddl.contains("A;;0x12019B;;;S-1-5-"));
        assert_eq!(PIPE_CLIENT_ACCESS & 0x4, 0, "FILE_CREATE_PIPE_INSTANCE must not be granted");
        assert!(!sddl.contains("GA;;;"));
        assert!(sddl.contains("S:(ML;;NW;;;"));

        let pipe_name = unique_test_pipe_name();
        let server = create_current_user_pipe_server(&pipe_name).expect("create first pipe");
        // Second CreateNamedPipeW with FILE_FLAG_FIRST_PIPE_INSTANCE must fail against squatting!
        assert!(create_current_user_pipe_server(&pipe_name).is_err());

        let (self_exe, self_start) = process_identity_info(std::process::id()).expect("self info");
        let policy = PipeClientPolicy {
            allowed_pid: Some(std::process::id()),
            allowed_start_time_100ns: Some(self_start),
            allowed_image_paths: vec![self_exe],
        };

        let server_thread = thread::spawn(move || {
            let r1 = serve_one_on_persistent_pipe(&server, &policy, |req, _, _| match req {
                AdminRequest::Ping => AdminResponse::Ok,
                _ => AdminResponse::Rejected { reason: "no".into() },
            });
            // Unauthorized policy (wrong PID) must fail without blocking on 0-byte client!
            let bad_pid_policy = PipeClientPolicy {
                allowed_pid: Some(std::process::id().wrapping_add(777_777)),
                ..policy.clone()
            };
            let r2 = serve_one_on_persistent_pipe(&server, &bad_pid_policy, |_, _, _| AdminResponse::Ok);
            (r1, r2)
        });

        let (server_exe, _) = process_identity_info(std::process::id()).expect("server info");
        let resp1 = send_pipe_request(&pipe_name, &server_exe, &AdminRequest::Ping).expect("ping resp");
        assert_eq!(resp1, AdminResponse::Ok);

        // Unauthorized client opens pipe WITHOUT sending bytes: the server must disconnect it (no reply, no
        // flush, no hang), so the client's read ends with EOF/broken pipe instead of blocking forever.
        let wide = to_wide_null(&pipe_name);
        let h = open_pipe_client(&wide, FILE_FLAGS_AND_ATTRIBUTES(0)).expect("open pipe for 0-byte check");
        // SAFETY: owns raw client pipe handle for read check.
        let mut client_file = unsafe { File::from_raw_handle(h.0) };
        let mut resp_buf = [0u8; 512];
        assert!(matches!(client_file.read(&mut resp_buf), Ok(0) | Err(_)));

        let (srv1, srv2) = server_thread.join().expect("join");
        assert!(srv1.is_ok());
        assert!(matches!(srv2, Err(PipeAuthError::PidMismatch { .. })));
    }
}
