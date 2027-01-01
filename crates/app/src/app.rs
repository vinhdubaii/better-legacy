//! The state behind the window and what the buttons do.

use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use better_legacy_core::{
    GameWindow, HttpFetcher, LocalVersion, LocalVersions, ManifestVersion, Settings, VersionId,
    VersionManifest,
};
use eframe::egui;
use tokio::sync::oneshot;

use crate::background::Background;
use crate::draft::Draft;
use crate::problem::Problem;
use crate::state::{Exit, Jobs, Notice, Purpose, Screen};
use crate::worker::{Event, Launch, Request, Worker};
use crate::{screens, theme};

/// Login does not exist yet, and offline accounts are for development only.
pub const CAN_LOG_IN: bool = cfg!(debug_assertions);

/// What is shown on top of everything else.
pub enum Dialog {
    Failed(Problem),
    Crashed(Exit),
    ConfirmDelete(VersionId),
}

/// The form for adding an offline account.
#[cfg(debug_assertions)]
#[derive(Default)]
pub struct NewAccount {
    pub name: String,
    pub error: Option<String>,
}

pub struct App {
    pub data_dir: PathBuf,
    pub settings: Settings,
    pub worker: Worker,
    events: Receiver<Event>,
    pub jobs: Jobs,
    cancel: Option<oneshot::Sender<()>>,
    pub manifest: Option<Arc<VersionManifest>>,
    /// The version list is being fetched.
    pub checking: bool,
    /// Why the list is missing or may be out of date.
    pub list_problem: Option<Problem>,
    pub local: LocalVersions,
    pub force_update: bool,
    pub screen: Screen,
    pub draft: Draft,
    pub form_error: Option<&'static str>,
    pub version_row: Option<String>,
    pub account_row: Option<String>,
    #[cfg(debug_assertions)]
    pub new_account: Option<NewAccount>,
    pub dialog: Option<Dialog>,
    /// Trouble with the settings file, found at start.
    pub warning: Option<String>,
    pub deleting: bool,
    pub picking_folder: bool,
    pub background: Background,
}

impl App {
    pub fn new(
        context: &eframe::CreationContext<'_>,
        data_dir: PathBuf,
        fetcher: HttpFetcher,
    ) -> Result<Self, Box<dyn Error + Send + Sync>> {
        theme::install(&context.egui_ctx);
        let (settings, warning) = Settings::load(&data_dir);
        let (worker, events) = Worker::new(data_dir.clone(), fetcher, context.egui_ctx.clone())?;
        worker.scan();
        worker.load_manifest(true);
        let draft = Draft::new(&settings.preferences, &data_dir.join("game"));
        Ok(Self {
            data_dir,
            settings,
            worker,
            events,
            jobs: Jobs::default(),
            cancel: None,
            manifest: None,
            checking: true,
            list_problem: None,
            local: LocalVersions::new(),
            force_update: false,
            screen: Screen::Home,
            draft,
            form_error: None,
            version_row: None,
            account_row: None,
            #[cfg(debug_assertions)]
            new_account: None,
            dialog: None,
            warning,
            deleting: false,
            picking_folder: false,
            background: Background::new(&context.egui_ctx),
        })
    }

