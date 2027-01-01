//! What the launcher remembers between runs, in `launcher.json` in the data
//! directory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::account::{Account, AccountKind};
use crate::error::{Error, Result};
use crate::files::write_atomic;
#[cfg(debug_assertions)]
use crate::session::Session;

const FILE: &str = "launcher.json";
/// Where a damaged settings file is moved, so it is not simply lost.
const BACKUP: &str = "launcher.json.bak";

/// Accounts of these kinds only work in development builds.
#[cfg(debug_assertions)]
const OFFLINE: &str = "offline";
#[cfg(debug_assertions)]
const ELY: &str = "ely";

pub const MIN_MEMORY: u32 = 512;
pub const MAX_MEMORY: u32 = 16 * 1024;
pub const MAX_WINDOW_SIDE: u32 = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    /// `None` is the default, `game` inside the data directory.
    pub game_dir: Option<PathBuf>,
    pub width: u32,
    pub height: u32,
    pub fullscreen: bool,
    pub snapshots: bool,
    /// Versions older than 1.7.10.
    pub old_releases: bool,
    /// Installed Fabric versions.
    pub modified: bool,
    pub only_installed: bool,
    /// Largest heap in MiB. `None` is Auto: the version's own setting.
    pub memory: Option<u32>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            game_dir: None,
            // The size the game itself opens with.
            width: 854,
            height: 480,
            fullscreen: false,
            snapshots: false,
            old_releases: false,
            modified: true,
            only_installed: false,
            memory: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    kind: String,
    name: String,
    /// Only for accounts of a service. Their tokens are stored elsewhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    uuid: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub preferences: Preferences,
    /// Also holds accounts this build cannot use, so that saving keeps them.
    accounts: Vec<Entry>,
    /// The name of the selected account.
    account: Option<String>,
    /// Its kind, since two kinds may share a name.
    account_kind: Option<String>,
    /// The selected version. `None` is the latest release.
    pub version: Option<String>,
}

impl Settings {
    /// Reads the settings. A missing or damaged file gives the defaults, and a
    /// damaged one also a warning to show.
    pub fn load(data_dir: &Path) -> (Self, Option<String>) {
        let path = data_dir.join(FILE);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return (Self::default(), None);
            }
            Err(error) => {
                let warning = format!("Could not read the settings, using defaults: {error}");
                return (Self::default(), Some(warning));
            }
        };
        match serde_json::from_slice::<Self>(&bytes) {
            Ok(mut settings) => {
                settings.limit();
                (settings, None)
            }
            Err(_) => {
                let _ = fs::rename(&path, data_dir.join(BACKUP));
                let warning = format!(
                    "The settings file was damaged, so defaults are in use. \
                     The old file was kept as {BACKUP}."
                );
                (Self::default(), Some(warning))
            }
        }
    }

    /// Replaces the file as a whole, so it is never half written.
    pub fn save(&self, data_dir: &Path) -> Result<()> {
        let path = data_dir.join(FILE);
        let bytes = serde_json::to_vec_pretty(self).map_err(|source| Error::Json {
            what: "the settings".to_owned(),
            source,
        })?;
        write_atomic(&path, &bytes).map_err(|source| Error::Io { path, source })
    }

    fn limit(&mut self) {
        let preferences = &mut self.preferences;
        preferences.width = preferences.width.clamp(1, MAX_WINDOW_SIDE);
        preferences.height = preferences.height.clamp(1, MAX_WINDOW_SIDE);
        preferences.memory = preferences
            .memory
            .map(|memory| memory.clamp(MIN_MEMORY, MAX_MEMORY));
    }

    pub fn game_dir(&self, data_dir: &Path) -> PathBuf {
        let chosen = self.preferences.game_dir.clone();
        chosen.unwrap_or_else(|| data_dir.join("game"))
    }

    /// The accounts this build can play with. Release builds have none until
    /// ownership of the game can be checked.
    pub fn accounts(&self) -> Vec<Account> {
        self.accounts.iter().filter_map(usable).collect()
    }

    /// The selected account, or the first one.
    pub fn account(&self) -> Option<Account> {
        let accounts = self.accounts();
        let selected = accounts.iter().find(|account| {
            let kind = self.account_kind.as_deref();
            self.account.as_deref() == Some(account.name.as_str())
                && kind.is_none_or(|kind| kind == kind_name(account.kind))
        });
        selected.or_else(|| accounts.first()).cloned()
    }

    pub fn select_account(&mut self, account: &Account) {
        self.account = Some(account.name.clone());
        self.account_kind = Some(kind_name(account.kind).to_owned());
    }

    pub fn remove_account(&mut self, removed: &Account) {
        self.accounts
            .retain(|entry| !usable(entry).is_some_and(|account| account.is_same(removed)));
    }

    /// Adds and selects a stand-in account for testing.
    #[cfg(debug_assertions)]
    pub fn add_offline_account(&mut self, name: &str) -> Result<()> {
        // Checks the name.
        Session::development(name)?;
        self.add(Account {
            kind: AccountKind::Offline,
            name: name.to_owned(),
            uuid: None,
        });
        Ok(())
    }

    /// Adds and selects an account, or updates the name of one already there.
    #[cfg(debug_assertions)]
    pub fn add(&mut self, new: Account) {
        let entry = Entry {
            kind: kind_name(new.kind).to_owned(),
            name: new.name.clone(),
            uuid: new.uuid.clone(),
        };
        let existing = self
            .accounts
            .iter_mut()
            .find(|entry| usable(entry).is_some_and(|account| account.is_same(&new)));
        match existing {
            Some(existing) => *existing = entry,
            None => self.accounts.push(entry),
        }
        self.select_account(&new);
    }
}

