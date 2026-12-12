//! OS system services, event+debounce monitors, security helpers, and read-only SQLite snapshots.

pub mod bluetooth;
pub mod power_mode;
pub mod app_catalog;
pub mod audio;
pub mod brightness;
pub mod ddc;
pub mod buds_watcher;
pub mod dnd;
pub mod pinned_tray;
pub mod pinned_tray_uia;
pub mod software_update;
pub mod sound_file;
pub mod sqlite_snapshot;
pub mod tray_pixels;
pub mod weather;
pub mod wifi;

pub use audio::{
    AudioBackend, AudioCommand, AudioEndpointInfo, AudioService, AudioState, FakeAudioBackend,
    Win32AudioBackend,
};
pub use brightness::{
    BrightnessBackend, BrightnessCommand, BrightnessService, BrightnessState, FakeBrightnessBackend,
    WmiBrightnessBackend,
};
pub use buds_watcher::{
    BUDS_SETTLE_DELAY, BudsConnectionDebouncer, BudsConnectionNotice, buds_model_name,
    is_buds_name, validate_dev_broadcast_handle_len,
};
pub use dnd::{
    DndBackend, DndCommand, DndService, DndState, FakeDndBackend, NullWin32DndBackend, QuietHoursDndBackend,
    PRIORITY_ONLY_PROFILE, evaluate_quiet_hours_profiles,
};
pub use pinned_tray_uia::{PINNED_TRAY_CHANGED, PinnedTrayCounters, PinnedTrayItem, PinnedTraySource};
pub use pinned_tray::{
    DEFAULT_DEBOUNCE, FALLBACK_REFRESH, TrayMonitor, is_overflow_chevron, is_pinned_tray_peer,
};
pub use software_update::{
    ALLOWED_DOWNLOAD_PREFIX, InstallerLauncher, MAX_SETUP_BYTES, REDIRECT_POLICY, SemVerRelease,
    UpdateOffer, UpdateVerifyError, verify_and_launch_held,
};
pub use sound_file::{SoundPlayer, WaveSoundPlayer, is_valid_sound_path, play_chosen_sound, play_setting_sound};
pub use sqlite_snapshot::{
    DEFAULT_MAX_SNAPSHOT_BYTES, SqliteRow, SqliteSnapshot, SqliteSnapshotError, WinsqliteLib,
};
pub use tray_pixels::{FrameCapture, PixelFrame, TrayIconImage};
pub use wifi::{
    FakeWifiBackend, WifiAuthKind, WifiBackend, WifiCommand, WifiConnectRequest, WifiNetwork,
    WifiProfileError, WifiService, WifiState, Win32WifiBackend, build_wlan_profile_xml,
};
