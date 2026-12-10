//! Layer 2 graphics, composition, surface lifecycle, and animation timing primitives.

pub mod backdrop;
pub mod device;
pub mod frame_clock;
pub mod frame_pacer;
pub mod surface;
pub mod wincomp;

pub use backdrop::BackdropEffectCache;
pub use device::{DeviceGeneration, GraphicsDevice};
pub use frame_clock::{AnimHandle, AnimId, AnimTask, FrameClock, StepControl};
pub use frame_pacer::{FramePacer, PacingMethod, qpc_frequency, qpc_now};
pub use surface::{Surface, SurfaceShapeKind, render_offscreen_to_png};
pub use wincomp::WinComp;
