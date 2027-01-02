//! Everything that may block, done away from the UI thread. Results come back
//! as [`Event`]s, and each one wakes the window.

use std::future::Future;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use better_legacy_core::{
    Account, DownloadOptions, GameLog, GameWindow, HttpFetcher, Installer, LaunchCommand,
    LaunchOptions, Loader, LocalVersions, MetadataStore, ModdedVersion, Platform, Result, Settings,
    Stage, Update, VersionId, VersionManifest, delete_loader, delete_version, install_loader,
    install_version, local_versions, modded_versions, player, prepare, start,
};
use eframe::egui;
use tokio::runtime::Runtime;
use tokio::sync::oneshot;

use crate::problem::Problem;
use crate::state::{Exit, JobEvent};

/// How often progress is passed on. Downloads report far more often.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
/// Lines of game output kept in memory, and shown after a crash.
const LOG_LINES: usize = 500;
const CRASH_LINES: usize = 60;

pub enum Event {
    Manifest {
        manifest: Arc<VersionManifest>,
        /// Set if this is a saved copy because the network failed.
        stale: Option<Problem>,
        /// A newer one is still being fetched.
        checking: bool,
    },
    ManifestFailed(Problem),
    /// What is on disk.
    Local(LocalVersions, Vec<ModdedVersion>),
    /// The Minecraft versions a loader supports, or why they are not known.
    LoaderGames(Loader, std::result::Result<Vec<String>, Problem>),
    /// The Minecraft versions NeoForge has only betas for.
    BetaGames(Vec<String>),
    /// A loader was installed or updated for the Minecraft version `game`.
    LoaderInstalled {
        loader: Loader,
        game: String,
        id: String,
    },
    Job(u64, JobEvent),
    Deleted(Option<Problem>),
    FolderPicked(Option<PathBuf>),
    SaveFailed(Problem),
    /// The account of a launch was checked.
    Player {
        account: Account,
        notice: Option<String>,
    },
    #[cfg(debug_assertions)]
    SignedIn(std::result::Result<Account, SignInError>),
}

#[cfg(debug_assertions)]
pub struct SignInError {
    pub two_factor: bool,
    pub message: String,
}

/// Sends events to the window and wakes it.
#[derive(Clone)]
struct Outbox {
    events: Sender<Event>,
    window: egui::Context,
}

impl Outbox {
    fn send(&self, event: Event) {
        // Fails only while the launcher is closing.
        let _ = self.events.send(event);
        self.window.request_repaint();
    }
}

/// A version to get ready, and how to start it afterwards.
pub struct Request {
    pub manifest: Arc<VersionManifest>,
    pub id: VersionId,
    /// What the user is told is being worked on, after "Minecraft".
    pub name: String,
    /// Set to install a loader for the Minecraft version `id` first, with this
    /// game folder.
    pub loader: Option<(Loader, PathBuf)>,
    pub force: bool,
    /// `None` only installs.
    pub launch: Option<Launch>,
}

pub struct Launch {
    pub account: Account,
    pub game_dir: PathBuf,
    pub memory: Option<u32>,
    pub window: GameWindow,
}

pub struct Worker {
    /// Taken only on drop.
    runtime: Option<Runtime>,
    outbox: Outbox,
    data_dir: PathBuf,
    fetcher: HttpFetcher,
    saver: Saver,
}

