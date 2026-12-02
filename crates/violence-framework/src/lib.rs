//! The module framework: what a module is, what it is told about, and who
//! looks after it.
//!
//! # Extending it
//!
//! * **A new module** is a type implementing [`Module`], registered with
//!   [`ModuleRegistry::register`]. It declares the events it wants in
//!   [`Module::subscribe`] and handles them through [`Handles`].
//! * **A new event** is any owned type implementing [`Event`]. Nothing in this
//!   crate needs to change; dispatch is keyed by type, so a module crate can
//!   define and fire its own.
//! * **A new game version** is a file under `symbols/profiles/`. Modules whose
//!   [`Module::required_symbols`] all resolve keep working; the rest are
//!   switched off with a reason rather than crashing.
//!
//! # What the registry does for a module
//!
//! Every module gets a keybind setting, a place in the config file, and a
//! support check against the running build, none of which it has to write.
//! A module that toggles another module queues the request rather than
//! reaching into the registry mid-dispatch — see [`context`] for why.

pub mod context;
pub mod dispatch;
pub mod event;
pub mod module;
pub mod registry;

pub use context::{ClientContext, Command, CommandQueue};
pub use dispatch::{Activity, Dispatcher, Handles, Subscriptions};
pub use event::{
    AttackEvent, Consumable, Event, KeyEvent, ModuleToggledEvent, MouseAction, MouseEvent,
    Priority, RenderEvent, ScreenEvent, ScreenLayer, TextEvent, TickEvent, WorldJoinEvent, WorldLeaveEvent,
};
pub use module::{Availability, Category, Module, ModuleInfo};
pub use registry::{ModuleHandle, ModuleRegistry, ModuleSummary};
