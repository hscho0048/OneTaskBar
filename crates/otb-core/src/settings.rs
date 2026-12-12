use std::collections::BTreeMap;

#[cfg(test)]
use serde::Serialize;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

fn de_bool_true<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(true))
}

fn de_bool_false<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(false))
}

fn de_i32_with<'de, D: Deserializer<'de>>(
    deserializer: D,
    default: i32,
) -> Result<i32, D::Error> {
    match Option::<f64>::deserialize(deserializer)? {
        Some(v) if v.is_finite() => Ok(v as i32),
        _ => Ok(default),
    }
}

macro_rules! i32_helpers {
    ($($fn_de:ident, $fn_def:ident => $val:expr;)*) => {
        $(
            fn $fn_de<'de, D: Deserializer<'de>>(d: D) -> Result<i32, D::Error> {
                de_i32_with(d, $val)
            }
            #[allow(dead_code)]
            fn $fn_def() -> i32 {
                $val
            }
        )*
    };
}

i32_helpers! {
    de_i32_0,    def_i32_0    => 0;
    de_i32_1,    def_i32_1    => 1;
    de_i32_3,    def_i32_3    => 3;
    de_i32_4,    def_i32_4    => 4;
    de_i32_5,    def_i32_5    => 5;
    de_i32_12,   def_i32_12   => 12;
    de_i32_16,   def_i32_16   => 16;
    de_i32_85,   def_i32_85   => 85;
    de_i32_100,  def_i32_100  => 100;
    de_i32_1000, def_i32_1000 => 1000;
}

fn de_f64_with<'de, D: Deserializer<'de>>(
    deserializer: D,
    default: f64,
) -> Result<f64, D::Error> {
    match Option::<f64>::deserialize(deserializer)? {
        Some(v) if v.is_finite() => Ok(v),
        _ => Ok(default),
    }
}

fn de_f64_100<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    de_f64_with(d, 100.0)
}
fn de_f64_220<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    de_f64_with(d, 220.0)
}
fn de_f64_30<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    de_f64_with(d, 30.0)
}

fn default_true() -> bool {
    true
}
fn default_100() -> f64 {
    100.0
}
fn default_220() -> f64 {
    220.0
}
fn default_30() -> f64 {
    30.0
}

