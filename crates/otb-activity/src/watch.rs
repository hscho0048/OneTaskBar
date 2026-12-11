//! The Clock app's timer and stopwatch and a running screen recording, watched on a thread of their own
//! (`native/src/activity/Activities.cpp` `Watching`): folder change notices wake it; the Clock's hive is written back
//! late, so a notice from its folder brings two more reads (2 s and 6 s on); a running recording is looked at every
//! second. Nothing else wakes it (C++ also read the hive every 2 or 6 s at all times). The owner runs it only while
//! something shows it. What it finds is handed over with a wake.
//!
//! A recording is a video file in a recorder's folder that something still holds open for writing.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use windows::Win32::Foundation::{CloseHandle, ERROR_SHARING_VIOLATION, GetLastError, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
    FILE_NOTIFY_CHANGE_SIZE, FILE_SHARE_DELETE, FILE_SHARE_READ, FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
    OPEN_EXISTING,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects};
use windows::core::HSTRING;

use crate::clock_app::{ClockHiveCache, ClockState, Win32ClockHiveBackend};
use crate::recordings::{ActivityItem, ActivityKind};

/// What the watcher found last.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    /// The file being recorded and when it was made (100 ns since 1601), if any.
    pub recording: Option<(String, i64)>,
    pub clock: ClockState,
}

/// 100 ns ticks since 1601 now.
pub fn now_100ns() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| (d.as_nanos() / 100) as i64 + 116_444_736_000_000_000)
}

/// The activities in `found` at `now` (`activity::List`, the island's part): the recording, a timer with time
/// left, a stopwatch; times measured from the Clock's own start marks.
pub fn items(found: &Found, now: i64) -> Vec<ActivityItem> {
    let since = |at: i64| (now - at) as f64 / 1e7;
    let mut list = Vec::new();
    if let Some((file, started)) = &found.recording {
        list.push(ActivityItem { kind: ActivityKind::Recording, running: true, seconds: since(*started).max(0.0), file: file.clone(), ..ActivityItem::default() });
    }
    let c = &found.clock;
    let left = (if c.remaining_100ns > 0 { c.remaining_100ns } else { c.duration_100ns }) as f64 / 1e7;
    let left = if c.timer_running { left - since(c.timer_start_100ns) } else { left };
    if c.timer && left > 0.0 {
        list.push(ActivityItem { kind: ActivityKind::Timer, running: c.timer_running, seconds: left, total: c.duration_100ns as f64 / 1e7, ..ActivityItem::default() });
    }
    if c.watch {
        let elapsed = c.elapsed_100ns as f64 / 1e7 + if c.watch_running { since(c.watch_start_100ns) } else { 0.0 };
        list.push(ActivityItem { kind: ActivityKind::Stopwatch, running: c.watch_running, seconds: elapsed.max(0.0), ..ActivityItem::default() });
    }
    list
}

/// The Clock app's settings hive (`clock_app::File`); none for an isolated data folder unless named.
pub fn clock_file() -> Option<PathBuf> {
    if let Some(named) = std::env::var_os("ONETASKBAR_CLOCK_FILE") {
        return Some(PathBuf::from(named));
    }
    if std::env::var_os("ONETASKBAR_DATA_FOLDER").is_some() {
        return None;
    }
    std::env::var_os("LOCALAPPDATA").map(|local| PathBuf::from(local).join(r"Packages\Microsoft.WindowsAlarms_8wekyb3d8bbwe\Settings\settings.dat"))
}

/// A folder recorders write to: its path, whether its subfolders count, a part under it, whether names are dated.
#[derive(Debug, Clone, PartialEq)]
pub struct Folder {
    pub path: PathBuf,
    pub subtree: bool,
    pub inner: &'static str,
    pub dated: bool,
    pub deeper: u32,
}

