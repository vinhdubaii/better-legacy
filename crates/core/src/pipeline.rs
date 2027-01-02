//! The steps between choosing a version and starting it.

use std::sync::Arc;

use crate::download::Progress;
use crate::error::{Error, Result};
use crate::fetch::{Fetch, FetchStream};
use crate::install::Installer;
use crate::java::JavaRuntime;
use crate::manifest::VersionManifest;
use crate::neoforge;
use crate::store::MetadataStore;
use crate::version::VersionInfo;
use crate::version_id::VersionId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Checking the sign-in. Reported by the caller.
    Account,
    Metadata,
    GameFiles,
    Java,
    /// Running the installer of a mod loader.
    Loader,
    /// Unpacking natives and starting the process. Reported by the caller.
    Starting,
}

/// News from [`install_version`].
#[derive(Debug)]
pub enum Update {
    Stage(Stage),
    /// Of the current stage. Called very often.
    Progress(Progress),
    /// Something that did not stop the work: the Java runtime could not be
    /// checked for a newer release.
    Warning(Error),
    /// A line a mod loader installer printed.
    Output(String),
}

/// A version that is ready to start.
#[derive(Debug)]
pub struct Ready {
    pub info: VersionInfo,
    pub java: JavaRuntime,
}

/// Fetches the metadata of `id`, then makes its game files and Java runtime
/// present and correct.
///
/// Dropping the future cancels it: downloads stop and their temporary files are
/// removed. The version then counts as incomplete until this succeeds.
pub async fn install_version<F>(
    store: &MetadataStore<F>,
    installer: &Installer<F>,
    manifest: &VersionManifest,
    id: &VersionId,
    on_update: impl Fn(Update) + Send + Sync + 'static,
) -> Result<Ready>
where
    F: Fetch + FetchStream + Send + Sync + 'static,
{
    let on_update: neoforge::Reporter = Arc::new(on_update);
    let progress = || {
        let on_update = Arc::clone(&on_update);
        move |progress| on_update(Update::Progress(progress))
    };

    // NeoForge is built by its installer, which has to run again if damaged.
    neoforge::repair(store, installer, manifest, id, &on_update).await?;

    on_update(Update::Stage(Stage::Metadata));
    let info = store.resolve(manifest, id.as_str()).await?;

    on_update(Update::Stage(Stage::GameFiles));
    installer.install(id, &info, progress()).await?;

    on_update(Update::Stage(Stage::Java));
    let java = installer
        .install_java(info.java_version.as_ref(), progress())
        .await?;
    if let Some(reason) = java.stale_reason {
        on_update(Update::Warning(reason));
    }

    Ok(Ready {
        info,
        java: java.runtime,
    })
}

/// Runs the installer of `id` again if what it built is missing or damaged, or
/// if downloads are forced. Only NeoForge versions have one; [`install_version`]
/// already does this.
pub async fn repair_loader<F>(
    store: &MetadataStore<F>,
    installer: &Installer<F>,
    manifest: &VersionManifest,
    id: &VersionId,
    on_update: impl Fn(Update) + Send + Sync + 'static,
) -> Result<()>
where
    F: Fetch + FetchStream + Send + Sync + 'static,
{
    let on_update: neoforge::Reporter = Arc::new(on_update);
    neoforge::repair(store, installer, manifest, id, &on_update).await
}