/// Complete read-only typed schema for `settings.json`, matching C# `PreferenceData` and C++ `Style` / `SettingsPages`.
///
/// Unregistered keys (including legacy `FluidSpeedPercent`) are preserved losslessly in `extra`.
///
/// **Write rule**: Production code must never serialize `Settings` back to disk directly (which would materialize
/// defaults or drop explicit JSON `null` distinctions). All writes to `settings.json` must go through
/// `otb_storage::DataStore::edit_settings_map` (and its typed wrappers).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[cfg_attr(test, derive(Serialize))]
pub struct Settings {
    #[serde(rename = "UIVersion", default = "def_i32_85", deserialize_with = "de_i32_85")]
    pub ui_version: i32,
    #[serde(rename = "DexDesktop", default, deserialize_with = "de_bool_false")]
    pub dex_desktop: bool,
    #[serde(rename = "DockEdge", default = "def_i32_3", deserialize_with = "de_i32_3")]
    pub dock_edge: i32,
    #[serde(rename = "TopStatusBar", default, deserialize_with = "de_bool_false")]
    pub top_status_bar: bool,
    #[serde(rename = "DynamicIsland", default, deserialize_with = "de_bool_false")]
    pub dynamic_island: bool,
    #[serde(rename = "SquircleIsland", default, deserialize_with = "de_bool_false")]
    pub squircle_island: bool,
    #[serde(rename = "FullscreenBand", default = "default_true", deserialize_with = "de_bool_true")]
    pub fullscreen_band: bool,
    #[serde(rename = "DockMonitor", default)]
    pub dock_monitor: Option<String>,
    #[serde(rename = "Animations", default = "default_true", deserialize_with = "de_bool_true")]
    pub animations: bool,
    #[serde(rename = "SliderValueNumbers", default, deserialize_with = "de_bool_false")]
    pub slider_value_numbers: bool,
    #[serde(rename = "DesktopPowerWatts", default, deserialize_with = "de_i32_0")]
    pub desktop_power_watts: i32,
    #[serde(rename = "FluidMotion", default, deserialize_with = "de_i32_0")]
    pub fluid_motion: i32,
    #[serde(rename = "FluidMotionSpeed", default = "default_100", deserialize_with = "de_f64_100")]
    pub fluid_motion_speed: f64,
    #[serde(rename = "DockSpacing", default = "def_i32_12", deserialize_with = "de_i32_12")]
    pub dock_spacing: i32,
    #[serde(rename = "DockEdgeGap", default = "def_i32_12", deserialize_with = "de_i32_12")]
    pub dock_edge_gap: i32,
    #[serde(rename = "DockStartGap", default = "def_i32_12", deserialize_with = "de_i32_12")]
    pub dock_start_gap: i32,
    #[serde(rename = "UITheme", default, deserialize_with = "de_i32_0")]
    pub ui_theme: i32,
    #[serde(rename = "SeparateDockTheme", default, deserialize_with = "de_bool_false")]
    pub separate_dock_theme: bool,
    #[serde(rename = "DockTheme", default, deserialize_with = "de_i32_0")]
    pub dock_theme: i32,
    #[serde(rename = "LightEffects", default, deserialize_with = "de_bool_false")]
    pub light_effects: bool,
    #[serde(rename = "Limit60Hz", default, deserialize_with = "de_bool_false")]
    pub limit_60hz: bool,
    #[serde(rename = "Blur", default = "default_true", deserialize_with = "de_bool_true")]
    pub blur: bool,
    #[serde(rename = "LiquidGlass", default, deserialize_with = "de_bool_false")]
    pub liquid_glass: bool,
    #[serde(rename = "LiquidRefraction", default, deserialize_with = "de_bool_false")]
    pub liquid_refraction: bool,
    #[serde(rename = "DockScalePercent", default = "default_100", deserialize_with = "de_f64_100")]
    pub dock_scale_percent: f64,
    #[serde(rename = "Language", default)]
    pub language: Option<String>,

