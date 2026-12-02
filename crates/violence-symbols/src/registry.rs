//! Where profiles come from, and which one a given build gets.
//!
//! Profiles ship inside the binary, and may also be dropped into the client's
//! data directory at runtime. The directory wins, so a build that shifts a
//! signature can be fixed by editing a text file rather than recompiling —
//! which is exactly the loop the IDA tooling in `tools/` is built around.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use violence_core::version::Version;

use crate::profile::{lineage_of, Profile, ProfileError, ProfileFile};

include!(concat!(env!("OUT_DIR"), "/profiles.rs"));

/// How well the chosen profile matches the running build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// A profile for exactly this release.
    Exact,
    /// The newest profile older than this build. Signatures often still
    /// resolve; anything that does not will disable the modules that need it.
    Approximate { profile: Version, game: Version },
}

impl Fit {
    pub const fn is_exact(self) -> bool {
        matches!(self, Self::Exact)
    }
}

impl fmt::Display for Fit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exact => formatter.write_str("exact match"),
            Self::Approximate { profile, game } => {
                write!(formatter, "no profile for {game}, falling back to {profile}")
            }
        }
    }
}

/// A profile chosen for a particular build.
#[derive(Debug, Clone)]
pub struct Selection {
    pub profile: Profile,
    pub fit: Fit,
}

/// Every profile the client knows about, keyed by release string.
#[derive(Debug, Clone, Default)]
pub struct ProfileRegistry {
    files: BTreeMap<String, ProfileFile>,
}

impl ProfileRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// The profiles compiled into the binary.
    ///
    /// Returns the registry plus anything that failed to parse; a broken
    /// profile must not stop the working ones loading.
    pub fn embedded() -> (Self, Vec<LoadFailure>) {
        let mut registry = Self::new();
        let mut failures = Vec::new();

        for (stem, text) in EMBEDDED {
            if let Err(failure) = registry.insert_text(stem, text) {
                failures.push(failure);
            }
        }

        (registry, failures)
    }

    /// Adds every `.toml` in `directory`, overriding embedded profiles for the
    /// same release.
    pub fn load_directory(&mut self, directory: &Path) -> Vec<LoadFailure> {
        let Ok(entries) = std::fs::read_dir(directory) else {
            return Vec::new();
        };

        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|kind| kind == "toml"))
            .collect();
        paths.sort();

        let mut failures = Vec::new();

        for path in paths {
            let stem = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or("?").to_owned();

            match std::fs::read_to_string(&path) {
                Ok(text) => {
                    if let Err(failure) = self.insert_text(&stem, &text) {
                        failures.push(failure);
                    }
                }
                Err(error) => failures.push(LoadFailure {
                    source: stem,
                    reason: ProfileError::Malformed(error.to_string()),
                }),
            }
        }

        failures
    }

    fn insert_text(&mut self, source: &str, text: &str) -> Result<(), LoadFailure> {
        let file = ProfileFile::parse(text)
            .map_err(|reason| LoadFailure { source: source.to_owned(), reason })?;

        self.files.insert(file.version.to_release().release_string(), file);
        Ok(())
    }

    /// Adds an already-parsed profile. Mostly useful in tests.
    pub fn insert(&mut self, file: ProfileFile) {
        self.files.insert(file.version.to_release().release_string(), file);
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Every release a profile exists for, oldest first.
    pub fn versions(&self) -> Vec<Version> {
        let mut versions: Vec<Version> = self.files.values().map(|file| file.version).collect();
        versions.sort_unstable();
        versions
    }

    /// Flattens the profile for `release`, applying its `extends` chain.
    pub fn resolve(&self, release: &str) -> Result<Profile, ProfileError> {
        if !self.files.contains_key(release) {
            return Err(ProfileError::NotFound(release.to_owned()));
        }

        let keys = lineage_of(release, |key| {
            self.files.get(key).and_then(|file| file.extends.clone())
        })?;

        let mut chain = Vec::with_capacity(keys.len());
        for key in &keys {
            let file = self.files.get(key).ok_or_else(|| ProfileError::MissingParent {
                profile: release.to_owned(),
                parent: key.clone(),
            })?;
            chain.push(file.clone());
        }

        Profile::flatten(&chain)
    }

    /// Chooses a profile for a running build.
    ///
    /// An exact release match is preferred. Failing that, the newest profile
    /// older than the build *within the same minor line* is used: patterns are
    /// version-tolerant by nature, so a 1.21.50 profile usually resolves most
    /// of the catalogue on 1.21.80, and whatever it misses simply disables the
    /// modules that needed it.
    ///
    /// The fallback deliberately stops at the minor boundary. Reaching across
    /// one — a 1.21 profile for a 1.22 build, never mind for something that is
    /// not Minecraft at all — is not a degraded match, it is a wrong one.
    pub fn select(&self, game: Version) -> Result<Selection, ProfileError> {
        let release = game.to_release();

        if self.files.contains_key(&release.release_string()) {
            let profile = self.resolve(&release.release_string())?;
            return Ok(Selection { profile, fit: Fit::Exact });
        }

        // `versions()` is sorted, so the last candidate at or below the build
        // is the newest profile that could apply.
        let fallback = self
            .versions()
            .into_iter()
            .rev()
            .find(|candidate| {
                *candidate <= release
                    && candidate.major() == release.major()
                    && candidate.minor() == release.minor()
            })
            .ok_or_else(|| ProfileError::NotFound(release.release_string()))?;

        let profile = self.resolve(&fallback.release_string())?;
        Ok(Selection { profile, fit: Fit::Approximate { profile: fallback, game } })
    }
}

