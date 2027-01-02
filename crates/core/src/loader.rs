//! Mod loaders. Fabric Meta and Quilt Meta serve a partial version JSON, a
//! "profile", which is merged with the vanilla version it inherits from.
//!
//! The profile is stored as `versions/<id>/<id>.json`, with the SHA1 of every
//! library filled in, so that an installed version needs no network.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::catalog::{LocalVersion, delete_version, local_versions, modded_versions};
use crate::download::Progress;
use crate::error::{Error, Result};
use crate::fetch::{Fetch, FetchStream};
use crate::files::write_atomic;
use crate::install::{Installer, incomplete_marker, version_dir};
use crate::manifest::VersionManifest;
use crate::neoforge;
use crate::paths;
use crate::pipeline::{Stage, Update};
use crate::store::MetadataStore;
use crate::version::{Arguments, Library, LibraryArtifact, LibraryDownloads, Rule, VersionInfo};
use crate::version_id::VersionId;

/// A mod loader. No vanilla ID starts like the IDs of one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Loader {
    Fabric,
    Quilt,
    NeoForge,
}

impl Loader {
    /// In the order they are listed.
    pub const ALL: [Self; 3] = [Self::Fabric, Self::Quilt, Self::NeoForge];

    pub fn name(self) -> &'static str {
        match self {
            Self::Fabric => "Fabric",
            Self::Quilt => "Quilt",
            Self::NeoForge => "NeoForge",
        }
    }

    /// How the ID of every version of this loader starts.
    pub fn id_prefix(self) -> &'static str {
        match self {
            Self::Fabric => "fabric-loader-",
            Self::Quilt => "quilt-loader-",
            Self::NeoForge => "neoforge-",
        }
    }

    /// The loader a version ID belongs to, if it is not a vanilla one.
    pub fn of_id(id: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|loader| id.starts_with(loader.id_prefix()))
    }

    /// Fabric Meta and Quilt Meta. NeoForge has no such service.
    fn meta_url(self) -> &'static str {
        match self {
            Self::Fabric => "https://meta.fabricmc.net/v2",
            Self::Quilt => "https://meta.quiltmc.org/v3",
            Self::NeoForge => "https://maven.neoforged.net",
        }
    }

    fn games_url(self) -> String {
        match self {
            Self::NeoForge => neoforge::VERSIONS_URL.to_owned(),
            _ => format!("{}/versions/game", self.meta_url()),
        }
    }

    /// The cached answer to which versions the loader supports.
    fn games_file(self) -> &'static str {
        match self {
            Self::Fabric => "fabric_games.json",
            Self::Quilt => "quilt_games.json",
            Self::NeoForge => neoforge::VERSIONS_FILE,
        }
    }
}

/// What a merged [`VersionInfo`] remembers about its vanilla version.
#[derive(Debug, Clone)]
pub(crate) struct Base {
    /// The Minecraft version. Its folder holds the client jar.
    pub id: VersionId,
    pub loader: Loader,
    /// Libraries of the vanilla version that the profile replaced. They are not
    /// on the class path, but are still downloaded, so that the vanilla version
    /// is complete too.
    pub replaced: Vec<Library>,
}

/// The parts of a profile that the launcher uses.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Profile {
    pub id: String,
    pub inherits_from: String,
    pub main_class: String,
    #[serde(default)]
    pub arguments: Arguments,
    #[serde(default)]
    pub libraries: Vec<ProfileLibrary>,
}

impl Profile {
    /// The version of the loader, if the profile tells it.
    pub fn loader_version(&self) -> Option<&str> {
        let listed = |prefix: &str| {
            self.libraries
                .iter()
                .find_map(|library| library.name.strip_prefix(prefix))
        };
        match Loader::of_id(&self.id)? {
            Loader::Fabric => listed("net.fabricmc:fabric-loader:"),
            Loader::Quilt => listed("org.quiltmc:quilt-loader:"),
            Loader::NeoForge => self.id.strip_prefix(Loader::NeoForge.id_prefix()),
        }
    }
}

/// A library given by its Maven coordinates and repository, or, by NeoForge,
/// the way vanilla versions give them.
#[derive(Debug, Deserialize)]
pub(crate) struct ProfileLibrary {
    pub name: String,
    pub url: Option<String>,
    pub sha1: Option<String>,
    pub size: Option<u64>,
    pub rules: Option<Vec<Rule>>,
    pub downloads: Option<LibraryDownloads>,
}