impl Worker {
    pub fn new(
        data_dir: PathBuf,
        fetcher: HttpFetcher,
        window: egui::Context,
    ) -> std::io::Result<(Self, Receiver<Event>)> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let (events, received) = mpsc::channel();
        let outbox = Outbox { events, window };
        let worker = Self {
            runtime: Some(runtime),
            saver: Saver::new(data_dir.clone(), outbox.clone()),
            outbox,
            data_dir,
            fetcher,
        };
        Ok((worker, received))
    }

    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        if let Some(runtime) = &self.runtime {
            runtime.spawn(task);
        }
    }

    /// Fetches the version list. With `cached_first`, the saved copy is shown
    /// while the network is asked.
    pub fn load_manifest(&self, cached_first: bool) {
        let store = MetadataStore::new(&self.data_dir, self.fetcher.clone());
        let outbox = self.outbox.clone();
        self.spawn(async move {
            if cached_first && let Some(manifest) = store.cached_manifest() {
                outbox.send(Event::Manifest {
                    manifest: Arc::new(manifest),
                    stale: None,
                    checking: true,
                });
            }
            let title = "Could not get the version list";
            match store.manifest().await {
                Ok(fetched) => outbox.send(Event::Manifest {
                    manifest: Arc::new(fetched.manifest),
                    stale: fetched
                        .stale_reason
                        .map(|reason| Problem::new(title, &reason)),
                    checking: false,
                }),
                Err(error) => outbox.send(Event::ManifestFailed(Problem::new(title, &error))),
            }
        });
    }

    /// Asks which Minecraft versions `loader` supports.
    pub fn load_loader_games(&self, loader: Loader) {
        let store = MetadataStore::new(&self.data_dir, self.fetcher.clone());
        let outbox = self.outbox.clone();
        self.spawn(async move {
            // The saved list keeps the loader listed while the network is asked.
            if let Some(games) = store.cached_loader_games(loader) {
                outbox.send(Event::LoaderGames(loader, Ok(games)));
            }
            let games = store.loader_games(loader).await.map_err(|error| {
                let title = format!("Could not get the versions {} supports", loader.name());
                Problem::new(title, &error)
            });
            if loader == Loader::NeoForge {
                outbox.send(Event::BetaGames(store.cached_neoforge_beta_games()));
            }
            outbox.send(Event::LoaderGames(loader, games));
        });
    }

    /// Looks for installed versions.
    pub fn scan(&self) {
        let (data_dir, outbox) = (self.data_dir.clone(), self.outbox.clone());
        self.spawn(async move { scan(data_dir, &outbox).await });
    }

    /// Starts job number `job`. Sending on the returned channel cancels it,
    /// as long as the game has not started.
    pub fn start_job(&self, job: u64, request: Request) -> oneshot::Sender<()> {
        let (cancel, cancelled) = oneshot::channel();
        let data_dir = self.data_dir.clone();
        let fetcher = self.fetcher.clone();
        let outbox = self.outbox.clone();
        self.spawn(async move {
            let name = &request.name;
            let title = match (&request.loader, &request.launch) {
                (_, Some(_)) => format!("Could not start Minecraft {name}"),
                (Some((loader, _)), None) => format!(
                    "Could not install {} for Minecraft {}",
                    loader.name(),
                    request.id
                ),
                (None, None) => format!("Could not install Minecraft {name}"),
            };
            let report = {
                let outbox = outbox.clone();
                move |event| outbox.send(Event::Job(job, event))
            };
            let ready = tokio::select! {
                // A cancel wins over a job that is done at the same moment.
                biased;
                Ok(()) = cancelled => None,
                ready = get_ready(job, data_dir.clone(), fetcher, request, outbox.clone()) => {
                    Some(ready)
                }
            };
            match ready {
                None => report(JobEvent::Cancelled),
                Some(Err(error)) => report(JobEvent::Failed(Problem::new(title, &error))),
                Some(Ok(None)) => report(JobEvent::Installed),
                Some(Ok(Some((command, secret)))) => {
                    run_game(job, &data_dir, &command, &secret, &title, &outbox);
                }
            }
            scan(data_dir, &outbox).await;
        });
        cancel
    }

    pub fn delete(&self, id: VersionId, game_dir: PathBuf) {
        let title = format!("Could not delete Minecraft {id}");
        self.remove(title, move |data_dir| {
            delete_version(data_dir, &id, &game_dir)
        });
    }

    /// Deletes a loader for the Minecraft version `game`.
    pub fn delete_loader(&self, loader: Loader, game: String, game_dir: PathBuf) {
        let title = format!("Could not delete {} {game}", loader.name());
        self.remove(title, move |data_dir| {
            delete_loader(data_dir, loader, &game, &game_dir)
        });
    }

    fn remove(
        &self,
        title: String,
        delete: impl FnOnce(&std::path::Path) -> Result<()> + Send + 'static,
    ) {
        let (data_dir, outbox) = (self.data_dir.clone(), self.outbox.clone());
        self.spawn(async move {
            let dir = data_dir.clone();
            let result = blocking(move || delete(&dir)).await;
            scan(data_dir, &outbox).await;
            let problem = result.err().map(|error| Problem::new(title, &error));
            outbox.send(Event::Deleted(problem));
        });
    }

    /// `dialog` must have been created on the UI thread.
    pub fn pick_folder(
        &self,
        dialog: impl Future<Output = Option<rfd::FileHandle>> + Send + 'static,
    ) {
        let outbox = self.outbox.clone();
        self.spawn(async move {
            let folder = dialog.await.map(|folder| folder.path().to_owned());
            outbox.send(Event::FolderPicked(folder));
        });
    }

    #[cfg(debug_assertions)]
    pub fn sign_in(
        &self,
        username: String,
        password: zeroize::Zeroizing<String>,
        code: Option<String>,
    ) {
        let accounts = better_legacy_core::Accounts::new(&self.data_dir, self.fetcher.clone());
        let outbox = self.outbox.clone();
        self.spawn(async move {
            let result = accounts.sign_in(&username, password, code.as_deref()).await;
            let result = result.map_err(|error| {
                use better_legacy_core::Error;
                let two_factor = matches!(error, Error::TwoFactorRequired);
                let message = if two_factor {
                    "Enter the two factor code of this account.".to_owned()
                } else if code.is_some() && matches!(error, Error::ElyRefused(_)) {
                    // A wrong code is answered like a wrong password.
                    let message = Problem::new("", &error).message;
                    format!("{message} Check the two factor code too.")
                } else {
                    Problem::new("", &error).message
                };
                SignInError {
                    two_factor,
                    message,
                }
            });
            outbox.send(Event::SignedIn(result));
        });
    }

    /// Deletes the saved sign-in of a removed account.
    #[cfg(debug_assertions)]
    pub fn sign_out(&self, account: Account) {
        let accounts = better_legacy_core::Accounts::new(&self.data_dir, self.fetcher.clone());
        let outbox = self.outbox.clone();
        self.spawn(async move {
            if let Err(error) = accounts.remove(&account).await {
                let problem = Problem::new("Could not delete the saved sign-in", &error);
                outbox.send(Event::SaveFailed(problem));
            }
        });
    }

    pub fn save(&self, settings: &Settings) {
        self.saver.save(settings.clone());
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Cancels downloads, which removes their temporary files.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(2));
        }
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let result = tokio::task::spawn_blocking(work).await;
    result.unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))
}

