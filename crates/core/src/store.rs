use std::fs;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

use crate::error::{Error, Result};
use crate::fetch::{Fetch, HttpFetcher};
use crate::files::{sha1_hex, write_atomic};
use crate::loader::{merge, read_profile};
use crate::manifest::VersionManifest;
use crate::version::VersionInfo;
use crate::version_id::VersionId;

const MANIFEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const MANIFEST_FILE: &str = "version_manifest_v2.json";

/// The version manifest and how fresh it is.
#[derive(Debug)]
pub struct FetchedManifest {
    pub manifest: VersionManifest,
    /// Why the network copy could not be used. `Some` means `manifest` is a
    /// cached copy that may be out of date.
    pub stale_reason: Option<Error>,
}

/// Fetches version metadata and caches it under a data directory.
pub struct MetadataStore<F = HttpFetcher> {
    pub(crate) data_dir: PathBuf,
    fetcher: F,
}

impl<F: Fetch> MetadataStore<F> {
    pub fn new(data_dir: impl Into<PathBuf>, fetcher: F) -> Self {
        Self {
            data_dir: data_dir.into(),
            fetcher,
        }
    }

    /// Downloads the manifest, falling back to the cached copy if that fails.
    pub async fn manifest(&self) -> Result<FetchedManifest> {
        let path = self.data_dir.join(MANIFEST_FILE);
        let reason = match self.download_manifest().await {
            Ok((manifest, bytes)) => {
                write(&path, &bytes)?;
                return Ok(FetchedManifest {
                    manifest,
                    stale_reason: None,
                });
            }
            Err(reason) => reason,
        };

        let Some(manifest) = read_cached_manifest(&path) else {
            return Err(reason);
        };
        Ok(FetchedManifest {
            manifest,
            stale_reason: Some(reason),
        })
    }

    /// The manifest saved by the last successful download, without using the
    /// network.
    pub fn cached_manifest(&self) -> Option<VersionManifest> {
        read_cached_manifest(&self.data_dir.join(MANIFEST_FILE))
    }

    /// The version JSON of `id`, which must be listed in `manifest`.
    ///
    /// A cached copy is reused while its SHA1 matches the manifest.
    pub async fn version(&self, manifest: &VersionManifest, id: &str) -> Result<VersionInfo> {
        let id = VersionId::new(id)?;
        let Some(entry) = manifest.find(id.as_str()) else {
            return Err(Error::UnknownVersion(id.to_string()));
        };
        let path = self.version_path(&id);
        let what = format!("the version JSON of {id}");

        let cached = fs::read(&path).ok();
        if let Some(bytes) = cached.filter(|bytes| has_sha1(bytes, &entry.sha1)) {
            return parse_json(&bytes, &what);
        }

        let bytes = self.get(&entry.url).await?;
        let actual = sha1_hex(&bytes);
        if !actual.eq_ignore_ascii_case(&entry.sha1) {
            return Err(Error::ChecksumMismatch {
                id: id.to_string(),
                expected: entry.sha1.clone(),
                actual,
            });
        }
        let info = parse_json(&bytes, &what)?;
        write(&path, &bytes)?;
        Ok(info)
    }

    /// What is needed to install or start `id`: a version listed in
    /// `manifest`, or a Fabric version that was installed before.
    ///
    /// For a Fabric version only its vanilla version may need the network.
    pub async fn resolve(&self, manifest: &VersionManifest, id: &str) -> Result<VersionInfo> {
        if manifest.find(id).is_none()
            && let Some(profile) = read_profile(&self.data_dir, &VersionId::new(id)?)?
        {
            let parent = self.version(manifest, &profile.inherits_from).await?;
            return merge(parent, &profile);
        }
        self.version(manifest, id).await
    }

    async fn download_manifest(&self) -> Result<(VersionManifest, Vec<u8>)> {
        let bytes = self.get(MANIFEST_URL).await?;
        let manifest = parse_json(&bytes, "the version manifest")?;
        Ok((manifest, bytes))
    }

    pub(crate) async fn get(&self, url: &str) -> Result<Vec<u8>> {
        let result = self.fetcher.get(url).await;
        result.map_err(|source| Error::Network {
            url: url.to_owned(),
            source,
        })
    }

    fn version_path(&self, id: &VersionId) -> PathBuf {
        let mut path = self.data_dir.join("versions");
        path.push(id.as_str());
        path.push(format!("{id}.json"));
        path
    }
}

fn read_cached_manifest(path: &Path) -> Option<VersionManifest> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn has_sha1(bytes: &[u8], expected: &str) -> bool {
    sha1_hex(bytes).eq_ignore_ascii_case(expected)
}

