//! Installs the Java runtime a version asks for, using the builds Mojang
//! publishes for its own launcher.
//!
//! An index lists the current release of each runtime, and each release has a
//! manifest of its files. Under `runtimes/<component>/`:
//!
//! ```text
//! <platform>/              the runtime itself
//! <platform>.json          its file manifest
//! <platform>.release.json  which release that manifest belongs to
//! ```
//!
//! The last two let an installed runtime be used without a network.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::download::{FileTask, Progress, Summary, Tracker, download_all};
use crate::error::{Error, Result};
use crate::fetch::{Fetch, FetchStream};
use crate::files::{sha1_hex, write_atomic};
use crate::install::{Installer, without_duplicates};
use crate::paths;
use crate::rules::{Arch, Os, Platform};
use crate::version::{Download, JavaVersion};

/// Mojang's list of Java runtimes for every platform.
pub const JAVA_INDEX_URL: &str = "https://launchermeta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json";

/// The runtime for versions that do not name one. It is Java 8.
const LEGACY_COMPONENT: &str = "jre-legacy";

/// Platform, then component, then releases.
type Index = BTreeMap<String, BTreeMap<String, Vec<Release>>>;

/// One build of a component.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Release {
    manifest: Download,
    version: ReleaseVersion,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ReleaseVersion {
    name: String,
}

#[derive(Debug, Deserialize)]
struct FileManifest {
    files: BTreeMap<String, Entry>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Entry {
    File {
        downloads: EntryDownloads,
    },
    Directory,
    /// Used by other systems, never expected on Windows.
    Link,
    #[serde(other)]
    Unknown,
}

/// Mojang also offers some files compressed with LZMA, which is not used yet.
#[derive(Debug, Deserialize)]
struct EntryDownloads {
    raw: Download,
}

/// What a manifest asks for, with every path checked.
struct Plan {
    directories: Vec<PathBuf>,
    files: Vec<FileTask>,
}

/// An installed Java runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JavaRuntime {
    /// Such as "java-runtime-gamma".
    pub component: String,
    /// Mojang's name for the release, such as "17.0.8".
    pub version: String,
    /// The console launcher, `bin/java.exe`.
    pub java: PathBuf,
    /// The launcher without a console window, `bin/javaw.exe`.
    pub javaw: PathBuf,
}

/// What [`Installer::install_java`] did.
#[derive(Debug)]
pub struct JavaInstall {
    pub runtime: JavaRuntime,
    pub summary: Summary,
    /// Why the current release could not be looked up. `Some` means the cached
    /// one was used.
    pub stale_reason: Option<Error>,
}

impl<F: Fetch + FetchStream + Send + Sync + 'static> Installer<F> {
    /// Makes the runtime for `java` present and correct. `None` stands for a
    /// version that does not name one.
    ///
    /// `progress` is called from worker threads, one call at a time.
    pub async fn install_java(
        &self,
        java: Option<&JavaVersion>,
        progress: impl Fn(Progress) + Send + Sync + 'static,
    ) -> Result<JavaInstall> {
        let component = java.map_or(LEGACY_COMPONENT, |java| java.component.as_str());
        // It comes from remote JSON and becomes a directory name.
        let component = paths::file_name(component)?;
        let platform = platform_key(component, &self.platform)?;

        let component_dir = self.data_dir.join("runtimes").join(component);
        let home = component_dir.join(platform);
        let manifest_path = component_dir.join(format!("{platform}.json"));
        let release_path = component_dir.join(format!("{platform}.release.json"));

        let (release, stale_reason) = match self.java_index().await {
            Ok(index) => (select(index, component, platform)?, None),
            Err(reason) => match read_cached_release(&release_path) {
                Some(release) => (release, Some(reason)),
                None => return Err(reason),
            },
        };

        let expected = &release.manifest.sha1;
        let cached = fs::read(&manifest_path)
            .ok()
            .filter(|bytes| !self.options.force && sha1_hex(bytes).eq_ignore_ascii_case(expected));
        let is_cached = cached.is_some();
        let bytes = match cached {
            Some(bytes) => bytes,
            None => self.download_java_manifest(&release.manifest).await?,
        };
        let manifest = parse(&bytes, "the Java runtime manifest")?;
        // Checks every entry before anything is written.
        let plan = plan(&manifest, &home)?;

        if !is_cached {
            write(&manifest_path, &bytes)?;
        }
        write_release(&release_path, &release)?;

        for directory in &plan.directories {
            fs::create_dir_all(directory).map_err(|source| Error::Io {
                path: directory.clone(),
                source,
            })?;
        }
        let bytes_total = plan.files.iter().fold(0, |total: u64, file| {
            total.saturating_add(file.size.unwrap_or(0))
        });
        let start = Progress {
            files_total: plan.files.len() as u64,
            bytes_total,
            ..Progress::default()
        };
        let tracker = Arc::new(Tracker::new(start, progress));
        let summary = download_all(&self.fetcher, plan.files, &self.options, &tracker).await?;

        let bin = home.join("bin");
        Ok(JavaInstall {
            runtime: JavaRuntime {
                component: component.to_owned(),
                version: release.version.name,
                java: bin.join("java.exe"),
                javaw: bin.join("javaw.exe"),
            },
            summary,
            stale_reason,
        })
    }

    async fn java_index(&self) -> Result<Index> {
        let bytes = self.get(JAVA_INDEX_URL).await?;
        parse(&bytes, "the Java runtime index")
    }

    async fn download_java_manifest(&self, manifest: &Download) -> Result<Vec<u8>> {
        let bytes = self.get(&manifest.url).await?;
        let actual = sha1_hex(&bytes);
        if !actual.eq_ignore_ascii_case(&manifest.sha1) {
            return Err(Error::HashMismatch {
                url: manifest.url.clone(),
                expected: manifest.sha1.clone(),
                actual,
            });
        }
        Ok(bytes)
    }

    async fn get(&self, url: &str) -> Result<Vec<u8>> {
        let result = self.fetcher.get(url).await;
        result.map_err(|source| Error::Network {
            url: url.to_owned(),
            source,
        })
    }
}

