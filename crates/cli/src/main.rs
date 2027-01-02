//! Command line interface.

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

// Only signing in needs it, and dependencies cannot depend on the profile.
#[cfg(not(debug_assertions))]
use rpassword as _;

use anyhow::{Context, Result};
use better_legacy_core::{
    APP_NAME, DownloadOptions, HttpFetcher, Installer, JavaInstall, LaunchCommand, LaunchOptions,
    Loader, MetadataStore, Platform, Player, Progress, Session, Summary, Update, VersionId,
    VersionInfo, VersionManifest, VersionType, check_java, default_data_dir, install_loader,
    prepare, repair_loader, run,
};
#[cfg(debug_assertions)]
use better_legacy_core::{Account, AccountKind, Accounts, Error, Settings};
use clap::{Parser, Subcommand};
#[cfg(debug_assertions)]
use zeroize::Zeroizing;

#[derive(Parser)]
#[command(name = "better-legacy-cli", version, about = APP_NAME)]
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
    /// Get a version ready and start the game
    Launch(LaunchArgs),
    /// Manage the Fabric mod loader
    Fabric {
        #[command(subcommand)]
        command: LoaderCommand,
    },
    /// Manage the Quilt mod loader
    Quilt {
        #[command(subcommand)]
        command: LoaderCommand,
    },
    /// Manage the NeoForge mod loader, which keeps its own worlds and settings
    #[command(name = "neoforge")]
    NeoForge {
        #[command(subcommand)]
        command: LoaderCommand,
    },
    /// Sign in. The password is asked for, never passed as an argument
    #[cfg(debug_assertions)]
    Login {
        #[arg(value_parser = ["ely"])]
        service: String,
    },
    /// Remove an account and its saved sign-in
    #[cfg(debug_assertions)]
    Logout {
        /// Needed only if there is more than one Ely.by account
        name: Option<String>,
    },
    /// List the accounts
    #[cfg(debug_assertions)]
    Accounts,
}

#[derive(Subcommand)]
enum LoaderCommand {
    /// Install the loader for a Minecraft version, or change its version
    Install {
        /// A Minecraft version, or "latest" for the latest release
        game: String,
        /// Loader version [default: the newest stable one]
        #[arg(long)]
        loader: Option<String>,
        /// Where to create the mods folder [default: <data-dir>/game]
        #[arg(long)]
        game_dir: Option<PathBuf>,
    },
}

#[derive(clap::Args)]
struct LaunchArgs {
    /// A version ID, "latest" for the latest release, or an installed loader ID
    id: String,
    /// Player name: 1 to 16 letters, digits or underscores
    #[arg(long, required_unless_present = "account")]
    username: Option<String>,
    /// Play with a saved account, see `accounts`
    #[cfg(debug_assertions)]
    #[arg(long, conflicts_with = "username")]
    account: Option<String>,
    /// Largest Java heap, in MiB [default: the version's own setting]
    #[arg(long, value_parser = clap::value_parser!(u32).range(512..))]
    memory: Option<u32>,
    /// Where the game keeps worlds and settings [default: <data-dir>/game]
    #[arg(long)]
    game_dir: Option<PathBuf>,
    /// Do everything except start the game, and print the command
    #[arg(long)]
    dry_run: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let data_dir = cli.data_dir.or_else(default_data_dir);
    let data_dir = data_dir.context("no data directory, pass --data-dir")?;
    let fetcher = HttpFetcher::new()?;
    // These need no version list.
    #[cfg(debug_assertions)]
    if manage_accounts(&cli.command, &data_dir, &fetcher).await? {
        return Ok(());
    }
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
            let info = store.resolve(&manifest, id).await?;
            print_info(&mut io::stdout().lock(), &info)?;
        }
        Command::Download { id, force } => {
            let id = VersionId::new(resolve_id(&manifest, &id))?;
            repair(fetcher.clone(), &data_dir, &store, &manifest, &id, force).await?;
            let info = store.resolve(&manifest, id.as_str()).await?;
            download(fetcher, &data_dir, &id, &info, force).await?;
        }
        Command::Java { id } => {
            let id = resolve_id(&manifest, &id);
            let info = store.resolve(&manifest, id).await?;
            java(fetcher, &data_dir, &info).await?;
        }
        Command::Launch(args) => {
            // Fails before the downloads if this build cannot start the game.
            let player = who(&args, &data_dir, &fetcher).await?;
            let id = VersionId::new(resolve_id(&manifest, &args.id))?;
            repair(fetcher.clone(), &data_dir, &store, &manifest, &id, false).await?;
            let info = store.resolve(&manifest, id.as_str()).await?;
            launch(fetcher, &data_dir, &id, &info, player, args).await?;
        }
        Command::Fabric { command } => {
            manage_loader(
                Loader::Fabric,
                command,
                &store,
                &manifest,
                &data_dir,
                fetcher,
            )
            .await?;
        }
        Command::Quilt { command } => {
            manage_loader(
                Loader::Quilt,
                command,
                &store,
                &manifest,
                &data_dir,
                fetcher,
            )
            .await?;
        }
        Command::NeoForge { command } => {
            manage_loader(
                Loader::NeoForge,
                command,
                &store,
                &manifest,
                &data_dir,
                fetcher,
            )
            .await?;
        }
        #[cfg(debug_assertions)]
        Command::Login { .. } | Command::Logout { .. } | Command::Accounts => {}
    }
    Ok(())
}