    #[serde(rename = "Hover", default = "default_true", deserialize_with = "de_bool_true")]
    pub hover: bool,
    #[serde(rename = "RunningDots", default = "default_true", deserialize_with = "de_bool_true")]
    pub running_dots: bool,
    #[serde(rename = "Seconds", default = "default_true", deserialize_with = "de_bool_true")]
    pub seconds: bool,
    #[serde(rename = "NotificationBadge", default = "default_true", deserialize_with = "de_bool_true")]
    pub notification_badge: bool,
    #[serde(rename = "ChargeAnimation", default = "default_true", deserialize_with = "de_bool_true")]
    pub charge_animation: bool,
    #[serde(rename = "ChargeTransitionMs", default = "def_i32_1000", deserialize_with = "de_i32_1000")]
    pub charge_transition_ms: i32,
    #[serde(rename = "DockWindowDrop", default = "default_true", deserialize_with = "de_bool_true")]
    pub dock_window_drop: bool,
    #[serde(rename = "DuoStatusIcon", default, deserialize_with = "de_bool_false")]
    pub duo_status_icon: bool,
    #[serde(rename = "DockSearchButton", default = "default_true", deserialize_with = "de_bool_true")]
    pub dock_search_button: bool,
    #[serde(rename = "DockDesktopsButton", default = "default_true", deserialize_with = "de_bool_true")]
    pub dock_desktops_button: bool,
    #[serde(rename = "MaximizedBehindDock", default, deserialize_with = "de_bool_false")]
    pub maximized_behind_dock: bool,
    #[serde(rename = "NativeStartButton", default, deserialize_with = "de_bool_false")]
    pub native_start_button: bool,
    #[serde(rename = "NativeStartKey", default = "default_true", deserialize_with = "de_bool_true")]
    pub native_start_key: bool,
    #[serde(rename = "NativeSearch", default, deserialize_with = "de_bool_false")]
    pub native_search: bool,
    #[serde(rename = "NativeAltTab", default, deserialize_with = "de_bool_false")]
    pub native_alt_tab: bool,
    #[serde(rename = "NativeNotifications", default, deserialize_with = "de_bool_false")]
    pub native_notifications: bool,
    #[serde(rename = "NativeQuickSettings", default, deserialize_with = "de_bool_false")]
    pub native_quick_settings: bool,
    #[serde(rename = "NativeTaskView", default, deserialize_with = "de_bool_false")]
    pub native_task_view: bool,
    #[serde(rename = "NativeTrayOverflow", default, deserialize_with = "de_bool_false")]
    pub native_tray_overflow: bool,
    #[serde(rename = "SecondaryDockOpenWindowsOnly", default, deserialize_with = "de_bool_false")]
    pub secondary_dock_open_windows_only: bool,
    #[serde(rename = "DockClockMode", default, deserialize_with = "de_i32_0")]
    pub dock_clock_mode: i32,
    #[serde(rename = "DockAppsLeft", default, deserialize_with = "de_bool_false")]
    pub dock_apps_left: bool,
    #[serde(rename = "StartIconWindows", default, deserialize_with = "de_bool_false")]
    pub start_icon_windows: bool,
    #[serde(rename = "ShowDesktopButton", default, deserialize_with = "de_bool_false")]
    pub show_desktop_button: bool,
    #[serde(rename = "DockStatusItems", default)]
    pub dock_status_items: Option<Vec<String>>,
    #[serde(rename = "TrayPanelPercent", default = "def_i32_100", deserialize_with = "de_i32_100")]
    pub tray_panel_percent: i32,
    #[serde(rename = "DockOutline", default, deserialize_with = "de_bool_false")]
    pub dock_outline: bool,
    #[serde(rename = "ClickShowsPreview", default = "default_true", deserialize_with = "de_bool_true")]
    pub click_shows_preview: bool,
    #[serde(rename = "RoundMaximizedWindows", default = "default_true", deserialize_with = "de_bool_true")]
    pub round_maximized_windows: bool,

    #[serde(rename = "DockBackgroundKind", default, deserialize_with = "de_i32_0")]
    pub dock_background_kind: i32,
    #[serde(rename = "DockSolidBackground", default, deserialize_with = "de_bool_false")]
    pub dock_solid_background: bool,
    #[serde(rename = "DockBackgroundColor", default)]
    pub dock_background_color: Option<String>,
    #[serde(rename = "DockBackgroundImage", default)]
    pub dock_background_image: Option<String>,
    #[serde(rename = "DockMaterialCustom", default, deserialize_with = "de_bool_false")]
    pub dock_material_custom: bool,
    #[serde(rename = "DockMaterialColor", default)]
    pub dock_material_color: Option<String>,
    #[serde(rename = "DockMaterialOpacity", default = "default_30", deserialize_with = "de_f64_30")]
    pub dock_material_opacity: f64,
    #[serde(rename = "DockMaterialBlur", default = "def_i32_16", deserialize_with = "de_i32_16")]
    pub dock_material_blur: i32,
    #[serde(rename = "StartMaterialCustom", default, deserialize_with = "de_bool_false")]
    pub start_material_custom: bool,
    #[serde(rename = "StartMaterialColor", default)]
    pub start_material_color: Option<String>,
    #[serde(rename = "StartMaterialOpacity", default = "default_30", deserialize_with = "de_f64_30")]
    pub start_material_opacity: f64,
    #[serde(rename = "StartMaterialBlur", default = "def_i32_16", deserialize_with = "de_i32_16")]
    pub start_material_blur: i32,
    #[serde(rename = "PanelsUseDockColor", default, deserialize_with = "de_bool_false")]
    pub panels_use_dock_color: bool,
    #[serde(rename = "DesktopStyleBackup", default)]
    pub desktop_style_backup: Option<String>,

