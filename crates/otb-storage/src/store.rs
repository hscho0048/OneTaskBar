use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use otb_core::text::to_wide_null;
use otb_core::{OtbError, Result, Settings};
use parking_lot::{Mutex, MutexGuard};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
    ERROR_UNABLE_TO_REMOVE_REPLACED, GetLastError, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    GetFileAttributesW, INVALID_FILE_ATTRIBUTES, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    MoveFileExW, REPLACE_FILE_FLAGS, ReplaceFileW,
};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcessId, INFINITE, OpenMutexW, ReleaseMutex,
    SYNCHRONIZATION_ACCESS_RIGHTS, WaitForSingleObject,
};
use windows::core::PCWSTR;

use crate::folders::{legacy_data_folder, native_data_folder, using_test_data_override};

static PROCESS_LOCK: Mutex<()> = Mutex::new(());
static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

const CSHARP_MUTEX_NAME: &str = "Local\\OneTaskBar.Desktop";
const FNV1A_64_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_64_PRIME: u64 = 0x0100_0000_01b3;
const FACILITY_WIN32: u32 = 7;

/// Deterministic 64-bit FNV-1a hash (stable across processes and Rust versions).
pub(crate) fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = FNV1A_64_OFFSET_BASIS;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV1A_64_PRIME);
    }
    hash
}

fn mutex_name_for_root(root: &Path) -> String {
    let normalized = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let lowered = normalized.to_string_lossy().to_lowercase();
    format!(
        "Local\\OneTaskBar.DataStore.{:016x}",
        fnv1a_64(lowered.as_bytes())
    )
}

/// Extracts the Win32 error code from an `HRESULT` only when its facility is `FACILITY_WIN32` (7).
pub(crate) fn win32_error_from_hresult(hresult: i32) -> Option<u32> {
    let raw = hresult as u32;
    let facility = (raw >> 16) & 0x1FFF;
    if facility == FACILITY_WIN32 {
        Some(raw & 0xFFFF)
    } else {
        None
    }
}

/// Returns `true` when the legacy C# `OneTaskBar.exe` process holds its desktop mutex.
pub fn csharp_running() -> bool {
    let name = to_wide_null(CSHARP_MUTEX_NAME);
    // SAFETY: `name` is a valid NUL-terminated UTF-16 string.
    let handle = unsafe {
        OpenMutexW(
            SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000),
            false,
            PCWSTR(name.as_ptr()),
        )
    };
    match handle {
        Ok(h) => {
            // SAFETY: `h` was returned by `OpenMutexW` and is closed once here.
            unsafe {
                let _ = CloseHandle(h);
            }
            true
        }
        Err(_) => {
            // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
            unsafe { GetLastError() == ERROR_ACCESS_DENIED }
        }
    }
}

struct ProcessMutexGuard {
    handle: Option<HANDLE>,
}

impl ProcessMutexGuard {
    fn acquire(root: &Path) -> Self {
        let name = mutex_name_for_root(root);
        Self::acquire_named(&name)
    }

    fn acquire_named(mutex_name: &str) -> Self {
        let mutex_wide = to_wide_null(mutex_name);
        // SAFETY: `mutex_wide` is NUL-terminated UTF-16; if `CreateMutexW` succeeds we wait on it and
        // release + close it in `Drop`.
        unsafe {
            let handle = match CreateMutexW(None, false, PCWSTR(mutex_wide.as_ptr())) {
                Ok(h) => h,
                Err(err) => {
                    tracing::warn!(
                        mutex = mutex_name,
                        error = %err,
                        "failed to create DataStore cross-process mutex; continuing with in-process lock only"
                    );
                    return Self { handle: None };
                }
            };
            let wait = WaitForSingleObject(handle, INFINITE);
            if wait != WAIT_OBJECT_0 && wait != WAIT_ABANDONED {
                tracing::warn!(
                    mutex = mutex_name,
                    wait_code = wait.0,
                    "unexpected WaitForSingleObject result on DataStore mutex"
                );
                let _ = CloseHandle(handle);
                return Self { handle: None };
            }
            Self {
                handle: Some(handle),
            }
        }
    }
}

