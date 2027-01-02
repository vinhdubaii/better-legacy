//! NeoForge. Its official installer builds the client, so it is run rather than
//! reimplemented: it writes `versions/<id>/<id>.json`, fills `libraries/` and
//! runs its processors. The launcher then reads that JSON like the profile of
//! any other mod loader.
//!
//! What the processors built has no address to download it from again, so it is
//! listed with its SHA1 in `versions/<id>/better-legacy.json`. The installer is
//! run again when something on that list is missing or damaged.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::future::Future;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

use crate::catalog::{LocalVersion, local_versions};
use crate::download::{FileTask, Progress, Tracker, download_all};
use crate::error::{Error, Result};
use crate::fetch::{Fetch, FetchStream};
use crate::files::{Existing, check_file, file_sha1, write_atomic};
use crate::install::{Installer, incomplete_marker, is_installed, libraries_dir, version_dir};
use crate::loader::{
    Coordinate, Loader, LoaderInstall, encode, mods_dir, parse_sha1, read_profile, remove_others,
};
use crate::manifest::VersionManifest;
use crate::paths;
use crate::pipeline::{Stage, Update};
use crate::process::JAVA_OPTION_VARIABLES;
use crate::store::MetadataStore;
use crate::version_id::VersionId;

pub(crate) const VERSIONS_URL: &str =
    "https://maven.neoforged.net/api/maven/versions/releases/net/neoforged/neoforge";
const MAVEN_URL: &str = "https://maven.neoforged.net/releases/net/neoforged/neoforge";
pub(crate) const VERSIONS_FILE: &str = "neoforge_versions.json";
const RECEIPT_FILE: &str = "better-legacy.json";
const INSTALLER_LOG: &str = "logs/neoforge-installer.log";

/// Keeps the installer from opening a console window.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(crate) type Reporter = Arc<dyn Fn(Update) + Send + Sync>;

/// A run of the NeoForge installer.
#[derive(Debug, Clone)]
pub struct InstallerCommand {
    pub java: PathBuf,
    pub arguments: Vec<OsString>,
    pub directory: PathBuf,
}

/// How a run of the installer ended.
#[derive(Debug, Clone)]
pub struct InstallerExit {
    pub success: bool,
    pub status: String,
}

/// Receives each line the installer prints.
pub type LineSink = Arc<dyn Fn(&str) + Send + Sync>;

/// Runs the installer. [`JavaProcess`] starts Java; tests replace it.
pub trait RunInstaller: Send + Sync {
    /// Runs `command`, passing each line it prints to `line`. Dropping the
    /// future kills the process.
    fn run(
        &self,
        command: InstallerCommand,
        line: LineSink,
    ) -> Pin<Box<dyn Future<Output = io::Result<InstallerExit>> + Send + '_>>;
}

/// Runs the installer as a child process.
#[derive(Debug, Default)]
pub struct JavaProcess;

impl RunInstaller for JavaProcess {
    fn run(
        &self,
        command: InstallerCommand,
        line: LineSink,
    ) -> Pin<Box<dyn Future<Output = io::Result<InstallerExit>> + Send + '_>> {
        Box::pin(async move {
            let mut process = tokio::process::Command::new(&command.java);
            process
                .args(&command.arguments)
                .current_dir(&command.directory)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                // Cancelling drops this future.
                .kill_on_drop(true);
            for name in JAVA_OPTION_VARIABLES {
                process.env_remove(name);
            }
            #[cfg(windows)]
            process.creation_flags(CREATE_NO_WINDOW);

            let mut child = process.spawn()?;
            let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
            tokio::join!(forward(stdout, &line), forward(stderr, &line));
            let status = child.wait().await?;
            Ok(InstallerExit {
                success: status.success(),
                status: status.to_string(),
            })
        })
    }
}

async fn forward(output: Option<impl AsyncRead + Unpin>, line: &LineSink) {
    let Some(output) = output else {
        return;
    };
    let mut reader = BufReader::new(output);
    let mut buffer = Vec::new();
    // Not `lines`: on Windows Java may not print UTF-8.
    while reader
        .read_until(b'\n', &mut buffer)
        .await
        .is_ok_and(|read| read > 0)
    {
        line(String::from_utf8_lossy(&buffer).trim_end());
        buffer.clear();
    }
}

#[derive(Deserialize)]
struct VersionList {
    versions: Vec<String>,
}

fn parse_list(bytes: &[u8]) -> Result<Vec<String>> {
    let list: VersionList = serde_json::from_slice(bytes).map_err(|source| Error::Json {
        what: "the list of NeoForge versions".to_owned(),
        source,
    })?;
    Ok(list.versions)
}