    #[serde(rename = "FluidGlow", default, deserialize_with = "de_i32_0")]
    pub fluid_glow: i32,
    #[serde(rename = "FluidGlowColor", default)]
    pub fluid_glow_color: Option<String>,
    #[serde(rename = "FluidIconGlow", default = "default_true", deserialize_with = "de_bool_true")]
    pub fluid_icon_glow: bool,

    #[serde(rename = "ShowNowBar", default = "default_true", deserialize_with = "de_bool_true")]
    pub show_now_bar: bool,
    #[serde(rename = "NowBarLargeCover", default, deserialize_with = "de_bool_false")]
    pub now_bar_large_cover: bool,
    #[serde(rename = "NowBarSideCapsule", default, deserialize_with = "de_bool_false")]
    pub now_bar_side_capsule: bool,
    #[serde(rename = "NowBarStack", default, deserialize_with = "de_i32_0")]
    pub now_bar_stack: i32,
    #[serde(rename = "NowBarRound", default, deserialize_with = "de_i32_0")]
    pub now_bar_round: i32,
    #[serde(rename = "NowBarOpen", default, deserialize_with = "de_i32_0")]
    pub now_bar_open: i32,
    #[serde(rename = "NowBarMediaWidth", default = "default_220", deserialize_with = "de_f64_220")]
    pub now_bar_media_width: f64,
    #[serde(rename = "NowBarOutline", default = "default_true", deserialize_with = "de_bool_true")]
    pub now_bar_outline: bool,
    #[serde(rename = "NowBarDummy", default, deserialize_with = "de_i32_0")]
    pub now_bar_dummy: i32,
    #[serde(rename = "NowBarDummyMedia", default, deserialize_with = "de_bool_false")]
    pub now_bar_dummy_media: bool,
    #[serde(rename = "MediaBesideTray", default, deserialize_with = "de_bool_false")]
    pub media_beside_tray: bool,
    #[serde(rename = "LiveCall", default = "default_true", deserialize_with = "de_bool_true")]
    pub live_call: bool,
    #[serde(rename = "LiveClaude", default = "default_true", deserialize_with = "de_bool_true")]
    pub live_claude: bool,
    #[serde(rename = "LiveTransfer", default = "default_true", deserialize_with = "de_bool_true")]
    pub live_transfer: bool,
    #[serde(rename = "LivePrivacy", default = "default_true", deserialize_with = "de_bool_true")]
    pub live_privacy: bool,
    #[serde(rename = "LiveCharging", default = "default_true", deserialize_with = "de_bool_true")]
    pub live_charging: bool,
    #[serde(rename = "LiveBuds", default = "default_true", deserialize_with = "de_bool_true")]
    pub live_buds: bool,
    #[serde(rename = "LiveQuiet", default = "default_true", deserialize_with = "de_bool_true")]
    pub live_quiet: bool,
    #[serde(rename = "LivePhone", default = "default_true", deserialize_with = "de_bool_true")]
    pub live_phone: bool,
    #[serde(rename = "LiveSteam", default = "default_true", deserialize_with = "de_bool_true")]
    pub live_steam: bool,

    #[serde(rename = "NotificationPopups", default = "default_true", deserialize_with = "de_bool_true")]
    pub notification_popups: bool,
    #[serde(rename = "NotificationSoundEnabled", default, deserialize_with = "de_bool_false")]
    pub notification_sound_enabled: bool,
    #[serde(rename = "NotificationSoundFile", default)]
    pub notification_sound_file: Option<String>,
    #[serde(rename = "NotificationIntegration", default = "default_true", deserialize_with = "de_bool_true")]
    pub notification_integration: bool,
    #[serde(rename = "BudsConnectionPopups", default = "default_true", deserialize_with = "de_bool_true")]
    pub buds_connection_popups: bool,

