//! Which versions to list, which of them are on disk, and removing one.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::fs;
use std::path::{self, Path, PathBuf};

use crate::error::{Error, Result};
use crate::install::{client_jar, incomplete_marker, is_installed, version_dir};
use crate::loader::{Loader, read_profile};
use crate::manifest::{ManifestVersion, VersionManifest, VersionType};
use crate::settings::Preferences;
use crate::version_id::VersionId;

/// Versions listed after this one count as old.
const FIRST_MODERN: &str = "1.7.10";

/// What is on disk of one version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalVersion {
    Installed,
    /// A download that was cancelled or failed.
    Incomplete,
}

pub type LocalVersions = BTreeMap<String, LocalVersion>;

/// The versions to offer, in the order of the manifest, newest first.
///
/// Old alpha and beta versions are never offered: they use the legacy asset
/// layout, which cannot be installed yet.
pub fn visible_versions<'a>(
    manifest: &'a VersionManifest,
    preferences: &Preferences,
    local: &LocalVersions,
) -> Vec<&'a ManifestVersion> {
    let first_old = manifest
        .versions
        .iter()
        .position(|version| version.id == FIRST_MODERN)
        .map_or(usize::MAX, |index| index + 1);
    let wanted = |(index, version): &(usize, &ManifestVersion)| {
        let kind = match version.kind {
            VersionType::Release => true,
            VersionType::Snapshot => preferences.snapshots,
            _ => false,
        };
        kind && (preferences.old_releases || *index < first_old)
            && (!preferences.only_installed
                || local.get(&version.id) == Some(&LocalVersion::Installed))
    };
    let versions = manifest.versions.iter().enumerate();
    versions
        .filter(wanted)
        .map(|(_, version)| version)
        .collect()
}

/// Looks through `versions/` for game files.
pub fn local_versions(data_dir: &Path) -> LocalVersions {
    let mut local = LocalVersions::new();
    let Ok(entries) = fs::read_dir(data_dir.join("versions")) else {
        return local;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(Ok(id)) = name.to_str().map(VersionId::new) else {
            continue;
        };
        let state = if incomplete_marker(data_dir, &id).exists() {
            LocalVersion::Incomplete
        } else if let Ok(Some(profile)) = read_profile(data_dir, &id) {
            // A loader version needs the vanilla one. Only NeoForge also has a
            // jar of its own.
            let own_jar = Loader::of_id(id.as_str()) != Some(Loader::NeoForge)
                || client_jar(data_dir, &id).is_file();
            match VersionId::new(&profile.inherits_from) {
                Ok(game) if own_jar && is_installed(data_dir, &game) => LocalVersion::Installed,
                _ => LocalVersion::Incomplete,
            }
        } else if client_jar(data_dir, &id).is_file() {
            LocalVersion::Installed
        } else {
            // Only the cached version JSON.
            continue;
        };
        local.insert(id.to_string(), state);
    }
    local
}

/// An installed or partly installed mod loader version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModdedVersion {
    pub loader: Loader,
    /// The ID to launch.
    pub id: String,
    /// The Minecraft version.
    pub game: String,
    /// The version of the loader.
    pub version: String,
    pub state: LocalVersion,
}

/// The mod loader versions on disk, by Minecraft version and loader.
///
/// There is normally one for each pair. An update that did not finish leaves a
/// second one: see [`current_modded`].
pub fn modded_versions(data_dir: &Path) -> Vec<ModdedVersion> {
    let mut versions: Vec<_> = local_versions(data_dir)
        .into_iter()
        .filter_map(|(id, state)| {
            let profile = read_profile(data_dir, &VersionId::new(&id).ok()?).ok()??;
            Some(ModdedVersion {
                loader: Loader::of_id(&id)?,
                version: profile.loader_version()?.to_owned(),
                game: profile.inherits_from,
                id,
                state,
            })
        })
        .collect();
    // The one to use comes first: installed, then the newest loader.
    let numbers = |version: &str| -> Vec<u64> {
        let parts = version.split(|c: char| !c.is_ascii_digit());
        parts.filter_map(|part| part.parse().ok()).collect()
    };
    versions.sort_by_cached_key(|version| {
        let incomplete = version.state != LocalVersion::Installed;
        (
            version.game.clone(),
            version.loader,
            incomplete,
            Reverse(numbers(&version.version)),
        )
    });
    versions
}

/// One version for each Minecraft version and loader: the installed one with
/// the newest loader.
pub fn current_modded(versions: &[ModdedVersion]) -> Vec<&ModdedVersion> {
    let mut current: Vec<&ModdedVersion> = Vec::new();
    for version in versions {
        if current
            .last()
            .is_none_or(|last| last.game != version.game || last.loader != version.loader)
        {
            current.push(version);
        }
    }
    current
}

/// Deletes every version of `loader` for the Minecraft version `game`. Mods and
/// worlds are in the game folder and stay.
pub fn delete_loader(data_dir: &Path, loader: Loader, game: &str, game_dir: &Path) -> Result<()> {
    for version in modded_versions(data_dir) {
        if version.loader == loader && version.game == game {
            delete_version(data_dir, &VersionId::new(&version.id)?, game_dir)?;
        }
    }
    Ok(())
}