/// Where recordings are made (`Folders`): Game Bar's captures, the Snipping Tool's, Videos (dated names only).
/// ponytail: ShareX's own folder (its config's custom path) is not looked for yet.
pub fn folders() -> Vec<Folder> {
    if let Some(named) = std::env::var_os("ONETASKBAR_RECORDINGS_FOLDER") {
        return vec![Folder { path: PathBuf::from(named), subtree: false, inner: "", dated: false, deeper: 0 }];
    }
    let mut list = Vec::new();
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let videos = PathBuf::from(profile).join("Videos");
        list.push(Folder { path: videos.join("Captures"), subtree: false, inner: "", dated: false, deeper: 0 });
        list.push(Folder { path: videos.join("Screen Recordings"), subtree: false, inner: "", dated: false, deeper: 0 });
        list.push(Folder { path: videos, subtree: false, inner: "", dated: true, deeper: 0 });
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let sketch = PathBuf::from(local).join(r"Packages\Microsoft.ScreenSketch_8wekyb3d8bbwe\TempState");
        list.push(Folder { path: sketch, subtree: true, inner: "Recordings", dated: false, deeper: 0 });
    }
    list
}

fn is_video(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".mp4", ".mkv", ".mov", ".webm", ".flv"].iter().any(|e| lower.ends_with(e))
}

/// "2026-12-11 14-03-22.mp4": a recorder's dated name (`Dated`).
pub fn is_dated(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() > 19 && b[0].is_ascii_digit() && b[3].is_ascii_digit() && b[4] == b'-' && b[7] == b'-' && b[13] == b'-' && b[16] == b'-'
}

/// Open for writing by someone else: a read that does not share writing is refused (`Held`).
fn held(path: &Path) -> bool {
    // SAFETY: opens and closes a handle of our own; only the failure's reason is looked at.
    unsafe {
        match CreateFileW(&HSTRING::from(path), FILE_GENERIC_READ.0, FILE_SHARE_READ | FILE_SHARE_DELETE, None, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, None) {
            Ok(file) => {
                let _ = CloseHandle(file);
                false
            }
            Err(_) => GetLastError() == ERROR_SHARING_VIOLATION,
        }
    }
}

fn look(path: &Path, dated: bool, deeper: u32, now: i64, newest: &mut Option<(String, i64)>) {
    let Ok(entries) = std::fs::read_dir(path) else { return };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        if meta.is_dir() {
            if deeper > 0 {
                look(&entry.path(), dated, deeper - 1, now, newest);
            }
            continue;
        }
        if !is_video(&name) || (dated && !is_dated(&name)) {
            continue;
        }
        let created = meta.created().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| (d.as_nanos() / 100) as i64 + 116_444_736_000_000_000);
        // Old files are never a running recording; skipping them spares the open.
        if (now - created) as f64 / 1e7 > 24.0 * 3600.0 || newest.as_ref().is_some_and(|n| created < n.1) {
            continue;
        }
        if held(&entry.path()) {
            *newest = Some((entry.path().to_string_lossy().into_owned(), created));
        }
    }
}

/// The newest video still being written in `folders` (`Scan`).
/// Stops a Game Bar recording with `send` (its Win+Alt+R, which turns recording on as well as off): only when
/// `file` is a Game Bar capture still being written at this moment, checked here and now; afterwards it watches 2 s
/// for the file to be let go and only logs if it is not (a second key would start a new recording). True when sent.
pub fn stop_game_bar_recording(file: &str, send: impl FnOnce()) -> bool {
    if !file.to_lowercase().contains("\\captures\\") || !held(Path::new(file)) {
        return false;
    }
    send();
    let path = PathBuf::from(file);
    let _ = std::thread::Builder::new().name("otb-recording-stop".into()).spawn(move || {
        for _ in 0..10 {
            std::thread::sleep(std::time::Duration::from_millis(200));
            if !held(&path) {
                return;
            }
        }
        tracing::warn!("the recording is still written 2 s after the stop key; not sent again");
    });
    true
}