fn parse_json<T: DeserializeOwned>(bytes: &[u8], what: &str) -> Result<T> {
    let result = serde_json::from_slice(bytes);
    result.map_err(|source| Error::Json {
        what: what.to_owned(),
        source,
    })
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let result = write_atomic(path, bytes);
    result.map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tempfile::TempDir;

    use super::*;

    const VERSION_URL: &str = "https://example.invalid/1.0.json";
    const VERSION_JSON: &str = r#"{
        "id": "1.0", "type": "release", "mainClass": "Main", "time": "t", "releaseTime": "r"
    }"#;

    /// In-memory network. A URL without a response behaves as offline.
    #[derive(Default)]
    struct FakeFetcher {
        responses: HashMap<String, Vec<u8>>,
        requests: AtomicUsize,
    }

    impl Fetch for FakeFetcher {
        async fn get(&self, url: &str) -> crate::FetchResult {
            self.requests.fetch_add(1, Ordering::Relaxed);
            match self.responses.get(url) {
                Some(bytes) => Ok(bytes.clone()),
                None => Err("offline".into()),
            }
        }
    }

    /// A store whose network serves a manifest listing `id` with `sha1`.
    fn fake_store(dir: &TempDir, id: &str, sha1: &str) -> MetadataStore<FakeFetcher> {
        let manifest = serde_json::json!({
            "latest": { "release": id, "snapshot": id },
            "versions": [{
                "id": id, "type": "release", "url": VERSION_URL,
                "time": "t", "releaseTime": "r", "sha1": sha1
            }]
        });
        let manifest = manifest.to_string().into_bytes();
        let version = VERSION_JSON.as_bytes().to_vec();

        let mut fetcher = FakeFetcher::default();
        fetcher.responses.insert(MANIFEST_URL.to_owned(), manifest);
        fetcher.responses.insert(VERSION_URL.to_owned(), version);
        MetadataStore::new(dir.path(), fetcher)
    }

    fn good_sha1() -> String {
        sha1_hex(VERSION_JSON.as_bytes())
    }

    fn requests(store: &MetadataStore<FakeFetcher>) -> usize {
        store.fetcher.requests.load(Ordering::Relaxed)
    }

    #[tokio::test]
    async fn reuses_the_cached_version_json() {
        let dir = tempfile::tempdir().unwrap();
        let store = fake_store(&dir, "1.0", &good_sha1());
        let manifest = store.manifest().await.unwrap().manifest;

        store.version(&manifest, "1.0").await.unwrap();
        store.version(&manifest, "1.0").await.unwrap();

        // One request for the manifest and one for the version JSON.
        assert_eq!(requests(&store), 2);
        assert!(dir.path().join("versions/1.0/1.0.json").is_file());
    }

    #[tokio::test]
    async fn replaces_a_modified_cache_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = fake_store(&dir, "1.0", &good_sha1());
        let manifest = store.manifest().await.unwrap().manifest;
        store.version(&manifest, "1.0").await.unwrap();

        let path = dir.path().join("versions/1.0/1.0.json");
        fs::write(&path, "tampered").unwrap();
        store.version(&manifest, "1.0").await.unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), VERSION_JSON);
    }

    #[tokio::test]
    async fn rejects_a_sha1_mismatch_without_caching() {
        let dir = tempfile::tempdir().unwrap();
        let store = fake_store(&dir, "1.0", "0000000000000000000000000000000000000000");
        let manifest = store.manifest().await.unwrap().manifest;

        let error = store.version(&manifest, "1.0").await.unwrap_err();

        assert!(matches!(error, Error::ChecksumMismatch { .. }));
        assert!(!dir.path().join("versions/1.0/1.0.json").exists());
    }

    #[tokio::test]
    async fn falls_back_to_the_cache_when_offline() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = fake_store(&dir, "1.0", &good_sha1());
        let fresh = store.manifest().await.unwrap();
        assert!(fresh.stale_reason.is_none());
        store.version(&fresh.manifest, "1.0").await.unwrap();

        store.fetcher.responses.clear();
        let stale = store.manifest().await.unwrap();

        assert!(matches!(stale.stale_reason, Some(Error::Network { .. })));
        store.version(&stale.manifest, "1.0").await.unwrap();
    }

    #[tokio::test]
    async fn an_invalid_response_does_not_replace_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = fake_store(&dir, "1.0", &good_sha1());
        store.manifest().await.unwrap();

        let page = b"<html>login</html>".to_vec();
        let responses = &mut store.fetcher.responses;
        responses.insert(MANIFEST_URL.to_owned(), page);
        let stale = store.manifest().await.unwrap();

        assert!(matches!(stale.stale_reason, Some(Error::Json { .. })));
        assert_eq!(stale.manifest.latest.release, "1.0");
    }

    #[tokio::test]
    async fn offline_without_a_cache_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = MetadataStore::new(dir.path(), FakeFetcher::default());

        let error = store.manifest().await.unwrap_err();

        assert!(matches!(error, Error::Network { .. }));
    }

    #[tokio::test]
    async fn rejects_an_unsafe_id_even_if_the_manifest_lists_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = fake_store(&dir, "../evil", &good_sha1());
        let manifest = store.manifest().await.unwrap().manifest;

        let error = store.version(&manifest, "../evil").await.unwrap_err();

        assert!(matches!(error, Error::UnsafeVersionId(_)));
        assert_eq!(requests(&store), 1);
    }
}