    fn receive(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Manifest {
                    manifest,
                    stale,
                    checking,
                } => {
                    self.manifest = Some(manifest);
                    self.list_problem = stale;
                    self.checking = checking;
                }
                Event::ManifestFailed(problem) => {
                    self.checking = false;
                    // With nothing to show, this is worth interrupting for.
                    if self.manifest.is_none() {
                        self.dialog = Some(Dialog::Failed(problem.clone()));
                    }
                    self.list_problem = Some(problem);
                }
                Event::Local(local) => self.local = local,
                Event::Job(job, event) => {
                    match self.jobs.apply(job, event) {
                        Some(Notice::Failed(problem)) => {
                            self.dialog = Some(Dialog::Failed(problem));
                        }
                        Some(Notice::Crashed(exit)) => self.dialog = Some(Dialog::Crashed(exit)),
                        None => {}
                    }
                    if self.jobs.is_idle() {
                        self.cancel = None;
                    }
                }
                Event::Deleted(problem) => {
                    self.deleting = false;
                    if let Some(problem) = problem {
                        self.dialog = Some(Dialog::Failed(problem));
                    }
                }
                Event::FolderPicked(folder) => {
                    self.picking_folder = false;
                    if let Some(folder) = folder {
                        self.draft.game_dir = folder.display().to_string();
                    }
                }
                Event::SaveFailed(problem) => self.dialog = Some(Dialog::Failed(problem)),
            }
        }
    }

    /// Nothing is changing files on disk.
    pub fn idle(&self) -> bool {
        self.jobs.is_idle() && !self.deleting
    }

    pub fn default_game_dir(&self) -> PathBuf {
        self.data_dir.join("game")
    }

    /// The chosen version, or the latest release if there is none or it is gone.
    pub fn selected_version(&self) -> Option<&ManifestVersion> {
        let manifest = self.manifest.as_ref()?;
        let chosen = self.settings.version.as_deref();
        chosen
            .and_then(|id| manifest.find(id))
            .or_else(|| manifest.find(&manifest.latest.release))
    }

    pub fn installed(&self, id: &str) -> bool {
        self.local.get(id) == Some(&LocalVersion::Installed)
    }

    pub fn save(&self) {
        self.worker.save(&self.settings);
    }

    pub fn show(&mut self, screen: Screen) {
        if screen == Screen::Preferences {
            self.draft = Draft::new(&self.settings.preferences, &self.default_game_dir());
            self.form_error = None;
        }
        #[cfg(debug_assertions)]
        {
            self.new_account = None;
        }
        self.screen = screen;
    }

    /// Installs `id`, and then starts it if the purpose is to play. With `force`,
    /// every file is downloaded again.
    pub fn start(&mut self, purpose: Purpose, id: &str, force: bool) {
        let Some(manifest) = self.manifest.clone() else {
            return;
        };
        let version = match VersionId::new(id) {
            Ok(version) => version,
            Err(error) => return self.fail("Could not use this version", &error),
        };
        let launch = match purpose {
            Purpose::Install => None,
            Purpose::Play => {
                let session = match self.settings.session() {
                    Ok(Some(session)) => session,
                    Ok(None) => return,
                    Err(error) => return self.fail("Could not use this account", &error),
                };
                let preferences = &self.settings.preferences;
                Some(Launch {
                    session,
                    game_dir: self.settings.game_dir(&self.data_dir),
                    memory: preferences.memory,
                    window: GameWindow {
                        width: preferences.width,
                        height: preferences.height,
                        fullscreen: preferences.fullscreen,
                    },
                })
            }
        };
        let Some(job) = self.jobs.begin(purpose, id) else {
            return;
        };
        let request = Request {
            manifest,
            id: version,
            force,
            launch,
        };
        self.cancel = Some(self.worker.start_job(job, request));
    }

    pub fn cancel(&mut self) {
        if self.jobs.cancel()
            && let Some(cancel) = self.cancel.take()
        {
            // Fails only if the job has just finished.
            let _ = cancel.send(());
        }
    }

    fn fail(&mut self, title: &str, error: &better_legacy_core::Error) {
        self.dialog = Some(Dialog::Failed(Problem::new(title, error)));
    }

    pub fn delete(&mut self, id: VersionId) {
        if !self.idle() {
            return;
        }
        self.deleting = true;
        let game_dir = self.settings.game_dir(&self.data_dir);
        self.worker.delete(id, game_dir);
    }

    pub fn refresh(&mut self) {
        if !self.checking {
            self.checking = true;
            self.worker.load_manifest(false);
            self.worker.scan();
        }
    }

    pub fn save_preferences(&mut self) {
        match self.draft.preferences(&self.default_game_dir()) {
            Ok(preferences) => {
                self.settings.preferences = preferences;
                self.save();
                self.show(Screen::Home);
            }
            Err(problem) => self.form_error = Some(problem),
        }
    }

    /// Asks for the game folder with the system's dialog.
    pub fn browse(&mut self, frame: &eframe::Frame) {
        self.picking_folder = true;
        let dialog = rfd::AsyncFileDialog::new()
            .set_title("Choose the game folder")
            .set_directory(&self.draft.game_dir)
            .set_parent(frame);
        self.worker.pick_folder(dialog.pick_folder());
    }

    pub fn open_folder(&mut self, folder: &Path) {
        if let Err(source) = open_folder(folder) {
            let error = better_legacy_core::Error::Io {
                path: folder.to_owned(),
                source,
            };
            self.fail("Could not open the folder", &error);
        }
    }
}

/// Shows `folder` in the file manager, creating it first.
fn open_folder(folder: &Path) -> io::Result<()> {
    std::fs::create_dir_all(folder)?;
    // Explorer needs backslashes, which this gives on Windows.
    let folder = std::path::absolute(folder)?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // Quoted even without spaces, because Explorer splits at commas.
        // A Windows path cannot contain a quote.
        Command::new("explorer")
            .raw_arg(format!("\"{}\"", folder.display()))
            .spawn()?;
    }
    #[cfg(not(windows))]
    Command::new("xdg-open").arg(folder).spawn()?;
    Ok(())
}

impl eframe::App for App {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive();
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        screens::draw(self, ui, frame);
    }
}
