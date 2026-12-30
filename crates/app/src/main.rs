//! Command line interface. The egui front end arrives in Phase 5.

use std::io::{self, Write};
use std::path::PathBuf;

use anyhow::{Context, Result};
use better_legacy_core::{
    APP_NAME, HttpFetcher, MetadataStore, VersionInfo, VersionManifest, VersionType,
};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "better-legacy", version, about = APP_NAME)]
struct Cli {
    /// Where to cache metadata [default: the per-user data directory]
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
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let data_dir = cli.data_dir.or_else(default_data_dir);
    let data_dir = data_dir.context("no data directory, pass --data-dir")?;
    let store = MetadataStore::new(data_dir, HttpFetcher::new()?);

    let fetched = store.manifest().await?;
    if let Some(reason) = fetched.stale_reason {
        let reason = anyhow::Error::new(reason);
        eprintln!("warning: the cached version list is stale ({reason:#})");
    }
    let manifest = fetched.manifest;

    match cli.command {
        Command::List { all } => list(&mut io::stdout().lock(), &manifest, all)?,
        Command::Info { id } => {
            let id = match id.as_str() {
                "latest" => manifest.latest.release.as_str(),
                other => other,
            };
            let info = store.version(&manifest, id).await?;
            print_info(&mut io::stdout().lock(), &info)?;
        }
    }
    Ok(())
}

/// `%APPDATA%\better-legacy` on Windows, the XDG data directory elsewhere.
fn default_data_dir() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let base = if cfg!(windows) {
        var("APPDATA")
    } else {
        var("XDG_DATA_HOME")
            .or_else(|| var("HOME").map(|home| home.join(".local/share")))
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
}
