//! Fabric against an in-memory network: installing, starting offline, updating
//! and deleting.
//!
//! `fixtures/fabric-profile-26.3.json` and `fabric-loader-entry-26.3.json` are
//! responses of Fabric Meta, trimmed. `fabric-profile-1.20.1.json` was not
//! captured from the server: it follows the code of Fabric Meta for obfuscated
//! versions, whose profiles list an intermediary library too.
//!
//! The tests give the libraries other contents, and so other hashes and sizes.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use better_legacy_core::{
    BoxError, ChunkResult, ChunkStream, DownloadOptions, Error, Fetch, FetchResult, FetchStream,
    HttpStatus, Installer, JAVA_INDEX_URL, LaunchCommand, LaunchOptions, Loader, LoaderInstall,
    LocalVersion, MetadataStore, Platform, Result, Session, VersionId, VersionManifest,
    current_modded, delete_loader, delete_version, install_loader, install_version, local_versions,
    modded_versions, prepare,
};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use tempfile::TempDir;

#[derive(Default)]
struct Network {
    files: HashMap<String, Vec<u8>>,
    requests: Vec<String>,
    offline: bool,
}

#[derive(Clone, Default)]
struct FakeFetcher(Arc<Mutex<Network>>);

impl FakeFetcher {
    fn serve(&self, url: &str, bytes: &[u8]) {
        let mut network = self.0.lock().unwrap();
        network.files.insert(url.to_owned(), bytes.to_vec());
    }

    fn remove(&self, url: &str) {
        self.0.lock().unwrap().files.remove(url);
    }

    fn go_offline(&self) {
        self.0.lock().unwrap().offline = true;
    }

    fn requests(&self) -> Vec<String> {
        self.0.lock().unwrap().requests.clone()
    }

    fn forget_requests(&self) {
        self.0.lock().unwrap().requests.clear();
    }

    fn answer(&self, url: &str) -> FetchResult {
        let mut network = self.0.lock().unwrap();
        network.requests.push(url.to_owned());
        if network.offline {
            return Err("offline".into());
        }
        match network.files.get(url) {
            Some(bytes) => Ok(bytes.clone()),
            None => Err(HttpStatus(404).into()),
        }
    }
}

struct FakeBody(VecDeque<Vec<u8>>);

impl ChunkStream for FakeBody {
    async fn next_chunk(&mut self) -> ChunkResult {
        Ok(self.0.pop_front())
    }
}

impl Fetch for FakeFetcher {
    async fn get(&self, url: &str) -> FetchResult {
        self.answer(url)
    }
}

impl FetchStream for FakeFetcher {
    type Body = FakeBody;

    async fn open(&self, url: &str) -> std::result::Result<FakeBody, BoxError> {
        let bytes = self.answer(url)?;
        Ok(FakeBody(bytes.chunks(8).map(<[u8]>::to_vec).collect()))
    }
}

const META: &str = "https://meta.fabricmc.net/v2/versions";
const MAVEN: &str = "https://maven.fabricmc.net";
const KNOT: &str = "net.fabricmc.loader.impl.launch.knot.KnotClient";
const EMULATION: &str = "-DFabricMcEmu= net.minecraft.client.main.Main ";

/// Where the libraries of the fixtures belong, below a Maven repository and
/// below `libraries/`.
const ASM: &str = "org/ow2/asm/asm/9.10.1/asm-9.10.1.jar";
const ASM_UTIL: &str = "org/ow2/asm/asm-util/9.10.1/asm-util-9.10.1.jar";
const MIXIN: &str =
    "net/fabricmc/sponge-mixin/0.17.5+mixin.0.8.7/sponge-mixin-0.17.5+mixin.0.8.7.jar";
const INTERMEDIARY: &str = "net/fabricmc/intermediary/1.20.1/intermediary-1.20.1.jar";

/// Libraries of the fake vanilla versions.
const OLD_ASM: &str = "org/ow2/asm/asm/9.3/asm-9.3.jar";
const OLD_ASM_NATIVES: &str = "org/ow2/asm/asm/9.3/asm-9.3-natives-windows.jar";
const KEPT: &str = "com/example/kept/1.0/kept-1.0.jar";
const OLD_UTIL: &str = "org/ow2/asm/asm-util/1.0/asm-util-1.0.jar";
const OLD_UTIL_NATIVES: &str = "org/ow2/asm/asm-util/1.0/asm-util-1.0-natives-windows.jar";