/// `group:artifact:version[:classifier][@extension]`.
pub(crate) struct Coordinate<'a> {
    group: &'a str,
    artifact: &'a str,
    version: &'a str,
    classifier: Option<&'a str>,
    extension: &'a str,
}

impl<'a> Coordinate<'a> {
    pub(crate) fn parse(name: &'a str) -> Option<Self> {
        let (name, extension) = name.split_once('@').unwrap_or((name, "jar"));
        let mut parts = name.split(':');
        let (group, artifact, version) = (parts.next()?, parts.next()?, parts.next()?);
        let classifier = parts.next();
        parts.next().is_none().then_some(Self {
            group,
            artifact,
            version,
            classifier,
            extension,
        })
    }

    /// What makes one library replace another: everything but the version.
    fn key(&self) -> (&'a str, &'a str, Option<&'a str>) {
        (self.group, self.artifact, self.classifier)
    }

    /// Where a Maven repository keeps the file, `/` separated.
    pub(crate) fn path(&self) -> Option<String> {
        let mut segments: Vec<&str> = self.group.split('.').collect();
        segments.extend([self.artifact, self.version]);
        let classifier = self.classifier.map(|classifier| format!("-{classifier}"));
        let file = format!(
            "{}-{}{}.{}",
            self.artifact,
            self.version,
            classifier.as_deref().unwrap_or_default(),
            self.extension
        );
        segments.push(&file);
        // Each one is a single safe name, so none can add or leave a directory.
        for segment in &segments {
            paths::file_name(segment).ok()?;
        }
        Some(segments.join("/"))
    }
}

/// The path and the HTTPS address of a profile library.
fn locate(library: &ProfileLibrary) -> Result<(String, String)> {
    let invalid = |what: &str| Error::InvalidMetadata(format!("library {} {what}", library.name));
    let coordinate =
        Coordinate::parse(&library.name).ok_or_else(|| invalid("is not a Maven coordinate"))?;
    let base = library
        .url
        .as_deref()
        .ok_or_else(|| invalid("has no repository"))?;
    if !base.starts_with("https://") {
        return Err(invalid("is not served over HTTPS"));
    }
    let path = coordinate
        .path()
        .ok_or_else(|| invalid("has an unsafe name"))?;
    let url = format!("{}/{path}", base.trim_end_matches('/'));
    Ok((path, url))
}

/// A SHA1 in lowercase, from a `.sha1` file or a profile.
pub(crate) fn parse_sha1(text: &str) -> Option<String> {
    let hash = text.split_whitespace().next()?;
    let valid = hash.len() == 40 && hash.bytes().all(|byte| byte.is_ascii_hexdigit());
    valid.then(|| hash.to_ascii_lowercase())
}

/// The vanilla version `parent` with `profile` on top.
///
/// The main class is the profile's, its arguments come after the parent's, and
/// its libraries replace those with the same group, artifact and classifier.
/// Everything else is the parent's.
pub(crate) fn merge(parent: VersionInfo, profile: &Profile) -> Result<VersionInfo> {
    let game = VersionId::new(&profile.inherits_from)?;
    let mut info = parent;
    let loader = Loader::of_id(&profile.id).ok_or_else(|| {
        Error::InvalidMetadata(format!("{:?} is not a mod loader ID", profile.id))
    })?;

    let Some(arguments) = &mut info.arguments else {
        return Err(Error::UnsupportedVersion {
            id: game.to_string(),
            reason: "mod loaders need the newer launch argument format",
        });
    };
    // Each stays one argument, even with spaces in it.
    arguments.game.extend_from_slice(&profile.arguments.game);
    arguments.jvm.extend_from_slice(&profile.arguments.jvm);

    let mut libraries = Vec::new();
    let mut keys = BTreeSet::new();
    for library in &profile.libraries {
        if let Some(coordinate) = Coordinate::parse(&library.name) {
            keys.insert(coordinate.key());
        }
        if let Some(downloads) = &library.downloads {
            libraries.push(Library {
                name: library.name.clone(),
                downloads: Some(downloads.clone()),
                rules: library.rules.clone(),
                natives: None,
                extract: None,
                url: None,
            });
            continue;
        }
        let (path, url) = locate(library)?;
        let sha1 = library
            .sha1
            .as_deref()
            .and_then(parse_sha1)
            .ok_or_else(|| {
                Error::InvalidMetadata(format!(
                    "library {} has no SHA1, install {} again",
                    library.name,
                    loader.name()
                ))
            })?;
        libraries.push(Library {
            name: library.name.clone(),
            downloads: Some(LibraryDownloads {
                artifact: Some(LibraryArtifact {
                    path,
                    sha1,
                    size: library.size,
                    url,
                }),
                classifiers: None,
            }),
            rules: library.rules.clone(),
            natives: None,
            extract: None,
            url: library.url.clone(),
        });
    }

    let mut replaced = Vec::new();
    for library in info.libraries.drain(..) {
        let coordinate = Coordinate::parse(&library.name);
        if !coordinate.is_some_and(|coordinate| keys.contains(&coordinate.key())) {
            libraries.push(library);
            continue;
        }
        // An old-style entry holds its natives next to its jar. Only the jar is
        // replaced: dropping the natives would break the game.
        if library.natives.is_some() {
            let mut natives = library.clone();
            if let Some(downloads) = &mut natives.downloads {
                downloads.artifact = None;
            }
            libraries.push(natives);
        }
        replaced.push(library);
    }

    info.id.clone_from(&profile.id);
    info.main_class.clone_from(&profile.main_class);
    info.libraries = libraries;
    info.base = Some(Base {
        id: game,
        loader,
        replaced,
    });
    Ok(info)
}