#[cfg(debug_assertions)]
fn usable(entry: &Entry) -> Option<Account> {
    let kind = match entry.kind.as_str() {
        OFFLINE => AccountKind::Offline,
        ELY if entry.uuid.is_some() => AccountKind::Ely,
        _ => return None,
    };
    Some(Account {
        kind,
        name: entry.name.clone(),
        uuid: entry.uuid.clone(),
    })
}

#[cfg(not(debug_assertions))]
fn usable(_entry: &Entry) -> Option<Account> {
    None
}

fn kind_name(kind: AccountKind) -> &'static str {
    match kind {
        AccountKind::Offline => "offline",
        #[cfg(debug_assertions)]
        AccountKind::Ely => ELY,
    }
}

/// `%APPDATA%\better-legacy` on Windows, the XDG data directory elsewhere.
pub fn default_data_dir() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let base = if cfg!(windows) {
        var("APPDATA")
    } else {
        var("XDG_DATA_HOME").or_else(|| var("HOME").map(|home| home.join(".local/share")))
    };
    base.map(|base| base.join("better-legacy"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file written by a development build.
    const WITH_OFFLINE_ACCOUNT: &str = r#"{
        "accounts": [
            { "kind": "offline", "name": "Steve" },
            { "kind": "ely", "name": "Alex", "uuid": "00000000000000000000000000000001" }
        ],
        "account": "Steve",
        "version": "26.4.1"
    }"#;

    #[test]
    fn a_missing_file_gives_the_defaults() {
        let dir = tempfile::tempdir().unwrap();

        assert_eq!(Settings::load(dir.path()), (Settings::default(), None));
    }

    #[test]
    fn everything_survives_a_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Settings {
            preferences: Preferences {
                game_dir: Some(dir.path().join("Thư mục game")),
                width: 1280,
                height: 720,
                fullscreen: true,
                snapshots: true,
                old_releases: true,
                modified: false,
                only_installed: true,
                memory: Some(4096),
            },
            version: Some("26.4.1".to_owned()),
            ..Settings::default()
        };
        settings.accounts.push(Entry {
            kind: "offline".to_owned(),
            name: "Steve".to_owned(),
            uuid: None,
        });
        settings.account = Some("Steve".to_owned());

        settings.save(dir.path()).unwrap();

        assert_eq!(Settings::load(dir.path()), (settings, None));
    }

    #[test]
    fn a_damaged_file_gives_the_defaults_and_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(FILE), "{\"preferences\":").unwrap();

        let (settings, warning) = Settings::load(dir.path());

        assert_eq!(settings, Settings::default());
        assert!(warning.unwrap().contains(BACKUP));
        assert!(dir.path().join(BACKUP).is_file());
    }

    #[test]
    fn missing_fields_and_impossible_values_are_repaired() {
        let dir = tempfile::tempdir().unwrap();
        let json = r#"{ "preferences": { "width": 0, "memory": 1 }, "added_later": 1 }"#;
        fs::write(dir.path().join(FILE), json).unwrap();

        let (settings, warning) = Settings::load(dir.path());

        assert_eq!(warning, None);
        assert_eq!(settings.preferences.width, 1);
        assert_eq!(settings.preferences.height, 480);
        // Added with Fabric, and on for settings saved before it.
        assert!(settings.preferences.modified);
        assert_eq!(settings.preferences.memory, Some(MIN_MEMORY));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn development_builds_play_with_offline_accounts() {
        let mut settings = Settings::default();
        assert!(settings.add_offline_account("not a name").is_err());

        settings.add_offline_account("Alex").unwrap();
        settings.add_offline_account("Steve").unwrap();
        settings.add_offline_account("Steve").unwrap();

        let name = |settings: &Settings| settings.account().unwrap().name;
        assert_eq!(settings.accounts().len(), 2);
        assert_eq!(name(&settings), "Steve");

        settings.remove_account(&settings.account().unwrap());
        assert_eq!(name(&settings), "Alex");
    }

    /// Run with `cargo test --release`.
    #[cfg(not(debug_assertions))]
    #[test]
    fn release_builds_have_no_offline_or_ely_account() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(FILE), WITH_OFFLINE_ACCOUNT).unwrap();

        let (settings, warning) = Settings::load(dir.path());

        assert_eq!(warning, None);
        assert!(settings.accounts().is_empty());
        assert_eq!(settings.account(), None);
    }

    #[test]
    fn saving_keeps_accounts_of_the_other_build() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(FILE), WITH_OFFLINE_ACCOUNT).unwrap();

        let (settings, _) = Settings::load(dir.path());
        settings.save(dir.path()).unwrap();

        let saved = fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(saved.contains("\"Steve\""));
    }
}
