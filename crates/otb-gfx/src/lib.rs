//! Layer 2 graphics, composition, surface lifecycle, and animation timing primitives.

pub mod backdrop;
pub mod d2d_guards;
pub mod device;
pub mod frame_clock;
pub mod frame_pacer;
pub mod motion;
pub mod surface;
pub mod wincomp;

pub use backdrop::BackdropEffectCache;
pub use d2d_guards::{ClipGuard, LayerGuard};
pub use device::{ComApartment, DeviceGeneration, GraphicsDevice};
pub use frame_clock::{AnimHandle, AnimId, AnimTask, FrameClock, StepContext, StepControl};
pub use frame_pacer::{FramePacer, PacingMethod, qpc_frequency, qpc_now};
pub use motion::{ButtonPress, DockPress, Spring, Tween, key_spline, spring_position, swift_position};
pub use surface::{Surface, SurfaceShapeKind, render_offscreen_to_png};
pub use wincomp::WinComp;
