//! Windows Clock (`Microsoft.WindowsAlarms`) offline app-hive parser with mtime caching
//! (`native/src/activity/ClockApp.cpp`, §6.3 fixes: zero-extended `kUInt32` & unlimited buffers/entries).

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

/// Decodes an `ApplicationDataCompositeValue` byte blob (`ClockApp.cpp:20-47`).
/// Uses `i128` so `COMPOSITE_UINT32` high-bit values zero-extend cleanly (fixing the C++ sign-extension bug!).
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

/// Evaluates extracted Timer + Stopwatch composite records against `now_100ns` (`ClockApp.cpp:99-131`).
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
    fn load_clock_state(&mut self, hive_path: &Path, now_100ns: i64) -> Option<ClockState>;
}

/// Win32 offline hive reader using dynamic buffer resizing and unbounded enumeration
/// (removing C++'s `4096 B` and `64 entries` hard limits, §6.3).
pub struct Win32ClockHiveBackend;

impl Win32ClockHiveBackend {
    fn read_composite_values(root: HKEY, subkey: &str) -> Vec<BTreeMap<String, i128>> {
        let wide_sub = to_wide_null(subkey);
        let mut key = HKEY::default();
        // SAFETY: opens subkey strictly `KEY_READ` inside loaded app hive.
        let status = unsafe {
            RegOpenKeyExW(root, PCWSTR(wide_sub.as_ptr()), None, KEY_READ, &mut key)
        };
        if status != ERROR_SUCCESS {
            return Vec::new();
        }

        let mut records = Vec::new();
        let mut data_buf = vec![0u8; 8192];
        let mut name_buf = vec![0u16; 512];
        let mut index = 0u32;

        loop {
            let mut name_len = name_buf.len() as u32;
            let mut value_type = 0u32;
            let mut data_len = data_buf.len() as u32;
            // SAFETY: enumerates registry values dynamically, growing buffers on `ERROR_MORE_DATA`.
            let err = unsafe {
                RegEnumValueW(
                    key,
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
                if data_len as usize > data_buf.len() {
                    data_buf.resize(data_len as usize, 0);
                }
                if name_len as usize >= name_buf.len() {
                    name_buf.resize(name_len as usize + 64, 0);
                }
                continue;
            }
            if err == ERROR_SUCCESS && value_type == REG_COMPOSITE_TYPE {
                records.push(parse_composite_numbers(&data_buf[..data_len as usize]));
            }
            index = index.saturating_add(1);
        }

        // SAFETY: closes opened subkey handle.
        unsafe {
            let _ = RegCloseKey(key);
        }
        records
    }
}

impl ClockHiveBackend for Win32ClockHiveBackend {
    fn load_clock_state(&mut self, hive_path: &Path, now_100ns: i64) -> Option<ClockState> {
        if !hive_path.is_file() {
            return None;
        }
        let wide = to_wide_null(&hive_path.to_string_lossy());
        let mut root = HKEY::default();
        // SAFETY: mounts app hive read-only via `RegLoadAppKeyW` and closes it unconditionally.
        let status = unsafe { RegLoadAppKeyW(PCWSTR(wide.as_ptr()), &mut root, KEY_READ.0, 0, None) };
        if status != ERROR_SUCCESS {
            return None;
        }
        let timers = Self::read_composite_values(root, "LocalState\\Timers");
        let stopwatches = Self::read_composite_values(root, "LocalState\\Stopwatch");
        // SAFETY: unmounts app hive cleanly via `RegCloseKey`.
        unsafe {
            let _ = RegCloseKey(root);
        }
        Some(evaluate_clock_records(&timers, &stopwatches, now_100ns))
    }
}

/// Caches the last parsed [`ClockState`] by file `mtime`, skipping `RegLoadAppKeyW` unless modified.
#[derive(Default)]
pub struct ClockHiveCache {
    last_mtime: Option<SystemTime>,
    cached: ClockState,
}

impl ClockHiveCache {
    pub fn refresh_if_modified(
        &mut self,
        hive_path: &Path,
        now_100ns: i64,
        backend: &mut dyn ClockHiveBackend,
    ) -> &ClockState {
        let Ok(meta) = std::fs::metadata(hive_path) else {
            return &self.cached;
        };
        let Ok(mtime) = meta.modified() else {
            return &self.cached;
        };
        if self.last_mtime == Some(mtime) {
            return &self.cached;
        }
        if let Some(parsed) = backend.load_clock_state(hive_path, now_100ns) {
            self.cached = parsed;
            self.last_mtime = Some(mtime);
        }
        &self.cached
    }

    pub fn cached(&self) -> &ClockState {
        &self.cached
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct CountingClockBackend {
        calls: usize,
        state: ClockState,
    }

    impl ClockHiveBackend for CountingClockBackend {
        fn load_clock_state(&mut self, _hive_path: &Path, _now_100ns: i64) -> Option<ClockState> {
            self.calls += 1;
            Some(self.state.clone())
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

        // Ensure payloads larger than C++'s old 4096-byte buffer parse completely without truncation.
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
    fn skips_reparse_until_hive_mtime_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hive = dir.path().join("settings.dat");
        std::fs::write(&hive, b"v1").expect("write v1");

        let mut cache = ClockHiveCache::default();
        let mut backend = CountingClockBackend {
            calls: 0,
            state: ClockState {
                timer: true,
                timer_running: true,
                duration_100ns: 3_000_000_000,
                ..ClockState::default()
            },
        };

        assert!(cache.refresh_if_modified(&hive, 1000, &mut backend).timer);
        assert_eq!(backend.calls, 1);

        // Unchanged mtime -> cache hit, backend NOT called.
        let _ = cache.refresh_if_modified(&hive, 2000, &mut backend);
        assert_eq!(backend.calls, 1);

        // Sleep briefly to advance NTFS/mtime granularity, then overwrite file.
        std::thread::sleep(std::time::Duration::from_millis(25));
        std::fs::write(&hive, b"v2").expect("write v2");
        backend.state.timer_running = false;
        assert!(!cache.refresh_if_modified(&hive, 3000, &mut backend).timer_running);
        assert_eq!(backend.calls, 2);
    }
}