pub fn scan(folders: &[Folder], now: i64) -> Option<(String, i64)> {
    let mut newest = None;
    for folder in folders {
        let path = if folder.inner.is_empty() { folder.path.clone() } else { folder.path.join(folder.inner) };
        look(&path, folder.dated, folder.deeper, now, &mut newest);
    }
    newest
}

/// How often watcher threads woke (measurements: none at rest).
pub static WAKES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The watcher thread; stops on drop.
pub struct ActivityWatcher {
    found: Arc<Mutex<Found>>,
    stop: HANDLE,
    worker: Option<std::thread::JoinHandle<()>>,
}

// SAFETY: the stop event is a kernel handle, usable from any thread.
unsafe impl Send for ActivityWatcher {}

impl ActivityWatcher {
    /// Starts watching; `changed` runs on the watcher's thread after each change (post to a window).
    pub fn start(changed: Arc<dyn Fn() + Send + Sync>) -> Option<Self> {
        // SAFETY: a manual-reset event owned by this value, closed in `Drop`.
        let stop = unsafe { CreateEventW(None, true, false, None) }.ok()?;
        let found = Arc::new(Mutex::new(Found::default()));
        let (out, stop_raw) = (Arc::clone(&found), stop.0 as isize);
        let worker = std::thread::Builder::new().name("otb-activity".into()).spawn(move || watching(HANDLE(stop_raw as *mut _), &out, &*changed)).ok();
        Some(Self { found, stop, worker })
    }

    pub fn found(&self) -> Found {
        self.found.lock().clone()
    }
}

impl Drop for ActivityWatcher {
    fn drop(&mut self) {
        // SAFETY: wakes and ends the thread, then closes the event it waited on.
        unsafe {
            let _ = SetEvent(self.stop);
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
            let _ = CloseHandle(self.stop);
        }
    }
}

