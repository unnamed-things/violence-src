//! The client's own graphics, drawn over the finished frame.
//!
//! The other way to put pixels on screen is to borrow the game's interface
//! renderer, which the client already does. That works and costs nothing, but
//! it is limited to what the game itself needs: rectangles, and text in one
//! font whose width cannot be measured. This crate is the other road — take
//! the swap chain, draw on the back buffer, and have real type and real
//! blending.
//!
//! [`swapchain`] is the way in and is finished: it finds `Present`, stands in
//! front of it, and reports which graphics interface the game is presenting
//! with. What can be done next depends entirely on that answer, which is why
//! it is discovered and logged rather than assumed.

pub mod overlay;
pub mod queue;
pub mod swapchain;
pub mod text;

pub use overlay::{Canvas, Overlay};
pub use swapchain::{install, Backend, Frame, PresentHook, RenderError};
