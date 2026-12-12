//! Live activities, Windows Clock hive parser with mtime caching, and 7-module LiveSources coordinator.

pub mod clock_app;
pub mod recordings;
pub mod sources;
pub mod watch;

pub use clock_app::{
    COMPOSITE_INT32, COMPOSITE_INT64, COMPOSITE_UINT32, ClockHiveBackend, ClockHiveCache,
    ClockState, REG_COMPOSITE_TYPE, RawClockRecords, Win32ClockHiveBackend,
    encode_composite_numbers, evaluate_clock_records, parse_composite_numbers,
};
pub use recordings::{ActivityItem, ActivityKind, format_activity_clock};
pub use sources::{
    BrowserDownloadEntry, CaptureUse, ClaudeMonitor, DiscordAction, DiscordCallStatus,
    ExplorerOperationKind, FocusSessionState, LiveCommand, LiveSnapshot, LiveSourcesService,
    LiveSourcesSnapshotDriver, QuietState, SteamDownloadEntry, TaskbarButtonInfo,
    build_privacy_and_call_items, detect_taskbar_alert,
};
