//! Version profiles: what a symbol looks like in one build of the game.
//!
//! A profile is a TOML file under `symbols/profiles/`. It may `extends`
//! another profile, in which case it only has to state what changed — which is
//! usually a handful of entries, because most signatures survive a game
//! update even when every address in the binary moves.
//!
//! ```toml
//! version = "1.21.60"
//! extends = "1.21.50"
//!
//! [function."GameMode::tick"]
//! pattern = "48 89 5C 24 ? 55 41 56 41 57"
//!
//! [field]
//! "Actor::position" = 0x88
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use violence_core::version::Version;
use serde::Deserialize;

use crate::catalogue;
use crate::symbol::{SymbolId, SymbolKind};

/// How the address of a match is turned into the address of the thing wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Relative {
    /// Byte offset of the 32-bit displacement within the match.
    pub at: usize,
    /// Byte length of the whole instruction, which is what the displacement
    /// is measured from.
    pub length: usize,
}

/// How to find one function or global in a build.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddressEntry {
    /// A masked byte signature. Preferred, because it survives updates.
    #[serde(default)]
    pub pattern: Option<String>,
    /// A hard offset from the image base, naming the site the signature
    /// matches at — so `relative` and `offset` apply to it in the same way.
    ///
    /// Used when no pattern is given, and otherwise treated as a cross-check:
    /// if a pattern resolves somewhere else, that is reported rather than
    /// silently trusted.
    #[serde(default)]
    pub rva: Option<u32>,
    /// Follow a relative displacement at the match, e.g. to turn a `call` into
    /// its callee or a RIP-relative `lea` into the data it points at.
    #[serde(default)]
    pub relative: Option<Relative>,
    /// Added to the address after everything else.
    #[serde(default)]
    pub offset: i32,
}

impl AddressEntry {
    /// Whether the entry says anything at all about where to look.
    pub fn is_actionable(&self) -> bool {
        self.pattern.is_some() || self.rva.is_some()
    }
}

/// What a profile says about one symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// A function or global, to be located in the image.
    Address(Box<AddressEntry>),
    /// A vtable index, field offset or constant, known outright.
    Number(i64),
}

/// A profile exactly as written on disk, before inheritance is applied.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileFile {
    /// The release this profile describes, e.g. `1.21.50`.
    pub version: Version,
    /// The profile this one starts from, by version string.
    #[serde(default)]
    pub extends: Option<String>,
    #[serde(default)]
    pub description: String,

    #[serde(default)]
    pub function: BTreeMap<String, AddressEntry>,
    #[serde(default)]
    pub global: BTreeMap<String, AddressEntry>,
    #[serde(default)]
    pub vidx: BTreeMap<String, i64>,
    #[serde(default)]
    pub field: BTreeMap<String, i64>,
    #[serde(default)]
    pub constant: BTreeMap<String, i64>,
}

impl ProfileFile {
    pub fn parse(text: &str) -> Result<Self, ProfileError> {
        toml::from_str(text).map_err(|error| ProfileError::Malformed(error.to_string()))
    }

    /// The profile's own entries, resolved against the catalogue.
    ///
    /// Names the catalogue does not know, and names declared in the wrong
    /// section, are collected as [`ProfileWarning`]s rather than rejected: one
    /// stale entry should not cost a whole profile.
    fn entries(&self) -> (BTreeMap<SymbolId, Entry>, Vec<ProfileWarning>) {
        let mut entries = BTreeMap::new();
        let mut warnings = Vec::new();

        let mut insert = |name: &str, section: SymbolKind, entry: Entry| {
            if let Some(id) = catalogue::find(section, name) {
                entries.insert(id, entry);
                return;
            }

            // The name exists but not under this section, or not at all.
            match catalogue::kinds_named(name).next() {
                Some(actual) => warnings.push(ProfileWarning::WrongSection {
                    name: name.to_owned(),
                    declared: section,
                    actual,
                }),
                None => warnings.push(ProfileWarning::UnknownSymbol { name: name.to_owned() }),
            }
        };

        for (name, entry) in &self.function {
            insert(name, SymbolKind::Function, Entry::Address(Box::new(entry.clone())));
        }
        for (name, entry) in &self.global {
            insert(name, SymbolKind::Global, Entry::Address(Box::new(entry.clone())));
        }
        for (name, value) in &self.vidx {
            insert(name, SymbolKind::VirtualIndex, Entry::Number(*value));
        }
        for (name, value) in &self.field {
            insert(name, SymbolKind::Field, Entry::Number(*value));
        }
        for (name, value) in &self.constant {
            insert(name, SymbolKind::Constant, Entry::Number(*value));
        }

        (entries, warnings)
    }
}

