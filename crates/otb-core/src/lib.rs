//! Pure-Rust Layer 0 core primitives for OneTaskBar.

pub mod error;
pub mod log;
pub mod math;
pub mod settings;
pub mod text;

pub use error::{OtbError, Result};
pub use math::{Color, Point, Rect, Size};
pub use settings::Settings;
