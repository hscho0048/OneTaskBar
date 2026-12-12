//! Immutable temporary snapshot loader for browser/system SQLite databases via `winsqlite3.dll`
//! (`native/src/system/Sqlite.cpp`, §6.2 #14).
//!
//! Always copies the target DB (+ optional `-wal` / `-shm`) into a private `TempDir` and opens
//! ONLY the snapshot. WAL-mode databases cannot be recovered through a `SQLITE_OPEN_READONLY` connection when
//! the live `-shm` is absent (`SQLITE_READONLY_RECOVERY`), so the private copy is opened read-write and
//! locked down with `PRAGMA query_only = ON`. If copy or open fails, callers receive `Err`
//! and skip that cycle cleanly without ever blocking or locking a browser profile.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};

use otb_core::text::to_wide_null;
use tempfile::TempDir;
use thiserror::Error;
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{PCSTR, PCWSTR};

pub const SQLITE_OK: c_int = 0;
pub const SQLITE_ROW: c_int = 100;
pub const SQLITE_DONE: c_int = 101;
pub const SQLITE_OPEN_READONLY: c_int = 0x0000_0001;
pub const SQLITE_OPEN_READWRITE: c_int = 0x0000_0002;
pub const SQLITE_OPEN_CREATE: c_int = 0x0000_0004;
pub const DEFAULT_MAX_SNAPSHOT_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum SqliteSnapshotError {
    #[error("source database missing: {0}")]
    MissingSource(PathBuf),
    #[error("source database exceeds size limit ({size} > {max_bytes})")]
    TooLarge { size: u64, max_bytes: u64 },
    #[error("snapshot copy failed: {0}")]
    CopyFailed(String),
    #[error("winsqlite3.dll unavailable")]
    LibraryUnavailable,
    #[error("sqlite error code {0}")]
    SqliteCode(c_int),
    #[error("invalid utf-8 string")]
    InvalidPath,
}

type OpenV2Fn =
    unsafe extern "C" fn(*const c_char, *mut *mut c_void, c_int, *const c_char) -> c_int;
type CloseV2Fn = unsafe extern "C" fn(*mut c_void) -> c_int;
type BusyTimeoutFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type PrepareV2Fn =
    unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut *mut c_void, *mut *const c_char) -> c_int;
type StepFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type ColumnCountFn = unsafe extern "C" fn(*mut c_void) -> c_int;
type ColumnBytesFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type ColumnTextFn = unsafe extern "C" fn(*mut c_void, c_int) -> *const u8;
type ColumnInt64Fn = unsafe extern "C" fn(*mut c_void, c_int) -> i64;
type FinalizeFn = unsafe extern "C" fn(*mut c_void) -> c_int;

pub struct WinsqliteLib {
    module: HMODULE,
    open_v2: OpenV2Fn,
    close_v2: CloseV2Fn,
    busy_timeout: BusyTimeoutFn,
    prepare_v2: PrepareV2Fn,
    step: StepFn,
    column_count: ColumnCountFn,
    column_bytes: ColumnBytesFn,
    column_text: ColumnTextFn,
    column_int64: ColumnInt64Fn,
    finalize: FinalizeFn,
}

