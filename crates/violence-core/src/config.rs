//! On-disk client configuration.
//!
//! The document is deliberately dumb: a map of module identifier to that
//! module's persisted state. Modules describe themselves through their
//! [`SettingGroup`](crate::setting::SettingGroup), so adding a module or a
//! setting never touches this file.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::setting::Snapshot;

/// Where the client keeps its configuration and logs, once chosen.
static DATA_DIRECTORY: OnceLock<PathBuf> = OnceLock::new();

/// Creates a directory, treating "it is already there" as success.
///
/// [`std::fs::create_dir_all`] normally does this, but it confirms an existing
/// path really is a directory by asking for its metadata — and a host that
/// cannot read the path gets `false` from that check and the raw
/// `ERROR_ALREADY_EXISTS` back. Minecraft is exactly such a host: it runs in an
/// app container, so a directory created by a normal process is visible to the
/// loader but not to `stat`.
pub fn ensure_directory(path: &Path) -> std::io::Result<()> {
    match std::fs::create_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

/// Whether the client can actually put files in `path`.
///
/// Answered by writing one, because on Windows the only reliable way to know
/// whether a sandboxed process may write somewhere is to try.
pub fn is_writable(path: &Path) -> bool {
    if ensure_directory(path).is_err() {
        return false;
    }

    let probe = path.join(".violence-write-probe");
    let allowed = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);

    allowed
}

/// Fixes where the client's data lives.
///
/// Called once at startup, before anything reads [`data_directory`]. Returns
/// `false` if the location was already settled, in which case the argument is
/// ignored.
pub fn set_data_directory(path: PathBuf) -> bool {
    DATA_DIRECTORY.set(path).is_ok()
}

/// The folder the client keeps its configuration and logs in.
///
/// Whoever bootstraps the client is expected to pick one it can write to with
/// [`set_data_directory`]; the `%APPDATA%` path here is only the fallback for
/// hosts that never bothered.
pub fn data_directory() -> PathBuf {
    DATA_DIRECTORY.get().cloned().unwrap_or_else(default_data_directory)
}

/// The conventional location, used when nothing better was chosen.
pub fn default_data_directory() -> PathBuf {
    std::env::var_os("APPDATA")
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
        .join("Violence")
}

/// What a module remembers between sessions.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModuleState {
    /// Whether the module was left switched on.
    #[serde(default)]
    pub enabled: bool,
    /// Non-default settings, keyed by [`Setting::key`](crate::setting::Setting::key).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: Snapshot,
}

/// Everything the client remembers between sessions.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    /// Keyed by module identifier.
    #[serde(default)]
    pub modules: BTreeMap<String, ModuleState>,
}

impl Config {
    /// The state stored for `module_id`, if any.
    pub fn module(&self, module_id: &str) -> Option<&ModuleState> {
        self.modules.get(module_id)
    }

    /// Replaces the state stored for `module_id`.
    pub fn set_module(&mut self, module_id: &str, state: ModuleState) {
        self.modules.insert(module_id.to_owned(), state);
    }

    /// Reads a config, treating a missing file as an empty one.
    ///
    /// A first run and a deleted config are the same thing to a caller, so
    /// neither is an error.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default())
            }
            Err(error) => return Err(ConfigError::Read(error)),
        };

        toml::from_str(&text).map_err(ConfigError::Parse)
    }

    /// Writes the config, replacing any existing file atomically.
    ///
    /// The game can be killed at any moment; writing through a temporary file
    /// means a crash mid-save cannot leave a half-written config behind.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            ensure_directory(parent).map_err(ConfigError::Write)?;
        }

        let text = toml::to_string_pretty(self).map_err(ConfigError::Serialise)?;
        let temporary = path.with_extension("toml.tmp");

        std::fs::write(&temporary, text).map_err(ConfigError::Write)?;
        std::fs::rename(&temporary, path).map_err(ConfigError::Write)
    }
}

/// Why the config could not be read or written.
#[derive(Debug)]
pub enum ConfigError {
    Read(std::io::Error),
    Write(std::io::Error),
    Parse(toml::de::Error),
    Serialise(toml::ser::Error),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(error) => write!(formatter, "could not read config: {error}"),
            Self::Write(error) => write!(formatter, "could not write config: {error}"),
            Self::Parse(error) => write!(formatter, "malformed config: {error}"),
            Self::Serialise(error) => write!(formatter, "could not serialise config: {error}"),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read(error) | Self::Write(error) => Some(error),
            Self::Parse(error) => Some(error),
            Self::Serialise(error) => Some(error),
        }
    }
}

