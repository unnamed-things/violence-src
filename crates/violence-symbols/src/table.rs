//! The resolved symbol table, and the record of how each symbol went.
//!
//! A [`SymbolTable`] is the only thing the rest of the client asks about game
//! addresses. It answers in typed terms — an address for a function, an index
//! for a vtable slot — and it answers `None` for anything the profile could
//! not pin down, which is what lets a module be switched off cleanly instead
//! of hooking a null pointer.

use core::fmt;

use violence_core::version::Version;
use violence_memory::Address;

use crate::catalogue;
use crate::symbol::{
    ConstantSymbol, FieldSymbol, FunctionSymbol, GlobalSymbol, SymbolId, VirtualSymbol,
};

/// What a symbol resolved to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// A live address in the game image.
    Address(Address),
    /// A vtable index, field offset or constant.
    Number(i64),
}

/// How resolving one symbol went.
///
/// Every symbol in the catalogue gets exactly one of these, so the startup log
/// can account for all of them and a missing symbol is never a silent absence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Located by signature.
    Matched { address: Address },
    /// Located by signature, but the profile's stated offset disagrees. The
    /// signature was trusted; the offset is probably stale.
    Disagreed { address: Address, stated: Address },
    /// Taken from the profile's stated offset, no signature given.
    Stated { address: Address },
    /// Known outright: an index, offset or constant.
    Literal { value: i64 },
    /// The profile does not mention this symbol.
    Absent,
    /// The signature matched nothing in the image.
    NotFound { pattern: String },
    /// The signature matched more than once, so it identifies nothing.
    Ambiguous { pattern: String, count: usize },
    /// The signature is not a valid signature.
    Invalid { pattern: String, reason: String },
    /// The entry gives neither a signature nor an offset.
    Unusable,
}

impl Outcome {
    /// Whether the symbol ended up usable.
    pub const fn is_resolved(&self) -> bool {
        matches!(
            self,
            Self::Matched { .. }
                | Self::Disagreed { .. }
                | Self::Stated { .. }
                | Self::Literal { .. }
        )
    }

    /// Whether this outcome is worth a line in the log even though it worked.
    pub const fn is_suspicious(&self) -> bool {
        matches!(self, Self::Disagreed { .. })
    }

    /// Whether the profile simply says nothing about this symbol.
    ///
    /// Worth keeping apart from the other failures: an unmentioned symbol is
    /// an item of work, whereas an entry that exists and does not match is a
    /// profile that has gone stale and needs attention now.
    pub const fn is_unmentioned(&self) -> bool {
        matches!(self, Self::Absent)
    }
}

impl fmt::Display for Outcome {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Matched { address } => write!(formatter, "matched at {address}"),
            Self::Disagreed { address, stated } => {
                write!(formatter, "matched at {address} but the profile states {stated}")
            }
            Self::Stated { address } => write!(formatter, "taken from the profile: {address}"),
            Self::Literal { value } => write!(formatter, "{value} ({value:#x})"),
            Self::Absent => formatter.write_str("not in the profile"),
            Self::NotFound { pattern } => write!(formatter, "no match for {pattern:?}"),
            Self::Ambiguous { pattern, count } => {
                write!(formatter, "{count} matches for {pattern:?}; a signature must be unique")
            }
            Self::Invalid { pattern, reason } => {
                write!(formatter, "bad signature {pattern:?}: {reason}")
            }
            Self::Unusable => formatter.write_str("entry gives neither a signature nor an offset"),
        }
    }
}

/// One symbol's fate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub symbol: SymbolId,
    pub outcome: Outcome,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.symbol, self.outcome)
    }
}

/// Every catalogue symbol, resolved as far as the profile allowed.
#[derive(Debug, Clone)]
pub struct SymbolTable {
    game: Version,
    profile: Version,
    /// Indexed by [`SymbolId`]; always [`catalogue::COUNT`] long.
    resolved: Vec<Option<Resolution>>,
    diagnostics: Vec<Diagnostic>,
}