impl WinsqliteLib {
    pub fn load_system() -> Result<Self, SqliteSnapshotError> {
        struct ModuleGuard(HMODULE);
        impl Drop for ModuleGuard {
            fn drop(&mut self) {
                if !self.0.is_invalid() {
                    // SAFETY: frees loaded DLL cleanly if `GetProcAddress` fails mid-initialization.
                    unsafe {
                        let _ = FreeLibrary(self.0);
                    }
                }
            }
        }

        let dll = to_wide_null("winsqlite3.dll");
        // SAFETY: loads signed OS `winsqlite3.dll` strictly from System32.
        let raw_mod = unsafe {
            LoadLibraryExW(
                PCWSTR(dll.as_ptr()),
                None,
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .map_err(|_| SqliteSnapshotError::LibraryUnavailable)?;
        let guard = ModuleGuard(raw_mod);
        let module = guard.0;

        // Helper wraps `GetProcAddress` with null check.
        unsafe fn proc<T: Copy>(m: HMODULE, name: &CStr) -> Result<T, SqliteSnapshotError> {
            // SAFETY: caller ensures `m` is a valid loaded `HMODULE` and `T` matches exported C ABI fn ptr.
            let p = unsafe { GetProcAddress(m, PCSTR(name.as_ptr().cast())) }
                .ok_or(SqliteSnapshotError::LibraryUnavailable)?;
            // SAFETY: `FARPROC` -> matching `unsafe extern "C" fn` signature in `winsqlite3.dll`.
            Ok(unsafe { std::mem::transmute_copy(&p) })
        }

        // SAFETY: resolves standard documented `sqlite3_*` entrypoints from `winsqlite3.dll`.
        let loaded = unsafe {
            Self {
                module,
                open_v2: proc(module, c"sqlite3_open_v2")?,
                close_v2: proc(module, c"sqlite3_close_v2")?,
                busy_timeout: proc(module, c"sqlite3_busy_timeout")?,
                prepare_v2: proc(module, c"sqlite3_prepare_v2")?,
                step: proc(module, c"sqlite3_step")?,
                column_count: proc(module, c"sqlite3_column_count")?,
                column_bytes: proc(module, c"sqlite3_column_bytes")?,
                column_text: proc(module, c"sqlite3_column_text")?,
                column_int64: proc(module, c"sqlite3_column_int64")?,
                finalize: proc(module, c"sqlite3_finalize")?,
            }
        };
        std::mem::forget(guard);
        Ok(loaded)
    }
}

impl Drop for WinsqliteLib {
    fn drop(&mut self) {
        if !self.module.is_invalid() {
            // SAFETY: balances `LoadLibraryExW` when `WinsqliteLib` retires.
            unsafe {
                let _ = FreeLibrary(self.module);
            }
        }
    }
}

/// Copies a source database into a fresh `TempDir` and opens the snapshot strictly read-only.
pub struct SqliteSnapshot {
    lib: WinsqliteLib,
    db: *mut c_void,
    _temp_dir: TempDir,
    snapshot_path: PathBuf,
}

impl SqliteSnapshot {
    pub fn open_readonly(
        source_db: &Path,
        max_bytes: u64,
    ) -> Result<Self, SqliteSnapshotError> {
        let meta = std::fs::metadata(source_db)
            .map_err(|_| SqliteSnapshotError::MissingSource(source_db.to_path_buf()))?;
        let wal_src = PathBuf::from(format!("{}-wal", source_db.display()));
        let wal_len = std::fs::metadata(&wal_src).map_or(0u64, |m| m.len());
        let total_size = meta.len().saturating_add(wal_len);
        if total_size > max_bytes {
            return Err(SqliteSnapshotError::TooLarge {
                size: total_size,
                max_bytes,
            });
        }

        let temp_dir =
            TempDir::new().map_err(|e| SqliteSnapshotError::CopyFailed(e.to_string()))?;
        let snap_db = temp_dir.path().join("snapshot.db");

        // Never copy live `-shm`; copy `-wal` BEFORE main `source_db` so a concurrent checkpoint
        // leaves main `source_db` no older than `-wal`.
        if wal_src.is_file() {
            let wal_dst = PathBuf::from(format!("{}-wal", snap_db.display()));
            let _ = std::fs::copy(&wal_src, wal_dst);
        }
        std::fs::copy(source_db, &snap_db)
            .map_err(|e| SqliteSnapshotError::CopyFailed(e.to_string()))?;

        let lib = WinsqliteLib::load_system()?;
        let c_path = CString::new(snap_db.to_string_lossy().as_bytes())
            .map_err(|_| SqliteSnapshotError::InvalidPath)?;
        let mut db: *mut c_void = std::ptr::null_mut();

        // SAFETY: opens the isolated temporary copy read-write so WAL recovery can rebuild the missing `-shm`.
        let rc = unsafe { (lib.open_v2)(c_path.as_ptr(), &mut db, SQLITE_OPEN_READWRITE, std::ptr::null()) };
        if rc != SQLITE_OK || db.is_null() {
            if !db.is_null() {
                // SAFETY: closes failed connection handle if allocated.
                unsafe {
                    let _ = (lib.close_v2)(db);
                }
            }
            return Err(SqliteSnapshotError::SqliteCode(rc));
        }

        // SAFETY: configures bounded busy timeout on valid sqlite3 handle.
        unsafe {
            let _ = (lib.busy_timeout)(db, 200);
        }

        let snapshot = Self {
            lib,
            db,
            _temp_dir: temp_dir,
            snapshot_path: snap_db,
        };
        // Fail closed: if the connection cannot be made query-only, drop it (closes the handle).
        snapshot.run_statement("PRAGMA query_only = ON;")?;
        Ok(snapshot)
    }

    fn run_statement(&self, sql: &str) -> Result<(), SqliteSnapshotError> {
        let c_sql = CString::new(sql).map_err(|_| SqliteSnapshotError::InvalidPath)?;
        let mut stmt: *mut c_void = std::ptr::null_mut();
        // SAFETY: prepares, steps once and finalizes a statement on the open snapshot handle.
        unsafe {
            let rc = (self.lib.prepare_v2)(self.db, c_sql.as_ptr(), -1, &mut stmt, std::ptr::null_mut());
            if rc != SQLITE_OK || stmt.is_null() {
                return Err(SqliteSnapshotError::SqliteCode(rc));
            }
            let step_rc = (self.lib.step)(stmt);
            let _ = (self.lib.finalize)(stmt);
            if step_rc != SQLITE_DONE && step_rc != SQLITE_ROW {
                return Err(SqliteSnapshotError::SqliteCode(step_rc));
            }
        }
        Ok(())
    }

    pub fn snapshot_path(&self) -> &Path {
        &self.snapshot_path
    }

    /// Runs a read-only SQL query and maps each returned row.
    pub fn query_rows<T>(
        &self,
        sql: &str,
        mut map_row: impl FnMut(&SqliteRow<'_>) -> T,
    ) -> Result<Vec<T>, SqliteSnapshotError> {
        let c_sql = CString::new(sql).map_err(|_| SqliteSnapshotError::InvalidPath)?;
        let mut stmt: *mut c_void = std::ptr::null_mut();
        // SAFETY: prepares SQL on open read-only sqlite3 handle and finalizes on scope exit.
        let rc = unsafe {
            (self.lib.prepare_v2)(self.db, c_sql.as_ptr(), -1, &mut stmt, std::ptr::null_mut())
        };
        if rc != SQLITE_OK || stmt.is_null() {
            return Err(SqliteSnapshotError::SqliteCode(rc));
        }

        struct StmtGuard<'a> {
            lib: &'a WinsqliteLib,
            stmt: *mut c_void,
        }
        impl Drop for StmtGuard<'_> {
            fn drop(&mut self) {
                // SAFETY: finalizes prepared statement handle once.
                unsafe {
                    let _ = (self.lib.finalize)(self.stmt);
                }
            }
        }
        let _guard = StmtGuard {
            lib: &self.lib,
            stmt,
        };

        let mut rows = Vec::new();
        loop {
            // SAFETY: steps valid prepared statement handle.
            let step_rc = unsafe { (self.lib.step)(stmt) };
            if step_rc == SQLITE_ROW {
                let row = SqliteRow {
                    lib: &self.lib,
                    stmt,
                };
                rows.push(map_row(&row));
            } else if step_rc == SQLITE_DONE {
                break;
            } else {
                return Err(SqliteSnapshotError::SqliteCode(step_rc));
            }
        }
        Ok(rows)
    }
}

impl Drop for SqliteSnapshot {
    fn drop(&mut self) {
        if !self.db.is_null() {
            // SAFETY: closes opened sqlite3 snapshot handle before `_temp_dir` removes snapshot files.
            unsafe {
                let _ = (self.lib.close_v2)(self.db);
            }
        }
    }
}

pub struct SqliteRow<'a> {
    lib: &'a WinsqliteLib,
    stmt: *mut c_void,
}

