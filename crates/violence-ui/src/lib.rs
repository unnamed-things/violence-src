//! The client's interface layer: how it looks, said once.
//!
//! Between the renderer, which knows how to fill a rectangle, and the modules,
//! which know what they want to say. Nothing here touches the game and nothing
//! here decides what to show — it decides only how a thing looks once someone
//! else has decided to show it.
//!
//! Three pieces, and the split is the point:
//!
//! * [`theme`] holds every colour and distance the client uses, so there are
//!   no colours anywhere else.
//! * [`surface`] turns fill-and-text into a vocabulary — panels, rules, lit
//!   edges, leader dots — so no module writes layout arithmetic twice.
//! * [`cipher`] is the one flourish: labels resolve out of noise instead of
//!   simply appearing.

pub mod animate;
pub mod cipher;
pub mod sound;
pub mod surface;
pub mod theme;

pub use animate::{Clock, Ease, Spring};
pub use sound::Note;
pub use surface::Surface;
pub use theme::{Metrics, Palette, Theme, Tone, VIOLENCE};
