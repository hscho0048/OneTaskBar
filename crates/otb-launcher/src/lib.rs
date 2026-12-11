//! Launcher panels, StartMenu, AppDrawer, Search, QuickPanel, DetailPanel, Notice, NowBar, Overview

pub mod calendar;
pub mod quick_model;
pub mod panel;

pub use calendar::Calendar;
pub use panel::{DockSide, Panel, PanelContent, PanelStyle, Painter, Placing};

pub const CRATE_NAME: &str = "otb-launcher";