/// The stored profile of `id`. `None` if `id` is not an installed mod loader
/// version.
pub(crate) fn read_profile(data_dir: &Path, id: &VersionId) -> Result<Option<Profile>> {
    let Some(loader) = Loader::of_id(id.as_str()) else {
        return Ok(None);
    };
    let path = profile_path(data_dir, id);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(Error::Io { path, source }),
    };
    let what = format!("the {} profile {id}", loader.name());
    let profile: Profile = parse(&bytes, &what)?;
    if profile.id != id.as_str() {
        return Err(Error::InvalidMetadata(format!(
            "{what} calls itself {:?}",
            profile.id
        )));
    }
    VersionId::new(&profile.inherits_from)?;
    Ok(Some(profile))
}

fn profile_path(data_dir: &Path, id: &VersionId) -> PathBuf {
    version_dir(data_dir, id).join(format!("{id}.json"))
}

/// The game folder for `loader` and the Minecraft version `game`, given the
/// configured one.
///
/// NeoForge only reads `<game folder>/mods`, so each of its Minecraft versions
/// has a game folder of its own, with its own worlds and settings.
pub fn game_directory(loader: Loader, game_dir: &Path, game: &VersionId) -> PathBuf {
    match loader {
        Loader::NeoForge => game_dir.join("neoforge").join(game.as_str()),
        Loader::Fabric | Loader::Quilt => game_dir.to_path_buf(),
    }
}

/// Where the mods of `loader` for the Minecraft version `game` go. Mods made
/// for one version crash another, so each has its own folder.
pub fn mods_dir(loader: Loader, game_dir: &Path, game: &VersionId) -> PathBuf {
    let mods = game_directory(loader, game_dir, game).join("mods");
    match loader {
        Loader::Fabric => mods.join(game.as_str()),
        Loader::Quilt => mods.join(format!("quilt-{game}")),
        Loader::NeoForge => mods,
    }
}

fn create_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })
}

fn parse<T: DeserializeOwned>(bytes: &[u8], what: &str) -> Result<T> {
    serde_json::from_slice(bytes).map_err(|source| Error::Json {
        what: what.to_owned(),
        source,
    })
}

/// Percent-encodes one part of a URL path.
pub(crate) fn encode(part: &str) -> String {
    let mut encoded = String::new();
    for byte in part.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[derive(Deserialize)]
struct GameVersion {
    version: String,
}

#[derive(Deserialize)]
struct LoaderEntry {
    loader: LoaderVersion,
}

#[derive(Deserialize)]
struct LoaderVersion {
    version: String,
    #[serde(default)]
    stable: bool,
}

fn parse_games(loader: Loader, bytes: &[u8]) -> Result<Vec<String>> {
    if loader == Loader::NeoForge {
        return neoforge::games(bytes);
    }
    let what = format!("the list of versions {} supports", loader.name());
    let games: Vec<GameVersion> = parse(bytes, &what)?;
    Ok(games.into_iter().map(|game| game.version).collect())
}

/// The numbers of a version without pre-release suffix, to compare by.
fn release_numbers(version: &str) -> Option<Vec<u64>> {
    version.split('.').map(|part| part.parse().ok()).collect()
}

/// The newest Quilt Loader release in `versions` that can run `game`.
///
/// Quilt Meta marks nothing as stable and does not sort by version. Loaders
/// before 0.30.0 take Minecraft 26 and later for obfuscated.
fn newest_quilt(game: &str, versions: impl Iterator<Item = String>) -> Option<String> {
    let year = game.split('.').next().and_then(|part| part.parse().ok());
    let unobfuscated = year.is_some_and(|year: u32| year >= 26);
    versions
        .filter_map(|version| Some((release_numbers(&version)?, version)))
        .filter(|(numbers, _)| !unobfuscated || numbers.as_slice() >= [0, 30, 0].as_slice())
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, version)| version)
}

