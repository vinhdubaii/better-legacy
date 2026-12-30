//! `Installer` against an in-memory network.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use better_legacy_core::{
    ChunkResult, ChunkStream, DownloadOptions, Error, FetchStream, HttpStatus, Installer, Platform,
    Progress, Result, Summary, VersionId, VersionInfo,
};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use tempfile::TempDir;

/// What the fake does instead of serving a file, once.
enum Fault {
    Status(u16),
    /// The connection drops after the first chunk.
    Disconnect,
    Serve(Vec<u8>),
}

#[derive(Default)]
struct Network {
    files: HashMap<String, Vec<u8>>,
    faults: HashMap<String, VecDeque<Fault>>,
    requests: Vec<String>,
    in_flight: usize,
    most_in_flight: usize,
}

#[derive(Clone, Default)]
struct FakeFetcher(Arc<Mutex<Network>>);

impl FakeFetcher {
    fn serve(&self, url: &str, bytes: &[u8]) {
        let mut network = self.0.lock().unwrap();
        network.files.insert(url.to_owned(), bytes.to_vec());
    }

    fn fail(&self, url: &str, faults: impl IntoIterator<Item = Fault>) {
        let mut network = self.0.lock().unwrap();
        let queue = network.faults.entry(url.to_owned()).or_default();
        queue.extend(faults);
    }

    fn requests(&self) -> Vec<String> {
        self.0.lock().unwrap().requests.clone()
    }

    fn requests_for(&self, url: &str) -> usize {
        self.requests().iter().filter(|seen| *seen == url).count()
    }

    fn forget_requests(&self) {
        self.0.lock().unwrap().requests.clear();
    }
}

struct FakeBody {
    chunks: VecDeque<Vec<u8>>,
    disconnect: bool,
    sent: usize,
    network: FakeFetcher,
}

impl ChunkStream for FakeBody {
    async fn next_chunk(&mut self) -> ChunkResult {
        if self.sent == 0 {
            // With a paused clock this ends only once nothing else can run, so
            // every download the limit allows is open by then.
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        tokio::task::yield_now().await;
        if self.disconnect && self.sent > 0 {
            return Err("connection reset".into());
        }
        self.sent += 1;
        Ok(self.chunks.pop_front())
    }
}

impl Drop for FakeBody {
    fn drop(&mut self) {
        self.network.0.lock().unwrap().in_flight -= 1;
    }
}

impl FetchStream for FakeFetcher {
    type Body = FakeBody;

