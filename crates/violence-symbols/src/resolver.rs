//! Turning a profile into a [`SymbolTable`].
//!
//! Every signature in the profile is matched against the image in a single
//! pass. Doing it one signature at a time would mean re-walking tens of
//! megabytes of `.text` per symbol, which is the difference between a client
//! that appears instantly and one that hangs the game for seconds on inject.

use violence_core::version::Version;
use violence_memory::{Address, Hits, Image, Pattern, PatternSet};

use crate::catalogue;
use crate::profile::{AddressEntry, Entry, Profile};
use crate::symbol::SymbolId;
use crate::table::{Diagnostic, Outcome, Resolution, SymbolTable};

/// How many matches to collect before giving up on a signature.
///
/// Only the first two matter — one is a hit, two or more is ambiguity — but a
/// slightly larger budget makes the "N matches" diagnostic informative when a
/// signature turns out to be far too loose.
const MATCH_LIMIT: usize = 8;

/// Matches a profile against a loaded image.
#[derive(Debug)]
pub struct Resolver<'a> {
    image: &'a Image,
    profile: &'a Profile,
}

/// A symbol whose address has to be searched for.
struct Pending<'a> {
    symbol: SymbolId,
    entry: &'a AddressEntry,
    /// Index into the scan results, or `None` when the entry has no signature.
    slot: Option<usize>,
    /// Set when the signature itself was rejected.
    invalid: Option<String>,
}

impl<'a> Resolver<'a> {
    pub fn new(image: &'a Image, profile: &'a Profile) -> Self {
        Self { image, profile }
    }

    /// Resolves the whole catalogue.
    ///
    /// Symbols the profile does not mention, and symbols whose signature does
    /// not match, are left unresolved with a diagnostic explaining which.
    pub fn resolve(&self, game: Version) -> SymbolTable {
        let mut resolved = vec![None; catalogue::COUNT];
        let mut diagnostics: Vec<Diagnostic> = catalogue::all()
            .map(|(symbol, _)| Diagnostic { symbol, outcome: Outcome::Absent })
            .collect();

        let (mut pending, patterns) = self.collect_pending();

        // Literals need no searching, so they are settled before the scan.
        for (symbol, entry) in self.profile.entries() {
            if let Entry::Number(value) = entry {
                resolved[symbol.index()] = Some(Resolution::Number(*value));
                diagnostics[symbol.index()].outcome = Outcome::Literal { value: *value };
            }
        }

        let hits = self.image.scan(&patterns, MATCH_LIMIT);

        for item in &mut pending {
            let outcome = self.judge(item, &hits);

            if let Some(address) = address_of(&outcome) {
                resolved[item.symbol.index()] = Some(Resolution::Address(address));
            }
            diagnostics[item.symbol.index()].outcome = outcome;
        }

        SymbolTable::new(game, self.profile.version(), resolved, diagnostics)
    }

    /// Builds the scan set, keeping each symbol's place in it.
    fn collect_pending(&self) -> (Vec<Pending<'a>>, PatternSet) {
        let mut pending = Vec::new();
        let mut patterns = PatternSet::new();

        for (symbol, entry) in self.profile.entries() {
            let Entry::Address(entry) = entry else {
                continue;
            };

            let mut item = Pending { symbol, entry, slot: None, invalid: None };

            if let Some(signature) = &entry.pattern {
                match Pattern::parse(signature) {
                    Ok(pattern) => item.slot = Some(patterns.push(pattern)),
                    Err(error) => item.invalid = Some(error.to_string()),
                }
            }

            pending.push(item);
        }

        (pending, patterns)
    }

    /// Decides what one pending symbol resolved to.
    fn judge(&self, item: &Pending<'_>, hits: &[Hits]) -> Outcome {
        // `rva` records the site a signature matches at, so the same
        // adjustments apply to it. With no `relative` and no `offset` — the
        // common case — that is simply the address itself.
        let stated = item.entry.rva.map(|rva| {
            let site = self.image.resolve(violence_memory::Rva::new(rva));
            Self::apply_adjustments(site, item.entry)
        });

        if let Some(reason) = &item.invalid {
            return Outcome::Invalid {
                pattern: item.entry.pattern.clone().unwrap_or_default(),
                reason: reason.clone(),
            };
        }

        let Some(slot) = item.slot else {
            // No signature: the stated offset is all there is.
            return stated.map_or(Outcome::Unusable, |address| Outcome::Stated { address });
        };

        let signature = item.entry.pattern.clone().unwrap_or_default();
        let found = &hits[slot];

        let Some(matched) = found.unique() else {
            return if found.is_empty() {
                Outcome::NotFound { pattern: signature }
            } else {
                Outcome::Ambiguous { pattern: signature, count: found.count() }
            };
        };

        let address = Self::apply_adjustments(matched, item.entry);

        // A stated offset alongside a signature is a cross-check, not a
        // fallback: if they disagree, one of them is stale and the log should
        // say so rather than quietly picking a winner.
        match stated {
            Some(stated) if stated != address => Outcome::Disagreed { address, stated },
            _ => Outcome::Matched { address },
        }
    }

    /// Follows a relative displacement and applies the trailing offset.
    fn apply_adjustments(matched: Address, entry: &AddressEntry) -> Address {
        let address = match entry.relative {
            // SAFETY: `matched` is inside the image's executable range, and
            // the displacement lies within the signature that matched there.
            Some(relative) => unsafe { matched.resolve_relative(relative.at, relative.length) },
            None => matched,
        };

        address.offset(entry.offset as isize)
    }
}