/// A zip archive without entries, which is what natives are unpacked from.
const EMPTY_ZIP: &[u8] = b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";

fn loader_path(loader: &str) -> String {
    format!("net/fabricmc/fabric-loader/{loader}/fabric-loader-{loader}.jar")
}

fn path_of(name: &str) -> String {
    match name {
        "org.ow2.asm:asm:9.10.1" => ASM.to_owned(),
        "org.ow2.asm:asm-util:9.10.1" => ASM_UTIL.to_owned(),
        "net.fabricmc:sponge-mixin:0.17.5+mixin.0.8.7" => MIXIN.to_owned(),
        "net.fabricmc:intermediary:1.20.1" => INTERMEDIARY.to_owned(),
        _ => loader_path(name.strip_prefix("net.fabricmc:fabric-loader:").unwrap()),
    }
}

fn profile_url(game: &str, loader: &str) -> String {
    format!("{META}/loader/{game}/{loader}/profile/json")
}

fn sha1(bytes: &[u8]) -> String {
    let digest = Sha1::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn download(url: &str, bytes: &[u8]) -> Value {
    json!({ "url": url, "sha1": sha1(bytes), "size": bytes.len() })
}

/// A data directory and a network with Minecraft 26.3, 1.20.1, 1.21 and 1.12.2,
/// a Java runtime and Fabric, which does not support 1.21.
struct Fixture {
    dir: TempDir,
    network: FakeFetcher,
    manifest: VersionManifest,
}

impl Fixture {
    fn new() -> Self {
        let network = FakeFetcher::default();

        let index = br#"{"objects":{}}"#;
        network.serve("https://example.invalid/index.json", index);
        // Each library of vanilla holds its own path, except the natives.
        let artifact = |path: &str, bytes: &[u8]| {
            let url = format!("https://libraries.example.invalid/{path}");
            network.serve(&url, bytes);
            let mut artifact = download(&url, bytes);
            artifact["path"] = path.into();
            artifact
        };
        let plain = |name: &str, path: &str| json!({ "name": name, "downloads": { "artifact": artifact(path, path.as_bytes()) } });
        let libraries = json!([
            plain("org.ow2.asm:asm:9.3", OLD_ASM),
            plain("org.ow2.asm:asm:9.3:natives-windows", OLD_ASM_NATIVES),
            plain("com.example:kept:1.0", KEPT),
            {
                "name": "org.ow2.asm:asm-util:1.0",
                "natives": { "windows": "natives-windows" },
                "downloads": {
                    "artifact": artifact(OLD_UTIL, OLD_UTIL.as_bytes()),
                    "classifiers": {
                        "natives-windows": artifact(OLD_UTIL_NATIVES, EMPTY_ZIP)
                    }
                }
            }
        ]);

        let mut entries = Vec::new();
        for game in ["26.3", "1.21", "1.20.1", "1.12.2"] {
            let client = format!("client of {game}");
            let client_url = format!("https://example.invalid/{game}/client.jar");
            network.serve(&client_url, client.as_bytes());
            let mut version = json!({
                "id": game, "type": "release", "mainClass": "net.minecraft.client.main.Main",
                "time": "t", "releaseTime": "r",
                "javaVersion": { "component": "java-runtime-gamma", "majorVersion": 21 },
                "assetIndex": {
                    "id": "1", "sha1": sha1(index), "size": index.len(), "totalSize": 0,
                    "url": "https://example.invalid/index.json"
                },
                "downloads": { "client": download(&client_url, client.as_bytes()) },
                "libraries": libraries
            });
            if game == "1.12.2" {
                version["minecraftArguments"] = "--version ${version_name}".into();
            } else {
                version["arguments"] = json!({
                    "jvm": ["-cp", "${classpath}"],
                    "game": ["--version", "${version_name}"]
                });
            }
            let bytes = version.to_string().into_bytes();
            let url = format!("https://example.invalid/{game}.json");
            network.serve(&url, &bytes);
            entries.push(json!({
                "id": game, "type": "release", "url": url, "time": "t", "releaseTime": "r",
                "sha1": sha1(&bytes)
            }));
        }
        let manifest = serde_json::from_value(json!({
            "latest": { "release": "26.3", "snapshot": "26.3" },
            "versions": entries
        }))
        .unwrap();

        let java = json!({ "files": {
            "bin/java.exe": { "type": "file", "downloads": {
                "raw": download("https://example.invalid/java.exe", b"java")
            } },
            "bin/javaw.exe": { "type": "file", "downloads": {
                "raw": download("https://example.invalid/javaw.exe", b"javaw")
            } }
        } })
        .to_string()
        .into_bytes();
        network.serve("https://example.invalid/java.exe", b"java");
        network.serve("https://example.invalid/javaw.exe", b"javaw");
        network.serve("https://example.invalid/java.json", &java);
        let java_index = json!({ "windows-x64": { "java-runtime-gamma": [{
            "manifest": download("https://example.invalid/java.json", &java),
            "version": { "name": "21" }
        }] } });
        network.serve(JAVA_INDEX_URL, java_index.to_string().as_bytes());

        let games: Vec<Value> = ["26.3", "1.20.1", "1.12.2"]
            .iter()
            .map(|game| json!({ "version": game, "stable": true }))
            .collect();
        network.serve(&format!("{META}/game"), json!(games).to_string().as_bytes());

        let fixture = Self {
            dir: tempfile::tempdir().unwrap(),
            network,
            manifest,
        };
        let stable: Value =
            serde_json::from_str(include_str!("fixtures/fabric-loader-entry-26.3.json")).unwrap();
        // The newest comes first and is not the stable one.
        let loaders = json!([
            { "loader": { "version": "0.21.0-beta.1", "stable": false } },
            stable,
            { "loader": { "version": "0.20.0", "stable": false } }
        ]);
        for game in ["26.3", "1.20.1", "1.12.2"] {
            fixture.serve_loaders(game, &loaders);
            fixture.publish(game, "0.20.1");
        }
        fixture
    }

    fn serve_loaders(&self, game: &str, loaders: &Value) {
        let url = format!("{META}/loader/{game}");
        self.network.serve(&url, loaders.to_string().as_bytes());
    }

    /// Serves the profile of `loader` for `game` and its libraries. Each
    /// library holds its own path.
    fn publish(&self, game: &str, loader: &str) {
        let text = match game {
            "1.20.1" => include_str!("fixtures/fabric-profile-1.20.1.json").to_owned(),
            _ => include_str!("fixtures/fabric-profile-26.3.json").replace("26.3", game),
        };
        let mut profile: Value = serde_json::from_str(&text.replace("0.20.1", loader)).unwrap();
        for library in profile["libraries"].as_array_mut().unwrap() {
            let path = path_of(library["name"].as_str().unwrap());
            let url = format!("{MAVEN}/{path}");
            self.network.serve(&url, path.as_bytes());
            if library.get("sha1").is_some() {
                library["sha1"] = sha1(path.as_bytes()).into();
                library["size"] = path.len().into();
            } else {
                let hash = sha1(path.as_bytes());
                self.network.serve(&format!("{url}.sha1"), hash.as_bytes());
            }
        }
        let bytes = profile.to_string().into_bytes();
        self.network.serve(&profile_url(game, loader), &bytes);
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    fn library(&self, path: &str) -> PathBuf {
        self.path("libraries").join(path)
    }

    fn game_dir(&self) -> PathBuf {
        self.path("game")
    }

    fn store(&self) -> MetadataStore<FakeFetcher> {
        MetadataStore::new(self.dir.path(), self.network.clone())
    }

    fn installer(&self) -> Installer<FakeFetcher> {
        let options = DownloadOptions {
            force: false,
            concurrency: 3,
            retries: 0,
            backoff: Duration::ZERO,
        };
        let network = self.network.clone();
        Installer::new(self.dir.path(), network, Platform::target(), options)
    }

    async fn install(&self, game: &str, loader: Option<&str>) -> Result<LoaderInstall> {
        install_loader(
            &self.store(),
            &self.installer(),
            &self.manifest,
            Loader::Fabric,
            &VersionId::new(game).unwrap(),
            loader,
            &self.game_dir(),
            |_| {},
        )
        .await
    }

    /// Everything a launch does short of starting Java.
    async fn launch(&self, id: &VersionId) -> Result<LaunchCommand> {
        let installer = self.installer();
        let ready = install_version(&self.store(), &installer, &self.manifest, id, |_| {}).await?;
        let options = LaunchOptions {
            data_dir: self.dir.path().to_path_buf(),
            game_dir: self.game_dir(),
            java: ready.java.javaw,
            memory: None,
            jvm_arguments: Vec::new(),
            window: None,
        };
        let session = Session::preview("Steve")?;
        prepare(id, &ready.info, &Platform::target(), &session, &options)
    }

    fn state(&self, id: &str) -> Option<LocalVersion> {
        local_versions(self.dir.path()).get(id).copied()
    }

    /// Fails if anything of a Fabric version is on disk.
    fn assert_no_fabric(&self) {
        for folder in ["versions", "incomplete"] {
            let entries = fs::read_dir(self.path(folder)).into_iter().flatten();
            for entry in entries {
                let name = entry.unwrap().file_name();
                let name = name.to_string_lossy();
                assert!(!name.starts_with("fabric-"), "{folder}/{name}");
            }
        }
    }
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[tokio::test]
async fn installs_the_newest_stable_loader_with_the_vanilla_files() {
    let fixture = Fixture::new();

    let fabric = fixture.install("26.3", None).await.unwrap();

    assert_eq!(fabric.id.as_str(), "fabric-loader-0.20.1-26.3");
    assert_eq!(fabric.version, "0.20.1");
    assert_eq!(
        fabric.mods_dir,
        fixture.game_dir().join("mods").join("26.3")
    );
    assert!(fabric.mods_dir.is_dir());
    assert_eq!(fixture.state("26.3"), Some(LocalVersion::Installed));
    assert_eq!(
        fixture.state(fabric.id.as_str()),
        Some(LocalVersion::Installed)
    );
    for path in [ASM, ASM_UTIL, MIXIN, &loader_path("0.20.1")] {
        assert_eq!(read(&fixture.library(path)), path);
    }
    // Replaced for Fabric, but vanilla still needs them.
    assert_eq!(read(&fixture.library(OLD_ASM)), OLD_ASM);
    assert_eq!(read(&fixture.library(OLD_UTIL)), OLD_UTIL);

    // The library without a SHA1 got one, and it is stored with the profile.
    let hash_url = format!("{MAVEN}/{}.sha1", loader_path("0.20.1"));
    let hash_requests = fixture.network.requests();
    assert_eq!(
        hash_requests
            .iter()
            .filter(|url| url.ends_with(".sha1"))
            .collect::<Vec<_>>(),
        [&hash_url]
    );
    let folder = fixture.path("versions").join(fabric.id.as_str());
    let profile = folder.join(format!("{}.json", fabric.id));
    let profile: Value = serde_json::from_str(&read(&profile)).unwrap();
    let loader = &profile["libraries"][3];
    assert_eq!(loader["name"], "net.fabricmc:fabric-loader:0.20.1");
    assert_eq!(loader["sha1"], sha1(loader_path("0.20.1").as_bytes()));
    // The client jar is the one of vanilla.
    assert!(!folder.join(format!("{}.jar", fabric.id)).exists());
}

#[tokio::test]
async fn starts_offline_with_the_profile_on_top_of_vanilla() {
    let fixture = Fixture::new();
    let fabric = fixture.install("1.20.1", None).await.unwrap();
    fixture.network.go_offline();
    fixture.network.forget_requests();

    let command = fixture.launch(&fabric.id).await.unwrap();

    // Only the check for a newer Java, which falls back to the cache.
    assert_eq!(fixture.network.requests(), [JAVA_INDEX_URL]);

    let mods = fixture.game_dir().join("mods").join("1.20.1");
    let mods = format!("-Dfabric.modsFolder={}", mods.display());
    let classpath = &command.arguments[1];
    assert_eq!(
        command.arguments,
        [
            "-cp",
            classpath,
            "-XX:+UnlockDiagnosticVMOptions",
            "-XX:-UseBASE64Intrinsics",
            // One argument, spaces and all.
            EMULATION,
            &mods,
            KNOT,
            "--version",
            "fabric-loader-0.20.1-1.20.1",
        ]
    );

    let entries: Vec<PathBuf> = classpath.split(';').map(PathBuf::from).collect();
    let loader = loader_path("0.20.1");
    let mut expected: Vec<PathBuf> = [
        ASM,
        ASM_UTIL,
        MIXIN,
        INTERMEDIARY,
        &loader,
        // Of vanilla: the old ASM and ASM Util are gone, but not the natives
        // with another classifier.
        OLD_ASM_NATIVES,
        KEPT,
    ]
    .iter()
    .map(|path| fixture.library(path))
    .collect();
    expected.push(fixture.path("versions/1.20.1/1.20.1.jar"));
    assert_eq!(entries, expected);
    // The natives of a replaced old style entry are still unpacked.
    assert!(fixture.library(OLD_UTIL_NATIVES).is_file());
}

#[tokio::test]
async fn a_library_with_the_wrong_sha1_leaves_the_install_incomplete() {
    let fixture = Fixture::new();
    // It has no size, so only the SHA1 can tell.
    let loader = loader_path("0.20.1");
    let url = format!("{MAVEN}/{loader}");
    fixture.network.serve(&url, b"something else");

    let error = fixture.install("26.3", None).await.unwrap_err();

    assert!(matches!(error, Error::HashMismatch { .. }), "{error:?}");
    assert!(!fixture.library(&loader).exists());
    let id = "fabric-loader-0.20.1-26.3";
    assert_eq!(fixture.state(id), Some(LocalVersion::Incomplete));
    assert_eq!(fixture.state("26.3"), Some(LocalVersion::Incomplete));

    fixture.network.serve(&url, loader.as_bytes());
    fixture.install("26.3", None).await.unwrap();

    assert_eq!(fixture.state(id), Some(LocalVersion::Installed));
    assert_eq!(fixture.state("26.3"), Some(LocalVersion::Installed));
}

#[tokio::test]
async fn installs_nothing_without_the_missing_sha1() {
    let fixture = Fixture::new();
    let url = format!("{MAVEN}/{}.sha1", loader_path("0.20.1"));

    fixture.network.serve(&url, b"<html>not found</html>");
    let error = fixture.install("26.3", None).await.unwrap_err();
    assert!(matches!(error, Error::InvalidMetadata(_)), "{error:?}");

    fixture.network.remove(&url);
    let error = fixture.install("26.3", None).await.unwrap_err();
    assert!(matches!(error, Error::Network { .. }), "{error:?}");

    fixture.assert_no_fabric();
    let jar = format!("{MAVEN}/{}", loader_path("0.20.1"));
    assert!(!fixture.network.requests().contains(&jar));
}

#[tokio::test]
async fn refuses_what_it_cannot_install() {
    let fixture = Fixture::new();

    let error = fixture.install("1.21", None).await.unwrap_err();
    assert!(
        matches!(error, Error::UnsupportedByLoader { .. }),
        "{error:?}"
    );

    let error = fixture.install("26.3", Some("9.9.9")).await.unwrap_err();
    assert!(matches!(error, Error::UnknownLoader { .. }), "{error:?}");

    let error = fixture.install("1.12.2", None).await.unwrap_err();
    assert!(
        matches!(error, Error::UnsupportedVersion { .. }),
        "{error:?}"
    );

    // A profile that would be saved over the vanilla version.
    let url = profile_url("26.3", "0.20.1");
    let profile = include_str!("fixtures/fabric-profile-26.3.json")
        .replace("fabric-loader-0.20.1-26.3", "26.3");
    fixture.network.serve(&url, profile.as_bytes());
    let error = fixture.install("26.3", None).await.unwrap_err();
    assert!(matches!(error, Error::InvalidMetadata(_)), "{error:?}");

    let unstable = json!([{ "loader": { "version": "0.20.1", "stable": false } }]);
    fixture.serve_loaders("26.3", &unstable);
    let error = fixture.install("26.3", None).await.unwrap_err();
    assert!(matches!(error, Error::NoStableLoader { .. }), "{error:?}");

    fixture.assert_no_fabric();
    assert!(local_versions(fixture.dir.path()).is_empty());
}

#[tokio::test]
async fn an_update_removes_the_old_loader_only_once_it_is_complete() {
    let fixture = Fixture::new();
    fixture.publish("26.3", "0.20.0");
    let old = fixture.install("26.3", Some("0.20.0")).await.unwrap();

    // A saved version keeps its loader, whatever Fabric has since.
    let command = fixture.launch(&old.id).await.unwrap();
    assert!(command.arguments[1].contains("fabric-loader-0.20.0.jar"));

    let loader = loader_path("0.20.1");
    let url = format!("{MAVEN}/{loader}");
    fixture.network.serve(&url, b"something else");
    fixture.install("26.3", None).await.unwrap_err();

    let versions = modded_versions(fixture.dir.path());
    assert_eq!(versions.len(), 2);
    let current = current_modded(&versions);
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].version, "0.20.0");
    assert_eq!(current[0].state, LocalVersion::Installed);

    fixture.network.serve(&url, loader.as_bytes());
    let new = fixture.install("26.3", None).await.unwrap();

    let versions = modded_versions(fixture.dir.path());
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].id, new.id.as_str());
    assert!(!fixture.path("versions").join(old.id.as_str()).exists());
}

