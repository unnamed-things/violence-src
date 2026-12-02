//! Symbol identity, typed by what the symbol actually is.
//!
//! A function address, a vtable slot number and a field offset are all "a
//! number the profile gave us", and confusing them is a crash. They are
//! therefore separate types: [`SymbolTable`](crate::table::SymbolTable) will
//! only hand back an address for a [`FunctionSymbol`], and the constants a
//! module writes are generated with the right wrapper already applied.

use core::fmt;

/// An index into the catalogue.
///
/// Constructed only by generated code and by name lookup, so an id always
/// refers to a symbol that exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SymbolId(u16);

impl SymbolId {
    /// # Panics
    /// Never at runtime; the argument comes from generated code.
    pub const fn new(index: usize) -> Self {
        assert!(index <= u16::MAX as usize, "the catalogue cannot hold 65536 symbols");
        Self(index as u16)
    }

    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// The catalogue name, e.g. `Actor::getPosition`.
    pub fn name(self) -> &'static str {
        crate::catalogue::meta(self).name()
    }

    pub fn kind(self) -> SymbolKind {
        crate::catalogue::meta(self).kind()
    }
}

impl fmt::Display for SymbolId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

/// What sort of thing a symbol names, and therefore what a profile must say
/// about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SymbolKind {
    /// Code: resolved to an address, hookable and callable.
    Function,
    /// Data: resolved to an address holding a value or an object.
    Global,
    /// A slot number within a class's virtual table.
    VirtualIndex,
    /// A byte offset into an object.
    Field,
    /// A plain number the game hard-codes.
    Constant,
}

impl SymbolKind {
    /// The profile section this kind is declared in.
    pub const fn section(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Global => "global",
            Self::VirtualIndex => "vidx",
            Self::Field => "field",
            Self::Constant => "constant",
        }
    }

    /// Whether resolving this kind means finding an address in the image.
    pub const fn is_address(self) -> bool {
        matches!(self, Self::Function | Self::Global)
    }
}

impl fmt::Display for SymbolKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.section())
    }
}

/// A catalogue entry: what a symbol is called and what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SymbolMeta {
    name: &'static str,
    kind: SymbolKind,
    description: &'static str,
}

impl SymbolMeta {
    pub(crate) const fn new(
        name: &'static str,
        kind: SymbolKind,
        description: &'static str,
    ) -> Self {
        Self { name, kind, description }
    }

    pub const fn name(&self) -> &'static str {
        self.name
    }

    pub const fn kind(&self) -> SymbolKind {
        self.kind
    }

    pub const fn description(&self) -> &'static str {
        self.description
    }
}

/// Declares a wrapper that pins a [`SymbolId`] to one [`SymbolKind`].
macro_rules! typed_symbol {
    ($(#[$meta:meta])* $name:ident, $kind:expr) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(SymbolId);

        impl $name {
            /// Wraps an id. Generated code only; the kind is not re-checked
            /// here because the generator derives both from one source.
            pub const fn new(id: SymbolId) -> Self {
                Self(id)
            }

            /// The untyped id, for requirement lists and diagnostics.
            pub const fn id(self) -> SymbolId {
                self.0
            }

            /// The kind every symbol of this type has.
            pub const fn kind() -> SymbolKind {
                $kind
            }

            pub fn name(self) -> &'static str {
                self.0.name()
            }
        }

        impl From<$name> for SymbolId {
            fn from(symbol: $name) -> Self {
                symbol.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(self.name())
            }
        }
    };
}

typed_symbol!(
    /// A function, resolved to the address of its first instruction.
    FunctionSymbol,
    SymbolKind::Function
);

typed_symbol!(
    /// A global, resolved to the address of the data itself.
    GlobalSymbol,
    SymbolKind::Global
);

typed_symbol!(
    /// A virtual-table slot, resolved to an index.
    VirtualSymbol,
    SymbolKind::VirtualIndex
);

typed_symbol!(
    /// A member offset, resolved to a byte distance from an object's start.
    FieldSymbol,
    SymbolKind::Field
);

typed_symbol!(
    /// A hard-coded number, resolved to its value.
    ConstantSymbol,
    SymbolKind::Constant
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogue;

    #[test]
    fn kinds_name_their_profile_section() {
        assert_eq!(SymbolKind::VirtualIndex.section(), "vidx");
        assert_eq!(SymbolKind::Function.to_string(), "function");
    }

    #[test]
    fn only_code_and_data_resolve_to_addresses() {
        assert!(SymbolKind::Function.is_address());
        assert!(SymbolKind::Global.is_address());
        assert!(!SymbolKind::Field.is_address());
        assert!(!SymbolKind::VirtualIndex.is_address());
    }

    #[test]
    fn typed_wrappers_agree_with_the_catalogue() {
        let symbol = catalogue::func::GAME_MODE_TICK;

        assert_eq!(FunctionSymbol::kind(), SymbolKind::Function);
        assert_eq!(symbol.id().kind(), SymbolKind::Function);
        assert_eq!(symbol.name(), "GameMode::tick");
    }

    #[test]
    fn a_symbol_and_its_id_render_identically() {
        let symbol = catalogue::field::ACTOR_POSITION;
        assert_eq!(symbol.to_string(), symbol.id().to_string());
    }
}
