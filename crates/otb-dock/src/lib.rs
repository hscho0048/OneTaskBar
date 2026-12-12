//! Always-on Dock (4-side + Dex), TopBar, PinnedTrayView, TrayPanel, WindowDrop, WindowPreview

pub mod actions;
pub mod app_windows;
pub mod auto_hide;
pub mod band;
pub mod displays;
pub mod dock;
pub mod drag;
pub mod feeds;
pub mod input;
pub mod input_lang;
pub mod layout;
pub mod overflow;
pub mod paint;
pub mod pins;
pub mod preview;
pub mod state;
pub mod status;
pub mod surfaces;
pub mod shell_gates;
pub mod takeover;
pub mod tip;
pub mod topbar;
pub mod tray_view;

pub const CRATE_NAME: &str = "otb-dock";