/// A profile with its inheritance chain applied.
#[derive(Debug, Clone)]
pub struct Profile {
    version: Version,
    description: String,
    /// Oldest ancestor first, ending with this profile's own version.
    lineage: Vec<Version>,
    entries: BTreeMap<SymbolId, Entry>,
    warnings: Vec<ProfileWarning>,
}

impl Profile {
    /// Flattens a chain of profiles, oldest ancestor first.
    ///
    /// Later files override earlier ones per symbol, which is what makes a
    /// new version's profile short: it lists the handful of symbols that
    /// actually moved.
    pub fn flatten(chain: &[ProfileFile]) -> Result<Self, ProfileError> {
        let leaf = chain.last().ok_or(ProfileError::EmptyChain)?;

        let mut entries = BTreeMap::new();
        let mut warnings = Vec::new();

        for file in chain {
            let (file_entries, file_warnings) = file.entries();
            entries.extend(file_entries);
            warnings.extend(file_warnings);
        }

        Ok(Self {
            version: leaf.version,
            description: leaf.description.clone(),
            lineage: chain.iter().map(|file| file.version).collect(),
            entries,
            warnings,
        })
    }

    pub fn version(&self) -> Version {
        self.version
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    /// The versions this profile is built from, oldest first.
    pub fn lineage(&self) -> &[Version] {
        &self.lineage
    }

    pub fn entry(&self, id: SymbolId) -> Option<&Entry> {
        self.entries.get(&id)
    }

    pub fn entries(&self) -> impl Iterator<Item = (SymbolId, &Entry)> {
        self.entries.iter().map(|(id, entry)| (*id, entry))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Problems found while flattening, none of which stopped the profile
    /// loading. Worth logging once at startup.
    pub fn warnings(&self) -> &[ProfileWarning] {
        &self.warnings
    }

    /// Catalogue symbols this profile says nothing about.
    ///
    /// Every one of these will fail to resolve, so any module requiring one
    /// will be switched off. Listing them is how a new version's profile gets
    /// filled in.
    pub fn unmentioned(&self) -> Vec<SymbolId> {
        catalogue::all()
            .map(|(id, _)| id)
            .filter(|id| !self.entries.contains_key(id))
            .collect()
    }
}

/// Something wrong with a profile that did not stop it loading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileWarning {
    /// A name that is not in the catalogue, usually a typo or a symbol that
    /// has since been removed.
    UnknownSymbol { name: String },
    /// A known symbol declared under the wrong kind's section.
    WrongSection { name: String, declared: SymbolKind, actual: SymbolKind },
}

impl fmt::Display for ProfileWarning {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownSymbol { name } => {
                write!(formatter, "{name:?} is not in the catalogue")
            }
            Self::WrongSection { name, declared, actual } => {
                write!(formatter, "{name:?} is declared under [{declared}] but is a {actual}")
            }
        }
    }
}

/// Why a profile could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileError {
    /// The TOML did not parse, or did not match the schema.
    Malformed(String),
    /// `extends` named a profile that is not present.
    MissingParent { profile: String, parent: String },
    /// `extends` forms a loop.
    CircularInheritance { chain: Vec<String> },
    /// No profile is registered for the requested version.
    NotFound(String),
    /// A chain with nothing in it, which callers cannot construct.
    EmptyChain,
}

impl fmt::Display for ProfileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(reason) => write!(formatter, "malformed profile: {reason}"),
            Self::MissingParent { profile, parent } => {
                write!(formatter, "profile {profile:?} extends {parent:?}, which is not present")
            }
            Self::CircularInheritance { chain } => {
                write!(formatter, "profile inheritance forms a loop: {}", chain.join(" -> "))
            }
            Self::NotFound(version) => write!(formatter, "no profile for {version}"),
            Self::EmptyChain => formatter.write_str("empty inheritance chain"),
        }
    }
}

impl std::error::Error for ProfileError {}

