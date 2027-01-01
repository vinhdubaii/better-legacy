use std::path::PathBuf;

use crate::fetch::BoxError;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("failed to set up the HTTP client")]
    HttpClient(#[source] reqwest::Error),

    #[error("network request to {url} failed")]
    Network { url: String, source: BoxError },

    #[error("failed to access {}", .path.display())]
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

    #[error("version {id} is not supported yet: {reason}")]
    UnsupportedVersion { id: String, reason: &'static str },

    #[error("unsafe path in remote metadata: {0:?}")]
    UnsafePath(String),

    #[error("invalid remote metadata: {0}")]
    InvalidMetadata(String),

    #[error("Mojang has no {component} Java runtime for {platform}")]
    RuntimeUnavailable {
        component: String,
        platform: &'static str,
    },

    #[error("Java at {} did not run: {reason}", .path.display())]
    JavaFailed { path: PathBuf, reason: String },

    #[error("size mismatch for {url}: expected {expected} bytes, got {actual}")]
    SizeMismatch {
        url: String,
        expected: u64,
        actual: u64,
    },

    #[error("SHA1 mismatch for {url}: expected {expected}, got {actual}")]
    HashMismatch {
        url: String,
        expected: String,
        actual: String,
    },

    #[error("invalid player name {0:?}: use 1 to 16 letters, digits or underscores")]
    InvalidPlayerName(String),

    #[error("failed to unpack {}", .path.display())]
    Archive {
        path: PathBuf,
        source: zip::result::ZipError,
    },

    #[error("unresolved placeholder ${{{0}}} in a launch argument")]
    UnresolvedPlaceholder(String),

    #[error("cannot start the game: {0}")]
    Launch(String),

    #[error("will not delete {}: {reason}", .path.display())]
    Protected { path: PathBuf, reason: &'static str },
}