#[tokio::test]
async fn deleting_fabric_keeps_the_rest_and_guards_its_vanilla_version() {
    let fixture = Fixture::new();
    let fabric = fixture.install("26.3", None).await.unwrap();
    let game = VersionId::new("26.3").unwrap();
    let game_dir = fixture.game_dir();
    let world = game_dir.join("saves/world/level.dat");
    fs::create_dir_all(world.parent().unwrap()).unwrap();
    fs::write(&world, "world").unwrap();
    let test_mod = fabric.mods_dir.join("test.jar");
    fs::write(&test_mod, "mod").unwrap();

    let error = delete_version(fixture.dir.path(), &game, &game_dir).unwrap_err();
    assert!(matches!(error, Error::Protected { .. }), "{error:?}");
    assert_eq!(fixture.state("26.3"), Some(LocalVersion::Installed));

    delete_loader(fixture.dir.path(), Loader::Fabric, "26.3", &game_dir).unwrap();

    fixture.assert_no_fabric();
    assert_eq!(fixture.state("26.3"), Some(LocalVersion::Installed));
    assert!(fixture.library(ASM).is_file());
    assert_eq!(read(&world), "world");
    assert_eq!(read(&test_mod), "mod");
    delete_version(fixture.dir.path(), &game, &game_dir).unwrap();

    let Err(error) = fixture.launch(&fabric.id).await else {
        panic!("started a deleted version");
    };
    assert!(matches!(error, Error::UnknownVersion(_)), "{error:?}");
}