    #[serde(rename = "QuickToggleColumns", default = "def_i32_4", deserialize_with = "de_i32_4")]
    pub quick_toggle_columns: i32,
    #[serde(rename = "QuickToggleRows", default = "def_i32_1", deserialize_with = "de_i32_1")]
    pub quick_toggle_rows: i32,
    #[serde(rename = "QuickGalaxyBuds", default, deserialize_with = "de_bool_false")]
    pub quick_galaxy_buds: bool,
    #[serde(rename = "QuickSliderScroll", default, deserialize_with = "de_bool_false")]
    pub quick_slider_scroll: bool,
    #[serde(rename = "PanelOutline", default, deserialize_with = "de_bool_false")]
    pub panel_outline: bool,

    #[serde(rename = "StartPhonePanel", default = "default_true", deserialize_with = "de_bool_true")]
    pub start_phone_panel: bool,
    #[serde(rename = "GroupAppsByStartMenu", default, deserialize_with = "de_bool_false")]
    pub group_apps_by_start_menu: bool,
    #[serde(rename = "AutoFolderApps", default, deserialize_with = "de_bool_false")]
    pub auto_folder_apps: bool,
    #[serde(rename = "SquircleIcons", default, deserialize_with = "de_bool_false")]
    pub squircle_icons: bool,

    #[serde(rename = "DesktopWidgets", default, deserialize_with = "de_bool_false")]
    pub desktop_widgets: bool,
    #[serde(rename = "WidgetGlass", default = "default_true", deserialize_with = "de_bool_true")]
    pub widget_glass: bool,
    #[serde(rename = "WidgetOpacity", default = "def_i32_100", deserialize_with = "de_i32_100")]
    pub widget_opacity: i32,
    #[serde(rename = "WidgetBlur", default, deserialize_with = "de_i32_0")]
    pub widget_blur: i32,
    #[serde(rename = "WidgetTheme", default, deserialize_with = "de_i32_0")]
    pub widget_theme: i32,
    #[serde(rename = "WidgetOutline", default = "default_true", deserialize_with = "de_bool_true")]
    pub widget_outline: bool,
    #[serde(rename = "WidgetRingThickness", default = "def_i32_5", deserialize_with = "de_i32_5")]
    pub widget_ring_thickness: i32,

    #[serde(rename = "FullscreenClockPercent", default = "default_100", deserialize_with = "de_f64_100")]
    pub fullscreen_clock_percent: f64,
    #[serde(rename = "FullscreenWidgets", default = "default_true", deserialize_with = "de_bool_true")]
    pub fullscreen_widgets: bool,
    #[serde(rename = "FullscreenTiles", default)]
    pub fullscreen_tiles: Option<Vec<String>>,
    #[serde(rename = "FullscreenActions", default)]
    pub fullscreen_actions: Option<Vec<String>>,
    #[serde(rename = "FullscreenAppLeft", default)]
    pub fullscreen_app_left: Option<String>,
    #[serde(rename = "FullscreenAppRight", default)]
    pub fullscreen_app_right: Option<String>,

    #[serde(rename = "YouTubeHighResArtwork", default, deserialize_with = "de_bool_false")]
    pub youtube_high_res_artwork: bool,
    #[serde(rename = "YouTubeArtworkTrack", default)]
    pub youtube_artwork_track: Option<String>,
    #[serde(rename = "DualClockZone", default)]
    pub dual_clock_zone: Option<String>,
    #[serde(rename = "WeatherAutoLocation", default, deserialize_with = "de_bool_false")]
    pub weather_auto_location: bool,
    #[serde(rename = "WeatherPlace", default)]
    pub weather_place: Option<String>,
    #[serde(rename = "WeatherChannelKey", default)]
    pub weather_channel_key: Option<String>,

