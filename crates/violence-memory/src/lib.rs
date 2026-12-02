//! Reading, scanning and modifying the memory of the process the client is
//! injected into.
//!
//! This crate is the only place raw pointers and page protection appear. It
//! knows nothing about Minecraft: give it an image and a pattern and it will
//! tell you an address; give it an address and a detour and it will install a
//! hook and remember how to remove it.
//!
//! # Safety
//!
//! Every operation that can corrupt the host process is `unsafe` and carries a
//! `# Safety` section naming the invariant the caller owes. Nothing here
//! validates that a signature really points at the function its name claims —
//! that is [`violence-symbols`](../violence_symbols/index.html)' job.

pub mod address;
pub mod hook;
pub mod image;
pub mod patch;
pub mod pattern;
pub mod protection;
pub mod survey;
pub mod vtable;

pub use address::{Address, Rva};
pub use hook::{Detour, HookError, HookRegistry, InstalledHook};
pub use image::{Hits, Image, ImageError, Section};
pub use patch::{Patch, PatchError};
pub use pattern::{Pattern, PatternError, PatternSet};
pub use protection::{ProtectionError, ProtectionGuard};
pub use survey::{
    find_fields_pointing_at, is_instance_of, is_readable, read_pointer, read_value, FoundField,
};
pub use vtable::{VirtualHook, VirtualTable};
