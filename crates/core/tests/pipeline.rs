//! Cancelling `install_version` against a network that never finishes a file.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use better_legacy_core::{
    ChunkResult, ChunkStream, DownloadOptions, Fetch, FetchResult, FetchStream, Installer,
    LocalVersion, MetadataStore, Platform, Update, VersionId, VersionManifest, install_version,
    local_versions,
};
use serde_json::json;
use sha1::{Digest, Sha1};

fn sha1(bytes: &[u8]) -> String {
    Sha1::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn version_json() -> Vec<u8> {
    let index = br#"{"objects":{}}"#;
    let version = json!({
        "id": "1.0", "type": "release", "mainClass": "Main", "time": "t", "releaseTime": "r",
        "assetIndex": {
            "id": "1", "sha1": sha1(index), "size": index.len(), "totalSize": 0, "url": "index"
        },
        "downloads": { "client": { "sha1": sha1(b"client"), "size": 6, "url": "client" } }
    });
    version.to_string().into_bytes()
}

/// Sends the first byte of the client and then nothing.
#[derive(Clone)]
struct Stuck;

struct Body {
    chunks: Vec<Vec<u8>>,
    stuck: bool,
}

impl ChunkStream for Body {
    async fn next_chunk(&mut self) -> ChunkResult {
        match self.chunks.pop() {
            Some(chunk) => Ok(Some(chunk)),
            None if self.stuck => std::future::pending().await,
            None => Ok(None),
        }
    }
}

impl Fetch for Stuck {
    async fn get(&self, _url: &str) -> FetchResult {
        Ok(version_json())
    }
}

impl FetchStream for Stuck {
    type Body = Body;

    async fn open(&self, url: &str) -> Result<Body, better_legacy_core::BoxError> {
        let stuck = url == "client";
        let bytes: &[u8] = if stuck { b"c" } else { br#"{"objects":{}}"# };
        Ok(Body {
            chunks: vec![bytes.to_vec()],
            stuck,
        })
    }
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.path().is_dir() {
            files.extend(files_under(&entry.path()));
        } else {
            files.push(entry.path());
        }
    }
    files
}

#[tokio::test]
async fn cancelling_leaves_no_partial_files_and_an_incomplete_version() {
    let root = tempfile::tempdir().unwrap();
    let manifest: VersionManifest = serde_json::from_value(json!({
        "latest": { "release": "1.0", "snapshot": "1.0" },
        "versions": [{
            "id": "1.0", "type": "release", "url": "version", "time": "t",
            "releaseTime": "r", "sha1": sha1(&version_json())
        }]
    }))
    .unwrap();
    let store = MetadataStore::new(root.path(), Stuck);
    let installer = Installer::new(
        root.path(),
        Stuck,
        Platform::target(),
        DownloadOptions::default(),
    );
    let id = VersionId::new("1.0").unwrap();
    let (stages, mut seen) = tokio::sync::mpsc::unbounded_channel();

    let on_update = move |update| match update {
        Update::Stage(stage) => stages.send(Some(stage)).unwrap(),
        // The client has started to arrive.
        Update::Progress(progress) if progress.bytes_done > 14 => {
            let _ = stages.send(None);
        }
        _ => {}
    };
    let cancel = async { while let Some(Some(_)) = seen.recv().await {} };
    tokio::select! {
        result = install_version(&store, &installer, &manifest, &id, on_update) => {
            panic!("finished: {result:?}");
        }
        () = cancel => {}
        () = tokio::time::sleep(Duration::from_secs(10)) => panic!("never started"),
    }
    // Lets the runtime drop the aborted downloads.
    tokio::time::sleep(Duration::from_millis(50)).await;

    let mut left: Vec<_> = files_under(&root.path().join("versions"))
        .into_iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["1.0.json"]);
    assert_eq!(
        local_versions(root.path()).get("1.0"),
        Some(&LocalVersion::Incomplete)
    );
}
