//! Command line interface. The egui front end arrives in Phase 5.

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use better_legacy_core::{
    APP_NAME, DownloadOptions, HttpFetcher, Installer, JavaInstall, MetadataStore, Platform,
    Progress, Summary, VersionId, VersionInfo, VersionManifest, VersionType, check_java,
};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "better-legacy", version, about = APP_NAME)]
struct Cli {
    /// Where to keep metadata and game files [default: the per-user data directory]
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List releases
    List {
        /// Include snapshots and old alpha and beta versions
        #[arg(long)]
        all: bool,
    },
    /// Show the details of one version
    Info {
        /// A version ID, or "latest" for the latest release
        id: String,
    },
    /// Download everything a version needs, including Java
    Download {
        /// A version ID, or "latest" for the latest release
        id: String,
        /// Download again files that are already there and valid
        #[arg(long)]
        force: bool,
    },
    /// Install the Java runtime of a version and check that it runs
    Java {
        /// A version ID, or "latest" for the latest release
        id: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let data_dir = cli.data_dir.or_else(default_data_dir);
    let data_dir = data_dir.context("no data directory, pass --data-dir")?;
    let fetcher = HttpFetcher::new()?;
    let store = MetadataStore::new(&data_dir, fetcher.clone());

    let fetched = store.manifest().await?;
    if let Some(reason) = fetched.stale_reason {
        let reason = anyhow::Error::new(reason);
        eprintln!("warning: the cached version list is stale ({reason:#})");
    }
    let manifest = fetched.manifest;

    match cli.command {
        Command::List { all } => list(&mut io::stdout().lock(), &manifest, all)?,
        Command::Info { id } => {
            let id = resolve_id(&manifest, &id);
            let info = store.version(&manifest, id).await?;
            print_info(&mut io::stdout().lock(), &info)?;
        }
        Command::Download { id, force } => {
            let id = VersionId::new(resolve_id(&manifest, &id))?;
            let info = store.version(&manifest, id.as_str()).await?;
            download(fetcher, &data_dir, &id, &info, force).await?;
        }
        Command::Java { id } => {
            let id = resolve_id(&manifest, &id);
            let info = store.version(&manifest, id).await?;
            java(fetcher, &data_dir, &info).await?;
        }
    }
    Ok(())
}

fn resolve_id<'a>(manifest: &'a VersionManifest, id: &'a str) -> &'a str {
    match id {
        "latest" => &manifest.latest.release,
        other => other,
    }
}

async fn download(
    fetcher: HttpFetcher,
    data_dir: &Path,
    id: &VersionId,
    info: &VersionInfo,
    force: bool,
) -> Result<()> {
    let options = DownloadOptions {
        force,
        ..DownloadOptions::default()
    };
    let installer = Installer::new(data_dir, fetcher, Platform::target(), options);
    eprintln!("Checking and downloading {id} for Windows");

    let terminal = io::stderr().is_terminal();
    let result = installer
        .install(id, info, progress_printer(terminal))
        .await;
    end_progress(terminal);
    let game = result?;
    let java = install_java(&installer, info).await?;

    let out = &mut io::stdout().lock();
    writeln!(out, "Game files")?;
    print_summary(out, &game)?;
    writeln!(out, "{}", runtime_name(&java))?;
    print_summary(out, &java.summary)?;
    writeln!(out, "Java:            {}", java.runtime.javaw.display())?;
    writeln!(out, "Data directory:  {}", data_dir.display())?;
    Ok(())
}

async fn java(fetcher: HttpFetcher, data_dir: &Path, info: &VersionInfo) -> Result<()> {
    let options = DownloadOptions::default();
    let installer = Installer::new(data_dir, fetcher, Platform::target(), options);
    let java = install_java(&installer, info).await?;
    {
        let out = &mut io::stdout().lock();
        writeln!(out, "{}", runtime_name(&java))?;
        print_summary(out, &java.summary)?;
        writeln!(out, "Java:            {}", java.runtime.java.display())?;
    }

    let version = check_java(&java.runtime.java)?;
    writeln!(io::stdout(), "{version}")?;
    Ok(())
}

/// Installs the runtime of `info`, showing progress and any warning.
async fn install_java(installer: &Installer, info: &VersionInfo) -> Result<JavaInstall> {
    eprintln!("Checking and downloading Java");
    let terminal = io::stderr().is_terminal();
    let result = installer
        .install_java(info.java_version.as_ref(), progress_printer(terminal))
        .await;
    end_progress(terminal);
    let mut java = result?;

    if let Some(reason) = java.stale_reason.take() {
        let reason = anyhow::Error::new(reason);
        eprintln!("warning: could not check for a newer Java runtime ({reason:#})");
    }
    Ok(java)
}

fn runtime_name(java: &JavaInstall) -> String {
    let runtime = &java.runtime;
    format!("Java runtime {} {}", runtime.component, runtime.version)
}

/// Prints progress to stderr, often on a terminal and sparingly in a log.
fn progress_printer(terminal: bool) -> impl Fn(Progress) + Send + Sync + 'static {
    let interval = if terminal {
        Duration::from_millis(200)
    } else {
        Duration::from_secs(5)
    };
    // When the last report was printed, and how long it was.
    let last = Mutex::new((None::<Instant>, 0));