/// Where the client's configuration lives.
///
/// One file, and that is the whole design. The client had named profiles for
/// a while, with a second file recording which of them was current; it meant
/// that "what are my settings" had two answers — the one on screen and the one
/// that would come back — and every operation had to keep them agreeing.
/// A single file cannot disagree with itself.
///
/// It sits in a `settings` sub-directory rather than in the data directory
/// itself, and that is not cosmetic: the data directory also holds *symbol*
/// profiles, which describe a game build rather than a person's preferences
/// and are read by an entirely different loader. Sharing one directory meant
/// every launch tried to parse the settings as a symbol profile and logged an
/// error for it.
#[derive(Debug, Clone)]
pub struct ConfigFile {
    path: PathBuf,
}

/// What the file has been called since there was only one of them.
const CONFIG_NAME: &str = "config.toml";

/// The profile the client used to load when profiles existed.
///
/// Read only when there is no `config.toml` yet, so that upgrading does not
/// silently throw away settings somebody spent time on. Nothing writes it any
/// more, so the first save leaves it behind for good.
const FORMER_DEFAULT: &str = "default.toml";

impl ConfigFile {
    /// The config under `directory`.
    pub fn new(directory: &Path) -> Self {
        Self { path: directory.join("settings").join(CONFIG_NAME) }
    }

    /// The config under [`data_directory`].
    pub fn default_location() -> Self {
        Self::new(&data_directory())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads the config, or an empty one if there is nothing to read.
    pub fn load(&self) -> Result<Config, ConfigError> {
        if self.path.exists() {
            return Config::load(&self.path);
        }

        match self.path.with_file_name(FORMER_DEFAULT) {
            former if former.exists() => Config::load(&former),
            _ => Ok(Config::default()),
        }
    }

    /// Writes the config.
    pub fn save(&self, config: &Config) -> Result<(), ConfigError> {
        config.save(&self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setting::StoredValue;

    fn temporary_directory(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!("violence-config-test-{name}"));
        let _ = std::fs::remove_dir_all(&directory);
        directory
    }

    #[test]
    fn ensuring_a_directory_twice_is_not_an_error() {
        let directory = temporary_directory("ensure");

        ensure_directory(&directory).unwrap();
        ensure_directory(&directory).unwrap();
        assert!(directory.is_dir());

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn writability_is_answered_by_trying() {
        let directory = temporary_directory("writable");
        assert!(is_writable(&directory));

        // The probe must not be left behind.
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 0);

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_path_that_cannot_be_created_is_not_writable() {
        // A directory whose parent is a file cannot be created anywhere.
        let directory = temporary_directory("blocked");
        std::fs::create_dir_all(&directory).unwrap();
        let blocker = directory.join("a-file");
        std::fs::write(&blocker, b"not a directory").unwrap();

        assert!(!is_writable(&blocker.join("child")));

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn the_data_directory_falls_back_to_the_conventional_path() {
        // `set_data_directory` is process-wide and other tests must not depend
        // on it, so only the default is exercised here.
        assert!(default_data_directory().ends_with("Violence"));
    }

    #[test]
    fn missing_files_load_as_an_empty_config() {
        let config = Config::load(Path::new("does-not-exist.toml")).unwrap();
        assert!(config.modules.is_empty());
    }

    fn sample() -> Config {
        let mut config = Config::default();
        config.set_module(
            "zoom",
            ModuleState {
                enabled: true,
                settings: Snapshot::from([("amount".to_owned(), StoredValue::Decimal(4.0))]),
            },
        );
        config
    }

    #[test]
    fn the_config_round_trips_through_disk() {
        let directory = temporary_directory("round-trip");
        let file = ConfigFile::new(&directory);

        file.save(&sample()).unwrap();
        let loaded = file.load().unwrap();

        let state = loaded.module("zoom").expect("zoom state");
        assert!(state.enabled);
        assert_eq!(state.settings["amount"], StoredValue::Decimal(4.0));

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_config_that_does_not_exist_yet_loads_as_empty() {
        let directory = temporary_directory("absent");
        assert!(ConfigFile::new(&directory).load().unwrap().modules.is_empty());

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn settings_saved_under_the_old_profile_name_are_still_found() {
        // Upgrading from the version that had named profiles must not throw
        // away the settings somebody had already made.
        let directory = temporary_directory("former");
        let file = ConfigFile::new(&directory);

        sample().save(&file.path().with_file_name(FORMER_DEFAULT)).unwrap();

        let loaded = file.load().unwrap();
        assert!(loaded.module("zoom").expect("zoom state").enabled);

        // And once there is a config of its own, that is what is read.
        file.save(&Config::default()).unwrap();
        assert!(file.load().unwrap().modules.is_empty());

        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn the_config_keeps_out_of_the_symbol_profiles_directory() {
        let directory = temporary_directory("layout");
        let file = ConfigFile::new(&directory);

        assert_eq!(file.path().parent().unwrap(), directory.join("settings"));
    }
}
