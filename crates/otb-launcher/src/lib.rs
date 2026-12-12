//! Launcher panels, StartMenu, AppDrawer, Search, QuickPanel, DetailPanel, Notice, NowBar, Overview

pub mod activity_chips;
pub mod app_picker;
pub mod banners;
pub mod buds_popup;
pub mod calendar;
pub mod catalog_refresh;
pub mod detail;
pub mod drawer;
pub mod folder_name;
pub mod fullscreen;
pub mod gallery;
pub mod hud;
pub mod overview;
pub mod switcher;
pub mod system_actions;
pub mod tile_menu;
pub mod search;
pub mod start;
pub mod media_card;
pub mod notice;
pub mod now_bar;
pub mod quick;
pub mod quick_model;
pub mod panel;

pub use calendar::Calendar;
pub use notice::{NoticeRequest, NoticeServices, Notices};
pub use quick::{Quick, QuickRequest, QuickServices};
pub use panel::{DockSide, Panel, PanelContent, PanelStyle, Painter, Placing};

pub const CRATE_NAME: &str = "otb-launcher";