/// The address an outcome carries, if any.
fn address_of(outcome: &Outcome) -> Option<Address> {
    match outcome {
        Outcome::Matched { address }
        | Outcome::Disagreed { address, .. }
        | Outcome::Stated { address } => Some(*address),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use violence_core::version::Version;

    use super::*;
    use crate::profile::ProfileFile;

    const GAME: Version = Version::release(1, 21, 50);

    fn resolve(profile_text: &str) -> SymbolTable {
        let image = Image::main().expect("the test executable is a loaded PE");
        let profile =
            Profile::flatten(&[ProfileFile::parse(profile_text).unwrap()]).unwrap();

        Resolver::new(&image, &profile).resolve(GAME)
    }

    fn outcome_of(table: &SymbolTable, symbol: SymbolId) -> &Outcome {
        &table.diagnostics()[symbol.index()].outcome
    }

    #[test]
    fn literals_resolve_without_scanning() {
        let table = resolve(
            r#"
            version = "1.21.50"
            [field]
            "Actor::position" = 0x88
            [vidx]
            "Actor::normalTick" = 31
        "#,
        );

        assert_eq!(table.field(catalogue::field::ACTOR_POSITION), Some(0x88));
        assert_eq!(table.virtual_index(catalogue::vidx::ACTOR_NORMAL_TICK), Some(31));
        assert_eq!(table.resolved_count(), 2);
    }

    #[test]
    fn an_unmatched_signature_is_reported_as_not_found() {
        let table = resolve(
            r#"
            version = "1.21.50"
            [function."Level::tick"]
            pattern = "DE AD BE EF CA FE BA BE DE AD BE EF"
        "#,
        );

        let symbol = catalogue::func::LEVEL_TICK.id();
        assert!(!table.contains(symbol));
        assert!(matches!(outcome_of(&table, symbol), Outcome::NotFound { .. }));
    }

    #[test]
    fn an_ambiguous_signature_resolves_to_nothing() {
        // A single common byte will match all over `.text`.
        let table = resolve(
            r#"
            version = "1.21.50"
            [function."Level::tick"]
            pattern = "CC"
        "#,
        );

        let symbol = catalogue::func::LEVEL_TICK.id();
        assert!(!table.contains(symbol), "an ambiguous signature must not resolve");
        assert!(matches!(outcome_of(&table, symbol), Outcome::Ambiguous { .. }));
    }

    #[test]
    fn a_malformed_signature_is_reported_rather_than_scanned() {
        let table = resolve(
            r#"
            version = "1.21.50"
            [function."Level::tick"]
            pattern = "48 ZZ"
        "#,
        );

        let symbol = catalogue::func::LEVEL_TICK.id();
        assert!(matches!(outcome_of(&table, symbol), Outcome::Invalid { .. }));
    }

    #[test]
    fn an_entry_with_only_an_offset_uses_it() {
        let image = Image::main().unwrap();
        let text = image.section(".text").unwrap().rva();

        let table = resolve(&format!(
            r#"
            version = "1.21.50"
            [function."Level::tick"]
            rva = {}
        "#,
            text.get()
        ));

        let symbol = catalogue::func::LEVEL_TICK;
        assert_eq!(table.function(symbol), Some(image.resolve(text)));
        assert!(matches!(outcome_of(&table, symbol.id()), Outcome::Stated { .. }));
    }

    #[test]
    fn an_entry_with_neither_signature_nor_offset_is_unusable() {
        let table = resolve(
            r#"
            version = "1.21.50"
            [function."Level::tick"]
            offset = 4
        "#,
        );

        let symbol = catalogue::func::LEVEL_TICK.id();
        assert!(!table.contains(symbol));
        assert_eq!(outcome_of(&table, symbol), &Outcome::Unusable);
    }

    #[test]
    fn unmentioned_symbols_are_absent_not_forgotten() {
        let table = resolve(r#"version = "1.21.50""#);

        assert_eq!(table.diagnostics().len(), catalogue::COUNT);
        assert!(table.diagnostics().iter().all(|entry| entry.outcome == Outcome::Absent));
    }

    #[test]
    fn a_relative_entry_follows_the_displacement() {
        // Real profiles reach a vtable through the `lea` that installs it, so
        // the path has to be exercised against a real instruction. Any
        // `lea r64, [rip+disp32]` in this binary will do.
        let image = Image::main().unwrap();
        let text = image.section(".text").unwrap();

        // SAFETY-free: the bytes are read through the image's own scan.
        let mut set = violence_memory::PatternSet::new();
        set.push(Pattern::parse("48 8D 05").unwrap());
        let site = image.scan(&set, 1)[0].first().expect("a rip-relative lea exists");

        let rva = image.rva_of(site).expect("the match is inside the image");
        let table = resolve(&format!(
            r#"
            version = "1.21.50"
            [global."AppPlatform::instance"]
            rva = {}
            relative = {{ at = 3, length = 7 }}
        "#,
            rva.get()
        ));

        // SAFETY: `site` is the start of a seven-byte instruction in `.text`.
        let expected = unsafe { site.resolve_relative(3, 7) };
        assert_eq!(table.global(catalogue::global::APP_PLATFORM_INSTANCE), Some(expected));
        assert_ne!(expected, site, "the displacement should move the address");
        assert!(text.size() > 0);
    }

    #[test]
    fn a_trailing_offset_shifts_the_result() {
        let image = Image::main().unwrap();
        let text = image.section(".text").unwrap().rva();

        let table = resolve(&format!(
            r#"
            version = "1.21.50"
            [function."Level::tick"]
            rva = {}
            offset = 0x10
        "#,
            text.get()
        ));

        assert_eq!(
            table.function(catalogue::func::LEVEL_TICK),
            Some(image.resolve(text).field(0x10))
        );
    }
}
