//! Out-of-process Windows minidump capture (`MiniDumpWriteDump`) replacing in-process SEH/CRT (`CrashLog.cpp`, §6.2 #9).

use std::path::Path;

use otb_core::text::to_wide_null;
use windows::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CREATE_ALWAYS, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE,
};
use windows::Win32::System::Diagnostics::Debug::{
    MINIDUMP_TYPE, MiniDumpNormal, MiniDumpWithIndirectlyReferencedMemory, MiniDumpWriteDump,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
};
use windows::core::{Error as WinError, PCWSTR, Result as WinResult};

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was returned by `OpenProcess` / `CreateFileW` and owned exclusively.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MiniDumpKind {
    Normal,
    IndirectMemory,
}

impl MiniDumpKind {
    #[inline]
    fn as_flags(self) -> MINIDUMP_TYPE {
        match self {
            Self::Normal => MiniDumpNormal,
            Self::IndirectMemory => MiniDumpNormal | MiniDumpWithIndirectlyReferencedMemory,
        }
    }
}

#[inline]
pub fn format_dump_filename(app_name: &str, pid: u32, unix_secs: u64) -> String {
    let clean: String = app_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{clean}-pid{pid}-{unix_secs}.dmp")
}

/// Captures an out-of-process minidump of `target_pid` into `output_path` (§6.2 #9).
///
/// Rejects `target_pid == 0` and self-PID (`GetCurrentProcessId`) to preserve out-of-process safety.
pub fn write_process_minidump(
    target_pid: u32,
    output_path: &Path,
    kind: MiniDumpKind,
) -> WinResult<()> {
    // SAFETY: `GetCurrentProcessId` reads current PID from TEB.
    let self_pid = unsafe { GetCurrentProcessId() };
    if target_pid == 0 || target_pid == self_pid {
        return Err(WinError::from(ERROR_INVALID_PARAMETER));
    }

    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }

    // SAFETY: opens target process for dump inspection (`PROCESS_QUERY_INFORMATION | PROCESS_VM_READ`).
    let proc_handle = OwnedHandle(unsafe {
        OpenProcess(
            PROCESS_QUERY_INFORMATION | PROCESS_VM_READ,
            false,
            target_pid,
        )?
    });

    let path_w = to_wide_null(&output_path.to_string_lossy());
    // SAFETY: `path_w` is NUL-terminated UTF-16 creating an exclusive `.dmp` output file.
    let file_handle = OwnedHandle(unsafe {
        CreateFileW(
            PCWSTR(path_w.as_ptr()),
            GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )?
    });

    // SAFETY: `proc_handle` is a different live process and `file_handle` is an open writable file.
    unsafe {
        MiniDumpWriteDump(
            proc_handle.0,
            target_pid,
            file_handle.0,
            kind.as_flags(),
            None,
            None,
            None,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_zero_or_self_pid_and_formats_dump_filenames() {
        let dir = tempfile::tempdir().expect("tempdir");
        let name = format_dump_filename("OneTaskBarNative", 1234, 1_700_000_000);
        assert_eq!(name, "OneTaskBarNative-pid1234-1700000000.dmp");

        let p = dir.path().join(&name);
        assert!(write_process_minidump(0, &p, MiniDumpKind::Normal).is_err());
        // SAFETY: queries own PID solely to verify self-dump rejection.
        let self_pid = unsafe { GetCurrentProcessId() };
        assert!(write_process_minidump(self_pid, &p, MiniDumpKind::Normal).is_err());
    }
}