async fn manage_loader(
    loader: Loader,
    command: LoaderCommand,
    store: &MetadataStore,
    manifest: &VersionManifest,
    data_dir: &Path,
    fetcher: HttpFetcher,
) -> Result<()> {
    let LoaderCommand::Install {
        game,
        loader: wanted,
        game_dir,
    } = command;
    let name = loader.name();
    let game = VersionId::new(resolve_id(manifest, &game))?;
    let game_dir = game_dir.unwrap_or_else(|| data_dir.join("game"));
    let installer = Installer::new(
        data_dir,
        fetcher,
        Platform::target(),
        DownloadOptions::default(),
    );
    eprintln!("Installing {name} for {game}");
    let terminal = io::stderr().is_terminal();
    let print = progress_printer(terminal);
    let installed = install_loader(
        store,
        &installer,
        manifest,
        loader,
        &game,
        wanted.as_deref(),
        &game_dir,
        move |update| match update {
            Update::Progress(progress) => print(progress),
            Update::Warning(reason) => {
                eprintln!("warning: {:#}", anyhow::Error::new(reason));
            }
            Update::Stage(_) => {}
            Update::Output(line) => eprintln!("{line}"),
        },
    )
    .await;
    end_progress(terminal);
    let installed = installed?;

    // A path is relative to where this was typed.
    let mods = std::path::absolute(&installed.mods_dir)?;
    let out = &mut io::stdout().lock();
    writeln!(out, "Installed:       {}", installed.id)?;
    writeln!(
        out,
        "{:<17}{}",
        format!("{name} Loader:"),
        installed.version
    )?;
    writeln!(out, "Mods folder:     {}", mods.display())?;
    Ok(())
}

/// Whether `command` was about accounts, and so is done.
#[cfg(debug_assertions)]
async fn manage_accounts(
    command: &Command,
    data_dir: &Path,
    fetcher: &HttpFetcher,
) -> Result<bool> {
    let (mut settings, warning) = Settings::load(data_dir);
    let accounts = Accounts::new(data_dir, fetcher.clone());
    match command {
        Command::Accounts => {
            for account in settings.accounts() {
                let mark = if settings.account().as_ref() == Some(&account) {
                    "*"
                } else {
                    " "
                };
                println!("{mark} {} ({})", account.name, account.kind.label());
            }
        }
        Command::Login { .. } => {
            eprint!("Ely.by username or e-mail: ");
            let mut username = String::new();
            io::stdin().read_line(&mut username)?;
            let username = username.trim();
            let password = Zeroizing::new(rpassword::prompt_password("Password: ")?);
            let first = accounts.sign_in(username, password.clone(), None).await;
            let account = match first {
                Err(Error::TwoFactorRequired) => {
                    let code = rpassword::prompt_password("Two factor code: ")?;
                    accounts
                        .sign_in(username, password, Some(code.trim()))
                        .await?
                }
                other => other?,
            };
            eprintln!("Signed in as {}", account.name);
            settings.add(account);
            settings.save(data_dir)?;
        }
        Command::Logout { name } => {
            let account = match name {
                Some(name) => find(&settings, name)?,
                None => {
                    let mut ely = settings.accounts();
                    ely.retain(|account| account.kind == AccountKind::Ely);
                    anyhow::ensure!(
                        ely.len() == 1,
                        "there are {} Ely.by accounts, pass a name (see `accounts`)",
                        ely.len()
                    );
                    ely.remove(0)
                }
            };
            settings.remove_account(&account);
            accounts.remove(&account).await?;
            settings.save(data_dir)?;
            eprintln!("Removed {} ({})", account.name, account.kind.label());
        }
        _ => return Ok(false),
    }
    if let Some(warning) = warning {
        eprintln!("warning: {warning}");
    }
    Ok(true)
}

fn resolve_id<'a>(manifest: &'a VersionManifest, id: &'a str) -> &'a str {
    match id {
        "latest" => &manifest.latest.release,
        other => other,
    }
}