async fn scan(data_dir: PathBuf, outbox: &Outbox) {
    let (local, modded) =
        blocking(move || (local_versions(&data_dir), modded_versions(&data_dir))).await;
    outbox.send(Event::Local(local, modded));
}

/// Downloads what is missing and, for a launch, builds the command and returns
/// it with the token to hide. Dropping this cancels it.
async fn get_ready(
    job: u64,
    data_dir: PathBuf,
    fetcher: HttpFetcher,
    request: Request,
    outbox: Outbox,
) -> Result<Option<(LaunchCommand, String)>> {
    // Before any download, so that having to sign in again is said at once.
    let player = match &request.launch {
        Some(launch) => {
            outbox.send(Event::Job(job, JobEvent::Stage(Stage::Account)));
            let player = player(&data_dir, fetcher.clone(), &launch.account).await?;
            let mut account = launch.account.clone();
            account.name.clone_from(&player.session.player_name);
            outbox.send(Event::Player {
                account,
                notice: player.notice.clone(),
            });
            Some(player)
        }
        None => None,
    };
    let store = MetadataStore::new(&data_dir, fetcher.clone());
    let options = DownloadOptions {
        force: request.force,
        ..DownloadOptions::default()
    };
    let platform = Platform::target();
    let mut installer = Installer::new(&data_dir, fetcher.clone(), platform.clone(), options);

    let report = {
        let outbox = outbox.clone();
        move |event| outbox.send(Event::Job(job, event))
    };
    let updates = || {
        let report = report.clone();
        let last = Mutex::new(None::<Instant>);
        let last_line = Mutex::new(None::<Instant>);
        move |update| match update {
            Update::Stage(stage) => report(JobEvent::Stage(stage)),
            Update::Progress(progress) => {
                let mut last = last.lock().unwrap_or_else(PoisonError::into_inner);
                let done = progress.files_done == progress.files_total;
                if done || last.is_none_or(|last| last.elapsed() >= PROGRESS_INTERVAL) {
                    *last = Some(Instant::now());
                    report(JobEvent::Progress(progress));
                }
            }
            // Nothing for the user to do: the cached Java runtime is used, or an
            // older loader could not be removed and is ignored.
            Update::Warning(_) => {}
            // All of it is in the installer's log; only the newest line shows.
            Update::Output(line) => {
                let mut last = last_line.lock().unwrap_or_else(PoisonError::into_inner);
                if last.is_none_or(|last| last.elapsed() >= PROGRESS_INTERVAL) {
                    *last = Some(Instant::now());
                    report(JobEvent::Output(line));
                }
            }
        }
    };
    let mut id = request.id;
    if let Some((loader, game_dir)) = &request.loader {
        let installed = install_loader(
            &store,
            &installer,
            &request.manifest,
            *loader,
            &id,
            None,
            game_dir,
            updates(),
        )
        .await?;
        outbox.send(Event::LoaderInstalled {
            loader: *loader,
            game: id.to_string(),
            id: installed.id.to_string(),
        });
        if request.launch.is_none() {
            return Ok(None);
        }
        // So that the window lists it while the game is being started.
        scan(data_dir.clone(), &outbox).await;
        id = installed.id;
        // Every file is fresh: a forced update must not fetch them twice.
        installer = Installer::new(
            &data_dir,
            fetcher,
            platform.clone(),
            DownloadOptions::default(),
        );
    }
    let ready = install_version(&store, &installer, &request.manifest, &id, updates()).await?;

    let (Some(launch), Some(player)) = (request.launch, player) else {
        return Ok(None);
    };
    report(JobEvent::Stage(Stage::Starting));
    let options = LaunchOptions {
        data_dir,
        game_dir: launch.game_dir,
        java: ready.java.javaw,
        memory: launch.memory,
        jvm_arguments: player.jvm_arguments,
        window: Some(launch.window),
    };
    blocking(move || {
        let command = prepare(&id, &ready.info, &platform, &player.session, &options)?;
        Ok(Some((command, player.session.access_token)))
    })
    .await
}