    #[serde(rename = "ChargeSoundEnabled", default, deserialize_with = "de_bool_false")]
    pub charge_sound_enabled: bool,
    #[serde(rename = "ChargeSoundFile", default)]
    pub charge_sound_file: Option<String>,
    #[serde(rename = "LaunchBloomBlur", default = "default_true", deserialize_with = "de_bool_true")]
    pub launch_bloom_blur: bool,
    #[serde(rename = "MediaWindowAnimation", default = "default_true", deserialize_with = "de_bool_true")]
    pub media_window_animation: bool,
    #[serde(rename = "MediaFlightToIsland", default = "default_true", deserialize_with = "de_bool_true")]
    pub media_flight_to_island: bool,
    /// Replace mode: a window minimising folds into its app's dock icon and opens out of it again (the genie).
    #[serde(rename = "MinimizeGenie", default = "default_true", deserialize_with = "de_bool_true")]
    pub minimize_genie: bool,

    #[serde(rename = "DockPowerWatts", default, deserialize_with = "de_bool_false")]
    pub dock_power_watts: bool,
    #[serde(rename = "QuickPowerWatts", default, deserialize_with = "de_bool_false")]
    pub quick_power_watts: bool,
    #[serde(rename = "QuickPowerChargeOnly", default, deserialize_with = "de_bool_false")]
    pub quick_power_charge_only: bool,
    #[serde(rename = "DesktopPowerLive", default = "default_true", deserialize_with = "de_bool_true")]
    pub desktop_power_live: bool,
    #[serde(rename = "DesktopChargeIcon", default, deserialize_with = "de_bool_false")]
    pub desktop_charge_icon: bool,
    #[serde(rename = "PowerCalibration", default, deserialize_with = "de_i32_0")]
    pub power_calibration: i32,
    #[serde(rename = "MonitorBrightnessMode", default, deserialize_with = "de_i32_0")]
    pub monitor_brightness_mode: i32,
    #[serde(rename = "EmergencyExit", default = "default_true", deserialize_with = "de_bool_true")]
    pub emergency_exit: bool,
    #[serde(rename = "BetaUpdates", default, deserialize_with = "de_bool_false")]
    pub beta_updates: bool,
    #[serde(rename = "PresetDesktopWallpaper", default)]
    pub preset_desktop_wallpaper: Option<String>,
    #[serde(rename = "PresetLockScreen", default)]
    pub preset_lock_screen: Option<String>,
    #[serde(rename = "HiddenApps", default)]
    pub hidden_apps: Option<Vec<String>>,
    #[serde(rename = "FirstRunSeen", default)]
    pub first_run_seen: Option<String>,

    /// Preserves all unregistered keys (including `FluidSpeedPercent`, weather lat/lon, etc.)
    /// so rolling back to C# or older native builds never loses data.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        serde_json::from_str("{}").expect("empty JSON object produces default Settings")
    }
}

impl Settings {
    pub fn effective_ui_version(&self, fluid_available: bool) -> i32 {
        if fluid_available {
            self.ui_version
        } else {
            self.ui_version.min(95)
        }
    }

    pub fn effective_dock_edge(&self, fluid_available: bool) -> i32 {
        if self.effective_ui_version(fluid_available) >= 95 && self.dex_desktop {
            3
        } else {
            self.dock_edge.clamp(0, 3)
        }
    }

    pub fn effective_fluid_pace(&self) -> f64 {
        self.fluid_motion_speed.clamp(50.0, 200.0) / 100.0
    }

    pub fn effective_dock_zoom(&self) -> f32 {
        (self.dock_scale_percent.clamp(60.0, 140.0) / 100.0) as f32
    }

    pub fn effective_dock_spacing(&self) -> f32 {
        self.dock_spacing.clamp(0, 16) as f32
    }