/// A profile that was downloaded and checked, ready to be stored.
struct Downloaded {
    id: VersionId,
    version: String,
    profile: Profile,
    /// The JSON to store, with every SHA1 filled in.
    bytes: Vec<u8>,
}

impl<F: Fetch> MetadataStore<F> {
    /// The Minecraft versions `loader` supports, newest first.
    ///
    /// Falls back to the answer of the last successful request, as the version
    /// manifest does.
    pub async fn loader_games(&self, loader: Loader) -> Result<Vec<String>> {
        match self.download_games(loader).await {
            Ok(games) => Ok(games),
            Err(reason) => self.cached_loader_games(loader).ok_or(reason),
        }
    }

    /// The list saved by the last successful request, without using the
    /// network.
    pub fn cached_loader_games(&self, loader: Loader) -> Option<Vec<String>> {
        let bytes = fs::read(self.data_dir.join(loader.games_file())).ok()?;
        parse_games(loader, &bytes).ok()
    }

    async fn download_games(&self, loader: Loader) -> Result<Vec<String>> {
        let bytes = self.get(&loader.games_url()).await?;
        let games = parse_games(loader, &bytes)?;
        // Without the cache the list is only asked for again.
        let _ = write_atomic(&self.data_dir.join(loader.games_file()), &bytes);
        Ok(games)
    }

    /// `wanted`, or else the version of `loader` to use for `game` by default.
    async fn choose_loader(
        &self,
        loader: Loader,
        game: &VersionId,
        wanted: Option<&str>,
    ) -> Result<String> {
        let name = loader.name();
        let games = self.loader_games(loader).await?;
        if !games.iter().any(|known| known == game.as_str()) {
            return Err(Error::UnsupportedByLoader {
                name,
                game: game.to_string(),
            });
        }
        let url = format!(
            "{}/versions/loader/{}",
            loader.meta_url(),
            encode(game.as_str())
        );
        let what = format!("the list of {name} loaders");
        let loaders: Vec<LoaderEntry> = parse(&self.get(&url).await?, &what)?;
        let mut loaders = loaders.into_iter().map(|entry| entry.loader);
        let chosen = match wanted {
            Some(wanted) => {
                return loaders
                    .find(|known| known.version == wanted)
                    .map(|known| known.version)
                    .ok_or_else(|| Error::UnknownLoader {
                        name,
                        loader: wanted.to_owned(),
                        game: game.to_string(),
                    });
            }
            // Fabric Meta serves the newest first.
            None => match loader {
                Loader::Fabric => loaders
                    .find(|known| known.stable)
                    .map(|known| known.version),
                Loader::Quilt => newest_quilt(game.as_str(), loaders.map(|known| known.version)),
                // Has its own installation.
                Loader::NeoForge => None,
            },
        };
        chosen.ok_or_else(|| Error::NoStableLoader {
            name,
            game: game.to_string(),
        })
    }

