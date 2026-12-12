//! 7-module decomposition of `native/src/custom/LiveSources.cpp` (§3.2, Phase 2-F).

pub mod claude;
pub mod coordinator;
pub mod discord;
pub mod downloads;
pub mod focus_transient;
pub mod privacy_calls;
pub mod taskbar_alerts;

pub use claude::ClaudeMonitor;
pub use coordinator::{LiveCommand, LiveSnapshot, LiveSourcesService, LiveSourcesSnapshotDriver};
pub use discord::{DiscordAction, DiscordCallStatus};
pub use downloads::{BrowserDownloadEntry, ExplorerOperationKind, SteamDownloadEntry};
pub use focus_transient::{FocusSessionState, QuietState};
pub use privacy_calls::{CaptureUse, build_privacy_and_call_items};
pub use taskbar_alerts::{TaskbarButtonInfo, detect_taskbar_alert};
