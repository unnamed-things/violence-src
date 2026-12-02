//! Bindings to the running game.
//!
//! Everything here is a thin, borrowed view over memory the game owns. There
//! are no mirrored structs and no cached pointers, because both go stale the
//! moment the game frees an object — and every accessor returns `Option`,
//! because a field whose offset did not resolve for this build is genuinely
//! unknown rather than zero.
//!
//! Modules never reach past this crate: they ask a [`GameContext`] for what
//! they need and draw through [`Renderer`], so a module contains no addresses,
//! no offsets and nothing version-specific at all.

pub mod actor;
pub mod context;
pub mod ecs;
pub mod gui;
pub mod render;
pub mod string;
pub mod ui;

pub use actor::Actor;
pub use context::{ClientInstance, GameContext};
pub use ecs::{Component, ComponentId, EntityContext, EntityId, GameType};
pub use gui::{ChatError, GuiData};
pub use render::{Alignment, NullRenderer, Renderer, TextStyle};
pub use string::GameString;
pub use ui::{interface_size, UiRenderContext, UiRenderer};