    async fn open(&self, url: &str) -> std::result::Result<FakeBody, better_legacy_core::BoxError> {
        let mut network = self.0.lock().unwrap();
        network.requests.push(url.to_owned());
        let fault = network.faults.get_mut(url).and_then(VecDeque::pop_front);
        let (bytes, disconnect) = match fault {
            Some(Fault::Status(status)) => return Err(HttpStatus(status).into()),
            Some(Fault::Serve(bytes)) => (bytes, false),
            fault => {
                let Some(bytes) = network.files.get(url) else {
                    return Err(HttpStatus(404).into());
                };
                (bytes.clone(), matches!(fault, Some(Fault::Disconnect)))
            }
        };
        network.in_flight += 1;
        network.most_in_flight = network.most_in_flight.max(network.in_flight);
        Ok(FakeBody {
            chunks: bytes.chunks(4).map(<[u8]>::to_vec).collect(),
            disconnect,
            sent: 0,
            network: self.clone(),
        })
    }
}

const CLIENT: &[u8] = b"the client jar";
const LIBRARY: &[u8] = b"a library jar";
const NATIVE: &[u8] = b"a native jar";
const LOG_CONFIG: &[u8] = b"<Configuration/>";
const SOUND: &[u8] = b"a sound shared by two names";
const ICON: &[u8] = b"an icon";

const CLIENT_URL: &str = "https://example.invalid/client.jar";
const INDEX_URL: &str = "https://example.invalid/7.json";

fn sha1(bytes: &[u8]) -> String {
    let digest = Sha1::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn object_url(bytes: &[u8]) -> String {
    let hash = sha1(bytes);
    format!(
        "https://resources.download.minecraft.net/{}/{hash}",
        &hash[..2]
    )
}

fn file(url: &str, bytes: &[u8]) -> Value {
    json!({ "url": url, "sha1": sha1(bytes), "size": bytes.len() })
}

fn library(path: &str, bytes: &[u8]) -> Value {
    let mut artifact = file(&format!("https://example.invalid/{path}"), bytes);
    artifact["path"] = path.into();
    artifact
}

/// A data directory, a network and a version that uses every kind of file.
struct Fixture {
    dir: TempDir,
    network: FakeFetcher,
    version: Value,
}

impl Fixture {
    fn new() -> Self {
        let index = json!({ "objects": {
            "sounds/a.ogg": { "hash": sha1(SOUND), "size": SOUND.len() },
            "sounds/b.ogg": { "hash": sha1(SOUND), "size": SOUND.len() },
            "icons/icon.png": { "hash": sha1(ICON), "size": ICON.len() }
        } });
        let plain = library("a/plain/1/plain-1.jar", LIBRARY);
        let native = library("a/native/1/native-1-natives-windows.jar", NATIVE);
        let mut log = file("https://example.invalid/log.xml", LOG_CONFIG);
        log["id"] = "client-1.12.xml".into();
        let mut version = json!({
            "id": "1.0", "type": "release", "mainClass": "Main", "time": "t", "releaseTime": "r",
            "downloads": { "client": file(CLIENT_URL, CLIENT) },
            "libraries": [
                { "name": "a:plain:1", "downloads": { "artifact": plain } },
                { "name": "a:plain:1", "downloads": { "artifact": plain } },
                {
                    "name": "a:native:1",
                    "natives": { "windows": "natives-windows" },
                    "downloads": { "classifiers": { "natives-windows": native } }
                },
                { "name": "a:mac:1", "rules": [ { "action": "allow", "os": { "name": "osx" } } ] }
            ],
            "logging": { "client": { "type": "log4j2-xml", "argument": "a", "file": log } }
        });
        version["assetIndex"] = json!({ "id": "7", "totalSize": 0 });

        let network = FakeFetcher::default();
        network.serve(CLIENT_URL, CLIENT);
        network.serve("https://example.invalid/a/plain/1/plain-1.jar", LIBRARY);
        let native_url = "https://example.invalid/a/native/1/native-1-natives-windows.jar";
        network.serve(native_url, NATIVE);
        network.serve("https://example.invalid/log.xml", LOG_CONFIG);
        network.serve(&object_url(SOUND), SOUND);
        network.serve(&object_url(ICON), ICON);

        let mut fixture = Self {
            dir: tempfile::tempdir().unwrap(),
            network,
            version,
        };
        fixture.set_index(&index);
        fixture
    }

    fn set_index(&mut self, index: &Value) {
        let bytes = index.to_string().into_bytes();
        self.network.serve(INDEX_URL, &bytes);
        let entry = &mut self.version["assetIndex"];
        entry["url"] = INDEX_URL.into();
        entry["sha1"] = sha1(&bytes).into();
        entry["size"] = bytes.len().into();
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    async fn install(&self) -> Result<Summary> {
        self.install_with(false, |_| {}).await
    }

    async fn install_with(
        &self,
        force: bool,
        progress: impl Fn(Progress) + Send + Sync + 'static,
    ) -> Result<Summary> {
        let info: VersionInfo = serde_json::from_value(self.version.clone()).unwrap();
        let options = DownloadOptions {
            force,
            concurrency: 3,
            retries: 2,
            backoff: Duration::ZERO,
        };
        let network = self.network.clone();
        let installer = Installer::new(self.dir.path(), network, Platform::target(), options);
        let id = VersionId::new("1.0").unwrap();
        installer.install(&id, &info, progress).await
    }
}

/// Every file below `dir`, including any temporary file left behind.
fn files_under(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(files_under(&path));
        } else {
            files.push(path);
        }
    }
    files
}

#[tokio::test]
async fn downloads_the_layout_and_each_object_once() {
    let fixture = Fixture::new();

    let summary = fixture.install().await.unwrap();

    let sound = sha1(SOUND);
    let expected: [(String, &[u8]); 6] = [
        ("versions/1.0/1.0.jar".into(), CLIENT),
        ("libraries/a/plain/1/plain-1.jar".into(), LIBRARY),
        (
            "libraries/a/native/1/native-1-natives-windows.jar".into(),
            NATIVE,
        ),
        ("assets/log_configs/client-1.12.xml".into(), LOG_CONFIG),
        (format!("assets/objects/{}/{sound}", &sound[..2]), SOUND),
        (
            format!("assets/objects/{}/{}", &sha1(ICON)[..2], sha1(ICON)),
            ICON,
        ),
    ];
    for (path, bytes) in &expected {
        assert_eq!(&fs::read(fixture.path(path)).unwrap(), bytes, "{path}");
    }
    assert!(fixture.path("assets/indexes/7.json").is_file());
    assert_eq!(files_under(fixture.dir.path()).len(), 7);
    assert_eq!(summary.files_downloaded, 7);
    assert_eq!(fixture.network.requests().len(), 7);
    assert_eq!(fixture.network.requests_for(&object_url(SOUND)), 1);
}

#[tokio::test]
async fn a_second_run_fetches_nothing() {
    let fixture = Fixture::new();
    let first = fixture.install().await.unwrap();
    fixture.network.forget_requests();

    let second = fixture.install().await.unwrap();

    assert!(fixture.network.requests().is_empty());
    assert_eq!(second.files_downloaded, 0);
    assert_eq!(second.files_skipped, 7);
    assert_eq!(second.bytes_skipped, first.bytes_downloaded);
}

#[tokio::test]
async fn force_downloads_everything_again() {
    let fixture = Fixture::new();
    fixture.install().await.unwrap();
    fixture.network.forget_requests();

    let summary = fixture.install_with(true, |_| {}).await.unwrap();

    assert_eq!(summary.files_downloaded, 7);
    assert_eq!(fixture.network.requests().len(), 7);
}

#[tokio::test]
async fn a_corrupted_file_is_downloaded_again() {
    let fixture = Fixture::new();
    fixture.install().await.unwrap();
    fixture.network.forget_requests();
    // The same size, so only the hash gives it away.
    let jar = fixture.path("versions/1.0/1.0.jar");
    fs::write(&jar, b"THE CLIENT JAR").unwrap();

    let summary = fixture.install().await.unwrap();

    assert_eq!(fs::read(&jar).unwrap(), CLIENT);
    assert_eq!(fixture.network.requests(), [CLIENT_URL]);
    assert_eq!(summary.files_downloaded, 1);
}

#[tokio::test]
async fn a_wrong_response_leaves_no_file() {
    let cases: [(&[u8], &str); 3] = [
        (b"THE CLIENT JAR", "hash"),
        (b"short", "size"),
        (b"much longer than the client jar", "size"),
    ];
    for (served, kind) in cases {
        let fixture = Fixture::new();
        fixture.network.serve(CLIENT_URL, served);

        let error = fixture.install().await.unwrap_err();

        match kind {
            "hash" => assert!(matches!(error, Error::HashMismatch { .. }), "{error}"),
            _ => assert!(matches!(error, Error::SizeMismatch { .. }), "{error}"),
        }
        assert!(!fixture.path("versions/1.0/1.0.jar").exists());
        let leftovers = files_under(&fixture.path("versions"));
        assert!(leftovers.is_empty(), "{leftovers:?}");
        assert_eq!(fixture.network.requests_for(CLIENT_URL), 3);
    }
}

#[tokio::test]
async fn a_bad_file_does_not_survive_a_failed_download() {
    let fixture = Fixture::new();
    fixture.install().await.unwrap();
    let jar = fixture.path("versions/1.0/1.0.jar");
    fs::write(&jar, b"damaged").unwrap();
    fixture.network.serve(CLIENT_URL, b"also wrong");

    fixture.install().await.unwrap_err();

    assert!(!jar.exists());
}

#[tokio::test]
async fn a_failed_forced_download_keeps_the_valid_file() {
    let fixture = Fixture::new();
    fixture.install().await.unwrap();
    fixture.network.serve(CLIENT_URL, b"wrong");

    fixture.install_with(true, |_| {}).await.unwrap_err();

    let jar = fs::read(fixture.path("versions/1.0/1.0.jar")).unwrap();
    assert_eq!(jar, CLIENT);
}

#[tokio::test]
async fn transient_failures_are_retried_without_counting_bytes_twice() {
    let fixture = Fixture::new();
    let faults = [Fault::Status(503), Fault::Disconnect];
    fixture.network.fail(CLIENT_URL, faults);
    let damaged = Fault::Serve(b"THE CLIENT JAR".to_vec());
    fixture.network.fail(&object_url(ICON), [damaged]);
    let reports = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&reports);