impl SymbolTable {
    pub(crate) fn new(
        game: Version,
        profile: Version,
        resolved: Vec<Option<Resolution>>,
        diagnostics: Vec<Diagnostic>,
    ) -> Self {
        debug_assert_eq!(resolved.len(), catalogue::COUNT);
        Self { game, profile, resolved, diagnostics }
    }

    /// A table that resolves nothing, for hosts where no profile applies.
    pub fn empty(game: Version) -> Self {
        Self {
            game,
            profile: game,
            resolved: vec![None; catalogue::COUNT],
            diagnostics: catalogue::all()
                .map(|(symbol, _)| Diagnostic { symbol, outcome: Outcome::Absent })
                .collect(),
        }
    }

    /// The build the client is running inside.
    pub fn game_version(&self) -> Version {
        self.game
    }

    /// The release the profile was written for, which may be older.
    pub fn profile_version(&self) -> Version {
        self.profile
    }

    /// The address of a function, if it resolved.
    pub fn function(&self, symbol: FunctionSymbol) -> Option<Address> {
        self.address(symbol.id())
    }

    /// The address of a global, if it resolved.
    pub fn global(&self, symbol: GlobalSymbol) -> Option<Address> {
        self.address(symbol.id())
    }

    /// A virtual-table slot number, if it resolved.
    pub fn virtual_index(&self, symbol: VirtualSymbol) -> Option<usize> {
        self.number(symbol.id()).and_then(|value| usize::try_from(value).ok())
    }

    /// A field's byte offset, if it resolved.
    pub fn field(&self, symbol: FieldSymbol) -> Option<usize> {
        self.number(symbol.id()).and_then(|value| usize::try_from(value).ok())
    }

    /// A constant's value, if it resolved.
    pub fn constant(&self, symbol: ConstantSymbol) -> Option<i64> {
        self.number(symbol.id())
    }

    fn address(&self, id: SymbolId) -> Option<Address> {
        match self.resolved[id.index()] {
            Some(Resolution::Address(address)) => Some(address),
            _ => None,
        }
    }

    fn number(&self, id: SymbolId) -> Option<i64> {
        match self.resolved[id.index()] {
            Some(Resolution::Number(value)) => Some(value),
            _ => None,
        }
    }

    /// Whether a symbol resolved, whatever its kind.
    pub fn contains(&self, id: SymbolId) -> bool {
        self.resolved[id.index()].is_some()
    }

    /// Which of `required` did not resolve.
    ///
    /// This is what decides whether a module may run: an empty result means
    /// everything it asked for is available on this build.
    pub fn missing_from(&self, required: &[SymbolId]) -> Vec<SymbolId> {
        required.iter().copied().filter(|id| !self.contains(*id)).collect()
    }

    /// Whether every symbol in `required` resolved.
    pub fn has_all(&self, required: &[SymbolId]) -> bool {
        required.iter().all(|id| self.contains(*id))
    }

    pub fn resolved_count(&self) -> usize {
        self.resolved.iter().filter(|entry| entry.is_some()).count()
    }

    pub fn total_count(&self) -> usize {
        self.resolved.len()
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// Diagnostics for symbols that did not resolve, in catalogue order.
    pub fn failures(&self) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics.iter().filter(|entry| !entry.outcome.is_resolved())
    }

    /// Symbols the profile tried to locate and could not.
    ///
    /// These are the ones that need looking at: the profile has an entry, so
    /// somebody believed it worked, and it no longer does.
    pub fn broken(&self) -> impl Iterator<Item = &Diagnostic> {
        self.failures().filter(|entry| !entry.outcome.is_unmentioned())
    }

    /// Symbols the profile says nothing about yet.
    pub fn unmentioned(&self) -> impl Iterator<Item = &Diagnostic> {
        self.failures().filter(|entry| entry.outcome.is_unmentioned())
    }

    /// Diagnostics that resolved but look wrong, such as a signature and a
    /// stated offset that disagree.
    pub fn warnings(&self) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics.iter().filter(|entry| entry.outcome.is_suspicious())
    }
}