/// Starts the game and follows it on a thread of its own, so that closing the
/// launcher does not wait for the game.
fn run_game(
    job: u64,
    data_dir: &std::path::Path,
    command: &LaunchCommand,
    secret: &str,
    title: &str,
    outbox: &Outbox,
) {
    let game = match start(command, secret) {
        Ok(game) => game,
        Err(error) => {
            let problem = Problem::new(title, &error);
            outbox.send(Event::Job(job, JobEvent::Failed(problem)));
            return;
        }
    };
    outbox.send(Event::Job(job, JobEvent::Started));

    let path = data_dir.join("logs").join("game.log");
    let (outbox, title) = (outbox.clone(), title.to_owned());
    thread::spawn(move || {
        let log = Mutex::new(GameLog::create(path, LOG_LINES));
        let lock = || log.lock().unwrap_or_else(PoisonError::into_inner);
        let status = game.wait(|stream, line| lock().push(stream, line));
        let mut log = lock();
        log.finish();
        let event = match status {
            Ok(status) => JobEvent::Exited(Exit {
                success: status.success(),
                status: status.to_string(),
                tail: log.tail(CRASH_LINES),
                log: log.path().to_owned(),
            }),
            Err(error) => JobEvent::Failed(Problem::new(title, &error)),
        };
        outbox.send(Event::Job(job, event));
    });
}

/// Writes the settings on one thread, so they are saved in order.
struct Saver {
    changes: Option<Sender<Settings>>,
    thread: Option<JoinHandle<()>>,
}

impl Saver {
    fn new(data_dir: PathBuf, outbox: Outbox) -> Self {
        let (changes, received) = mpsc::channel::<Settings>();
        let thread = thread::spawn(move || {
            while let Ok(mut settings) = received.recv() {
                // Only the newest matters.
                while let Ok(newer) = received.try_recv() {
                    settings = newer;
                }
                if let Err(error) = settings.save(&data_dir) {
                    let problem = Problem::new("Could not save the settings", &error);
                    outbox.send(Event::SaveFailed(problem));
                }
            }
        });
        Self {
            changes: Some(changes),
            thread: Some(thread),
        }
    }

    fn save(&self, settings: Settings) {
        if let Some(changes) = &self.changes {
            let _ = changes.send(settings);
        }
    }
}

/// Finishes the pending save before the launcher exits.
impl Drop for Saver {
    fn drop(&mut self) {
        drop(self.changes.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