/// Deletes `versions/<id>`, and nothing that other versions or the player use:
/// libraries, assets, Java and worlds stay.
///
/// A version that an installed mod loader is built on is not deleted.
pub fn delete_version(data_dir: &Path, id: &VersionId, game_dir: &Path) -> Result<()> {
    let dir = version_dir(data_dir, id);
    let refuse = |reason| {
        Err(Error::Protected {
            path: dir.clone(),
            reason,
        })
    };
    // Windows ignores case in file names, so the comparison does too.
    let comparable = |path: &Path| {
        let path = path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        PathBuf::from(path.to_string_lossy().to_ascii_lowercase())
    };
    if comparable(game_dir).starts_with(comparable(&dir)) {
        return refuse("the game folder is inside it");
    }
    if dir.join("saves").exists() {
        return refuse("it contains worlds");
    }
    // Windows ignores case here too.
    let needed = modded_versions(data_dir)
        .iter()
        .any(|version| version.game.eq_ignore_ascii_case(id.as_str()));
    if needed {
        return refuse("a mod loader is installed for it, delete that first");
    }
    fs::remove_dir_all(&dir).map_err(|source| Error::Io { path: dir, source })?;
    // Usually there is none.
    let _ = fs::remove_file(incomplete_marker(data_dir, id));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> VersionManifest {
        let version = |id: &str, kind: &str| {
            serde_json::json!({
                "id": id, "type": kind, "url": "u", "time": "t", "releaseTime": "r", "sha1": "00"
            })
        };
        serde_json::from_value(serde_json::json!({
            "latest": { "release": "26.4.1", "snapshot": "26.4.1-rc-1" },
            "versions": [
                version("26.4.1", "release"),
                version("26.4.1-rc-1", "snapshot"),
                version("1.7.10", "release"),
                version("14w01a", "snapshot"),
                version("1.6.4", "release"),
                version("b1.7.3", "old_beta"),
                version("x", "something_new"),
            ]
        }))
        .unwrap()
    }

    fn ids(preferences: Preferences, local: &LocalVersions) -> Vec<String> {
        let manifest = manifest();
        let visible = visible_versions(&manifest, &preferences, local);
        visible.iter().map(|version| version.id.clone()).collect()
    }

    #[test]
    fn releases_from_1_7_10_are_listed_by_default() {
        let none = LocalVersions::new();

        assert_eq!(ids(Preferences::default(), &none), ["26.4.1", "1.7.10"]);
    }

    #[test]
    fn filters_add_snapshots_and_old_releases() {
        let none = LocalVersions::new();
        let snapshots = Preferences {
            snapshots: true,
            ..Preferences::default()
        };
        let both = Preferences {
            old_releases: true,
            ..snapshots.clone()
        };

        assert_eq!(ids(snapshots, &none), ["26.4.1", "26.4.1-rc-1", "1.7.10"]);
        assert_eq!(
            ids(both, &none),
            ["26.4.1", "26.4.1-rc-1", "1.7.10", "14w01a", "1.6.4"]
        );
    }

    #[test]
    fn only_complete_installations_count_as_installed() {
        let local = LocalVersions::from([
            ("26.4.1".to_owned(), LocalVersion::Incomplete),
            ("1.7.10".to_owned(), LocalVersion::Installed),
        ]);
        let preferences = Preferences {
            only_installed: true,
            ..Preferences::default()
        };

        assert_eq!(ids(preferences, &local), ["1.7.10"]);
    }

    fn put(root: &Path, path: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "x").unwrap();
    }

    #[test]
    fn local_versions_are_read_from_disk() {
        let root = tempfile::tempdir().unwrap();
        put(root.path(), "versions/1.0/1.0.jar");
        put(root.path(), "versions/2.0/2.0.jar");
        put(root.path(), "incomplete/2.0");
        put(root.path(), "versions/3.0/3.0.json");

        assert_eq!(
            local_versions(root.path()),
            LocalVersions::from([
                ("1.0".to_owned(), LocalVersion::Installed),
                ("2.0".to_owned(), LocalVersion::Incomplete),
            ])
        );
    }

    #[test]
    fn deleting_a_version_leaves_everything_shared() {
        let root = tempfile::tempdir().unwrap();
        for path in [
            "versions/1.0/1.0.jar",
            "versions/1.0/natives/a.dll",
            "versions/2.0/2.0.jar",
            "libraries/a.jar",
            "assets/objects/aa/aa",
            "game/saves/world/level.dat",
        ] {
            put(root.path(), path);
        }
        let id = VersionId::new("1.0").unwrap();

        delete_version(root.path(), &id, &root.path().join("game")).unwrap();

        assert!(!root.path().join("versions/1.0").exists());
        for kept in [
            "versions/2.0/2.0.jar",
            "libraries/a.jar",
            "assets/objects/aa/aa",
            "game/saves/world/level.dat",
        ] {
            assert!(root.path().join(kept).is_file(), "{kept}");
        }
    }

    #[test]
    fn a_version_folder_with_worlds_is_not_deleted() {
        let root = tempfile::tempdir().unwrap();
        let id = VersionId::new("1.0").unwrap();
        put(root.path(), "versions/1.0/1.0.jar");
        let inside = root.path().join("versions/1.0/play");

        let error = delete_version(root.path(), &id, &inside).unwrap_err();
        assert!(matches!(error, Error::Protected { .. }));

        put(root.path(), "versions/1.0/saves/world/level.dat");
        let error = delete_version(root.path(), &id, &root.path().join("game")).unwrap_err();
        assert!(matches!(error, Error::Protected { .. }));
        assert!(root.path().join("versions/1.0/1.0.jar").is_file());
    }
}
