//! Pure-Rust Layer 0 search primitives: 2-beolsik Hangul/English folding, pre-folded app catalog,
//! search history, linear URL classifier, settings search specs, and abstract OS index/walker traits.

pub mod catalog;
pub mod history;
pub mod index;
pub mod search_text;
pub mod settings_catalog;
pub mod url;

pub use catalog::{Catalog, CatalogApp, MAX_APP_MATCHES, RecentAppUse};
pub use history::{MAX_HISTORY_ITEMS, MAX_QUERY_CHARS, SearchHistory};
pub use index::{FileWalker, FoundFile, WindowsIndex, find_files, is_picture_name};
pub use search_text::{
    FoldedTarget, PreparedQuery, aliases, fold, from_english_layout, initials, matches,
    to_english_layout, variants,
};
pub use settings_catalog::{SEARCH_SETTINGS, SearchSettingAction, SearchSettingSpec, match_settings};
pub use url::{looks_like_site, web_address};
