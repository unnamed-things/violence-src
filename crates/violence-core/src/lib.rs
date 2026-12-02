//! Foundation types shared by every layer of the client.
//!
//! This crate knows nothing about Minecraft, Windows or hooking. It holds the
//! vocabulary the rest of the client is written in — versions, settings,
//! colours, input identity, geometry, logging and config — so that the game
//! bindings, the module framework and the modules themselves all agree on the
//! same types without depending on one another.
//!
//! # Layering
//!
//! ```text
//! violence-core       values and vocabulary        (this crate)
//! violence-memory     images, patterns, detours
//! violence-symbols    per-version symbol database
//! violence-sdk        game bindings and rendering
//! violence-framework  modules, events, client loop
//! violence-modules    the modules themselves
//! violence-client     the DLL that ties it together
//! ```
//!
//! Dependencies only ever point up that list.

pub mod capture;
pub mod colour;
pub mod config;
pub mod input;
pub mod log;
pub mod math;
pub mod setting;
pub mod version;

pub use colour::Colour;
pub use input::{BindMode, Key, KeyState};
pub use math::{Aabb, BlockPos, Rect, Vec2, Vec3};
pub use setting::{Binding, Handle, Setting, SettingGroup, SettingSnapshot, SettingValue, Visibility};
pub use version::{Version, VersionRange, VersionRequirement};
