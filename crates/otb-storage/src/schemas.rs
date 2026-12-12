use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Row in `dock-pins.json` and `startup-dock-cache.json` (`Pins` array).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PinRow {
    #[serde(rename = "Key", default)]
    pub key: String,
    #[serde(rename = "Name", default)]
    pub name: Option<String>,
    #[serde(rename = "AppID", default)]
    pub app_id: Option<String>,
    #[serde(rename = "Target", default)]
    pub target: Option<String>,
    #[serde(rename = "Executable", default)]
    pub executable: Option<String>,
    #[serde(rename = "Hidden", default)]
    pub hidden: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Top-level schema for `startup-dock-cache.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct StartupDockCache {
    #[serde(rename = "Pins", default)]
    pub pins: Vec<PinRow>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Top-level schema for `layout.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct LayoutData {
    #[serde(rename = "dock.apps", default)]
    pub dock_apps: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Node in `start-pins.json` and `apps-layout.json` (either an app leaf or a folder with `Children`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct StartNode {
    #[serde(rename = "Key", default)]
    pub key: String,
    #[serde(rename = "Name", default)]
    pub name: Option<String>,
    #[serde(rename = "AppID", default)]
    pub app_id: Option<String>,
    #[serde(rename = "Target", default)]
    pub target: Option<String>,
    #[serde(rename = "Executable", default)]
    pub executable: Option<String>,
    #[serde(rename = "Children", default)]
    pub children: Option<Vec<StartNode>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl StartNode {
    pub fn is_folder(&self) -> bool {
        self.children.as_ref().is_some_and(|c| !c.is_empty())
    }
}

/// Entry in `apps.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CatalogApp {
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "AppID", default)]
    pub app_id: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Entry in `desktop-widgets.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct DesktopWidgetSlot {
    #[serde(rename = "Id", default)]
    pub id: String,
    #[serde(rename = "Key", default)]
    pub key: String,
    #[serde(rename = "Monitor", default)]
    pub monitor: Option<String>,
    #[serde(rename = "X", default)]
    pub x: f64,
    #[serde(rename = "Y", default)]
    pub y: f64,
    #[serde(rename = "Width", default)]
    pub width: Option<f64>,
    #[serde(rename = "Height", default)]
    pub height: Option<f64>,
    #[serde(rename = "Bare", default)]
    pub bare: bool,
    #[serde(rename = "Color", default)]
    pub color: Option<String>,
    #[serde(rename = "Open", default)]
    pub open: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Entry in `icon-overrides/icons.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct IconRule {
    #[serde(rename = "Identity", default)]
    pub identity: String,
    #[serde(rename = "Mode", default)]
    pub mode: i32,
    #[serde(rename = "ArtworkPercent", default = "default_artwork_percent")]
    pub artwork_percent: i32,
    #[serde(rename = "Color", default)]
    pub color: Option<String>,
    #[serde(rename = "ImageName", default)]
    pub image_name: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn default_artwork_percent() -> i32 {
    72
}

/// Entry in `quick-layout-9.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct QuickSlot {
    #[serde(rename = "Key", default)]
    pub key: String,
    #[serde(rename = "X", default)]
    pub x: i32,
    #[serde(rename = "Y", default)]
    pub y: i32,
    #[serde(rename = "Columns", default = "default_one")]
    pub columns: i32,
    #[serde(rename = "Rows", default = "default_one")]
    pub rows: i32,
    #[serde(rename = "Hidden", default)]
    pub hidden: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn default_one() -> i32 {
    1
}

/// Schema for `quick-toggle-order-9.json` (accepts both the legacy bare array and the `{Order, Outside}` object).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum QuickToggleOrder {
    Object {
        #[serde(rename = "Order", default)]
        order: Vec<String>,
        #[serde(rename = "Outside", default)]
        outside: Vec<String>,
        #[serde(flatten)]
        extra: BTreeMap<String, Value>,
    },
    LegacyArray(Vec<String>),
}

impl Default for QuickToggleOrder {
    fn default() -> Self {
        Self::empty()
    }
}

impl QuickToggleOrder {
    pub fn empty() -> Self {
        Self::Object {
            order: Vec::new(),
            outside: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}