/// Walks an `extends` chain, rejecting loops.
///
/// Returns keys oldest ancestor first, which is the order
/// [`Profile::flatten`] expects.
pub(crate) fn lineage_of(
    start: &str,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Vec<String>, ProfileError> {
    let mut chain = vec![start.to_owned()];
    let mut seen = BTreeSet::from([start.to_owned()]);
    let mut current = start.to_owned();

    while let Some(parent) = lookup(&current) {
        if !seen.insert(parent.clone()) {
            chain.push(parent);
            return Err(ProfileError::CircularInheritance { chain });
        }

        chain.push(parent.clone());
        current = parent;
    }

    chain.reverse();
    Ok(chain)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"
        version = "1.21.50"
        description = "base"

        [function."GameMode::tick"]
        pattern = "48 89 5C 24 ?"
        rva = 0x1000

        [function."Level::tick"]
        rva = 0x2000

        [vidx]
        "Actor::normalTick" = 31

        [field]
        "Actor::position" = 0x88
    "#;

    const CHILD: &str = r#"
        version = "1.21.60"
        extends = "1.21.50"

        [field]
        "Actor::position" = 0x90
    "#;

    #[test]
    fn a_profile_parses_into_catalogue_entries() {
        let file = ProfileFile::parse(BASE).unwrap();
        let profile = Profile::flatten(&[file]).unwrap();

        assert_eq!(profile.version(), Version::release(1, 21, 50));
        assert_eq!(profile.len(), 4);
        assert!(profile.warnings().is_empty(), "{:?}", profile.warnings());
    }

    #[test]
    fn hexadecimal_and_decimal_numbers_both_work() {
        let profile = Profile::flatten(&[ProfileFile::parse(BASE).unwrap()]).unwrap();

        let position = catalogue::field::ACTOR_POSITION.id();
        assert_eq!(profile.entry(position), Some(&Entry::Number(0x88)));

        let tick = catalogue::vidx::ACTOR_NORMAL_TICK.id();
        assert_eq!(profile.entry(tick), Some(&Entry::Number(31)));
    }

    #[test]
    fn a_child_overrides_only_what_it_states() {
        let chain =
            [ProfileFile::parse(BASE).unwrap(), ProfileFile::parse(CHILD).unwrap()];
        let profile = Profile::flatten(&chain).unwrap();

        assert_eq!(profile.version(), Version::release(1, 21, 60));
        assert_eq!(profile.lineage(), [Version::release(1, 21, 50), Version::release(1, 21, 60)]);

        // Overridden.
        assert_eq!(
            profile.entry(catalogue::field::ACTOR_POSITION.id()),
            Some(&Entry::Number(0x90))
        );
        // Inherited.
        assert_eq!(
            profile.entry(catalogue::vidx::ACTOR_NORMAL_TICK.id()),
            Some(&Entry::Number(31))
        );
    }

    #[test]
    fn unknown_names_are_warned_about_not_fatal() {
        let text = r#"
            version = "1.21.50"
            [vidx]
            "Ghost::method" = 3
        "#;

        let profile = Profile::flatten(&[ProfileFile::parse(text).unwrap()]).unwrap();

        assert!(profile.is_empty());
        assert_eq!(
            profile.warnings(),
            [ProfileWarning::UnknownSymbol { name: "Ghost::method".to_owned() }]
        );
    }

    #[test]
    fn a_symbol_in_the_wrong_section_is_warned_about() {
        let text = r#"
            version = "1.21.50"
            [field]
            "GameMode::tick" = 8
        "#;

        let profile = Profile::flatten(&[ProfileFile::parse(text).unwrap()]).unwrap();

        assert!(profile.is_empty());
        assert!(matches!(profile.warnings(), [ProfileWarning::WrongSection { .. }]));
    }

    #[test]
    fn unknown_keys_are_rejected_so_typos_are_loud() {
        let text = r#"
            version = "1.21.50"
            [function."Level::tick"]
            patern = "48"
        "#;

        assert!(matches!(ProfileFile::parse(text), Err(ProfileError::Malformed(_))));
    }

    #[test]
    fn unmentioned_symbols_are_reported() {
        let profile = Profile::flatten(&[ProfileFile::parse(BASE).unwrap()]).unwrap();
        let missing = profile.unmentioned();

        assert_eq!(missing.len(), catalogue::COUNT - profile.len());
        assert!(!missing.contains(&catalogue::func::GAME_MODE_TICK.id()));
    }

    #[test]
    fn lineage_walks_from_the_oldest_ancestor() {
        let parents = |key: &str| match key {
            "c" => Some("b".to_owned()),
            "b" => Some("a".to_owned()),
            _ => None,
        };

        assert_eq!(lineage_of("c", parents).unwrap(), ["a", "b", "c"]);
        assert_eq!(lineage_of("a", parents).unwrap(), ["a"]);
    }

    #[test]
    fn circular_inheritance_is_detected() {
        let parents = |key: &str| match key {
            "a" => Some("b".to_owned()),
            "b" => Some("a".to_owned()),
            _ => None,
        };

        assert!(matches!(
            lineage_of("a", parents),
            Err(ProfileError::CircularInheritance { .. })
        ));
    }
}