/// The Minecraft release a NeoForge version is for, judging by its number.
///
/// `21.1.x` is for 1.21.1, `26.1.0.x` for 26.1 and `26.4.1.x` for 26.4.1. The
/// installer's `install_profile.json` has the last word.
pub fn neoforge_game(version: &str) -> Option<String> {
    // `+` marks builds for snapshots.
    if version.contains('+') {
        return None;
    }
    let release = version.split('-').next()?;
    let numbers: Vec<u32> = release
        .split('.')
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    match numbers[..] {
        [year, drop, hotfix, _] if year >= 26 => Some(if hotfix == 0 {
            format!("{year}.{drop}")
        } else {
            format!("{year}.{drop}.{hotfix}")
        }),
        [minor, patch, _] if (20..26).contains(&minor) && (minor, patch) >= (20, 2) => {
            Some(if patch == 0 {
                format!("1.{minor}")
            } else {
                format!("1.{minor}.{patch}")
            })
        }
        _ => None,
    }
}

fn is_beta(version: &str) -> bool {
    version.contains('-')
}

/// A release beats every beta; otherwise the higher number wins.
fn order(version: &str) -> (bool, Vec<u64>) {
    let numbers = version
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|part| part.parse().ok())
        .collect();
    (!is_beta(version), numbers)
}

/// The version of NeoForge to use for `game`: the newest that is not a beta, or
/// else the newest beta.
fn newest<'a>(versions: &'a [String], game: &str) -> Option<&'a String> {
    versions
        .iter()
        .filter(|version| neoforge_game(version).as_deref() == Some(game))
        .max_by_key(|version| order(version))
}

/// The Minecraft versions in the list, newest first.
pub(crate) fn games(bytes: &[u8]) -> Result<Vec<String>> {
    let mut games: Vec<String> = Vec::new();
    for version in parse_list(bytes)?.iter().rev() {
        if let Some(game) = neoforge_game(version)
            && !games.contains(&game)
        {
            games.push(game);
        }
    }
    Ok(games)
}

/// The Minecraft versions that only have betas.
fn beta_games(versions: &[String]) -> Vec<String> {
    let mut only_beta = BTreeMap::new();
    for version in versions {
        if let Some(game) = neoforge_game(version) {
            *only_beta.entry(game).or_insert(true) &= is_beta(version);
        }
    }
    only_beta
        .into_iter()
        .filter_map(|(game, beta)| beta.then_some(game))
        .collect()
}

impl<F: Fetch> MetadataStore<F> {
    /// The Minecraft versions that NeoForge has only betas for, according to
    /// the saved list.
    pub fn cached_neoforge_beta_games(&self) -> Vec<String> {
        let list = fs::read(self.data_dir.join(VERSIONS_FILE))
            .ok()
            .and_then(|bytes| parse_list(&bytes).ok());
        list.map_or_else(Vec::new, |versions| beta_games(&versions))
    }

    /// Every NeoForge version, from the network or else the saved list.
    async fn neoforge_versions(&self) -> Result<Vec<String>> {
        let path = self.data_dir.join(VERSIONS_FILE);
        let online = async {
            let bytes = self.get(VERSIONS_URL).await?;
            let versions = parse_list(&bytes)?;
            // Without the cache the list is only asked for again.
            let _ = write_atomic(&path, &bytes);
            Ok(versions)
        };
        match online.await {
            Ok(versions) => Ok(versions),
            Err(reason) => fs::read(&path)
                .ok()
                .and_then(|bytes| parse_list(&bytes).ok())
                .ok_or(reason),
        }
    }
}

fn choose(versions: &[String], game: &VersionId, wanted: Option<&str>) -> Result<String> {
    let name = Loader::NeoForge.name();
    let found = match wanted {
        Some(wanted) => versions
            .iter()
            .find(|version| {
                version.as_str() == wanted
                    && neoforge_game(version).as_deref() == Some(game.as_str())
            })
            .ok_or_else(|| Error::UnknownLoader {
                name,
                loader: wanted.to_owned(),
                game: game.to_string(),
            }),
        None => newest(versions, game.as_str()).ok_or_else(|| Error::UnsupportedByLoader {
            name,
            game: game.to_string(),
        }),
    };
    found.cloned()
}

/// What the launcher reads from the installer's `install_profile.json`.
#[derive(Deserialize)]
struct InstallProfile {
    minecraft: String,
    version: String,
    #[serde(default)]
    data: BTreeMap<String, SidedValue>,
}

#[derive(Deserialize)]
struct SidedValue {
    client: Option<String>,
}