    move |progress| {
        let Ok(mut last) = last.lock() else { return };
        let (printed, width) = *last;
        let done = progress.files_done == progress.files_total;
        if !done && printed.is_some_and(|printed| printed.elapsed() < interval) {
            return;
        }

        let line = progress_line(&progress);
        *last = (Some(Instant::now()), line.len());
        // A failed progress report must not stop the download.
        let _ = if terminal {
            write!(io::stderr(), "{}", overwrite(&line, width))
        } else {
            writeln!(io::stderr(), "{line}")
        };
    }
}

/// Replaces the current terminal line, which holds `width` characters.
///
/// Padding with spaces works everywhere. The console of `cmd.exe` prints ANSI
/// escapes as text unless virtual terminal processing is turned on.
fn overwrite(line: &str, width: usize) -> String {
    format!("\r{line:<width$}")
}

/// Ends the line that the progress printer keeps rewriting.
fn end_progress(terminal: bool) {
    if terminal {
        eprintln!();
    }
}

fn progress_line(progress: &Progress) -> String {
    let mib = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
    format!(
        "{}/{} files, {:.1}/{:.1} MiB",
        progress.files_done,
        progress.files_total,
        mib(progress.bytes_done),
        mib(progress.bytes_total),
    )
}

fn print_summary(out: &mut impl Write, summary: &Summary) -> io::Result<()> {
    let downloaded = format_size(summary.bytes_downloaded);
    let skipped = format_size(summary.bytes_skipped);

    writeln!(
        out,
        "Downloaded:      {} files, {downloaded}",
        summary.files_downloaded
    )?;
    writeln!(
        out,
        "Already present: {} files, {skipped}",
        summary.files_skipped
    )
}

/// `%APPDATA%\better-legacy` on Windows, the XDG data directory elsewhere.
fn default_data_dir() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let base = if cfg!(windows) {
        var("APPDATA")
    } else {
        var("XDG_DATA_HOME").or_else(|| var("HOME").map(|home| home.join(".local/share")))
    };
    base.map(|base| base.join("better-legacy"))
}

fn list(out: &mut impl Write, manifest: &VersionManifest, all: bool) -> io::Result<()> {
    for version in &manifest.versions {
        if !all && version.kind != VersionType::Release {
            continue;
        }
        let date = date_of(&version.release_time);
        let marker = if version.id == manifest.latest.release {
            "  (latest release)"
        } else if version.id == manifest.latest.snapshot {
            "  (latest snapshot)"
        } else {
            ""
        };
        let (id, kind) = (&version.id, &version.kind);
        writeln!(out, "{id:<24} {kind:<10} {date}{marker}")?;
    }
    Ok(())
}

/// The `YYYY-MM-DD` part of a timestamp.
fn date_of(timestamp: &str) -> &str {
    timestamp.get(..10).unwrap_or(timestamp)
}

fn print_info(out: &mut impl Write, info: &VersionInfo) -> io::Result<()> {
    let java = match &info.java_version {
        Some(java) => format!("{} (major {})", java.component, java.major_version),
        None => "not specified".to_owned(),
    };
    let asset_index = match &info.asset_index {
        Some(index) => index.id.as_str(),
        None => "none",
    };
    let client_size = match &info.downloads.client {
        Some(client) => format_size(client.size),
        None => "none".to_owned(),
    };

    let libraries = info.libraries.len();

    writeln!(out, "Version:      {}", info.id)?;
    writeln!(out, "Type:         {}", info.kind)?;
    writeln!(out, "Release time: {}", info.release_time)?;
    writeln!(out, "Java:         {java}")?;
    writeln!(out, "Main class:   {}", info.main_class)?;
    writeln!(out, "Asset index:  {asset_index}")?;
    writeln!(out, "Libraries:    {libraries} (all platforms)")?;
    writeln!(out, "Client size:  {client_size}")
}

fn format_size(bytes: u64) -> String {
    let mib = bytes as f64 / (1024.0 * 1024.0);
    format!("{mib:.1} MiB ({bytes} bytes)")
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn a_shorter_progress_line_covers_the_longer_one() {
        assert_eq!(overwrite("abc", 0), "\rabc");
        assert_eq!(overwrite("abc", 5), "\rabc  ");
        assert_eq!(overwrite("abcdef", 5), "\rabcdef");
    }
}
