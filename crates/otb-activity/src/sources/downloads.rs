//! Browser downloads via immutable SQLite snapshots (`otb_system::SqliteSnapshot`, §6.2 #14),
//! Steam `.acf` manifests, and Explorer `OperationStatusWindow` (`LiveSources.cpp:300-532`).

use std::path::Path;
use std::time::{Duration, SystemTime};

use otb_system::{DEFAULT_MAX_SNAPSHOT_BYTES, SqliteSnapshot};

/// Maximum age for an interrupted/paused (`state == 2`) Chromium download file (`LiveSources.cpp:350`).
pub const INTERRUPTED_DOWNLOAD_FRESHNESS: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserDownloadEntry {
    pub name: String,
    pub path: String,
    pub browser_exe: String,
    pub received_bytes: i64,
    pub total_bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamDownloadEntry {
    pub app_id: String,
    pub name: String,
    pub done_bytes: i64,
    pub total_bytes: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplorerOperationKind {
    Copy = 0,
    Move = 1,
    Delete = 2,
}

/// Checks if a file's modified time is within `max_age` of `now` (`LiveSources.cpp:343-351`).
pub fn is_recently_modified(path: &Path, now: SystemTime, max_age: Duration) -> Option<i64> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let age = now.duration_since(modified).unwrap_or(Duration::ZERO);
    if age > max_age {
        return None;
    }
    Some(meta.len() as i64)
}

/// Reads active browser downloads (`state = 0` or recently updated `state = 2`) from a Chromium/Whale/Edge
/// `History` DB via [`SqliteSnapshot::open_readonly`] (§6.2 #14: snapshot copy to TempDir, read-only open,
/// gracefully returning `Vec::new()` so failed/locked cycles skip cleanly).
pub fn read_browser_downloads_snapshot(
    history_db: &Path,
    browser_exe: &str,
) -> Vec<BrowserDownloadEntry> {
    let Ok(snap) = SqliteSnapshot::open_readonly(history_db, DEFAULT_MAX_SNAPSHOT_BYTES) else {
        return Vec::new();
    };
    let rows = snap.query_rows(
        "SELECT current_path, target_path, total_bytes, received_bytes, state FROM downloads WHERE state=0 OR state=2 ORDER BY start_time DESC LIMIT 8",
        |r| (r.text(0), r.text(1), r.i64(2), r.i64(3), r.i64(4)),
    );
    let Ok(rows) = rows else {
        return Vec::new();
    };

    let now = SystemTime::now();
    let mut out = Vec::new();
    for (current_path, target_path, total_bytes, db_received, state) in rows {
        if current_path.is_empty() {
            continue;
        }
        let disk_path = Path::new(&current_path);
        let received = if state == 2 {
            // Interrupted download counts ONLY while its file was written within the last 20 seconds!
            match is_recently_modified(disk_path, now, INTERRUPTED_DOWNLOAD_FRESHNESS) {
                Some(len) => len,
                None => continue,
            }
        } else {
            std::fs::metadata(disk_path)
                .map(|m| m.len() as i64)
                .unwrap_or(db_received)
        };
        let display = if target_path.is_empty() {
            current_path.as_str()
        } else {
            target_path.as_str()
        };
        let name = display.rsplit(['\\', '/']).next().unwrap_or(display).to_owned();
        out.push(BrowserDownloadEntry {
            name,
            path: current_path,
            browser_exe: browser_exe.to_owned(),
            received_bytes: received.max(0),
            total_bytes: total_bytes.max(0),
        });
    }
    out
}

/// Parses a Steam `appmanifest_<id>.acf` KeyValues file (`LiveSources.cpp:402-466`).
pub fn parse_steam_acf(text: &str) -> Option<SteamDownloadEntry> {
    fn kv(text: &str, key: &str) -> Option<String> {
        let needle = format!("\"{key}\"");
        let at = text.find(&needle)?;
        let rest = &text[at + needle.len()..];
        let q1 = rest.find('"')? + 1;
        let q2 = rest[q1..].find('"')?;
        Some(rest[q1..q1 + q2].to_owned())
    }
    let app_id = kv(text, "appid")?;
    let name = kv(text, "name")?;
    let total_bytes = kv(text, "BytesToDownload")?.parse::<i64>().ok()?;
    let done_bytes = kv(text, "BytesDownloaded")?.parse::<i64>().ok()?;
    if total_bytes <= 0 || done_bytes >= total_bytes {
        return None;
    }
    Some(SteamDownloadEntry {
        app_id,
        name,
        done_bytes,
        total_bytes,
    })
}

/// Classifies Explorer `OperationStatusWindow` copy/move/delete title/text (`LiveSources.cpp:523-530`).
pub fn classify_explorer_operation(text: &str) -> Option<ExplorerOperationKind> {
    let lower = text.to_lowercase();
    if lower.contains("삭제") || lower.contains("delet") || lower.contains("휴지통") || lower.contains("recycl") {
        Some(ExplorerOperationKind::Delete)
    } else if lower.contains("이동") || lower.contains("moving") {
        Some(ExplorerOperationKind::Move)
    } else if lower.contains("복사") || lower.contains("copying") {
        Some(ExplorerOperationKind::Copy)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steam_acf_skips_missing_sqlite_and_enforces_20s_freshness_filter() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(read_browser_downloads_snapshot(&dir.path().join("History"), "chrome.exe").is_empty());

        let part = dir.path().join("part.crdownload");
        std::fs::write(&part, b"1234").expect("write part");
        let now = SystemTime::now();
        assert_eq!(is_recently_modified(&part, now, INTERRUPTED_DOWNLOAD_FRESHNESS), Some(4));
        // Future clock 25s later treats stale interrupted file as expired.
        assert!(is_recently_modified(&part, now + Duration::from_secs(25), INTERRUPTED_DOWNLOAD_FRESHNESS).is_none());

        let acf = r#""AppState" { "appid" "730" "name" "DemoGame" "BytesToDownload" "1000" "BytesDownloaded" "250" }"#;
        let parsed = parse_steam_acf(acf).expect("steam download");
        assert_eq!(parsed.app_id, "730");
        assert_eq!(parsed.done_bytes, 250);
        assert_eq!(classify_explorer_operation("파일 복사 중"), Some(ExplorerOperationKind::Copy));
    }
}
