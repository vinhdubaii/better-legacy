//! Launcher logic for Better Legacy. This crate has no UI.

mod assets;
mod download;
mod error;
mod fetch;
mod files;
mod install;
mod java;
pub mod libraries;
pub mod manifest;
mod paths;
pub mod rules;
mod store;
pub mod version;
mod version_id;

pub use download::{DownloadOptions, Progress, Summary};
pub use error::{Error, Result};
pub use fetch::{
    BoxError, ChunkResult, ChunkStream, Fetch, FetchResult, FetchStream, HttpFetcher, HttpStatus,
};
pub use install::Installer;
pub use java::{JAVA_INDEX_URL, JavaInstall, JavaRuntime, check_java};
pub use manifest::{ManifestVersion, VersionManifest, VersionType};
pub use rules::Platform;
pub use store::{FetchedManifest, MetadataStore};
pub use version::VersionInfo;
pub use version_id::VersionId;

/// Display name of the launcher. Change it here to rename the product.
pub const APP_NAME: &str = "Better Legacy";
