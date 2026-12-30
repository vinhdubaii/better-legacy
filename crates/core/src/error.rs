use std::path::PathBuf;

use crate::fetch::BoxError;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("failed to set up the HTTP client")]
    HttpClient(#[source] reqwest::Error),

    #[error("network request to {url} failed")]
    Network { url: String, source: BoxError },

    #[error("failed to write {}", .path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("{what} is not valid")]
    Json {
        what: String,
        source: serde_json::Error,
    },

    #[error("SHA1 mismatch for version {id}: expected {expected}, got {actual}")]
    ChecksumMismatch {
        id: String,
        expected: String,
        actual: String,
    },

    #[error("unsafe version ID: {0:?}")]
    UnsafeVersionId(String),

    #[error("unknown version: {0:?}")]
    UnknownVersion(String),
}
