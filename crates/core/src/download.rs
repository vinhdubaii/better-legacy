//! Downloads many files with bounded concurrency, verifying each one.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use sha1::{Digest, Sha1};
use tempfile::NamedTempFile;
use tokio::task::JoinSet;

use crate::error::{Error, Result};
use crate::fetch::{ChunkStream, FetchStream, is_transient};
use crate::files::{Existing, check_file, hex};

#[derive(Debug, Clone)]
pub struct DownloadOptions {
    /// Download again even if a valid file is already there.
    pub force: bool,
    /// Files in flight at once.
    pub concurrency: usize,
    /// Extra attempts for a file after a transient failure.
    pub retries: u32,
    /// Wait before the first retry. It doubles each time.
    pub backoff: Duration,
}

impl Default for DownloadOptions {
    fn default() -> Self {
        Self {
            force: false,
            concurrency: 12,
            retries: 3,
            backoff: Duration::from_millis(500),
        }
    }
}

/// How far a download has come. Files that were already present count as done.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

/// What a finished download did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Summary {
    pub files_downloaded: u64,
    pub bytes_downloaded: u64,
    pub files_skipped: u64,
    pub bytes_skipped: u64,
}

impl Summary {
    pub(crate) fn add(&mut self, other: Self) {
        self.files_downloaded += other.files_downloaded;
        self.bytes_downloaded = self.bytes_downloaded.saturating_add(other.bytes_downloaded);
        self.files_skipped += other.files_skipped;
        self.bytes_skipped = self.bytes_skipped.saturating_add(other.bytes_skipped);
    }
}

/// One file to have on disk.
#[derive(Debug, Clone)]
pub(crate) struct FileTask {
    pub url: String,
    pub path: PathBuf,
    /// Lowercase.
    pub sha1: String,
    /// `None` if not known in advance. The SHA1 is checked either way.
    pub size: Option<u64>,
}

/// The most a file of unknown size may be, so that a wrong response cannot fill
/// the disk.
const MAX_UNSIZED: u64 = 256 * 1024 * 1024;

type Callback = Box<dyn Fn(Progress) + Send + Sync>;

/// Shared progress counters that report every change.
pub(crate) struct Tracker {
    progress: Mutex<Progress>,
    report: Callback,
}

impl Tracker {
    pub fn new(start: Progress, report: impl Fn(Progress) + Send + Sync + 'static) -> Self {
        Self {
            progress: Mutex::new(start),
            report: Box::new(report),
        }
    }

    /// Reports while locked, so reports arrive in order.
    fn update(&self, change: impl FnOnce(&mut Progress)) {
        let mut progress = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        change(&mut progress);
        (self.report)(*progress);
    }
}

/// Makes every task's file present and correct. Stops at the first failure.
pub(crate) async fn download_all<F>(
    fetcher: &Arc<F>,
    tasks: Vec<FileTask>,
    options: &DownloadOptions,
    tracker: &Arc<Tracker>,
) -> Result<Summary>
where
    F: FetchStream + Send + Sync + 'static,
{
    let concurrency = options.concurrency.max(1);
    let mut queue = tasks.into_iter();
    let mut running = JoinSet::new();
    let mut summary = Summary::default();

    loop {
        while running.len() < concurrency {
            let Some(task) = queue.next() else { break };
            let fetcher = Arc::clone(fetcher);
            let tracker = Arc::clone(tracker);
            let options = options.clone();
            running.spawn(async move { ensure(&*fetcher, &task, &options, &tracker).await });
        }
        let Some(joined) = running.join_next().await else {
            return Ok(summary);
        };
        match joined.unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic())) {
            Ok(one) => summary.add(one),
            Err(error) => {
                // Waits for the others to stop, which removes their temp files.
                running.shutdown().await;
                return Err(error);
            }
        }
    }
}