    /// Downloads the profile of `version` of `loader` for `game`, and the SHA1
    /// of every library that comes without one.
    async fn loader_profile(
        &self,
        loader: Loader,
        game: &VersionId,
        version: &str,
    ) -> Result<Downloaded> {
        let url = format!(
            "{}/versions/loader/{}/{}/profile/json",
            loader.meta_url(),
            encode(game.as_str()),
            encode(version)
        );
        let what = format!("the {} profile", loader.name());
        let bytes = self.get(&url).await?;
        let mut json: Value = parse(&bytes, &what)?;
        let mut profile: Profile = parse(&bytes, &what)?;

        let unexpected = |problem: &str| Error::InvalidMetadata(format!("{what} {problem}"));
        let id = VersionId::new(&profile.id)?;
        // Anything else could overwrite the folder of another version.
        if !profile
            .id
            .starts_with(&format!("{}{version}-", loader.id_prefix()))
        {
            return Err(unexpected("has an unexpected ID"));
        }
        if profile.inherits_from != game.as_str() {
            return Err(unexpected("is for another Minecraft version"));
        }
        if profile.loader_version() != Some(version) {
            return Err(unexpected("does not contain the loader"));
        }

        for (index, library) in profile.libraries.iter_mut().enumerate() {
            let (_, url) = locate(library)?;
            if library.sha1.is_some() {
                continue;
            }
            let url = format!("{url}.sha1");
            let text = self.get(&url).await?;
            let sha1 = parse_sha1(&String::from_utf8_lossy(&text))
                .ok_or_else(|| Error::InvalidMetadata(format!("{url} does not contain a SHA1")))?;
            json["libraries"][index]["sha1"] = Value::from(sha1.clone());
            library.sha1 = Some(sha1);
        }
        let bytes = serde_json::to_vec_pretty(&json).map_err(|source| Error::Json {
            what: what.clone(),
            source,
        })?;
        Ok(Downloaded {
            id,
            version: version.to_owned(),
            profile,
            bytes,
        })
    }
}

/// What [`install_loader`] installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoaderInstall {
    pub loader: Loader,
    /// The ID to launch.
    pub id: VersionId,
    /// The version of the loader.
    pub version: String,
    /// Where the mods for this Minecraft version go.
    pub mods_dir: PathBuf,
}

/// Installs `loader` for the Minecraft version `game`, including the vanilla
/// files and Java, and creates its mods folder under `game_dir`.
///
/// `wanted` is the default version of the loader if not given. Another version
/// of it installed for `game` is removed once this one is complete, so this also
/// updates.
///
/// Dropping the future cancels it, as with `install_version`.
#[allow(clippy::too_many_arguments)]
pub async fn install_loader<F>(
    store: &MetadataStore<F>,
    installer: &Installer<F>,
    manifest: &VersionManifest,
    loader: Loader,
    game: &VersionId,
    wanted: Option<&str>,
    game_dir: &Path,
    on_update: impl Fn(Update) + Send + Sync + 'static,
) -> Result<LoaderInstall>
where
    F: Fetch + FetchStream + Send + Sync + 'static,
{
    let on_update = Arc::new(on_update);
    if loader == Loader::NeoForge {
        return neoforge::install(
            store, installer, manifest, game, wanted, game_dir, on_update,
        )
        .await;
    }
    let progress = || {
        let on_update = Arc::clone(&on_update);
        move |progress: Progress| on_update(Update::Progress(progress))
    };

    on_update(Update::Stage(Stage::Metadata));
    if manifest.find(game.as_str()).is_none() {
        return Err(Error::UnknownVersion(game.to_string()));
    }
    let version = store.choose_loader(loader, game, wanted).await?;
    let downloaded = store.loader_profile(loader, game, &version).await?;
    let parent = store.version(manifest, game.as_str()).await?;
    // Everything is checked before anything of the loader is written.
    let info = merge(parent, &downloaded.profile)?;
    let id = downloaded.id;

    // An update that changes nothing must not mark a working installation as
    // incomplete, which cancelling it would leave behind.
    let path = profile_path(&store.data_dir, &id);
    let unchanged = local_versions(&store.data_dir).get(id.as_str())
        == Some(&LocalVersion::Installed)
        && fs::read(&path).is_ok_and(|stored| stored == downloaded.bytes)
        && installer.is_complete(&id, &info).await?;

    let mods_dir = mods_dir(loader, game_dir, game);
    create_dir(&mods_dir)?;

    if !unchanged {
        // The marker comes first: a stored profile without one counts as complete.
        let marker = incomplete_marker(&store.data_dir, &id);
        write_atomic(&marker, b"").map_err(|source| Error::Io {
            path: marker.clone(),
            source,
        })?;
        write_atomic(&path, &downloaded.bytes).map_err(|source| Error::Io { path, source })?;

        on_update(Update::Stage(Stage::GameFiles));
        installer.install(&id, &info, progress()).await?;
    }

    on_update(Update::Stage(Stage::Java));
    let java = installer
        .install_java(info.java_version.as_ref(), progress())
        .await?;
    if let Some(reason) = java.stale_reason {
        on_update(Update::Warning(reason));
    }

    // The old loader goes only now, so a failed update leaves it usable.
    remove_others(&store.data_dir, loader, game, &id, game_dir, |error| {
        on_update(Update::Warning(error));
    });

    Ok(LoaderInstall {
        loader,
        id,
        version: downloaded.version,
        mods_dir,
    })
}