/// Quilt Meta for 26.3: no `stable` field, no particular order, and libraries
/// with only a name and a repository.
fn serve_quilt(fixture: &Fixture) {
    const QUILT: &str = "https://meta.quiltmc.org/v3/versions";
    let games = json!([{ "version": "26.3", "stable": true }]);
    fixture
        .network
        .serve(&format!("{QUILT}/game"), games.to_string().as_bytes());
    let loaders = json!([
        { "loader": { "version": "0.31.0-beta.1" } },
        { "loader": { "version": "0.29.2" } },
        { "loader": { "version": "0.30.2" } }
    ]);
    let url = format!("{QUILT}/loader/26.3");
    fixture.network.serve(&url, loaders.to_string().as_bytes());

    let path = "org/quiltmc/quilt-loader/0.30.2/quilt-loader-0.30.2.jar";
    let jar = format!("https://maven.quiltmc.org/repository/release/{path}");
    fixture.network.serve(&jar, path.as_bytes());
    let hash = sha1(path.as_bytes());
    fixture
        .network
        .serve(&format!("{jar}.sha1"), hash.as_bytes());
    let profile = json!({
        "id": "quilt-loader-0.30.2-26.3",
        "inheritsFrom": "26.3",
        "mainClass": "org.quiltmc.loader.impl.launch.knot.KnotClient",
        "arguments": { "game": [] },
        "libraries": [{
            "name": "org.quiltmc:quilt-loader:0.30.2",
            "url": "https://maven.quiltmc.org/repository/release/"
        }]
    });
    let url = format!("{QUILT}/loader/26.3/0.30.2/profile/json");
    fixture.network.serve(&url, profile.to_string().as_bytes());
}

