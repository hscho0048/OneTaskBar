//! Abstract file search traits (`WindowsIndex`, `FileWalker`) implemented in `otb-shell` (§3.2).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::search_text::{PreparedQuery, variants};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundFile {
    pub name: String,
    pub path: String,
    pub folder: bool,
    pub picture: bool,
}

#[inline]
pub fn is_picture_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".bmp")
}

/// Abstract Windows Search index provider (concrete ADODB/Search implementation lives in `otb-shell`).
pub trait WindowsIndex {
    fn query_indexed_paths(
        &self,
        variants: &[String],
        home_dir: &str,
        cancelled: &AtomicBool,
    ) -> Vec<FoundFile>;
}

/// Abstract user-folder walker fallback (concrete Win32 BFS lives in `otb-shell`).
pub trait FileWalker {
    fn walk_user_folders(
        &self,
        query: &PreparedQuery,
        roots: &[PathBuf],
        cancelled: &AtomicBool,
    ) -> Vec<FoundFile>;
}

/// Searches `index` first and falls back to `walker` when the index returns no hits (`SearchData.cpp:172-230`).
pub fn find_files(
    index: &dyn WindowsIndex,
    walker: &dyn FileWalker,
    raw_query: &str,
    home_dir: &str,
    roots: &[PathBuf],
    cancelled: &AtomicBool,
) -> Vec<FoundFile> {
    let query = raw_query.trim_matches(|c| c == ' ' || c == '\t');
    if query.is_empty() || query.chars().count() > 120 || cancelled.load(Ordering::Acquire) {
        return Vec::new();
    }
    let vars = variants(query);
    let indexed = index.query_indexed_paths(&vars, home_dir, cancelled);
    if cancelled.load(Ordering::Acquire) {
        return Vec::new();
    }
    if !indexed.is_empty() {
        return indexed;
    }
    let prepared = PreparedQuery::new(query);
    walker.walk_user_folders(&prepared, roots, cancelled)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeIndex(Vec<FoundFile>);
    impl WindowsIndex for FakeIndex {
        fn query_indexed_paths(
            &self,
            _variants: &[String],
            _home_dir: &str,
            _cancelled: &AtomicBool,
        ) -> Vec<FoundFile> {
            self.0.clone()
        }
    }

    struct FakeWalker(Vec<FoundFile>);
    impl FileWalker for FakeWalker {
        fn walk_user_folders(
            &self,
            query: &PreparedQuery,
            _roots: &[PathBuf],
            _cancelled: &AtomicBool,
        ) -> Vec<FoundFile> {
            self.0
                .iter()
                .filter(|f| query.matches_target(&crate::FoldedTarget::from_text(&f.name)))
                .cloned()
                .collect()
        }
    }

    #[test]
    fn find_files_prefers_index_and_falls_back_to_walker_with_cancel() {
        let cancel = AtomicBool::new(false);
        let sample = FoundFile {
            name: "photo.png".into(),
            path: "C:\\Users\\test\\Pictures\\photo.png".into(),
            folder: false,
            picture: is_picture_name("photo.png"),
        };
        assert!(sample.picture);

        let idx = FakeIndex(vec![sample.clone()]);
        let walk = FakeWalker(vec![]);
        assert_eq!(find_files(&idx, &walk, "photo", "C:\\Users\\test", &[], &cancel), vec![sample.clone()]);

        let empty_idx = FakeIndex(vec![]);
        let walk_hit = FakeWalker(vec![sample.clone()]);
        assert_eq!(find_files(&empty_idx, &walk_hit, "photo", "C:\\Users\\test", &[], &cancel), vec![sample]);

        cancel.store(true, Ordering::Release);
        assert!(find_files(&idx, &walk_hit, "photo", "C:\\Users\\test", &[], &cancel).is_empty());
    }
}
