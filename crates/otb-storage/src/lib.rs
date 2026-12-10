//! Lossless JSON schemas, atomic file replacement, and cross-process RMW storage for OneTaskBar.

pub mod folders;
pub mod operations;
pub mod schemas;
pub mod store;

pub use folders::{legacy_data_folder, native_data_folder};
pub use schemas::{
    CatalogApp, DesktopWidgetSlot, IconRule, LayoutData, PinRow, QuickSlot, QuickToggleOrder,
    StartNode, StartupDockCache,
};
pub use store::{DataStore, csharp_running};
