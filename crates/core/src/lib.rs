//! Launcher logic for Better Legacy. This crate has no UI.

mod arguments;
mod assets;
mod catalog;
mod download;
mod error;
mod fetch;
mod files;
mod gamelog;
mod install;
mod java;
mod launch;
pub mod libraries;
pub mod manifest;
mod natives;
mod paths;
mod pipeline;
mod process;
pub mod rules;
mod session;
mod settings;
mod store;
pub mod version;
mod version_id;

pub use catalog::{LocalVersion, LocalVersions, delete_version, local_versions, visible_versions};
pub use download::{DownloadOptions, Progress, Summary};
pub use error::{Error, Result};
pub use fetch::{
    BoxError, ChunkResult, ChunkStream, Fetch, FetchResult, FetchStream, HttpFetcher, HttpStatus,
};
pub use gamelog::{GameLog, LogParser};
pub use install::Installer;
pub use java::{JAVA_INDEX_URL, JavaInstall, JavaRuntime, check_java};
pub use launch::{GameWindow, LaunchCommand, LaunchOptions, prepare};
pub use manifest::{ManifestVersion, VersionManifest, VersionType};
pub use pipeline::{Ready, Stage, Update, install_version};
pub use process::{Game, Stream, run, start};
pub use rules::Platform;
pub use session::Session;
pub use settings::{
    MAX_MEMORY, MAX_WINDOW_SIDE, MIN_MEMORY, Preferences, Settings, default_data_dir,
};
pub use store::{FetchedManifest, MetadataStore};
pub use version::VersionInfo;
pub use version_id::VersionId;

/// Display name of the launcher. Change it here to rename the product.
pub const APP_NAME: &str = "Better Legacy";