fn watching(stop: HANDLE, out: &Mutex<Found>, changed: &(dyn Fn() + Send + Sync)) {
    let folders = folders();
    let clock = clock_file();
    let names = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE;
    let mut handles = vec![stop];
    for folder in &folders {
        // SAFETY: a change notice on a folder; closed at the end.
        if let Ok(change) = unsafe { FindFirstChangeNotificationW(&HSTRING::from(folder.path.as_path()), folder.subtree, names) } {
            handles.push(change);
        }
    }
    let clock_handle = clock.as_ref().and_then(|file| file.parent()).and_then(|parent| {
        // SAFETY: a change notice on the Clock's settings folder; closed at the end.
        unsafe { FindFirstChangeNotificationW(&HSTRING::from(parent), false, FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE) }.ok()
    });
    let clock_index = clock_handle.map(|h| {
        handles.push(h);
        handles.len() - 1
    });
    let mut hive = ClockHiveCache::default();
    let mut backend = Win32ClockHiveBackend;
    let mut last = Found::default();
    let mut first = true;
    // The Clock writes its hive back late: after a notice from its folder, two more reads (2 s and 6 s on). No
    // standing period: at rest with nothing recording the thread sleeps until a folder changes.
    let mut rechecks: Vec<std::time::Instant> = Vec::new();
    loop {
        let soonest = rechecks.iter().min().map(|at| at.saturating_duration_since(std::time::Instant::now()).as_millis() as u32);
        let wait = match (last.recording.is_some(), soonest) {
            (true, Some(ms)) => ms.min(1000),
            (true, None) => 1000,
            (false, Some(ms)) => ms,
            (false, None) => INFINITE,
        };
        // SAFETY: waits on handles owned by this thread (and the stop event, alive until joined).
        let result = if first { WAIT_TIMEOUT } else { unsafe { WaitForMultipleObjects(&handles, false, wait) } };
        if result == WAIT_OBJECT_0 || result.0 >= WAIT_OBJECT_0.0 + handles.len() as u32 && result != WAIT_TIMEOUT {
            break;
        }
        let fired = result.0.checked_sub(WAIT_OBJECT_0.0).map(|i| i as usize).filter(|i| *i > 0 && *i < handles.len());
        if let Some(i) = fired {
            // SAFETY: re-arms the notice that fired.
            let _ = unsafe { FindNextChangeNotification(handles[i]) };
        }
        WAKES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let now = now_100ns();
        let mut next = last.clone();
        let instant = std::time::Instant::now();
        if fired.is_some() && fired == clock_index {
            rechecks = vec![instant + Duration::from_secs(2), instant + Duration::from_secs(6)];
        }
        rechecks.retain(|at| *at > instant);
        if first || fired.is_some_and(|i| Some(i) != clock_index) || (result == WAIT_TIMEOUT && last.recording.is_some()) {
            // A recorder writes several times a second: at most two looks a second.
            if fired.is_some() {
                std::thread::sleep(Duration::from_millis(500));
            }
            next.recording = scan(&folders, now);
        }
        if let Some(file) = &clock {
            next.clock = hive.refresh_if_modified(file, now, &mut backend).clone();
        }
        first = false;
        if next != last {
            *out.lock() = next.clone();
            last = next;
            changed();
        }
    }
    for handle in handles.into_iter().skip(1) {
        // SAFETY: closes the change notices made above.
        let _ = unsafe { FindCloseChangeNotification(handle) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stop_key_is_sent_only_for_a_capture_still_being_written() {
        let mut sent = 0;
        assert!(!stop_game_bar_recording("C:\\Videos\\clip.mp4", || sent += 1), "not a Game Bar capture");
        let gone = std::env::temp_dir().join("otb-stop-test").join("Captures").join("gone.mp4");
        assert!(!stop_game_bar_recording(&gone.to_string_lossy(), || sent += 1), "a capture no longer written");
        assert_eq!(sent, 0, "the toggle is never sent then");
    }

    #[test]
    fn a_timer_counts_down_from_its_start_and_a_stopwatch_up() {
        let now = 1_000_000_000_000i64;
        let found = Found {
            recording: Some(("C:\\v\\rec.mp4".into(), now - 90 * 10_000_000)),
            clock: ClockState {
                timer: true,
                timer_running: true,
                duration_100ns: 300 * 10_000_000,
                remaining_100ns: 300 * 10_000_000,
                timer_start_100ns: now - 60 * 10_000_000,
                watch: true,
                watch_running: false,
                elapsed_100ns: 42 * 10_000_000,
                watch_start_100ns: 0,
            },
        };
        let list = items(&found, now);
        let kinds: Vec<_> = list.iter().map(|i| (i.kind, i.seconds.round() as i64)).collect();
        assert_eq!(kinds, [(ActivityKind::Recording, 90), (ActivityKind::Timer, 240), (ActivityKind::Stopwatch, 42)]);
        // A timer that ran out is gone.
        let over = Found { clock: ClockState { timer_start_100ns: now - 400 * 10_000_000, ..found.clock.clone() }, recording: None };
        assert!(items(&over, now).iter().all(|i| i.kind != ActivityKind::Timer));
        assert!(is_dated("2026-12-11 14-03-22.mp4") && !is_dated("clip.mp4"));
    }

    #[test]
    fn a_video_held_open_for_writing_is_a_recording() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("2026-12-11 14-03-22.mp4");
        std::fs::write(&file, b"x").expect("write");
        let folders = vec![Folder { path: dir.path().to_path_buf(), subtree: false, inner: "", dated: true, deeper: 0 }];
        assert_eq!(scan(&folders, now_100ns()), None, "closed: not recording");
        // A writer that shares only reading: as a recorder holds its file.
        use std::os::windows::fs::OpenOptionsExt;
        let writer = std::fs::OpenOptions::new().write(true).share_mode(1).open(&file).expect("open");
        assert_eq!(scan(&folders, now_100ns()).map(|r| r.0), Some(file.to_string_lossy().into_owned()));
        drop(writer);
    }
}