/// Runs `java -version` and returns what it printed.
///
/// This blocks until Java exits.
pub fn check_java(java: &Path) -> Result<String> {
    let failed = |reason: String| Error::JavaFailed {
        path: java.to_path_buf(),
        reason,
    };
    let mut command = Command::new(java);
    command.arg("-version");
    // These add the user's own options to any Java, which could break the check.
    for name in ["JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVA_OPTIONS"] {
        command.env_remove(name);
    }
    let output = command
        .output()
        .map_err(|error| failed(error.to_string()))?;

    // Java prints its version to stderr.
    let mut text = String::from_utf8_lossy(&output.stderr).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stdout));
    let text = text.trim_end().to_owned();
    if !output.status.success() {
        return Err(failed(format!("{}\n{text}", output.status)));
    }
    Ok(text)
}

/// The name of `platform` in the runtime index.
fn platform_key(component: &str, platform: &Platform) -> Result<&'static str> {
    match (platform.os, platform.arch) {
        (Os::Windows, Arch::X86_64) => Ok("windows-x64"),
        (Os::Windows, Arch::X86) => Ok("windows-x86"),
        (Os::Windows, Arch::Arm64) => Ok("windows-arm64"),
        (os, _) => Err(Error::RuntimeUnavailable {
            component: component.to_owned(),
            platform: os.name(),
        }),
    }
}

/// The release the index offers. Mojang lists the current one first.
fn select(mut index: Index, component: &str, platform: &'static str) -> Result<Release> {
    index
        .remove(platform)
        .and_then(|mut components| components.remove(component))
        .and_then(|releases| releases.into_iter().next())
        .ok_or_else(|| Error::RuntimeUnavailable {
            component: component.to_owned(),
            platform,
        })
}

fn plan(manifest: &FileManifest, home: &Path) -> Result<Plan> {
    let mut directories = Vec::new();
    let mut files = Vec::new();
    for (name, entry) in &manifest.files {
        let path = home.join(paths::runtime_relative(name)?);
        let unsupported =
            |what: &str| Error::InvalidMetadata(format!("Java runtime entry {name:?} is {what}"));
        match entry {
            Entry::File { downloads } => files.push(FileTask {
                url: downloads.raw.url.clone(),
                path,
                sha1: downloads.raw.sha1.to_ascii_lowercase(),
                size: Some(downloads.raw.size),
            }),
            Entry::Directory => directories.push(path),
            Entry::Link => return Err(unsupported("a link, which is not supported on Windows")),
            Entry::Unknown => return Err(unsupported("of an unknown type")),
        }
    }
    for executable in ["bin/java.exe", "bin/javaw.exe"] {
        if !matches!(manifest.files.get(executable), Some(Entry::File { .. })) {
            return Err(Error::InvalidMetadata(format!(
                "the Java runtime has no {executable}"
            )));
        }
    }
    Ok(Plan {
        directories,
        files: without_duplicates(files)?,
    })
}

fn read_cached_release(path: &Path) -> Option<Release> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_release(path: &Path, release: &Release) -> Result<()> {
    let bytes = serde_json::to_vec(release).map_err(|source| Error::Json {
        what: "the Java runtime release".to_owned(),
        source,
    })?;
    write(path, &bytes)
}

fn parse<T: DeserializeOwned>(bytes: &[u8], what: &str) -> Result<T> {
    serde_json::from_slice(bytes).map_err(|source| Error::Json {
        what: what.to_owned(),
        source,
    })
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    write_atomic(path, bytes).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::HttpFetcher;

    /// Checks every Windows x64 runtime Mojang offers today: its manifest has
    /// the listed SHA1, every entry is accepted and both launchers are there.
    /// Downloads only the manifests, and prints the size of each runtime.
    ///
    /// `cargo test -p better-legacy-core live_ -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "needs the network"]
    async fn live_windows_runtimes_are_all_installable() {
        let fetcher = HttpFetcher::new().unwrap();
        let bytes = fetcher.get(JAVA_INDEX_URL).await.unwrap();
        let mut index: Index = parse(&bytes, "the index").unwrap();
        let components = index.remove("windows-x64").unwrap();

        for (component, releases) in components {
            // It is a helper of the official launcher, not a Java runtime.
            if component == "minecraft-java-exe" {
                continue;
            }
            let release = &releases[0];
            let bytes = fetcher.get(&release.manifest.url).await.unwrap();
            assert_eq!(sha1_hex(&bytes), release.manifest.sha1, "{component}");
            let manifest: FileManifest = parse(&bytes, &component).unwrap();
            let plan = plan(&manifest, Path::new("home"))
                .unwrap_or_else(|error| panic!("{component}: {error}"));

            let size: u64 = plan.files.iter().filter_map(|file| file.size).sum();
            println!(
                "{component} {}: {} files, {:.1} MiB",
                release.version.name,
                plan.files.len(),
                size as f64 / (1024.0 * 1024.0),
            );
        }
    }
}
