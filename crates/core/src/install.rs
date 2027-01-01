//! Puts the game files of a version under the data directory. Java is in `java`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::assets::{AssetIndexFile, object_url};
use crate::download::{DownloadOptions, FileTask, Progress, Summary, Tracker, download_all};
use crate::error::{Error, Result};
use crate::fetch::{FetchStream, HttpFetcher};
use crate::files::write_atomic;
use crate::libraries;
use crate::paths;
use crate::rules::Platform;
use crate::version::VersionInfo;
use crate::version_id::VersionId;

pub struct Installer<F = HttpFetcher> {
    pub(crate) data_dir: PathBuf,
    pub(crate) fetcher: Arc<F>,
    pub(crate) platform: Platform,
    pub(crate) options: DownloadOptions,
}

impl<F: FetchStream + Send + Sync + 'static> Installer<F> {
    pub fn new(
        data_dir: impl Into<PathBuf>,
        fetcher: F,
        platform: Platform,
        options: DownloadOptions,
    ) -> Self {
        Self {
            data_dir: data_dir.into(),
            fetcher: Arc::new(fetcher),
            platform,
            options,
        }
    }

    /// Downloads the client, libraries, logging config and assets of `info`.
    ///
    /// `id` is the ID the version JSON was requested by. `progress` is called
    /// from worker threads, one call at a time, once the totals are known.
    pub async fn install(
        &self,
        id: &VersionId,
        info: &VersionInfo,
        progress: impl Fn(Progress) + Send + Sync + 'static,
    ) -> Result<Summary> {
        // Validate everything in the version JSON before touching the network.
        let mut files = self.version_files(id, info)?;
        let Some(index) = &info.asset_index else {
            return Err(missing(id, "asset index"));
        };
        let index_name = format!("{}.json", paths::file_name(&index.id)?);
        let index_task = FileTask {
            url: index.url.clone(),
            path: self.data_dir.join("assets/indexes").join(index_name),
            sha1: index.sha1.to_ascii_lowercase(),
            size: index.size,
        };

        // Present until the end, so that a download which was cancelled or
        // failed does not look installed.
        let marker = incomplete_marker(&self.data_dir, id);
        write_atomic(&marker, b"").map_err(|source| Error::Io {
            path: marker.clone(),
            source,
        })?;

        // The index comes first: it names the rest of the files.
        let silent = Arc::new(Tracker::new(Progress::default(), |_| {}));
        let mut summary = download_all(
            &self.fetcher,
            vec![index_task.clone()],
            &self.options,
            &silent,
        )
        .await?;
        self.add_assets(id, &index_task.path, &mut files)?;

        let files = without_duplicates(files)?;
        let bytes = |total: u64, file: &FileTask| total.saturating_add(file.size);
        let start = Progress {
            files_done: 1,
            files_total: 1 + files.len() as u64,
            bytes_done: index_task.size,
            bytes_total: files.iter().fold(index_task.size, bytes),
        };
        let tracker = Arc::new(Tracker::new(start, progress));
        summary.add(download_all(&self.fetcher, files, &self.options, &tracker).await?);
        fs::remove_file(&marker).map_err(|source| Error::Io {
            path: marker,
            source,
        })?;
        Ok(summary)
    }

    /// The files named directly by the version JSON.
    fn version_files(&self, id: &VersionId, info: &VersionInfo) -> Result<Vec<FileTask>> {
        let Some(client) = &info.downloads.client else {
            return Err(missing(id, "client download"));
        };
        let mut files = vec![FileTask {
            url: client.url.clone(),
            path: client_jar(&self.data_dir, id),
            sha1: client.sha1.to_ascii_lowercase(),
            size: client.size,
        }];

        let libraries_dir = libraries_dir(&self.data_dir);
        for library in libraries::resolve(&info.libraries, &self.platform)? {
            let artifact = library.artifact;
            files.push(FileTask {
                url: artifact.url.clone(),
                path: libraries_dir.join(paths::relative(&artifact.path)?),
                sha1: artifact.sha1.to_ascii_lowercase(),
                size: artifact.size,
            });
        }

        let logging = info.logging.as_ref();
        if let Some(config) = logging.and_then(|logging| logging.client.as_ref()) {
            let file = &config.file;
            files.push(FileTask {
                url: file.url.clone(),
                path: log_config(&self.data_dir, &file.id)?,
                sha1: file.sha1.to_ascii_lowercase(),
                size: file.size,
            });
        }
        Ok(files)
    }

    fn add_assets(
        &self,
        id: &VersionId,
        index_path: &Path,
        files: &mut Vec<FileTask>,
    ) -> Result<()> {
        let bytes = fs::read(index_path).map_err(|source| Error::Io {
            path: index_path.to_path_buf(),
            source,
        })?;
        let index: AssetIndexFile =
            serde_json::from_slice(&bytes).map_err(|source| Error::Json {
                what: format!("the asset index of {id}"),
                source,
            })?;
        if index.is_virtual || index.map_to_resources {
            return Err(Error::UnsupportedVersion {
                id: id.to_string(),
                reason: "it uses the legacy asset layout",
            });
        }

        let objects_dir = self.data_dir.join("assets/objects");
        for (hash, size) in index.unique_objects()? {
            files.push(FileTask {
                url: object_url(&hash),
                path: objects_dir.join(&hash[..2]).join(&hash),
                sha1: hash,
                size,
            });
        }
        Ok(())
    }
}

/// The directory of one version.
pub(crate) fn version_dir(data_dir: &Path, id: &VersionId) -> PathBuf {
    data_dir.join("versions").join(id.as_str())
}

/// Exists while `id` is not fully downloaded. It is kept outside `versions/`,
/// which only holds game files.
pub(crate) fn incomplete_marker(data_dir: &Path, id: &VersionId) -> PathBuf {
    data_dir.join("incomplete").join(id.as_str())
}

pub(crate) fn client_jar(data_dir: &Path, id: &VersionId) -> PathBuf {
    version_dir(data_dir, id).join(format!("{id}.jar"))
}

pub(crate) fn libraries_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("libraries")
}

/// Where the logging config called `name` is kept.
pub(crate) fn log_config(data_dir: &Path, name: &str) -> Result<PathBuf> {
    let name = paths::file_name(name)?;
    Ok(data_dir.join("assets/log_configs").join(name))
}

fn missing(id: &VersionId, what: &str) -> Error {
    Error::InvalidMetadata(format!("version {id} has no {what}"))
}

/// Drops repeated entries, so no two downloads write the same file.
///
/// Versions do list some libraries twice. Windows ignores case in file names,
/// so the comparison does too.
pub(crate) fn without_duplicates(files: Vec<FileTask>) -> Result<Vec<FileTask>> {
    let mut seen = HashMap::new();
    let mut unique = Vec::with_capacity(files.len());
    for file in files {
        let key = file.path.to_string_lossy().to_ascii_lowercase();
        match seen.insert(key, (file.sha1.clone(), file.size)) {
            None => unique.push(file),
            Some(previous) if previous == (file.sha1.clone(), file.size) => {}
            Some(_) => {
                return Err(Error::InvalidMetadata(format!(
                    "two different files are listed for {}",
                    file.path.display()
                )));
            }
        }
    }
    Ok(unique)
}