#[tokio::test]
async fn quilt_lives_beside_fabric_with_its_own_mods_folder() {
    let fixture = Fixture::new();
    serve_quilt(&fixture);
    let fabric = fixture.install("26.3", None).await.unwrap();
    let game = VersionId::new("26.3").unwrap();

    let quilt = install_loader(
        &fixture.store(),
        &fixture.installer(),
        &fixture.manifest,
        Loader::Quilt,
        &game,
        None,
        &fixture.game_dir(),
        |_| {},
    )
    .await
    .unwrap();

    assert_eq!(quilt.id.as_str(), "quilt-loader-0.30.2-26.3");
    let mods = fixture.game_dir().join("mods").join("quilt-26.3");
    assert_eq!(quilt.mods_dir, mods);
    let command = fixture.launch(&quilt.id).await.unwrap();
    let property = format!("-Dloader.modsDir={}", mods.display());
    assert!(command.arguments.contains(&property));
    assert!(
        command
            .arguments
            .contains(&"org.quiltmc.loader.impl.launch.knot.KnotClient".to_owned())
    );

    let versions = modded_versions(fixture.dir.path());
    let loaders: Vec<Loader> = versions.iter().map(|version| version.loader).collect();
    assert_eq!(loaders, [Loader::Fabric, Loader::Quilt]);
    let test_mod = mods.join("test.jar");
    fs::write(&test_mod, "mod").unwrap();
    delete_loader(
        fixture.dir.path(),
        Loader::Quilt,
        "26.3",
        &fixture.game_dir(),
    )
    .unwrap();
    assert_eq!(fixture.state(quilt.id.as_str()), None);
    assert_eq!(
        fixture.state(fabric.id.as_str()),
        Some(LocalVersion::Installed)
    );
    assert!(test_mod.is_file());
}

