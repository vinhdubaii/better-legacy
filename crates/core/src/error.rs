use std::path::PathBuf;

use crate::fetch::BoxError;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The message is the one Ely.by sent, meant for the player.
    #[cfg(debug_assertions)]
    #[error("Ely.by: {0}")]
    ElyRefused(String),

    #[cfg(debug_assertions)]
    #[error("Ely.by asks for the two factor code of this account")]
    TwoFactorRequired,

    #[cfg(debug_assertions)]
    #[error("could not reach Ely.by")]
    ElyUnreachable(#[source] BoxError),

    #[cfg(debug_assertions)]
    #[error("the Ely.by sign-in of {0} is no longer valid, sign in again")]
    SignInAgain(String),

    #[cfg(debug_assertions)]
    #[error("SHA-256 mismatch for authlib-injector: expected {expected}, got {actual}")]
    InjectorMismatch { expected: String, actual: String },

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

    #[error("{name} does not support Minecraft {game}")]
    UnsupportedByLoader { name: &'static str, game: String },

    #[error("{name} has no loader {loader} for Minecraft {game}")]
    UnknownLoader {
        name: &'static str,
        loader: String,
        game: String,
    },

    #[error("{name} has no stable loader for Minecraft {game}, choose a loader version")]
    NoStableLoader { name: &'static str, game: String },

    #[error("the NeoForge installer failed ({status}), see {}", log.display())]
    InstallerFailed { status: String, log: PathBuf },

    #[error("{} is missing, only the NeoForge installer can make it: use Force update", .0.display())]
    MissingGenerated(PathBuf),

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