    let summary = fixture
        .install_with(false, move |progress| seen.lock().unwrap().push(progress))
        .await
        .unwrap();

    assert_eq!(fixture.network.requests_for(CLIENT_URL), 3);
    assert_eq!(fixture.network.requests_for(&object_url(ICON)), 2);
    let last = *reports.lock().unwrap().last().unwrap();
    assert_eq!((last.files_done, last.files_total), (7, 7));
    assert_eq!(last.bytes_done, last.bytes_total);
    assert_eq!(last.bytes_total, summary.bytes_downloaded);
}

#[tokio::test]
async fn gives_up_after_the_last_retry() {
    let fixture = Fixture::new();
    let faults = [500, 502, 503].map(Fault::Status);
    fixture.network.fail(CLIENT_URL, faults);

    let error = fixture.install().await.unwrap_err();

    assert!(matches!(error, Error::Network { .. }));
    assert_eq!(fixture.network.requests_for(CLIENT_URL), 3);
}

#[tokio::test]
async fn a_permanent_failure_is_not_retried() {
    let fixture = Fixture::new();
    fixture.network.fail(CLIENT_URL, [Fault::Status(404)]);

    let error = fixture.install().await.unwrap_err();

    assert!(matches!(error, Error::Network { .. }));
    assert_eq!(fixture.network.requests_for(CLIENT_URL), 1);
}

