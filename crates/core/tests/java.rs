//! `Installer::install_java` against an in-memory network.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use better_legacy_core::{
    BoxError, ChunkResult, ChunkStream, DownloadOptions, Error, Fetch, FetchResult, FetchStream,
    HttpStatus, Installer, JAVA_INDEX_URL, JavaInstall, Platform, Result, check_java,
    version::JavaVersion,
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
        Ok(FakeBody(bytes.chunks(4).map(<[u8]>::to_vec).collect()))
    }
}

const JAVA: &[u8] = b"java.exe of this runtime";
const JAVAW: &[u8] = b"javaw.exe of this runtime";
const SPLASH: &[u8] = b"a splash image";
const EMPTY: &[u8] = b"";

/// The path and contents of every file in the fake runtime.
const FILES: [(&str, &[u8]); 4] = [
    ("bin/java.exe", JAVA),
    ("bin/javaw.exe", JAVAW),
    ("lib/deploy/splash@2x.gif", SPLASH),
    ("lib/security/trusted.libraries", EMPTY),
];

fn sha1(bytes: &[u8]) -> String {
    let digest = Sha1::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn url_of(path: &str) -> String {
    format!("https://example.invalid/runtime/{path}")
}

fn manifest_url(component: &str) -> String {
    format!("https://example.invalid/{component}/manifest.json")
}

fn download(url: &str, bytes: &[u8]) -> Value {
    json!({ "url": url, "sha1": sha1(bytes), "size": bytes.len() })
}

/// A manifest like Mojang's, with a directory that stays empty.
fn manifest() -> Value {
    let mut files = json!({
        "bin": { "type": "directory" },
        "lib": { "type": "directory" },
        "lib/applet": { "type": "directory" }
    });
    for (path, bytes) in FILES {
        files[path] = json!({
            "type": "file",
            "executable": false,
            "downloads": {
                "lzma": download("https://example.invalid/never", b"compressed"),
                "raw": download(&url_of(path), bytes)
            }
        });
    }
    json!({ "files": files })
}

/// A data directory and a network that offers `jre-legacy` and
/// `java-runtime-gamma`.
struct Fixture {
    dir: TempDir,
    network: FakeFetcher,
}

impl Fixture {
    fn new() -> Self {
        let fixture = Self {
            dir: tempfile::tempdir().unwrap(),
            network: FakeFetcher::default(),
        };
        for (path, bytes) in FILES {
            fixture.network.serve(&url_of(path), bytes);
        }
        fixture.publish(&manifest(), "1.0");
        fixture
    }

    /// Makes `manifest` the current release of both components.
    fn publish(&self, manifest: &Value, version: &str) {
        let bytes = manifest.to_string().into_bytes();
        let release = |component: &str| {
            let url = manifest_url(component);
            self.network.serve(&url, &bytes);
            json!([{
                "availability": { "group": 1, "progress": 100 },
                "manifest": download(&url, &bytes),
                "version": { "name": version, "released": "t" }
            }])
        };
        let index = json!({
            "gamecore": { "jre-legacy": [] },
            "windows-x64": {
                "jre-legacy": release("jre-legacy"),
                "java-runtime-gamma": release("java-runtime-gamma"),
                "java-runtime-delta": []
            }
        });
        self.network
            .serve(JAVA_INDEX_URL, index.to_string().as_bytes());
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().join(relative)
    }

    fn home(&self, component: &str) -> PathBuf {
        self.path("runtimes").join(component).join("windows-x64")
    }

    async fn install(&self, component: Option<&str>) -> Result<JavaInstall> {
        self.install_with(component, false).await
    }

    async fn install_with(&self, component: Option<&str>, force: bool) -> Result<JavaInstall> {
        let options = DownloadOptions {
            force,
            concurrency: 3,
            retries: 0,
            backoff: Duration::ZERO,
        };
        let network = self.network.clone();
        let installer = Installer::new(self.dir.path(), network, Platform::target(), options);
        let java = component.map(|component| JavaVersion {
            component: component.to_owned(),
            major_version: 17,
        });
        installer.install_java(java.as_ref(), |_| {}).await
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
async fn installs_files_and_directories_of_the_named_component() {
    let fixture = Fixture::new();

    let java = fixture.install(Some("java-runtime-gamma")).await.unwrap();

    let home = fixture.home("java-runtime-gamma");
    for (path, bytes) in FILES {
        assert_eq!(fs::read(home.join(path)).unwrap(), bytes, "{path}");
    }
    assert!(home.join("lib/applet").is_dir());
    assert_eq!(files_under(&home).len(), FILES.len());
    assert_eq!(java.runtime.component, "java-runtime-gamma");
    assert_eq!(java.runtime.version, "1.0");
    assert_eq!(java.runtime.java, home.join("bin").join("java.exe"));
    assert_eq!(java.runtime.javaw, home.join("bin").join("javaw.exe"));
    assert_eq!(java.summary.files_downloaded, 4);
    assert!(java.stale_reason.is_none());

    let requests = fixture.network.requests();
    assert_eq!(requests.len(), 6);
    assert_eq!(
        requests[..2],
        [
            JAVA_INDEX_URL.to_owned(),
            manifest_url("java-runtime-gamma")
        ]
    );
}

#[tokio::test]
async fn a_version_without_java_gets_jre_legacy() {
    let fixture = Fixture::new();

    let java = fixture.install(None).await.unwrap();

    assert_eq!(java.runtime.component, "jre-legacy");
    assert!(fixture.home("jre-legacy").join("bin/java.exe").is_file());
}

#[tokio::test]
async fn a_missing_component_is_a_clear_error() {
    // One has an empty list, the other is not listed at all.
    for component in ["java-runtime-delta", "java-runtime-zeta"] {
        let fixture = Fixture::new();

        let error = fixture.install(Some(component)).await.unwrap_err();

        assert!(matches!(error, Error::RuntimeUnavailable { .. }), "{error}");
        assert_eq!(
            error.to_string(),
            format!("Mojang has no {component} Java runtime for windows-x64")
        );
        assert!(files_under(fixture.dir.path()).is_empty());
    }
}

#[tokio::test]
async fn a_second_run_only_asks_for_the_index() {
    let fixture = Fixture::new();
    fixture.install(None).await.unwrap();
    fixture.network.forget_requests();

    let second = fixture.install(None).await.unwrap();

    assert_eq!(fixture.network.requests(), [JAVA_INDEX_URL]);
    assert_eq!(second.summary.files_downloaded, 0);
    assert_eq!(second.summary.files_skipped, 4);
}

#[tokio::test]
async fn force_downloads_the_manifest_and_files_again() {
    let fixture = Fixture::new();
    fixture.install(None).await.unwrap();
    fixture.network.forget_requests();

    let java = fixture.install_with(None, true).await.unwrap();

    assert_eq!(java.summary.files_downloaded, 4);
    assert_eq!(fixture.network.requests().len(), 6);
}

#[tokio::test]
async fn a_corrupted_file_is_repaired() {
    let fixture = Fixture::new();
    fixture.install(None).await.unwrap();
    fixture.network.forget_requests();
    let java = fixture.home("jre-legacy").join("bin/java.exe");
    fs::write(&java, b"damaged").unwrap();

    let install = fixture.install(None).await.unwrap();

    assert_eq!(fs::read(&java).unwrap(), JAVA);
    assert_eq!(install.summary.files_downloaded, 1);
    assert_eq!(
        fixture.network.requests(),
        [JAVA_INDEX_URL.to_owned(), url_of("bin/java.exe")]
    );
}

#[tokio::test]
async fn a_new_release_replaces_what_changed() {
    let fixture = Fixture::new();
    fixture.install(None).await.unwrap();
    let newer = b"a newer java.exe";
    let url = "https://example.invalid/newer/java.exe";
    fixture.network.serve(url, newer);
    let mut manifest = manifest();
    manifest["files"]["bin/java.exe"]["downloads"]["raw"] = download(url, newer);
    fixture.publish(&manifest, "2.0");

    let java = fixture.install(None).await.unwrap();

    assert_eq!(java.runtime.version, "2.0");
    assert_eq!(java.summary.files_downloaded, 1);
    assert_eq!(fs::read(java.runtime.java).unwrap(), newer);
}

#[tokio::test]
async fn a_manifest_with_the_wrong_sha1_is_rejected_and_not_cached() {
    let fixture = Fixture::new();
    fixture
        .network
        .serve(&manifest_url("jre-legacy"), b"{ \"files\": {} }");

    let error = fixture.install(None).await.unwrap_err();

    assert!(matches!(error, Error::HashMismatch { .. }), "{error}");
    assert!(files_under(fixture.dir.path()).is_empty());
}

#[tokio::test]
async fn a_damaged_cached_manifest_is_downloaded_again() {
    let fixture = Fixture::new();
    fixture.install(None).await.unwrap();
    fixture.network.forget_requests();
    let cache = fixture.path("runtimes/jre-legacy/windows-x64.json");
    fs::write(&cache, "damaged").unwrap();

    fixture.install(None).await.unwrap();

    assert_eq!(
        fixture.network.requests(),
        [JAVA_INDEX_URL.to_owned(), manifest_url("jre-legacy")]
    );
    assert_eq!(fs::read_to_string(&cache).unwrap(), manifest().to_string());
}

#[tokio::test]
async fn an_installed_runtime_works_offline() {
    let fixture = Fixture::new();
    fixture.install(None).await.unwrap();
    fixture.network.go_offline();
    fixture.network.forget_requests();

    let java = fixture.install(None).await.unwrap();

    assert!(matches!(java.stale_reason, Some(Error::Network { .. })));
    assert_eq!(java.runtime.version, "1.0");
    assert_eq!(java.summary.files_skipped, 4);
    assert_eq!(fixture.network.requests(), [JAVA_INDEX_URL]);
}

#[tokio::test]
async fn offline_with_a_damaged_cache_is_an_error() {
    let fixture = Fixture::new();
    fixture.install(None).await.unwrap();
    fixture.network.go_offline();
    fs::write(
        fixture.path("runtimes/jre-legacy/windows-x64.json"),
        "damaged",
    )
    .unwrap();

    let error = fixture.install(None).await.unwrap_err();

    assert!(matches!(error, Error::Network { .. }), "{error}");
}

#[tokio::test]
async fn offline_without_a_cached_runtime_is_an_error() {
    let fixture = Fixture::new();
    fixture.network.go_offline();

    let error = fixture.install(None).await.unwrap_err();

    assert!(matches!(error, Error::Network { .. }), "{error}");
}

/// Publishes a manifest with one extra entry and expects nothing to be written.
async fn rejected(name: &str, entry: Value) -> Error {
    let fixture = Fixture::new();
    let mut manifest = manifest();
    manifest["files"][name] = entry;
    fixture.publish(&manifest, "1.0");

    let error = fixture.install(None).await.unwrap_err();

    assert!(files_under(fixture.dir.path()).is_empty(), "{name:?}");
    assert_eq!(fixture.network.requests().len(), 2, "{name:?}");
    error
}

#[tokio::test]
async fn unsafe_paths_are_rejected_before_anything_is_written() {
    let file = manifest()["files"]["bin/java.exe"].clone();
    let names = [
        "../evil.exe",
        "bin/../../evil.exe",
        "/evil.exe",
        "C:/evil.exe",
        "bin\\evil.exe",
        "bin/java.exe:stream",
        "bin/CON",
        "bin/trailing.",
    ];
    for name in names {
        let error = rejected(name, file.clone()).await;

        assert!(matches!(error, Error::UnsafePath(_)), "{name:?}: {error}");
    }
    let error = rejected("../evil", json!({ "type": "directory" })).await;
    assert!(matches!(error, Error::UnsafePath(_)), "{error}");
}

#[tokio::test]
async fn links_and_unknown_entries_are_clear_errors() {
    let cases = [
        (json!({ "type": "link", "target": "java.exe" }), "a link"),
        (json!({ "type": "socket" }), "unknown type"),
    ];
    for (entry, expected) in cases {
        let error = rejected("bin/other", entry).await;

        assert!(matches!(error, Error::InvalidMetadata(_)), "{error}");
        assert!(error.to_string().contains(expected), "{error}");
    }
}

#[tokio::test]
async fn a_runtime_without_both_launchers_is_rejected() {
    let fixture = Fixture::new();
    let mut manifest = manifest();
    let files = manifest["files"].as_object_mut().unwrap();
    files.remove("bin/javaw.exe");
    fixture.publish(&manifest, "1.0");

    let error = fixture.install(None).await.unwrap_err();

    assert!(error.to_string().contains("bin/javaw.exe"), "{error}");
}

#[tokio::test]
async fn an_unsafe_component_name_is_rejected_without_any_request() {
    let fixture = Fixture::new();

    let error = fixture.install(Some("../evil")).await.unwrap_err();

    assert!(matches!(error, Error::UnsafePath(_)), "{error}");
    assert!(fixture.network.requests().is_empty());
}

#[test]
fn java_that_cannot_start_is_an_error() {
    let dir = tempfile::tempdir().unwrap();

    let error = check_java(&dir.path().join("java.exe")).unwrap_err();

    assert!(matches!(error, Error::JavaFailed { .. }), "{error}");
}

/// Shell scripts stand in for Java, so these two run on Unix only.
#[cfg(unix)]
mod running {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn script(dir: &TempDir, body: &str) -> PathBuf {
        let path = dir.path().join("java");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn returns_what_java_printed() {
        let dir = tempfile::tempdir().unwrap();
        let java = script(&dir, "echo \"$1\" >&2; echo done");

        assert_eq!(check_java(&java).unwrap(), "-version\ndone");
    }

    #[test]
    fn a_failing_exit_status_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let java = script(&dir, "echo broken >&2; exit 3");

        let error = check_java(&java).unwrap_err().to_string();

        assert!(error.contains('3') && error.contains("broken"), "{error}");
    }
}
