//! Launcher logic for Better Legacy. This crate has no UI.

mod error;
mod fetch;
mod files;
pub mod manifest;
mod store;
pub mod version;
mod version_id;

pub use error::{Error, Result};
pub use fetch::{BoxError, Fetch, FetchResult, HttpFetcher};
pub use manifest::{ManifestVersion, VersionManifest, VersionType};
pub use store::{FetchedManifest, MetadataStore};
pub use version::VersionInfo;
pub use version_id::VersionId;

/// Display name of the launcher. Change it here to rename the product.
pub const APP_NAME: &str = "Better Legacy";
