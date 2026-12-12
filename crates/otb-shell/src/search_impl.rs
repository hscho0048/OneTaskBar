//! Win32 implementation of `otb_search::{WindowsIndex, FileWalker}` (`native/src/search/WindowsIndex.cpp`).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use otb_search::index::{FileWalker, FoundFile, WindowsIndex, is_picture_name};
use otb_search::search_text::{FoldedTarget, PreparedQuery};

const MAX_WALK_DEPTH: usize = 5;
const MAX_WALK_RESULTS: usize = 400;
const MAX_ENTRIES_VISITED: usize = 10_000;
const MAX_WALK_DURATION: Duration = Duration::from_millis(500);

const SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    ".vs",
    "__pycache__",
    "target",
    "appdata",
    "$recycle.bin",
];

/// Breadth-first folder walker implementing `otb_search::FileWalker` (`WindowsIndex.cpp`).
#[derive(Debug, Default)]
pub struct Win32FileWalker;

impl FileWalker for Win32FileWalker {
    fn walk_user_folders(
        &self,
        query: &PreparedQuery,
        roots: &[PathBuf],
        cancelled: &AtomicBool,
    ) -> Vec<FoundFile> {
        let mut results = Vec::new();
        let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
        let mut visited = 0usize;
        let deadline = Instant::now() + MAX_WALK_DURATION;
        for root in roots {
            if std::fs::symlink_metadata(root)
                .ok()
                .is_some_and(|m| m.is_dir() && !m.file_type().is_symlink())
            {
                queue.push_back((root.clone(), 0));
            }
        }

        while let Some((dir, depth)) = queue.pop_front() {
            if cancelled.load(Ordering::Relaxed)
                || results.len() >= MAX_WALK_RESULTS
                || visited >= MAX_ENTRIES_VISITED
                || Instant::now() >= deadline
            {
                break;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                visited += 1;
                if cancelled.load(Ordering::Relaxed)
                    || results.len() >= MAX_WALK_RESULTS
                    || visited >= MAX_ENTRIES_VISITED
                    || Instant::now() >= deadline
                {
                    break;
                }
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_symlink() {
                    continue;
                }
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                let is_dir = ft.is_dir();
                let target = FoldedTarget::from_text(&name);
                if query.matches_target(&target) {
                    let full_str = path.to_string_lossy().into_owned();
                    let picture = !is_dir && is_picture_name(&full_str);
                    results.push(FoundFile {
                        name: name.clone(),
                        path: full_str,
                        folder: is_dir,
                        picture,
                    });
                }
                if is_dir
                    && depth < MAX_WALK_DEPTH
                    && !name.starts_with('.')
                    && !SKIP_DIRS.iter().any(|s| name.eq_ignore_ascii_case(s))
                {
                    queue.push_back((path, depth + 1));
                }
            }
        }

        results
    }
}

/// Windows Search index adapter (`WindowsIndex.cpp`); delegates to [`Win32FileWalker`] fallback via
/// `otb_search::find_files` when no live ADODB index results are returned.
#[derive(Debug, Default)]
pub struct Win32WindowsIndex;

impl WindowsIndex for Win32WindowsIndex {
    fn query_indexed_paths(
        &self,
        _variants: &[String],
        _home_dir: &str,
        _cancelled: &AtomicBool,
    ) -> Vec<FoundFile> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bfs_walker_respects_skip_dirs_and_matches_pictures() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("vacation_photo.png"), b"png").expect("write photo");
        let ignored = dir.path().join("node_modules");
        std::fs::create_dir_all(&ignored).expect("ignored");
        std::fs::write(ignored.join("vacation_cached.png"), b"png").expect("write ignored");

        let index = Win32WindowsIndex;
        let walker = Win32FileWalker;
        let home = dir.path().to_string_lossy().into_owned();
        let found = otb_search::find_files(
            &index,
            &walker,
            "vacation",
            &home,
            &[dir.path().to_path_buf()],
            &AtomicBool::new(false),
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "vacation_photo.png");
        assert!(found[0].picture);
        assert!(!found[0].folder);
    }
}