/// Skips a valid file, otherwise downloads it, retrying transient failures.
async fn ensure<F: FetchStream>(
    fetcher: &F,
    task: &FileTask,
    options: &DownloadOptions,
    tracker: &Tracker,
) -> Result<Summary> {
    if !options.force {
        match existing(task).await {
            Existing::Valid => {
                // Files of unknown size are left out of the byte counts.
                let size = task.size.unwrap_or(0);
                tracker.update(|progress| {
                    progress.files_done += 1;
                    progress.bytes_done = progress.bytes_done.saturating_add(size);
                });
                return Ok(Summary {
                    files_skipped: 1,
                    bytes_skipped: size,
                    ..Summary::default()
                });
            }
            // Remove it now, so a failed download cannot leave a bad file behind.
            Existing::Invalid => fs::remove_file(&task.path).map_err(io_error(&task.path))?,
            Existing::Missing => {}
        }
    }

    let mut attempt = 0;
    loop {
        let mut received = 0;
        let Err(error) = attempt_download(fetcher, task, tracker, &mut received).await else {
            break;
        };
        if task.size.is_some() {
            tracker.update(|progress| {
                progress.bytes_done = progress.bytes_done.saturating_sub(received);
            });
        }
        if attempt >= options.retries || !worth_retrying(&error) {
            return Err(error);
        }
        let wait = options.backoff.saturating_mul(2u32.saturating_pow(attempt));
        tokio::time::sleep(wait).await;
        attempt += 1;
    }

    tracker.update(|progress| progress.files_done += 1);
    Ok(Summary {
        files_downloaded: 1,
        bytes_downloaded: task.size.unwrap_or(0),
        ..Summary::default()
    })
}

async fn existing(task: &FileTask) -> Existing {
    let task = task.clone();
    let check = move || check_file(&task.path, task.size, &task.sha1);
    let result = tokio::task::spawn_blocking(check).await;
    result.unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))
}

/// Streams to a temporary file beside the destination, and renames it there
/// only once its size and SHA1 are right.
///
/// Nothing is synced to disk: that is slow for thousands of files on Windows,
/// and the next run notices a damaged file by its hash.
async fn attempt_download<F: FetchStream>(
    fetcher: &F,
    task: &FileTask,
    tracker: &Tracker,
    received: &mut u64,
) -> Result<()> {
    let network = |source| Error::Network {
        url: task.url.clone(),
        source,
    };
    let limit = task.size.unwrap_or(MAX_UNSIZED);
    let size_mismatch = |actual| Error::SizeMismatch {
        url: task.url.clone(),
        expected: limit,
        actual,
    };

    let mut body = fetcher.open(&task.url).await.map_err(network)?;

    let parent = task.path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(io_error(parent))?;
    let mut file = NamedTempFile::new_in(parent).map_err(io_error(parent))?;
    let mut hasher = Sha1::new();

    while let Some(chunk) = body.next_chunk().await.map_err(network)? {
        let length = chunk.len() as u64;
        // Stop early, so a wrong response cannot fill the disk.
        if *received + length > limit {
            return Err(size_mismatch(*received + length));
        }
        file.write_all(&chunk).map_err(io_error(&task.path))?;
        hasher.update(&chunk);
        *received += length;
        if task.size.is_some() {
            tracker.update(|progress| {
                progress.bytes_done = progress.bytes_done.saturating_add(length);
            });
        }
    }

    if task.size.is_some_and(|size| *received != size) {
        return Err(size_mismatch(*received));
    }
    let actual = hex(&hasher.finalize());
    if actual != task.sha1 {
        return Err(Error::HashMismatch {
            url: task.url.clone(),
            expected: task.sha1.clone(),
            actual,
        });
    }
    let persisted = file.persist(&task.path);
    persisted.map_err(|error| io_error(&task.path)(error.error))?;
    Ok(())
}

fn worth_retrying(error: &Error) -> bool {
    match error {
        Error::Network { source, .. } => is_transient(source),
        Error::SizeMismatch { .. } | Error::HashMismatch { .. } => true,
        _ => false,
    }
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> Error {
    move |source| Error::Io {
        path: path.to_path_buf(),
        source,
    }
}