impl Drop for ProcessMutexGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            // SAFETY: `handle` is owned by this guard and was acquired by `WaitForSingleObject`.
            unsafe {
                let _ = ReleaseMutex(handle);
                let _ = CloseHandle(handle);
            }
        }
    }
}

/// Transactional, C#-compatible JSON and line store rooted at a data directory.
#[derive(Debug, Clone)]
pub struct DataStore {
    data_dir: PathBuf,
    native_dir: PathBuf,
    ignore_csharp_lock: bool,
}

impl DataStore {
    /// Creates a store targeting the live user directories (respecting `ONETASKBAR_DATA_FOLDER`).
    pub fn from_env() -> Self {
        Self {
            data_dir: legacy_data_folder(),
            native_dir: native_data_folder(),
            ignore_csharp_lock: using_test_data_override(),
        }
    }

    /// Creates an isolated store for tests and fixtures.
    pub fn with_dirs(data_dir: impl Into<PathBuf>, native_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            native_dir: native_dir.into(),
            ignore_csharp_lock: true,
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn native_dir(&self) -> &Path {
        &self.native_dir
    }

    pub fn writable(&self) -> bool {
        self.ignore_csharp_lock || !csharp_running()
    }

    pub fn path_for(&self, name: &str) -> PathBuf {
        self.data_dir.join(name)
    }

    pub fn native_path_for(&self, name: &str) -> PathBuf {
        self.native_dir.join(name)
    }

    fn acquire_rmw_locks(&self) -> (MutexGuard<'static, ()>, ProcessMutexGuard) {
        let in_proc = PROCESS_LOCK.lock();
        let cross_proc = ProcessMutexGuard::acquire(&self.data_dir);
        (in_proc, cross_proc)
    }

    /// Reads and parses a JSON file in `data_dir`. Returns `Ok(None)` when absent; errors on invalid JSON.
    pub fn load_value(&self, name: &str) -> Result<Option<Value>> {
        let path = self.path_for(name);
        if !path.exists() {
            return Ok(None);
        }
        let bytes = fs::read(&path)?;
        let stripped = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
        let value: Value = serde_json::from_slice(stripped).map_err(|err| {
            tracing::warn!(file = name, error = %err, "unreadable JSON, preserving existing file");
            OtbError::CorruptData(format!("{name}: {err}"))
        })?;
        Ok(Some(value))
    }

    pub fn load_typed<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>> {
        let Some(value) = self.load_value(name)? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_value(value)?))
    }

    /// Loads `settings.json`, returning default `Settings` only when the file does not exist.
    /// Never falls back to defaults on corrupt JSON so user preferences cannot be clobbered.
    pub fn load_settings(&self) -> Result<Settings> {
        match self.load_value("settings.json")? {
            None => Ok(Settings::default()),
            Some(Value::Object(map)) => Ok(serde_json::from_value(Value::Object(map))?),
            Some(_) => Err(OtbError::CorruptData(
                "settings.json root is not a JSON object".into(),
            )),
        }
    }

    pub fn save_json<T: Serialize + ?Sized>(&self, name: &str, value: &T) -> Result<()> {
        if !self.writable() {
            return Err(OtbError::CSharpRunning);
        }
        let _locks = self.acquire_rmw_locks();
        let serialized = serde_json::to_vec(value)?;
        self.save_bytes_at(&self.path_for(name), &serialized, false)
    }

    /// Atomically reads, mutates, and writes a JSON file under both in-process and cross-process locks.
    pub fn edit_json_value(
        &self,
        name: &str,
        default_if_missing: impl FnOnce() -> Value,
        mutate: impl FnOnce(&mut Value) -> Result<bool>,
    ) -> Result<bool> {
        if !self.writable() {
            return Err(OtbError::CSharpRunning);
        }
        let _locks = self.acquire_rmw_locks();

        let mut current = match self.load_value(name)? {
            Some(v) => v,
            None => default_if_missing(),
        };
        if !mutate(&mut current)? {
            return Ok(false);
        }
        let serialized = serde_json::to_vec(&current)?;
        self.save_bytes_at(&self.path_for(name), &serialized, false)?;
        Ok(true)
    }

    /// Atomically updates `settings.json` in place, preserving every existing key and `null`.
    pub fn edit_settings_map(&self, mutate: impl FnOnce(&mut Map<String, Value>)) -> Result<()> {
        self.edit_json_value(
            "settings.json",
            || Value::Object(Map::new()),
            |val| {
                let map = val.as_object_mut().ok_or_else(|| {
                    OtbError::CorruptData("settings.json root is not a JSON object".into())
                })?;
                mutate(map);
                Ok(true)
            },
        )?;
        Ok(())
    }

    /// Atomically writes `bytes` to `target` using a temp file + `sync_all()` + `ReplaceFileW`.
    /// Callers must hold any required RMW locks; this function does not acquire locks to avoid re-entrancy.
    pub fn save_bytes_at(&self, target: &Path, bytes: &[u8], check_csharp: bool) -> Result<()> {
        if check_csharp && !self.writable() {
            return Err(OtbError::CSharpRunning);
        }
        let parent = target.parent().ok_or_else(|| {
            OtbError::InvalidInput(format!("target has no parent: {}", target.display()))
        })?;
        fs::create_dir_all(parent)?;

        // SAFETY: `GetCurrentProcessId` is a lock-free Win32 getter with no arguments.
        let pid = unsafe { GetCurrentProcessId() };
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let file_name = target
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("data");
        let temp_path = parent.join(format!("{file_name}.native-{pid}-{seq}.tmp"));
        let backup_path = parent.join(format!("{file_name}.native-{pid}-{seq}.tmp.previous"));

        {
            let mut file = File::create(&temp_path)?;
            file.write_all(bytes)?;
            file.sync_all()?;
        }

        let target_w = to_wide_null(&target.to_string_lossy());
        let temp_w = to_wide_null(&temp_path.to_string_lossy());
        let backup_w = to_wide_null(&backup_path.to_string_lossy());

        let mut last_err = None;
        let mut replaced = false;

        for attempt in 0..4u32 {
            // SAFETY: `target_w` is NUL-terminated UTF-16.
            let exists = unsafe { GetFileAttributesW(PCWSTR(target_w.as_ptr())) }
                != INVALID_FILE_ATTRIBUTES;
            let res = if exists {
                // SAFETY: all three paths are valid NUL-terminated UTF-16 buffers.
                unsafe {
                    ReplaceFileW(
                        PCWSTR(target_w.as_ptr()),
                        PCWSTR(temp_w.as_ptr()),
                        PCWSTR(backup_w.as_ptr()),
                        REPLACE_FILE_FLAGS(0),
                        None,
                        None,
                    )
                }
            } else {
                // SAFETY: both paths are valid NUL-terminated UTF-16 buffers.
                unsafe {
                    MoveFileExW(
                        PCWSTR(temp_w.as_ptr()),
                        PCWSTR(target_w.as_ptr()),
                        MOVEFILE_WRITE_THROUGH,
                    )
                }
            };

            match res {
                Ok(()) => {
                    replaced = true;
                    break;
                }
                Err(err) => {
                    let retryable = win32_error_from_hresult(err.code().0).is_some_and(|code| {
                        code == ERROR_SHARING_VIOLATION.0
                            || code == ERROR_ACCESS_DENIED.0
                            || code == ERROR_LOCK_VIOLATION.0
                            || code == ERROR_UNABLE_TO_REMOVE_REPLACED.0
                    });
                    last_err = Some(err);
                    if attempt == 3 || !retryable {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(7u64 << attempt));
                }
            }
        }

        if !replaced {
            if backup_path.exists() {
                // SAFETY: restore backup on failed replacement.
                let _ = unsafe {
                    MoveFileExW(
                        PCWSTR(backup_w.as_ptr()),
                        PCWSTR(target_w.as_ptr()),
                        MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                    )
                };
            }
            let _ = fs::remove_file(&temp_path);
            let err = last_err.unwrap();
            return Err(OtbError::Win32 {
                code: err.code().0 as u32,
                context: format!("atomic replace failed for {}", target.display()),
            });
        }

        let _ = fs::remove_file(&backup_path);
        Ok(())
    }

    /// Reads UTF-8 lines from `native_dir/<name>` (`SeenStore`).
    pub fn load_native_lines(&self, name: &str) -> Result<Vec<String>> {
        let path = self.native_path_for(name);
        if !path.exists() {
            return Ok(Vec::new());
        }
        let meta = fs::metadata(&path)?;
        if meta.len() > 262_144 {
            return Err(OtbError::CorruptData(format!(
                "{name} exceeds 256 KiB line-store cap"
            )));
        }
        let text = fs::read_to_string(&path)?;
        Ok(text
            .lines()
            .map(|l| l.trim_end_matches('\r'))
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect())
    }

    /// Atomically writes UTF-8 lines to `native_dir/<name>` under the RMW lock.
    pub fn save_native_lines(&self, name: &str, lines: &[String]) -> Result<()> {
        let _locks = self.acquire_rmw_locks();
        let mut out = String::new();
        for line in lines {
            out.push_str(line);
            out.push('\n');
        }
        self.save_bytes_at(&self.native_path_for(name), out.as_bytes(), false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a_64_matches_known_reference_vectors() {
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(b"foobar"), 0x8594_4171_f739_67e8);
        assert_eq!(
            fnv1a_64(b"c:\\users\\test\\onetaskbar\\data"),
            0xf5d4_e208_8e4a_5f96
        );
        assert_eq!(
            mutex_name_for_root(Path::new("C:\\NonExistent_OTB_Path\\Data")),
            format!(
                "Local\\OneTaskBar.DataStore.{:016x}",
                fnv1a_64(b"c:\\nonexistent_otb_path\\data")
            )
        );
    }

    #[test]
    fn win32_error_extraction_checks_facility_win32() {
        // FACILITY_WIN32 (7): ERROR_SHARING_VIOLATION (32) = 0x80070020
        assert_eq!(win32_error_from_hresult(0x8007_0020u32 as i32), Some(32));
        // FACILITY_NULL (0): E_FAIL = 0x80004005 (not a Win32 error)
        assert_eq!(win32_error_from_hresult(0x8000_4005u32 as i32), None);
        // FACILITY_ITF (4): 0x80040020 has lower 16 bits == 32, must NOT be treated as ERROR_SHARING_VIOLATION
        assert_eq!(win32_error_from_hresult(0x8004_0020u32 as i32), None);
    }

    #[test]
    fn mutex_acquire_failure_returns_none_without_panicking() {
        // Backslashes after `Local\` are invalid in Win32 object names, forcing `CreateMutexW` to fail.
        let invalid = "Local\\OneTaskBar\\Invalid\\Subpath";
        let guard = ProcessMutexGuard::acquire_named(invalid);
        assert!(guard.handle.is_none());
    }

    #[test]
    fn save_json_and_save_native_lines_hold_locks_without_deadlock() {
        let dir = tempfile::tempdir().unwrap();
        let store = DataStore::with_dirs(dir.path().join("Data"), dir.path().join("Native"));
        store
            .save_json("sample.json", &serde_json::json!({"ok": true}))
            .unwrap();
        store
            .save_native_lines("seen.txt", &["item-1".into(), "item-2".into()])
            .unwrap();
        assert_eq!(store.load_value("sample.json").unwrap().unwrap()["ok"], true);
        assert_eq!(
            store.load_native_lines("seen.txt").unwrap(),
            vec!["item-1", "item-2"]
        );
    }
}