    pub fn language_code(&self) -> &str {
        self.language.as_deref().unwrap_or("auto")
    }

    /// One-time migration merging legacy `FluidSpeedPercent` into `FluidMotionSpeed` (§5.1-2).
    /// Leaves `FluidSpeedPercent` intact inside `extra` so rollback still works.
    pub fn migrate_fluid_speed_if_needed(&mut self, fluid_available: bool) -> bool {
        const MARKER: &str = "FluidMotionSpeedMigrated";
        if self.extra.get(MARKER).and_then(Value::as_bool) == Some(true) {
            return false;
        }
        self.extra.insert(MARKER.to_string(), Value::Bool(true));
        if self.effective_ui_version(fluid_available) >= 100
            && let Some(legacy_percent) = self.extra.get("FluidSpeedPercent").and_then(Value::as_f64)
            && legacy_percent.is_finite()
        {
            let legacy_clamped = legacy_percent.clamp(50.0, 200.0);
            let current_clamped = self.fluid_motion_speed.clamp(50.0, 200.0);
            let merged = (current_clamped * legacy_clamped / 100.0).clamp(50.0, 200.0);
            self.fluid_motion_speed = merged.round();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_edge_is_clamped_and_dex_keeps_the_dock_at_the_bottom() {
        let read = |json: &str| serde_json::from_str::<Settings>(json).unwrap();
        assert_eq!(read(r#"{"DockEdge":0}"#).effective_dock_edge(true), 0);
        assert_eq!(read(r#"{"DockEdge":9}"#).effective_dock_edge(true), 3);
        assert_eq!(read(r#"{"DockEdge":-2}"#).effective_dock_edge(true), 0);
        let dex = read(r#"{"DockEdge":2,"UIVersion":100,"DexDesktop":true}"#);
        assert_eq!(dex.effective_dock_edge(true), 3, "Dex shows at the bottom");
        assert_eq!(dex.dock_edge, 2, "the saved edge is kept");
    }

    #[test]
    fn defaults_and_unregistered_keys_round_trip() {
        let input = r#"{
            "UIVersion": 100,
            "DexDesktop": true,
            "PresetDesktopWallpaper": null,
            "FluidSpeedPercent": 150,
            "CustomUnknownFlag": "keep-me"
        }"#;
        let parsed: Settings = serde_json::from_str(input).unwrap();
        assert_eq!(parsed.ui_version, 100);
        assert!(parsed.dex_desktop);
        assert!(parsed.animations);
        assert_eq!(parsed.dock_edge, 3);
        assert_eq!(parsed.preset_desktop_wallpaper, None);
        assert_eq!(
            parsed.extra.get("FluidSpeedPercent").and_then(Value::as_i64),
            Some(150)
        );
        assert_eq!(
            parsed.extra.get("CustomUnknownFlag").and_then(Value::as_str),
            Some("keep-me")
        );

        let serialized = serde_json::to_string(&parsed).unwrap();
        let reparsed: Value = serde_json::from_str(&serialized).unwrap();
        assert_eq!(reparsed["FluidSpeedPercent"], 150);
        assert_eq!(reparsed["CustomUnknownFlag"], "keep-me");
    }

    #[test]
    fn fluid_speed_migration_runs_once_and_preserves_legacy_key() {
        let input = r#"{"UIVersion": 100, "FluidMotionSpeed": 120, "FluidSpeedPercent": 150}"#;
        let mut s: Settings = serde_json::from_str(input).unwrap();
        assert!(s.migrate_fluid_speed_if_needed(true));
        assert_eq!(s.fluid_motion_speed, 180.0);
        assert_eq!(
            s.extra.get("FluidSpeedPercent").and_then(Value::as_i64),
            Some(150)
        );
        assert!(!s.migrate_fluid_speed_if_needed(true));
        assert_eq!(s.fluid_motion_speed, 180.0);
    }
}
