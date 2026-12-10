//! Windows Clock (`Microsoft.WindowsAlarms`) offline app-hive parser with raw-record mtime caching
//! (`native/src/activity/ClockApp.cpp`, §6.3 fixes: zero-extended `kUInt32`, unlimited buffers/entries,
//! bounded `ERROR_MORE_DATA`, RAII `HKEY`, and re-evaluation of cached records against advancing `now_100ns`).

use std::collections::BTreeMap;
use std::path::Path;
use std::time::SystemTime;

use otb_core::text::to_wide_null;
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY, KEY_READ, RegCloseKey, RegEnumValueW, RegLoadAppKeyW, RegOpenKeyExW,
};
use windows::core::{PCWSTR, PWSTR};

/// Registry type tag used by `Windows.Storage.ApplicationDataCompositeValue` (`ClockApp.cpp:17`).
pub const REG_COMPOSITE_TYPE: u32 = 0x05F5_E10D;
pub const COMPOSITE_INT32: u32 = 4;
pub const COMPOSITE_UINT32: u32 = 5;
pub const COMPOSITE_INT64: u32 = 6;
const MAX_VALUE_NAME_CHARS: usize = 65_536;
const MAX_VALUE_DATA_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClockState {
    pub timer: bool,
    pub timer_running: bool,
    pub duration_100ns: i64,
    pub remaining_100ns: i64,
    pub timer_start_100ns: i64,
    pub watch: bool,
    pub watch_running: bool,
    pub elapsed_100ns: i64,
    pub watch_start_100ns: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawClockRecords {
    pub timers: Vec<BTreeMap<String, i128>>,
    pub stopwatches: Vec<BTreeMap<String, i128>>,
}

struct OwnedRegKey(HKEY);

impl Drop for OwnedRegKey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: closes mounted or opened registry handle once on scope exit.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

/// Decodes an `ApplicationDataCompositeValue` byte blob (`ClockApp.cpp:20-47`).
/// Uses `i128` so `COMPOSITE_UINT32` high-bit values zero-extend cleanly (fixing the C++ sign-extension bug).
pub fn parse_composite_numbers(data: &[u8]) -> BTreeMap<String, i128> {
    let mut numbers = BTreeMap::new();
    let mut at = 0usize;
    while at + 12 <= data.len() {
        let length = u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize;
        let kind = u32::from_le_bytes(data[at + 4..at + 8].try_into().unwrap());
        let letters = u32::from_le_bytes(data[at + 8..at + 12].try_into().unwrap()) as usize;
        if length < 16 || length > data.len() - at || letters > 4096 {
            break;
        }
        let value_offset = 12 + (letters + 1) * 2;
        let width = match kind {
            COMPOSITE_INT64 => 8,
            COMPOSITE_INT32 | COMPOSITE_UINT32 => 4,
            _ => 0,
        };
        if width > 0 && value_offset + width <= length {
            let utf16: Vec<u16> = data[at + 12..at + 12 + letters * 2]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let name = String::from_utf16_lossy(&utf16);
            let number = match kind {
                COMPOSITE_INT64 => {
                    i128::from(i64::from_le_bytes(data[at + value_offset..at + value_offset + 8].try_into().unwrap()))
                }
                COMPOSITE_UINT32 => {
                    i128::from(u32::from_le_bytes(data[at + value_offset..at + value_offset + 4].try_into().unwrap()))
                }
                _ => {
                    i128::from(i32::from_le_bytes(data[at + value_offset..at + value_offset + 4].try_into().unwrap()))
                }
            };
            numbers.insert(name, number);
        }
        at += (length + 7) & !7;
    }
    numbers
}

/// Encodes `(name, kind, value)` entries into a padded composite byte blob (`ClockApp.cpp:70-78`).
pub fn encode_composite_numbers(entries: &[(&str, u32, i128)]) -> Vec<u8> {
    let mut out = Vec::new();
    for &(name, kind, value) in entries {
        let utf16: Vec<u16> = name.encode_utf16().collect();
        let width = if kind == COMPOSITE_INT64 { 8usize } else { 4usize };
        let raw_len = 12 + (utf16.len() + 1) * 2 + width;
        let padded_len = (raw_len + 7) & !7;
        let start = out.len();
        out.resize(start + padded_len, 0);
        out[start..start + 4].copy_from_slice(&(raw_len as u32).to_le_bytes());
        out[start + 4..start + 8].copy_from_slice(&kind.to_le_bytes());
        out[start + 8..start + 12].copy_from_slice(&(utf16.len() as u32).to_le_bytes());
        for (idx, code) in utf16.iter().enumerate() {
            let off = start + 12 + idx * 2;
            out[off..off + 2].copy_from_slice(&code.to_le_bytes());
        }
        let val_off = start + 12 + (utf16.len() + 1) * 2;
        if width == 8 {
            out[val_off..val_off + 8].copy_from_slice(&(value as i64).to_le_bytes());
        } else {
            out[val_off..val_off + 4].copy_from_slice(&(value as u32).to_le_bytes());
        }
    }
    out
}

/// Evaluates raw Timer + Stopwatch composite records against `now_100ns` (`ClockApp.cpp:99-131`).
pub fn evaluate_clock_records(
    timers: &[BTreeMap<String, i128>],
    stopwatches: &[BTreeMap<String, i128>],
    now_100ns: i64,
) -> ClockState {
    let mut next = ClockState::default();
    let mut soonest = 0i64;

    for numbers in timers {
        let get = |k: &str| numbers.get(k).copied().unwrap_or(0) as i64;
        let duration = get("Duration");
        let start = get("StartTime");
        let remaining = get("RemainingTime");
        if duration <= 0 {
            continue;
        }
        let running = start > 0;
        if !running && (remaining <= 0 || remaining >= duration) {
            continue;
        }
        let base = if remaining > 0 { remaining } else { duration };
        let elapsed = if running { now_100ns - start } else { 0 };
        let left = base - elapsed;
        if left <= 0 {
            continue;
        }
        if next.timer
            && ((!running && next.timer_running) || (running == next.timer_running && left >= soonest))
        {
            continue;
        }
        next.timer = true;
        next.timer_running = running;
        next.duration_100ns = duration;
        next.remaining_100ns = remaining;
        next.timer_start_100ns = start;
        soonest = left;
    }

    for numbers in stopwatches {
        let get = |k: &str| numbers.get(k).copied().unwrap_or(0) as i64;
        let elapsed = get("ElapsedTime");
        let start = get("StartTime");
        if start <= 0 && elapsed <= 0 {
            continue;
        }
        next.watch = true;
        next.watch_running = start > 0;
        next.elapsed_100ns = elapsed;
        next.watch_start_100ns = start;
    }

    next
}

pub trait ClockHiveBackend {
    fn load_raw_records(&mut self, hive_path: &Path) -> Option<RawClockRecords>;

    fn load_clock_state(&mut self, hive_path: &Path, now_100ns: i64) -> Option<ClockState> {
        self.load_raw_records(hive_path)
            .map(|r| evaluate_clock_records(&r.timers, &r.stopwatches, now_100ns))
    }
}

/// Win32 offline hive reader with RAII `HKEY` guards and bounded `ERROR_MORE_DATA` growth.
pub struct Win32ClockHiveBackend;

impl Win32ClockHiveBackend {
    fn read_composite_values(root: HKEY, subkey: &str) -> Vec<BTreeMap<String, i128>> {
        let wide_sub = to_wide_null(subkey);
        let mut raw_key = HKEY::default();
        // SAFETY: opens subkey strictly `KEY_READ` inside loaded app hive, wrapped in `OwnedRegKey`.
        let status = unsafe {
            RegOpenKeyExW(root, PCWSTR(wide_sub.as_ptr()), None, KEY_READ, &mut raw_key)
        };
        if status != ERROR_SUCCESS {
            return Vec::new();
        }
        let key = OwnedRegKey(raw_key);

        let mut records = Vec::new();
        let mut data_buf = vec![0u8; 8192];
        let mut name_buf = vec![0u16; 512];
        let mut index = 0u32;

        loop {
            let mut name_len = name_buf.len() as u32;
            let mut value_type = 0u32;
            let mut data_len = data_buf.len() as u32;
            // SAFETY: enumerates registry values with bounded buffer expansion on `ERROR_MORE_DATA`.
            let err = unsafe {
                RegEnumValueW(
                    key.0,
                    index,
                    Some(PWSTR(name_buf.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut value_type),
                    Some(data_buf.as_mut_ptr()),
                    Some(&mut data_len),
                )
            };
            if err == ERROR_NO_MORE_ITEMS {
                break;
            }
            if err == ERROR_MORE_DATA {
                let mut grew = false;
                if (data_len as usize) > data_buf.len() && (data_len as usize) <= MAX_VALUE_DATA_BYTES {
                    data_buf.resize(data_len as usize, 0);
                    grew = true;
                }
                // Win32 leaves `name_len` unchanged when `name_buf` was too small: double explicitly.
                if !grew && name_buf.len() < MAX_VALUE_NAME_CHARS {
                    let next_name_len = (name_buf.len() * 2).min(MAX_VALUE_NAME_CHARS);
                    name_buf.resize(next_name_len, 0);
                    grew = true;
                }
                if grew {
                    continue;
                }
                // Oversized entry beyond ceiling: skip safely instead of spinning forever.
                index = index.saturating_add(1);
                continue;
            }
            if err != ERROR_SUCCESS {
                // Unexpected registry error: exit loop immediately instead of spinning to u32::MAX.
                break;
            }
            if value_type == REG_COMPOSITE_TYPE {
                records.push(parse_composite_numbers(&data_buf[..data_len as usize]));
            }
            index = index.saturating_add(1);
        }

        records
    }
}

impl ClockHiveBackend for Win32ClockHiveBackend {
    fn load_raw_records(&mut self, hive_path: &Path) -> Option<RawClockRecords> {
        if !hive_path.is_file() {
            return None;
        }
        let wide = to_wide_null(&hive_path.to_string_lossy());
        let mut raw_root = HKEY::default();
        // SAFETY: mounts app hive read-only via `RegLoadAppKeyW` inside RAII `OwnedRegKey`.
        let status =
            unsafe { RegLoadAppKeyW(PCWSTR(wide.as_ptr()), &mut raw_root, KEY_READ.0, 0, None) };
        if status != ERROR_SUCCESS {
            return None;
        }
        let root = OwnedRegKey(raw_root);
        let timers = Self::read_composite_values(root.0, "LocalState\\Timers");
        let stopwatches = Self::read_composite_values(root.0, "LocalState\\Stopwatch");
        Some(RawClockRecords {
            timers,
            stopwatches,
        })
    }
}

/// Caches **raw parsed hive records** keyed by file `mtime`, re-evaluating against `now_100ns`
/// on unchanged ticks and clearing immediately if the hive file disappears.
#[derive(Default)]
pub struct ClockHiveCache {
    last_mtime: Option<SystemTime>,
    raw: RawClockRecords,
    last_evaluated: ClockState,
}

impl ClockHiveCache {
    pub fn refresh_if_modified(
        &mut self,
        hive_path: &Path,
        now_100ns: i64,
        backend: &mut dyn ClockHiveBackend,
    ) -> &ClockState {
        let Ok(meta) = std::fs::metadata(hive_path) else {
            // Hive file deleted/missing: clear stale cached timer/stopwatch state immediately!
            self.last_mtime = None;
            self.raw = RawClockRecords::default();
            self.last_evaluated = ClockState::default();
            return &self.last_evaluated;
        };
        let Ok(mtime) = meta.modified() else {
            return &self.last_evaluated;
        };

        if self.last_mtime != Some(mtime)
            && let Some(parsed) = backend.load_raw_records(hive_path)
        {
            self.raw = parsed;
            self.last_mtime = Some(mtime);
        }

        self.last_evaluated =
            evaluate_clock_records(&self.raw.timers, &self.raw.stopwatches, now_100ns);
        &self.last_evaluated
    }

    pub fn cached(&self) -> &ClockState {
        &self.last_evaluated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct CountingClockBackend {
        calls: usize,
        raw: RawClockRecords,
    }

    impl ClockHiveBackend for CountingClockBackend {
        fn load_raw_records(&mut self, _hive_path: &Path) -> Option<RawClockRecords> {
            self.calls += 1;
            Some(self.raw.clone())
        }
    }

    #[test]
    fn fixes_uint32_sign_extension_and_handles_large_composite_blobs() {
        let high_u32 = i128::from(0x8000_0005u32);
        let blob = encode_composite_numbers(&[
            ("Version", COMPOSITE_UINT32, high_u32),
            ("Duration", COMPOSITE_INT64, 600_000_000),
            ("SignedNeg", COMPOSITE_INT32, -42),
        ]);
        let parsed = parse_composite_numbers(&blob);
        assert_eq!(parsed.get("Version"), Some(&high_u32));
        assert_eq!(parsed.get("SignedNeg"), Some(&-42));

        let mut many_entries = Vec::new();
        let names: Vec<String> = (0..90).map(|i| format!("LongCompositeFieldName_{i:03}")).collect();
        for (i, n) in names.iter().enumerate() {
            many_entries.push((n.as_str(), COMPOSITE_UINT32, i as i128));
        }
        let big_blob = encode_composite_numbers(&many_entries);
        assert!(big_blob.len() > 4096);
        let parsed_big = parse_composite_numbers(&big_blob);
        assert_eq!(parsed_big.len(), 90);
        assert_eq!(parsed_big.get("LongCompositeFieldName_089"), Some(&89));
    }

    #[test]
    fn expires_cached_timers_when_now_advances_and_clears_when_hive_deleted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hive = dir.path().join("settings.dat");
        std::fs::write(&hive, b"v1").expect("write v1");

        let mut timer_rec = BTreeMap::new();
        timer_rec.insert("Duration".to_owned(), 1_000);
        timer_rec.insert("RemainingTime".to_owned(), 1_000);
        timer_rec.insert("StartTime".to_owned(), 5_000);

        let mut cache = ClockHiveCache::default();
        let mut backend = CountingClockBackend {
            calls: 0,
            raw: RawClockRecords {
                timers: vec![timer_rec],
                stopwatches: Vec::new(),
            },
        };

        // At now=5_500: 500 left -> active.
        assert!(cache.refresh_if_modified(&hive, 5_500, &mut backend).timer);
        assert_eq!(backend.calls, 1);

        // Unchanged mtime, now=6_500 -> timer expired WITHOUT re-mounting hive!
        assert!(!cache.refresh_if_modified(&hive, 6_500, &mut backend).timer);
        assert_eq!(backend.calls, 1);

        // Unchanged mtime, valid stopwatch still clears immediately when hive deleted.
        let mut watch_rec = BTreeMap::new();
        watch_rec.insert("ElapsedTime".to_owned(), 250);
        watch_rec.insert("StartTime".to_owned(), 100);
        backend.raw.stopwatches.push(watch_rec);
        std::thread::sleep(std::time::Duration::from_millis(25));
        std::fs::write(&hive, b"v2").expect("write v2");
        assert!(cache.refresh_if_modified(&hive, 5_500, &mut backend).watch);
        assert_eq!(backend.calls, 2);

        std::fs::remove_file(&hive).expect("remove hive");
        let after_del = cache.refresh_if_modified(&hive, 5_600, &mut backend);
        assert!(!after_del.timer && !after_del.watch);
    }
}
