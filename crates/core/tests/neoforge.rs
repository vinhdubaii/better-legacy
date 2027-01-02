//! NeoForge against an in-memory network and a fake installer process:
//! installing, starting, repairing, failing, cancelling and deleting.
//!
//! The installer jar and the version JSON it writes are made up, following the
//! shape of `install_profile.json` and `version.json` of NeoForge 21.1.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::future::Future;
use std::io::{self, Cursor, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use better_legacy_core::{
    BoxError, ChunkResult, ChunkStream, DownloadOptions, Error, Fetch, FetchResult, FetchStream,
    HttpStatus, Installer, InstallerCommand, InstallerExit, JAVA_INDEX_URL, LaunchCommand,
    LaunchOptions, LineSink, Loader, LoaderInstall, LocalVersion, MetadataStore, Platform, Result,
    RunInstaller, Session, Update, VersionId, VersionManifest, delete_loader, delete_version,
    install_loader, install_version, local_versions, prepare,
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

    fn go_offline(&self) {
        self.0.lock().unwrap().offline = true;
    }

    fn requests(&self) -> Vec<String> {
        self.0.lock().unwrap().requests.clone()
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

const VERSIONS: &str =
    "https://maven.neoforged.net/api/maven/versions/releases/net/neoforged/neoforge";
const MAVEN: &str = "https://maven.neoforged.net/releases/net/neoforged/neoforge";

const ID: &str = "neoforge-21.1.10";
/// A library of the version JSON that can be downloaded.
const LOADER: &str = "net/neoforged/loader/1.0/loader-1.0.jar";
/// A library of the version JSON without an address.
const GENERATED: &str = "net/neoforged/generated/1.0/generated-1.0.jar";
/// What the processors build, named only by `install_profile.json`.
const PATCHED: &str = "net/neoforged/neoforge/21.1.10/neoforge-21.1.10-client.jar";

fn sha1(bytes: &[u8]) -> String {
    let digest = Sha1::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn download(url: &str, bytes: &[u8]) -> Value {
    json!({ "url": url, "sha1": sha1(bytes), "size": bytes.len() })
}

fn installer_jar(minecraft: &str) -> Vec<u8> {
    let profile = json!({
        "minecraft": minecraft,
        "version": ID,
        "data": {
            "PATCHED": { "client": "[net.neoforged:neoforge:21.1.10:client]" },
            "SERVER_ONLY": { "client": "[net.neoforged:absent:1.0]" },
            "BINPATCH": { "client": "/data/client.lzma" }
        }
    });
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    writer.start_file("install_profile.json", options).unwrap();
    writer.write_all(profile.to_string().as_bytes()).unwrap();
    writer.finish().unwrap().into_inner()
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Mode {
    #[default]
    Succeed,
    Fail,
    /// Writes the version JSON, then never ends.
    Hang,
}

#[derive(Default)]
struct Process {
    mode: Mode,
    runs: Vec<InstallerCommand>,
    killed: bool,
}

#[derive(Clone, Default)]
struct FakeInstaller(Arc<Mutex<Process>>);

/// Notes that the run was dropped, which is what kills a real process.
struct Kill(Arc<Mutex<Process>>);

impl Drop for Kill {
    fn drop(&mut self) {
        self.0.lock().unwrap().killed = true;
    }
}

impl FakeInstaller {
    fn set(&self, mode: Mode) {
        self.0.lock().unwrap().mode = mode;
    }

    fn runs(&self) -> usize {
        self.0.lock().unwrap().runs.len()
    }
}

fn put(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// What `ClientInstall` leaves in the directory.
fn write_client(data_dir: &Path) {
    let library = |name: &str, path: &str, url: &str| {
        json!({ "name": name, "downloads": { "artifact": {
            "path": path, "sha1": sha1(path.as_bytes()), "size": path.len(), "url": url
        } } })
    };
    let version = json!({
        "id": ID,
        "inheritsFrom": "1.21.1",
        "mainClass": "cpw.mods.bootstraplauncher.BootstrapLauncher",
        "arguments": {
            "jvm": ["-DignoreList=client-extra,${version_name}.jar"],
            "game": ["--fml.neoForgeVersion", "21.1.10"]
        },
        "libraries": [
            library(
                "net.neoforged:loader:1.0",
                LOADER,
                &format!("https://libraries.example.invalid/{LOADER}")
            ),
            library("net.neoforged:generated:1.0", GENERATED, "")
        ]
    });
    let json = data_dir
        .join("versions")
        .join(ID)
        .join(format!("{ID}.json"));
    put(&json, version.to_string().as_bytes());
    for path in [GENERATED, PATCHED] {
        put(&data_dir.join("libraries").join(path), path.as_bytes());
    }
}

impl RunInstaller for FakeInstaller {
    fn run(
        &self,
        command: InstallerCommand,
        line: LineSink,
    ) -> Pin<Box<dyn Future<Output = io::Result<InstallerExit>> + Send + '_>> {
        Box::pin(async move {
            let data_dir = PathBuf::from(command.arguments.last().unwrap());
            let mode = {
                let mut process = self.0.lock().unwrap();
                process.runs.push(command);
                process.mode
            };
            line("Extracting json");
            if mode == Mode::Fail {
                return Ok(InstallerExit {
                    success: false,
                    status: "exit code: 1".to_owned(),
                });
            }
            write_client(&data_dir);
            if mode == Mode::Hang {
                let _kill = Kill(Arc::clone(&self.0));
                std::future::pending::<()>().await;
            }
            Ok(InstallerExit {
                success: true,
                status: "exit code: 0".to_owned(),
            })
        })
    }
}

struct Fixture {
    dir: TempDir,
    network: FakeFetcher,
    process: FakeInstaller,
    manifest: VersionManifest,
    output: Arc<Mutex<Vec<String>>>,
}

impl Fixture {
    fn new() -> Self {
        let network = FakeFetcher::default();
        let index = br#"{"objects":{}}"#;
        network.serve("https://example.invalid/index.json", index);
        network.serve("https://example.invalid/client.jar", b"client");
        let version = json!({
            "id": "1.21.1", "type": "release", "mainClass": "net.minecraft.client.main.Main",
            "time": "t", "releaseTime": "r",
            "javaVersion": { "component": "java-runtime-delta", "majorVersion": 21 },
            "assetIndex": {
                "id": "1", "sha1": sha1(index), "size": index.len(), "totalSize": 0,
                "url": "https://example.invalid/index.json"
            },
            "downloads": { "client": download("https://example.invalid/client.jar", b"client") },
            "libraries": [],
            "arguments": { "jvm": ["-cp", "${classpath}"], "game": [] }
        })
        .to_string()
        .into_bytes();
        network.serve("https://example.invalid/1.21.1.json", &version);
        let manifest = serde_json::from_value(json!({
            "latest": { "release": "1.21.1", "snapshot": "1.21.1" },
            "versions": [{
                "id": "1.21.1", "type": "release", "url": "https://example.invalid/1.21.1.json",
                "time": "t", "releaseTime": "r", "sha1": sha1(&version)
            }]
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
        let java_index = json!({ "windows-x64": { "java-runtime-delta": [{
            "manifest": download("https://example.invalid/java.json", &java),
            "version": { "name": "21" }
        }] } });
        network.serve(JAVA_INDEX_URL, java_index.to_string().as_bytes());

        let versions = json!({ "versions": ["21.1.9", "21.1.10", "21.1.11-beta"] });
        network.serve(VERSIONS, versions.to_string().as_bytes());
        network.serve(
            &format!("https://libraries.example.invalid/{LOADER}"),
            LOADER.as_bytes(),
        );

        let fixture = Self {
            dir: tempfile::tempdir().unwrap(),
            network,
            process: FakeInstaller::default(),
            manifest,
            output: Arc::default(),
        };
        fixture.serve_installer("1.21.1");
        fixture
    }

    fn serve_installer(&self, minecraft: &str) {
        let url = format!("{MAVEN}/21.1.10/neoforge-21.1.10-installer.jar");
        let jar = installer_jar(minecraft);
        self.network.serve(&url, &jar);
        self.network
            .serve(&format!("{url}.sha1"), sha1(&jar).as_bytes());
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

    fn installer(&self, force: bool) -> Installer<FakeFetcher> {
        let options = DownloadOptions {
            force,
            concurrency: 3,
            retries: 0,
            backoff: Duration::ZERO,
        };
        let network = self.network.clone();
        Installer::new(self.dir.path(), network, Platform::target(), options)
            .with_runner(self.process.clone())
    }

    async fn install(&self) -> Result<LoaderInstall> {
        let output = Arc::clone(&self.output);
        install_loader(
            &self.store(),
            &self.installer(false),
            &self.manifest,
            Loader::NeoForge,
            &VersionId::new("1.21.1").unwrap(),
            None,
            &self.game_dir(),
            move |update| {
                if let Update::Output(line) = update {
                    output.lock().unwrap().push(line);
                }
            },
        )
        .await
    }

    async fn launch(&self, force: bool) -> Result<LaunchCommand> {
        let id = VersionId::new(ID).unwrap();
        let installer = self.installer(force);
        let ready = install_version(&self.store(), &installer, &self.manifest, &id, |_| {}).await?;
        let options = LaunchOptions {
            data_dir: self.dir.path().to_path_buf(),
            game_dir: self.game_dir(),
            java: ready.java.javaw,
            memory: None,
            jvm_arguments: Vec::new(),
            window: None,
        };
        let session = Session::preview("Steve")?;
        prepare(&id, &ready.info, &Platform::target(), &session, &options)
    }

    fn state(&self, id: &str) -> Option<LocalVersion> {
        local_versions(self.dir.path()).get(id).copied()
    }
}

#[tokio::test]
async fn runs_the_installer_and_starts_what_it_built() {
    let fixture = Fixture::new();

    let neoforge = fixture.install().await.unwrap();

    // The newest release, not the newer beta.
    assert_eq!(neoforge.id.as_str(), ID);
    assert_eq!(fixture.state(ID), Some(LocalVersion::Installed));
    assert_eq!(fixture.state("1.21.1"), Some(LocalVersion::Installed));
    let own_game_dir = fixture.game_dir().join("neoforge").join("1.21.1");
    assert_eq!(neoforge.mods_dir, own_game_dir.join("mods"));
    assert!(fixture.path("launcher_profiles.json").is_file());
    let log = fs::read_to_string(fixture.path("logs/neoforge-installer.log")).unwrap();
    assert_eq!(log, "Extracting json\n");
    assert_eq!(*fixture.output.lock().unwrap(), ["Extracting json"]);
    let arguments = fixture.process.0.lock().unwrap().runs[0].arguments.clone();
    assert_eq!(arguments[0], "-Djava.awt.headless=true");
    assert_eq!(arguments[1], "-jar");
    assert_eq!(arguments[3], "--install-client");
    assert_eq!(Path::new(&arguments[4]), fixture.dir.path());

    // Starts without a network, without running the installer again.
    fixture.network.go_offline();
    let command = fixture.launch(false).await.unwrap();

    assert_eq!(fixture.process.runs(), 1);
    assert_eq!(command.game_dir, own_game_dir);
    let ignore = format!("-DignoreList=client-extra,{ID}.jar");
    assert!(command.arguments.contains(&ignore));
    let class_path = command
        .arguments
        .iter()
        .find(|argument| argument.contains(".jar") && !argument.starts_with("-D"))
        .unwrap();
    let jar = format!("{ID}.jar");
    assert!(class_path.contains(&jar), "{class_path}");
    assert!(!class_path.ends_with("1.21.1.jar"), "{class_path}");
    let requested = fixture.network.requests();
    assert!(!requested.iter().any(|url| url.contains("generated")));
}

#[tokio::test]
async fn an_unchanged_update_runs_nothing_and_marks_nothing() {
    let fixture = Fixture::new();
    fixture.install().await.unwrap();

    fixture.install().await.unwrap();

    assert_eq!(fixture.process.runs(), 1);
    assert_eq!(fixture.state(ID), Some(LocalVersion::Installed));
}

#[tokio::test]
async fn the_installer_runs_again_to_repair_or_when_forced() {
    let fixture = Fixture::new();
    fixture.install().await.unwrap();

    fs::write(fixture.library(PATCHED), "damaged").unwrap();
    fixture.launch(false).await.unwrap();
    assert_eq!(fixture.process.runs(), 2);

    fs::remove_file(fixture.library(GENERATED)).unwrap();
    fixture.launch(false).await.unwrap();
    assert_eq!(fixture.process.runs(), 3);
    assert!(fixture.library(GENERATED).is_file());

    fixture.launch(true).await.unwrap();
    assert_eq!(fixture.process.runs(), 4);
}

#[tokio::test]
async fn a_failed_installer_leaves_the_version_not_installed() {
    let fixture = Fixture::new();
    fixture.process.set(Mode::Fail);

    let error = fixture.install().await.unwrap_err();

    assert!(matches!(error, Error::InstallerFailed { .. }), "{error:?}");
    assert_ne!(fixture.state(ID), Some(LocalVersion::Installed));
    assert_eq!(fixture.state("1.21.1"), Some(LocalVersion::Installed));
}

#[tokio::test]
async fn cancelling_kills_the_installer_and_it_runs_again() {
    let fixture = Fixture::new();
    fixture.process.set(Mode::Hang);

    let cancelled = tokio::time::timeout(Duration::from_millis(500), fixture.install()).await;

    assert!(cancelled.is_err());
    assert!(fixture.process.0.lock().unwrap().killed);
    assert_eq!(fixture.state(ID), Some(LocalVersion::Incomplete));

    fixture.process.set(Mode::Succeed);
    fixture.launch(false).await.unwrap();
    assert_eq!(fixture.process.runs(), 2);
    assert_eq!(fixture.state(ID), Some(LocalVersion::Installed));
}

#[tokio::test]
async fn an_installer_for_another_minecraft_version_is_not_run() {
    let fixture = Fixture::new();
    fixture.serve_installer("1.21");

    let error = fixture.install().await.unwrap_err();

    assert!(matches!(error, Error::InvalidMetadata(_)), "{error:?}");
    assert_eq!(fixture.process.runs(), 0);
}

#[tokio::test]
async fn deleting_keeps_mods_and_worlds() {
    let fixture = Fixture::new();
    let neoforge = fixture.install().await.unwrap();
    let game_dir = fixture.game_dir();
    let test_mod = neoforge.mods_dir.join("test.jar");
    put(&test_mod, b"mod");
    let world = game_dir.join("neoforge/1.21.1/saves/world/level.dat");
    put(&world, b"world");

    let vanilla = VersionId::new("1.21.1").unwrap();
    assert!(delete_version(fixture.dir.path(), &vanilla, &game_dir).is_err());
    delete_loader(fixture.dir.path(), Loader::NeoForge, "1.21.1", &game_dir).unwrap();

    assert_eq!(fixture.state(ID), None);
    assert!(test_mod.is_file());
    assert!(world.is_file());
    delete_version(fixture.dir.path(), &vanilla, &game_dir).unwrap();
}