impl fmt::Display for SymbolTable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}/{} symbols resolved for {} (profile {})",
            self.resolved_count(),
            self.total_count(),
            self.game,
            self.profile.release_string()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_table_resolves_nothing_but_accounts_for_everything() {
        let table = SymbolTable::empty(Version::release(1, 21, 50));

        assert_eq!(table.resolved_count(), 0);
        assert_eq!(table.total_count(), catalogue::COUNT);
        assert_eq!(table.diagnostics().len(), catalogue::COUNT);
        assert_eq!(table.failures().count(), catalogue::COUNT);
        assert!(table.function(catalogue::func::GAME_MODE_TICK).is_none());
    }

    #[test]
    fn typed_accessors_only_answer_for_their_own_kind() {
        let attack = catalogue::func::GAME_MODE_TICK.id();
        let position = catalogue::field::ACTOR_POSITION.id();

        let mut resolved = vec![None; catalogue::COUNT];
        resolved[attack.index()] = Some(Resolution::Address(Address::new(0x1000)));
        resolved[position.index()] = Some(Resolution::Number(0x88));

        let table = SymbolTable::new(
            Version::release(1, 21, 50),
            Version::release(1, 21, 50),
            resolved,
            Vec::new(),
        );

        assert_eq!(table.function(catalogue::func::GAME_MODE_TICK), Some(Address::new(0x1000)));
        assert_eq!(table.field(catalogue::field::ACTOR_POSITION), Some(0x88));

        // A number never masquerades as an address, nor the reverse.
        assert!(table.global(catalogue::global::APP_PLATFORM_INSTANCE).is_none());
        assert!(table.virtual_index(catalogue::vidx::ACTOR_NORMAL_TICK).is_none());
    }

    #[test]
    fn requirements_report_exactly_what_is_missing() {
        let attack = catalogue::func::GAME_MODE_TICK.id();
        let tick = catalogue::func::LEVEL_TICK.id();

        let mut resolved = vec![None; catalogue::COUNT];
        resolved[attack.index()] = Some(Resolution::Address(Address::new(0x1000)));

        let table = SymbolTable::new(
            Version::release(1, 21, 50),
            Version::release(1, 21, 50),
            resolved,
            Vec::new(),
        );

        assert!(table.has_all(&[attack]));
        assert!(!table.has_all(&[attack, tick]));
        assert_eq!(table.missing_from(&[attack, tick]), vec![tick]);
    }

    #[test]
    fn a_stale_entry_is_kept_apart_from_one_that_was_never_written() {
        let never_written = catalogue::func::LEVEL_TICK.id();
        let went_stale = catalogue::func::GAME_MODE_TICK.id();

        let mut diagnostics: Vec<Diagnostic> = catalogue::all()
            .map(|(symbol, _)| Diagnostic { symbol, outcome: Outcome::Absent })
            .collect();
        diagnostics[went_stale.index()].outcome =
            Outcome::NotFound { pattern: "DE AD BE EF".to_owned() };

        let table = SymbolTable::new(
            Version::release(1, 21, 50),
            Version::release(1, 21, 50),
            vec![None; catalogue::COUNT],
            diagnostics,
        );

        // Both failed, but only one of them is anybody's fault.
        assert_eq!(table.failures().count(), catalogue::COUNT);
        assert_eq!(table.broken().map(|entry| entry.symbol).collect::<Vec<_>>(), [went_stale]);
        assert!(table.unmentioned().any(|entry| entry.symbol == never_written));
        assert!(!table.unmentioned().any(|entry| entry.symbol == went_stale));
    }

    #[test]
    fn outcomes_classify_themselves() {
        assert!(Outcome::Matched { address: Address::new(1) }.is_resolved());
        assert!(Outcome::Literal { value: 3 }.is_resolved());
        assert!(!Outcome::Absent.is_resolved());
        assert!(!Outcome::Ambiguous { pattern: "48".into(), count: 9 }.is_resolved());

        let disagreed =
            Outcome::Disagreed { address: Address::new(1), stated: Address::new(2) };
        assert!(disagreed.is_resolved(), "a disagreement is still usable");
        assert!(disagreed.is_suspicious(), "but it should be reported");
    }
}