/// A profile file that could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadFailure {
    /// The file stem or embedded key it came from.
    pub source: String,
    pub reason: ProfileError,
}

impl fmt::Display for LoadFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.source, self.reason)
    }
}

impl std::error::Error for LoadFailure {}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry_with(texts: &[&str]) -> ProfileRegistry {
        let mut registry = ProfileRegistry::new();
        for text in texts {
            registry.insert(ProfileFile::parse(text).unwrap());
        }
        registry
    }

    const V50: &str = r#"
        version = "1.21.50"
        [field]
        "Actor::position" = 0x88
    "#;

    const V60: &str = r#"
        version = "1.21.60"
        extends = "1.21.50"
        [field]
        "Actor::position" = 0x90
    "#;

    #[test]
    fn the_shipped_profiles_all_parse() {
        let (registry, failures) = ProfileRegistry::embedded();

        assert!(failures.is_empty(), "{failures:?}");
        assert!(!registry.is_empty(), "no profiles are shipped");

        for version in registry.versions() {
            registry.resolve(&version.release_string()).unwrap_or_else(|error| {
                panic!("{version} does not flatten: {error}");
            });
        }
    }

    #[test]
    fn an_exact_release_is_preferred() {
        let registry = registry_with(&[V50, V60]);
        let selection = registry.select(Version::new(1, 21, 60, 3)).unwrap();

        assert_eq!(selection.fit, Fit::Exact);
        assert_eq!(selection.profile.version(), Version::release(1, 21, 60));
    }

    #[test]
    fn a_newer_build_falls_back_to_the_newest_older_profile() {
        let registry = registry_with(&[V50, V60]);
        let game = Version::release(1, 21, 80);

        let selection = registry.select(game).unwrap();

        assert_eq!(
            selection.fit,
            Fit::Approximate { profile: Version::release(1, 21, 60), game }
        );
        assert_eq!(selection.profile.version(), Version::release(1, 21, 60));
    }

    #[test]
    fn a_build_older_than_every_profile_has_no_selection() {
        let registry = registry_with(&[V50, V60]);

        assert!(matches!(
            registry.select(Version::release(1, 21, 40)),
            Err(ProfileError::NotFound(_))
        ));
    }

    #[test]
    fn the_fallback_does_not_reach_across_a_minor_boundary() {
        let registry = registry_with(&[V50, V60]);

        // A 1.21 profile is not a degraded match for 1.22, it is a wrong one.
        assert!(registry.select(Version::release(1, 22, 0)).is_err());
        // And certainly not for something that is not Minecraft.
        assert!(registry.select(Version::release(10, 0, 26100)).is_err());
    }

    #[test]
    fn inheritance_is_applied_on_selection() {
        let registry = registry_with(&[V50, V60]);
        let profile = registry.select(Version::release(1, 21, 60)).unwrap().profile;

        assert_eq!(profile.lineage(), [Version::release(1, 21, 50), Version::release(1, 21, 60)]);
    }

    #[test]
    fn a_missing_parent_is_reported() {
        let orphan = r#"
            version = "1.21.70"
            extends = "1.21.65"
        "#;

        let registry = registry_with(&[orphan]);
        assert!(matches!(
            registry.resolve("1.21.70"),
            Err(ProfileError::MissingParent { .. })
        ));
    }

    #[test]
    fn a_broken_file_does_not_stop_the_others() {
        let mut registry = ProfileRegistry::new();

        let failure = registry.insert_text("broken", "this is not = = toml").unwrap_err();
        assert_eq!(failure.source, "broken");

        registry.insert_text("1.21.50", V50).unwrap();
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn a_directory_profile_overrides_an_embedded_one() {
        let directory = std::env::temp_dir().join("violence-profile-override-test");
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("1.21.50.toml"), V50.replace("0x88", "0xAA")).unwrap();

        let mut registry = registry_with(&[V50]);
        assert!(registry.load_directory(&directory).is_empty());

        let profile = registry.resolve("1.21.50").unwrap();
        let entry = profile.entry(crate::catalogue::field::ACTOR_POSITION.id()).unwrap();
        assert_eq!(entry, &crate::profile::Entry::Number(0xAA));

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_missing_directory_is_not_an_error() {
        let mut registry = ProfileRegistry::new();
        assert!(registry.load_directory(Path::new("no-such-directory")).is_empty());
    }
}
