//! Desktop widgets, catalog, editing, gallery, FullscreenMedia, MediaFlight (`native/src/desktop`).

pub mod card;
pub mod catalog;
pub mod editing;
pub mod holidays;
pub mod flight;
pub mod fullscreen_board;
pub mod host;
pub mod photos;
pub mod layout;
pub mod picture;
pub mod scheme;
pub mod screens;
mod selection;
pub mod tile_paint;
pub mod tiles;
pub mod tiles_action;
pub mod tiles_clock;
pub mod tiles_device;
pub mod tiles_extra;
pub mod tiles_weather;
pub mod tiles_more;
pub mod wallpaper;
pub mod widgets;
pub mod widgets_edit;

pub const CRATE_NAME: &str = "otb-desktop";