#[tokio::test(start_paused = true)]
async fn keeps_downloads_within_the_concurrency_limit() {
    let fixture = Fixture::new();

    fixture.install().await.unwrap();

    let network = fixture.network.0.lock().unwrap();
    assert_eq!(network.most_in_flight, 3);
}

#[tokio::test]
async fn rejects_legacy_asset_layouts_before_downloading_the_game() {
    for flag in ["virtual", "map_to_resources"] {
        let mut fixture = Fixture::new();
        let mut index = json!({ "objects": {} });
        index[flag] = true.into();
        fixture.set_index(&index);

        let error = fixture.install().await.unwrap_err();

        assert!(matches!(error, Error::UnsupportedVersion { .. }), "{error}");
        assert_eq!(fixture.network.requests(), [INDEX_URL]);
    }
}

#[tokio::test]
async fn rejects_unsafe_names_in_the_version_json_without_any_request() {
    let edits: [(&str, &str); 3] = [
        ("/libraries/0/downloads/artifact/path", "../../evil.jar"),
        ("/assetIndex/id", "..\\evil"),
        ("/logging/client/file/id", "C:evil.xml"),
    ];
    for (pointer, value) in edits {
        let mut fixture = Fixture::new();
        *fixture.version.pointer_mut(pointer).unwrap() = value.into();

        let error = fixture.install().await.unwrap_err();

        assert!(matches!(error, Error::UnsafePath(_)), "{pointer}: {error}");
        assert!(fixture.network.requests().is_empty());
        assert!(files_under(fixture.dir.path()).is_empty());
    }
}

#[tokio::test]
async fn rejects_a_bad_asset_hash() {
    let hashes = [
        "../../../../../../../../../../evil00000",
        "abc",
        "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
    ];
    for hash in hashes {
        let mut fixture = Fixture::new();
        fixture.set_index(&json!({ "objects": { "a": { "hash": hash, "size": 1 } } }));

        let error = fixture.install().await.unwrap_err();

        assert!(matches!(error, Error::InvalidMetadata(_)), "{error}");
        assert_eq!(fixture.network.requests(), [INDEX_URL]);
    }
}

#[tokio::test]
async fn rejects_two_different_files_for_one_path() {
    let mut fixture = Fixture::new();
    let other = library("A/plain/1/plain-1.jar", b"something else");
    fixture.version["libraries"][1]["downloads"]["artifact"] = other;

    let error = fixture.install().await.unwrap_err();

    assert!(matches!(error, Error::InvalidMetadata(_)), "{error}");
}