impl SqliteRow<'_> {
    pub fn column_count(&self) -> i32 {
        // SAFETY: queries column count on active prepared statement handle.
        unsafe { (self.lib.column_count)(self.stmt) }
    }

    pub fn text(&self, col: i32) -> String {
        if col < 0 || col >= self.column_count() {
            return String::new();
        }
        // SAFETY: reads exact UTF-8 column byte slice bounded by `sqlite3_column_bytes`, rejecting NULs.
        unsafe {
            let ptr = (self.lib.column_text)(self.stmt, col);
            let len = (self.lib.column_bytes)(self.stmt, col);
            if ptr.is_null() || len <= 0 {
                return String::new();
            }
            let slice = std::slice::from_raw_parts(ptr, len as usize);
            let clean = match slice.iter().position(|&b| b == 0) {
                Some(nul) => &slice[..nul],
                None => slice,
            };
            String::from_utf8_lossy(clean).into_owned()
        }
    }

    pub fn i64(&self, col: i32) -> i64 {
        if col < 0 || col >= self.column_count() {
            return 0;
        }
        // SAFETY: reads integer column value from bounds-checked index on active row.
        unsafe { (self.lib.column_int64)(self.stmt, col) }
    }
}

/// Test-only / scratch helper to create and populate a temporary SQLite file using system `winsqlite3.dll`.
#[cfg(test)]
fn write_temp_sqlite_fixture(path: &Path, sql_statements: &[&str]) -> Result<(), SqliteSnapshotError> {
    let lib = WinsqliteLib::load_system()?;
    let c_path = CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| SqliteSnapshotError::InvalidPath)?;
    let mut db: *mut c_void = std::ptr::null_mut();
    // SAFETY: creates isolated temp fixture DB inside `TempDir`.
    let rc = unsafe {
        (lib.open_v2)(
            c_path.as_ptr(),
            &mut db,
            SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE,
            std::ptr::null(),
        )
    };
    if rc != SQLITE_OK || db.is_null() {
        return Err(SqliteSnapshotError::SqliteCode(rc));
    }
    for sql in sql_statements {
        let c_sql = CString::new(*sql).map_err(|_| SqliteSnapshotError::InvalidPath)?;
        let mut stmt: *mut c_void = std::ptr::null_mut();
        // SAFETY: prepares & executes temp fixture DDL/DML statement.
        unsafe {
            let prc = (lib.prepare_v2)(db, c_sql.as_ptr(), -1, &mut stmt, std::ptr::null_mut());
            if prc != SQLITE_OK {
                let _ = (lib.close_v2)(db);
                return Err(SqliteSnapshotError::SqliteCode(prc));
            }
            let _ = (lib.step)(stmt);
            let _ = (lib.finalize)(stmt);
        }
    }
    // SAFETY: closes temp fixture DB cleanly.
    unsafe {
        let _ = (lib.close_v2)(db);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WAL database with an uncheckpointed row and no `-shm` copy (what Chrome/Edge/wpndatabase look like live).
    #[test]
    fn reads_uncheckpointed_wal_rows_without_shm() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("wal.db");
        let Ok(lib) = WinsqliteLib::load_system() else {
            return;
        };
        let c_path = CString::new(db_path.to_string_lossy().as_bytes()).expect("path");
        let mut db: *mut c_void = std::ptr::null_mut();
        // SAFETY: fixture connection stays open (so the WAL is not checkpointed) until the end of the test.
        unsafe {
            assert_eq!(
                (lib.open_v2)(c_path.as_ptr(), &mut db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, std::ptr::null()),
                SQLITE_OK
            );
            for sql in [
                c"PRAGMA journal_mode=WAL;",
                c"PRAGMA wal_autocheckpoint=0;",
                c"CREATE TABLE t (v TEXT);",
                c"INSERT INTO t VALUES ('in-wal');",
            ] {
                let mut stmt: *mut c_void = std::ptr::null_mut();
                assert_eq!((lib.prepare_v2)(db, sql.as_ptr(), -1, &mut stmt, std::ptr::null_mut()), SQLITE_OK);
                let _ = (lib.step)(stmt);
                let _ = (lib.finalize)(stmt);
            }
        }
        assert!(PathBuf::from(format!("{}-wal", db_path.display())).is_file());

        let snap = SqliteSnapshot::open_readonly(&db_path, DEFAULT_MAX_SNAPSHOT_BYTES).expect("wal snapshot");
        let rows = snap.query_rows("SELECT v FROM t", |r| r.text(0)).expect("query wal rows");
        assert_eq!(rows, vec!["in-wal".to_owned()]);
        assert!(snap.run_statement("INSERT INTO t VALUES ('x')").is_err(), "query_only must reject writes");
        drop(snap);
        // SAFETY: closes the fixture connection.
        unsafe {
            let _ = (lib.close_v2)(db);
        }
    }

    #[test]
    fn opens_temp_snapshot_readonly_and_skips_missing_or_oversized_source() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("missing.db");
        assert!(matches!(
            SqliteSnapshot::open_readonly(&missing, DEFAULT_MAX_SNAPSHOT_BYTES),
            Err(SqliteSnapshotError::MissingSource(_))
        ));

        let db_path = dir.path().join("downloads.db");
        if let Err(SqliteSnapshotError::LibraryUnavailable) = write_temp_sqlite_fixture(
            &db_path,
            &[
                "CREATE TABLE downloads (id INTEGER PRIMARY KEY, target_path TEXT, received_bytes INTEGER);",
                "INSERT INTO downloads (target_path, received_bytes) VALUES ('C:\\Downloads\\app.zip', 12345);",
            ],
        ) {
            return;
        }

        // Reject oversized database cleanly before copying.
        assert!(matches!(
            SqliteSnapshot::open_readonly(&db_path, 10),
            Err(SqliteSnapshotError::TooLarge { .. })
        ));

        let snap = SqliteSnapshot::open_readonly(&db_path, DEFAULT_MAX_SNAPSHOT_BYTES)
            .expect("snapshot open");
        assert_ne!(snap.snapshot_path(), db_path);

        let rows = snap
            .query_rows("SELECT target_path, received_bytes FROM downloads", |r| {
                (r.text(0), r.i64(1))
            })
            .expect("query");
        assert_eq!(rows, vec![("C:\\Downloads\\app.zip".to_owned(), 12345)]);
    }
}