impl InstallProfile {
    fn read(jar: &Path) -> Result<Self> {
        let invalid =
            |problem: String| Error::InvalidMetadata(format!("the NeoForge installer {problem}"));
        let file = File::open(jar).map_err(|source| Error::Io {
            path: jar.to_path_buf(),
            source,
        })?;
        let mut archive =
            zip::ZipArchive::new(file).map_err(|_| invalid("is not a jar".to_owned()))?;
        let mut text = String::new();
        archive
            .by_name("install_profile.json")
            .map_err(|_| invalid("has no install_profile.json".to_owned()))?
            .read_to_string(&mut text)
            .map_err(|source| invalid(format!("cannot be read: {source}")))?;
        serde_json::from_str(&text).map_err(|source| Error::Json {
            what: "install_profile.json of the NeoForge installer".to_owned(),
            source,
        })
    }

    /// The files under `libraries/` that the client's processors work with.
    fn client_files(&self) -> impl Iterator<Item = String> {
        self.data.values().filter_map(|value| {
            let name = value.client.as_deref()?;
            let name = name.strip_prefix('[')?.strip_suffix(']')?;
            Coordinate::parse(name)?.path()
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    files: Vec<BuiltFile>,
}

#[derive(Serialize, Deserialize)]
struct BuiltFile {
    /// Relative to `libraries/`.
    path: String,
    sha1: String,
}

fn receipt_path(data_dir: &Path, id: &VersionId) -> PathBuf {
    version_dir(data_dir, id).join(RECEIPT_FILE)
}

fn read_receipt(data_dir: &Path, id: &VersionId) -> Option<Receipt> {
    let bytes = fs::read(receipt_path(data_dir, id)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn is_valid(data_dir: &Path, file: &BuiltFile) -> bool {
    paths::relative(&file.path).is_ok_and(|path| {
        let path = libraries_dir(data_dir).join(path);
        check_file(&path, None, &file.sha1) == Existing::Valid
    })
}

/// Whether the installer finished and what it built is still there.
fn is_intact(data_dir: &Path, id: &VersionId) -> bool {
    read_receipt(data_dir, id)
        .is_some_and(|receipt| receipt.files.iter().all(|file| is_valid(data_dir, file)))
}

fn progress_of(on_update: &Reporter) -> impl Fn(Progress) + Send + Sync + 'static {
    let on_update = Arc::clone(on_update);
    move |progress| on_update(Update::Progress(progress))
}

/// The installer builds on an installed vanilla version and runs with its Java.
async fn prepare_vanilla<F>(
    store: &MetadataStore<F>,
    installer: &Installer<F>,
    manifest: &VersionManifest,
    game: &VersionId,
    on_update: &Reporter,
) -> Result<PathBuf>
where
    F: Fetch + FetchStream + Send + Sync + 'static,
{
    on_update(Update::Stage(Stage::Metadata));
    let vanilla = store.version(manifest, game.as_str()).await?;
    on_update(Update::Stage(Stage::GameFiles));
    // A complete version is left unmarked, so that cancelling keeps it usable.
    let complete =
        is_installed(&store.data_dir, game) && installer.is_complete(game, &vanilla).await?;
    if !complete {
        installer
            .install(game, &vanilla, progress_of(on_update))
            .await?;
    }
    on_update(Update::Stage(Stage::Java));
    let java = installer
        .install_java(vanilla.java_version.as_ref(), progress_of(on_update))
        .await?;
    if let Some(reason) = java.stale_reason {
        on_update(Update::Warning(reason));
    }
    Ok(java.runtime.java)
}

async fn download_installer<F>(
    installer: &Installer<F>,
    version: &str,
    on_update: &Reporter,
) -> Result<PathBuf>
where
    F: Fetch + FetchStream + Send + Sync + 'static,
{
    let name = format!("neoforge-{}-installer.jar", paths::file_name(version)?);
    let url = format!("{MAVEN_URL}/{}/{name}", encode(version));
    let sha1_url = format!("{url}.sha1");
    let text = installer
        .fetcher
        .get(&sha1_url)
        .await
        .map_err(|source| Error::Network {
            url: sha1_url.clone(),
            source,
        })?;
    let sha1 = parse_sha1(&String::from_utf8_lossy(&text))
        .ok_or_else(|| Error::InvalidMetadata(format!("{sha1_url} does not contain a SHA1")))?;
    let path = installer.data_dir.join("installers").join(name);
    let task = FileTask {
        url,
        path: path.clone(),
        sha1,
        size: None,
    };
    let start = Progress {
        files_total: 1,
        ..Progress::default()
    };
    let tracker = Arc::new(Tracker::new(start, progress_of(on_update)));
    download_all(&installer.fetcher, vec![task], &installer.options, &tracker).await?;
    Ok(path)
}

fn absolute(path: &Path) -> Result<PathBuf> {
    std::path::absolute(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> Error {
    let path = path.to_path_buf();
    move |source| Error::Io { path, source }
}

/// Downloads the installer of `version`, runs it on the data directory and
/// records what it built. The version stays marked as incomplete until its
/// remaining files are installed.
async fn run_installer<F>(
    installer: &Installer<F>,
    version: &str,
    game: &VersionId,
    java: &Path,
    on_update: &Reporter,
) -> Result<()>
where
    F: Fetch + FetchStream + Send + Sync + 'static,
{
    let data_dir = absolute(&installer.data_dir)?;
    let id = VersionId::new(&format!("{}{version}", Loader::NeoForge.id_prefix()))?;
    on_update(Update::Stage(Stage::Loader));
    let jar = absolute(&download_installer(installer, version, on_update).await?)?;
    let profile = InstallProfile::read(&jar)?;
    if profile.minecraft != game.as_str() || profile.version != id.as_str() {
        return Err(Error::InvalidMetadata(format!(
            "the NeoForge {version} installer makes {:?} for Minecraft {}, not for {game}",
            profile.version, profile.minecraft
        )));
    }

    let marker = incomplete_marker(&data_dir, &id);
    write_atomic(&marker, b"").map_err(io_error(&marker))?;
    // The installer refuses a directory no launcher has used.
    let launcher_profiles = data_dir.join("launcher_profiles.json");
    if !launcher_profiles.exists() {
        write_atomic(&launcher_profiles, br#"{"profiles":{}}"#)
            .map_err(io_error(&launcher_profiles))?;
    }
    // Damaged files go, so that the installer cannot take them as done, and so
    // does the receipt: a run that fails or is cancelled leaves none.
    if let Some(receipt) = read_receipt(&data_dir, &id) {
        for file in &receipt.files {
            if !is_valid(&data_dir, file)
                && let Ok(path) = paths::relative(&file.path)
            {
                let _ = fs::remove_file(libraries_dir(&data_dir).join(path));
            }
        }
        let path = receipt_path(&data_dir, &id);
        fs::remove_file(&path).map_err(io_error(&path))?;
    }

    let log_path = data_dir.join(INSTALLER_LOG);
    if let Some(parent) = log_path.parent() {
        fs::create_dir_all(parent).map_err(io_error(parent))?;
    }
    let log = Mutex::new(File::create(&log_path).map_err(io_error(&log_path))?);
    let report = Arc::clone(on_update);
    let line: LineSink = Arc::new(move |line: &str| {
        let mut log = log.lock().unwrap_or_else(PoisonError::into_inner);
        // A log that cannot be written must not stop the installation.
        let _ = writeln!(log, "{line}");
        report(Update::Output(line.to_owned()));
    });
    let command = InstallerCommand {
        java: absolute(java)?,
        arguments: vec![
            "-Djava.awt.headless=true".into(),
            "-jar".into(),
            jar.clone().into_os_string(),
            "--install-client".into(),
            data_dir.clone().into_os_string(),
        ],
        // The installer writes its own log where it is started.
        directory: data_dir.join("installers"),
    };
    let java = command.java.clone();
    let exit = installer
        .runner
        .run(command, line)
        .await
        .map_err(io_error(&java))?;
    if !exit.success {
        return Err(Error::InstallerFailed {
            status: exit.status,
            log: log_path,
        });
    }

    let generated = read_profile(&data_dir, &id)?.ok_or_else(|| {
        Error::InvalidMetadata(format!("the NeoForge installer did not write {id}.json"))
    })?;
    if generated.inherits_from != game.as_str() {
        return Err(Error::InvalidMetadata(format!(
            "{id} is for Minecraft {}, not for {game}",
            generated.inherits_from
        )));
    }
    let mut built: Vec<String> = profile.client_files().collect();
    // Libraries without an address can only come from the installer too.
    built.extend(generated.libraries.iter().filter_map(|library| {
        let artifact = library.downloads.as_ref()?.artifact.as_ref()?;
        artifact.url.is_empty().then(|| artifact.path.clone())
    }));
    let mut files = Vec::new();
    for path in built {
        let file = libraries_dir(&data_dir).join(paths::relative(&path)?);
        // Some are only made on a server.
        if file.is_file() {
            let sha1 = file_sha1(&file).map_err(io_error(&file))?;
            files.push(BuiltFile { path, sha1 });
        }
    }
    let path = receipt_path(&data_dir, &id);
    let bytes = serde_json::to_vec_pretty(&Receipt { files }).map_err(|source| Error::Json {
        what: "the list of files NeoForge built".to_owned(),
        source,
    })?;
    write_atomic(&path, &bytes).map_err(io_error(&path))
}

/// Runs the installer again for an installed NeoForge version if what it built
/// is missing or damaged, or if downloads are forced. Does nothing for any other
/// ID.
pub(crate) async fn repair<F>(
    store: &MetadataStore<F>,
    installer: &Installer<F>,
    manifest: &VersionManifest,
    id: &VersionId,
    on_update: &Reporter,
) -> Result<()>
where
    F: Fetch + FetchStream + Send + Sync + 'static,
{
    let Some(version) = id.as_str().strip_prefix(Loader::NeoForge.id_prefix()) else {
        return Ok(());
    };
    let Some(profile) = read_profile(&store.data_dir, id)? else {
        return Ok(());
    };
    if !installer.options.force && is_intact(&store.data_dir, id) {
        return Ok(());
    }
    let game = VersionId::new(&profile.inherits_from)?;
    let java = prepare_vanilla(store, installer, manifest, &game, on_update).await?;
    run_installer(installer, version, &game, &java, on_update).await
}

/// Installs NeoForge for `game`, see [`install_loader`](crate::install_loader).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn install<F>(
    store: &MetadataStore<F>,
    installer: &Installer<F>,
    manifest: &VersionManifest,
    game: &VersionId,
    wanted: Option<&str>,
    game_dir: &Path,
    on_update: Reporter,
) -> Result<LoaderInstall>
where
    F: Fetch + FetchStream + Send + Sync + 'static,
{
    on_update(Update::Stage(Stage::Metadata));
    if manifest.find(game.as_str()).is_none() {
        return Err(Error::UnknownVersion(game.to_string()));
    }
    let versions = store.neoforge_versions().await?;
    let version = choose(&versions, game, wanted)?;
    let id = VersionId::new(&format!("{}{version}", Loader::NeoForge.id_prefix()))?;
    let java = prepare_vanilla(store, installer, manifest, game, &on_update).await?;
    let mods_dir = mods_dir(Loader::NeoForge, game_dir, game);
    fs::create_dir_all(&mods_dir).map_err(io_error(&mods_dir))?;

    let intact = !installer.options.force && is_intact(&store.data_dir, &id);
    if !intact {
        run_installer(installer, &version, game, &java, &on_update).await?;
    }
    let info = store.resolve(manifest, id.as_str()).await?;
    // As with the other loaders, a working installation is left unmarked.
    let unchanged = intact
        && local_versions(&store.data_dir).get(id.as_str()) == Some(&LocalVersion::Installed)
        && installer.is_complete(&id, &info).await?;
    if !unchanged {
        on_update(Update::Stage(Stage::GameFiles));
        installer
            .install(&id, &info, progress_of(&on_update))
            .await?;
    }
    remove_others(
        &store.data_dir,
        Loader::NeoForge,
        game,
        &id,
        game_dir,
        |error| on_update(Update::Warning(error)),
    );
    Ok(LoaderInstall {
        loader: Loader::NeoForge,
        id,
        version,
        mods_dir,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(versions: &[&str]) -> Vec<String> {
        versions.iter().map(|&version| version.to_owned()).collect()
    }

    #[test]
    fn the_version_number_names_the_minecraft_version() {
        for (version, game) in [
            ("20.2.86", Some("1.20.2")),
            ("21.0.3-beta", Some("1.21")),
            ("21.1.269", Some("1.21.1")),
            ("26.1.0.19-beta", Some("26.1")),
            ("26.4.1.13-beta", Some("26.4.1")),
            ("26.1.0.0-alpha.1+snapshot-1", None),
            ("0.25w14craftmine.3-beta", None),
            ("20.1.1", None),
            ("nonsense", None),
        ] {
            assert_eq!(neoforge_game(version).as_deref(), game, "{version}");
        }
    }

    #[test]
    fn a_release_is_preferred_to_a_newer_beta() {
        let versions = list(&[
            "21.1.9",
            "21.1.10",
            "21.1.11-beta",
            "26.4.1.9-beta",
            "26.4.1.13-beta",
        ]);

        assert_eq!(
            newest(&versions, "1.21.1").map(String::as_str),
            Some("21.1.10")
        );
        assert_eq!(
            newest(&versions, "26.4.1").map(String::as_str),
            Some("26.4.1.13-beta")
        );
        assert_eq!(newest(&versions, "1.20.1"), None);
        assert_eq!(beta_games(&versions), ["26.4.1"]);
    }
}
