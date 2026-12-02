//! The per-version symbol database: what the client is allowed to name in the
//! game, and where those things live in the build it is running inside.
//!
//! # How a version is supported
//!
//! 1. `symbols/catalogue.toml` names a symbol. `build.rs` turns it into a
//!    typed constant, so referring to a symbol that does not exist is a
//!    compile error.
//! 2. `symbols/profiles/<release>.toml` says how to find that symbol in one
//!    build — usually a signature, sometimes a raw offset, sometimes just a
//!    number. A profile may `extends` an older one and state only what moved.
//! 3. At startup the client reads the game's file version, picks a profile,
//!    and matches every signature in a single pass over `.text`.
//! 4. Whatever fails to resolve is reported per symbol. Modules declare the
//!    symbols they need, and the ones whose symbols are missing are switched
//!    off with a reason instead of crashing the game.
//!
//! Adding a game version therefore means adding a file, not writing code.
//!
//! ```no_run
//! use violence_core::version::Version;
//! use violence_memory::Image;
//! use violence_symbols::{catalogue::func, ProfileRegistry, Resolver};
//!
//! let image = Image::main()?;
//! let game = image.file_version().unwrap_or(Version::release(1, 21, 50));
//!
//! let (registry, _failures) = ProfileRegistry::embedded();
//! let selection = registry.select(game)?;
//! let symbols = Resolver::new(&image, &selection.profile).resolve(game);
//!
//! if let Some(attack) = symbols.function(func::GAME_MODE_TICK) {
//!     println!("GameMode::attack is at {attack}");
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

pub mod catalogue;
pub mod profile;
pub mod registry;
pub mod resolver;
pub mod symbol;
pub mod table;

pub use profile::{Profile, ProfileError, ProfileFile, ProfileWarning};
pub use registry::{Fit, LoadFailure, ProfileRegistry, Selection};
pub use resolver::Resolver;
pub use symbol::{
    ConstantSymbol, FieldSymbol, FunctionSymbol, GlobalSymbol, SymbolId, SymbolKind, SymbolMeta,
    VirtualSymbol,
};
pub use table::{Diagnostic, Outcome, SymbolTable};
