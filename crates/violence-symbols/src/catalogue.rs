//! The generated symbol catalogue.
//!
//! Everything below `func`, `global`, `vidx`, `field` and `constant` comes from
//! `symbols/catalogue.toml` by way of `build.rs`. Modules import the constants
//! from here:
//!
//! ```ignore
//! use violence_symbols::catalogue::{field, func};
//!
//! const REQUIRED: &[SymbolId] =
//!     &[func::GAME_MODE_TICK.id(), field::ACTOR_POSITION.id()];
//! ```

use crate::symbol::{
    ConstantSymbol, FieldSymbol, FunctionSymbol, GlobalSymbol, SymbolId, SymbolKind, SymbolMeta,
    VirtualSymbol,
};

include!(concat!(env!("OUT_DIR"), "/catalogue.rs"));

/// The catalogue entry for `id`.
pub fn meta(id: SymbolId) -> &'static SymbolMeta {
    &METADATA[id.index()]
}

/// Looks a symbol up by kind and catalogue name.
///
/// This is how a profile file, which speaks in names, reaches the ids the rest
/// of the client speaks in. The kind is part of the key because a name can
/// legitimately describe two different things: `GameMode::attack` is both a
/// function with an address and a virtual-table slot with an index, and a
/// profile may well state both.
pub fn find(kind: SymbolKind, name: &str) -> Option<SymbolId> {
    METADATA
        .iter()
        .position(|meta| meta.kind() == kind && meta.name() == name)
        .map(SymbolId::new)
}

/// Every kind the catalogue lists a symbol of this name under.
pub fn kinds_named(name: &str) -> impl Iterator<Item = SymbolKind> + '_ {
    METADATA.iter().filter(move |meta| meta.name() == name).map(SymbolMeta::kind)
}

/// Every symbol, in catalogue order.
pub fn all() -> impl Iterator<Item = (SymbolId, &'static SymbolMeta)> {
    METADATA.iter().enumerate().map(|(index, meta)| (SymbolId::new(index), meta))
}

/// Every symbol of one kind.
pub fn of_kind(kind: SymbolKind) -> impl Iterator<Item = SymbolId> {
    all().filter(move |(_, meta)| meta.kind() == kind).map(|(id, _)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalogue_is_not_empty() {
        const { assert!(COUNT > 0, "symbols/catalogue.toml produced nothing") };
        assert_eq!(all().count(), COUNT);
    }

    #[test]
    fn names_are_unique_within_a_kind() {
        let mut keys: Vec<(SymbolKind, &str)> =
            all().map(|(_, meta)| (meta.kind(), meta.name())).collect();
        let total = keys.len();

        keys.sort_unstable();
        keys.dedup();

        assert_eq!(keys.len(), total, "two catalogue entries share a kind and a name");
    }

    #[test]
    fn lookup_by_kind_and_name_round_trips() {
        for (id, meta) in all() {
            assert_eq!(find(meta.kind(), meta.name()), Some(id), "{}", meta.name());
        }
        assert_eq!(find(SymbolKind::Function, "Nothing::likeThis"), None);
    }

    #[test]
    fn one_name_can_describe_two_kinds() {
        // A function has an address; the same method also has a vtable slot.
        // Both are legitimate entries and lookup must keep them apart.
        assert_ne!(
            find(SymbolKind::Function, "GameMode::tick"),
            find(SymbolKind::VirtualIndex, "GameMode::tick")
        );
        assert!(find(SymbolKind::Field, "GameMode::tick").is_none());
    }

    #[test]
    fn generated_constants_carry_their_declared_kind() {
        assert_eq!(func::GAME_MODE_TICK.id().kind(), SymbolKind::Function);
        assert_eq!(global::APP_PLATFORM_INSTANCE.id().kind(), SymbolKind::Global);
        assert_eq!(vidx::ACTOR_NORMAL_TICK.id().kind(), SymbolKind::VirtualIndex);
        assert_eq!(field::ACTOR_POSITION.id().kind(), SymbolKind::Field);
        assert_eq!(constant::ACTOR_MAX_REACH.id().kind(), SymbolKind::Constant);
    }

    #[test]
    fn every_kind_is_populated() {
        for kind in [
            SymbolKind::Function,
            SymbolKind::Global,
            SymbolKind::VirtualIndex,
            SymbolKind::Field,
            SymbolKind::Constant,
        ] {
            assert!(of_kind(kind).next().is_some(), "no {kind} symbols in the catalogue");
        }
    }

    #[test]
    fn descriptions_are_present() {
        for (_, meta) in all() {
            assert!(!meta.description().is_empty(), "{} has no description", meta.name());
        }
    }
}