/// Deletes the other versions of `loader` for `game`.
pub(crate) fn remove_others(
    data_dir: &Path,
    loader: Loader,
    game: &VersionId,
    keep: &VersionId,
    game_dir: &Path,
    warn: impl Fn(Error),
) {
    for old in modded_versions(data_dir) {
        if old.loader == loader && old.game == game.as_str() && old.id != keep.as_str() {
            let removed =
                VersionId::new(&old.id).and_then(|old| delete_version(data_dir, &old, game_dir));
            if let Err(error) = removed {
                warn(error);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maven_coordinates_give_repository_paths() {
        let cases = [
            (
                "org.ow2.asm:asm:9.10.1",
                "org/ow2/asm/asm/9.10.1/asm-9.10.1.jar",
            ),
            (
                "net.fabricmc:sponge-mixin:0.17.5+mixin.0.8.7",
                "net/fabricmc/sponge-mixin/0.17.5+mixin.0.8.7/sponge-mixin-0.17.5+mixin.0.8.7.jar",
            ),
            (
                "org.lwjgl:lwjgl:3.3.1:natives-windows",
                "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1-natives-windows.jar",
            ),
            ("a:b:1@zip", "a/b/1/b-1.zip"),
        ];
        for (name, path) in cases {
            assert_eq!(Coordinate::parse(name).unwrap().path().unwrap(), path);
        }
    }

    #[test]
    fn coordinates_cannot_leave_the_library_folder() {
        for name in [
            "..:b:1",
            "a..b:c:1",
            "a:..:1",
            "a:b:..",
            "a:b:1:..\\x",
            "a/b:c:1",
            "a:b/c:1",
            "a:b:1@j/ar",
            "a:CON:1",
            ":b:1",
        ] {
            let path = Coordinate::parse(name).and_then(|coordinate| coordinate.path());
            assert_eq!(path, None, "{name}");
        }
        assert!(Coordinate::parse("a:b").is_none());
        assert!(Coordinate::parse("a:b:c:d:e").is_none());
    }

    #[test]
    fn only_https_repositories_are_used() {
        let library = |url: Option<&str>| ProfileLibrary {
            name: "a:b:1".to_owned(),
            url: url.map(str::to_owned),
            sha1: None,
            size: None,
            rules: None,
            downloads: None,
        };

        let (_, url) = locate(&library(Some("https://maven.fabricmc.net/"))).unwrap();
        assert_eq!(url, "https://maven.fabricmc.net/a/b/1/b-1.jar");
        for url in [
            Some("http://maven.fabricmc.net/"),
            Some("file:///c:/"),
            None,
        ] {
            assert!(locate(&library(url)).is_err(), "{url:?}");
        }
    }

    #[test]
    fn sha1_files_may_name_the_file_too() {
        let hash = "A9993E364706816ABA3E25717850C26C9CD0D89D";

        assert_eq!(
            parse_sha1(&format!("{hash}  b-1.jar\n")),
            Some(hash.to_ascii_lowercase())
        );
        assert_eq!(parse_sha1("<html>not found</html>"), None);
        assert_eq!(parse_sha1(""), None);
    }

    #[test]
    fn the_newest_quilt_release_is_chosen_whatever_the_order() {
        let newest = |game, versions: &[&str]| {
            newest_quilt(game, versions.iter().map(|version| (*version).to_owned()))
        };
        let versions = ["0.31.0-beta.9", "0.29.2", "0.30.1", "0.9.9"];

        assert_eq!(newest("1.21.1", &versions), Some("0.30.1".to_owned()));
        assert_eq!(newest("26.4.1", &versions), Some("0.30.1".to_owned()));
        assert_eq!(newest("26.4.1", &["0.29.2", "0.30.0-beta.7"]), None);
        assert_eq!(newest("1.21.1", &["0.29.2"]), Some("0.29.2".to_owned()));
    }

    #[test]
    fn url_parts_are_encoded() {
        assert_eq!(encode("1.14 Pre-Release 1"), "1.14%20Pre-Release%201");
        assert_eq!(encode("0.4.0+build.125"), "0.4.0%2Bbuild.125");
        assert_eq!(encode("a/../b?c#d"), "a%2F..%2Fb%3Fc%23d");
    }
}