#[tokio::test]
async fn the_supported_versions_are_remembered_offline() {
    let fixture = Fixture::new();
    assert!(
        fixture
            .store()
            .cached_loader_games(Loader::Fabric)
            .is_none()
    );
    let online = fixture.store().loader_games(Loader::Fabric).await.unwrap();

    fixture.network.go_offline();

    assert_eq!(
        fixture.store().loader_games(Loader::Fabric).await.unwrap(),
        online
    );
    assert_eq!(
        fixture.store().cached_loader_games(Loader::Fabric),
        Some(online)
    );
    fs::remove_file(fixture.path("fabric_games.json")).unwrap();
    let error = fixture
        .store()
        .loader_games(Loader::Fabric)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Network { .. }), "{error:?}");
}

#[tokio::test]
async fn updating_to_the_same_loader_never_marks_it_incomplete() {
    let fixture = Fixture::new();
    let fabric = fixture.install("26.3", None).await.unwrap();
    let marker = fixture.path("incomplete").join(fabric.id.as_str());
    let seen = Arc::new(Mutex::new(false));

    let (watched, flag) = (marker.clone(), Arc::clone(&seen));
    install_loader(
        &fixture.store(),
        &fixture.installer(),
        &fixture.manifest,
        Loader::Fabric,
        &VersionId::new("26.3").unwrap(),
        None,
        &fixture.game_dir(),
        move |_| *flag.lock().unwrap() |= watched.exists(),
    )
    .await
    .unwrap();

    assert!(!*seen.lock().unwrap());
    assert!(!marker.exists());

    // A damaged installation is still repaired.
    fs::remove_file(fixture.library(ASM)).unwrap();
    fixture.install("26.3", None).await.unwrap();
    assert_eq!(read(&fixture.library(ASM)), ASM);
}