/// Runs the NeoForge installer again if what it built is damaged, or if
/// downloads are forced. Does nothing for other versions.
async fn repair(
    fetcher: HttpFetcher,
    data_dir: &Path,
    store: &MetadataStore,
    manifest: &VersionManifest,
    id: &VersionId,
    force: bool,
) -> Result<()> {
    let options = DownloadOptions {
        force,
        ..DownloadOptions::default()
    };
    let installer = Installer::new(data_dir, fetcher, Platform::target(), options);
    repair_loader(store, &installer, manifest, id, |update| match update {
        Update::Warning(reason) => eprintln!("warning: {:#}", anyhow::Error::new(reason)),
        Update::Output(line) => eprintln!("{line}"),
        Update::Stage(_) | Update::Progress(_) => {}
    })
    .await?;
    Ok(())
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

/// The account called `name`. A real sign-in wins over a stand-in of the same
/// name.
#[cfg(debug_assertions)]
fn find(settings: &Settings, name: &str) -> Result<Account> {
    let mut found = settings.accounts();
    found.retain(|account| account.name.eq_ignore_ascii_case(name));
    found.sort_by_key(|account| account.kind != AccountKind::Ely);
    found
        .into_iter()
        .next()
        .context("no such account, see `accounts`")
}

/// A saved account, or the offline placeholder of a name.
#[cfg(debug_assertions)]
async fn who(args: &LaunchArgs, data_dir: &Path, fetcher: &HttpFetcher) -> Result<Player> {
    let Some(name) = &args.account else {
        let username = args.username.as_deref().context("pass --username")?;
        eprintln!("warning: development build: offline placeholder session, not an account login");
        return Ok(Player {
            session: Session::development(username)?,
            jvm_arguments: Vec::new(),
            notice: None,
        });
    };
    let (mut settings, _) = Settings::load(data_dir);
    let mut account = find(&settings, name)?;
    let player = better_legacy_core::player(data_dir, fetcher.clone(), &account).await?;
    if account.name != player.session.player_name {
        account.name.clone_from(&player.session.player_name);
        settings.add(account);
        settings.save(data_dir)?;
    }
    if let Some(notice) = &player.notice {
        eprintln!("warning: {notice}");
    }
    Ok(player)
}

/// Release builds cannot log in yet, so they can only show the command.
#[cfg(not(debug_assertions))]
async fn who(args: &LaunchArgs, _: &Path, _: &HttpFetcher) -> Result<Player> {
    anyhow::ensure!(
        args.dry_run,
        "account login is not available yet, so this build cannot start the game \
         (--dry-run still works)"
    );
    let username = args.username.as_deref().context("pass --username")?;
    Ok(Player {
        session: Session::preview(username)?,
        jvm_arguments: Vec::new(),
        notice: None,
    })
}

async fn launch(
    fetcher: HttpFetcher,
    data_dir: &Path,
    id: &VersionId,
    info: &VersionInfo,
    player: Player,
    args: LaunchArgs,
) -> Result<()> {
    let platform = Platform::target();
    let options = DownloadOptions::default();
    let installer = Installer::new(data_dir, fetcher, platform.clone(), options);

    eprintln!("Checking game files for {id}");
    let terminal = io::stderr().is_terminal();
    let result = installer
        .install(id, info, progress_printer(terminal))
        .await;
    end_progress(terminal);
    result?;
    let java = install_java(&installer, info).await?;

    let options = LaunchOptions {
        data_dir: data_dir.to_owned(),
        game_dir: args.game_dir.unwrap_or_else(|| data_dir.join("game")),
        java: java.runtime.java,
        memory: args.memory,
        jvm_arguments: player.jvm_arguments,
        window: None,
    };
    // A command that is only shown never holds the token.
    let session = if args.dry_run {
        player.session.redacted()
    } else {
        player.session
    };
    let command = prepare(id, info, &platform, &session, &options)?;
    if args.dry_run {
        print_command(&mut io::stdout().lock(), &command)?;
        return Ok(());
    }

    eprintln!("Starting Minecraft {id}");
    let status = run(&command, &session.access_token, io::stdout(), io::stderr())?;
    anyhow::ensure!(status.success(), "the game exited with {status}");
    eprintln!("The game exited with {status}");
    Ok(())
}

/// One argument per line. Nothing is quoted: it is not meant for a shell.
fn print_command(out: &mut impl Write, command: &LaunchCommand) -> io::Result<()> {
    writeln!(out, "Program:   {}", command.java.display())?;
    writeln!(out, "Directory: {}", command.game_dir.display())?;
    writeln!(out, "Arguments:")?;
    for argument in &command.arguments {
        writeln!(out, "  {argument}")?;
    }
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
