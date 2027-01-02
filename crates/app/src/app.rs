//! The state behind the window and what the buttons do.

use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use better_legacy_core::{
    Account, FabricVersion, GameWindow, HttpFetcher, LocalVersion, LocalVersions, Settings,
    VersionId, VersionManifest,
};
use eframe::egui;
use tokio::sync::oneshot;

use crate::background::Background;
use crate::draft::Draft;
use crate::problem::Problem;
use crate::state::{
    Exit, Jobs, NEW_FABRIC, Notice, Purpose, Screen, Selected, chosen_version, version_list,
};
use crate::worker::{Event, Launch, Request, Worker};
use crate::{screens, theme};

/// Login does not exist yet, and offline accounts are for development only.
pub const CAN_LOG_IN: bool = cfg!(debug_assertions);

/// What is shown on top of everything else.
pub enum Dialog {
    Failed(Problem),
    Crashed(Exit),
    ConfirmDelete(VersionId),
    /// Fabric for this Minecraft version.
    ConfirmDeleteFabric(String),
}

/// The Ely.by sign-in form. The password is wiped when it is dropped.
#[cfg(debug_assertions)]
pub struct ElyForm {
    pub username: String,
    pub password: String,
    pub code: String,
    pub needs_code: bool,
    pub busy: bool,
    pub error: Option<String>,
}

#[cfg(debug_assertions)]
impl Default for ElyForm {
    fn default() -> Self {
        Self {
            username: String::new(),
            // Room enough that typing does not leave copies behind.
            password: String::with_capacity(512),
            code: String::new(),
            needs_code: false,
            busy: false,
            error: None,
        }
    }
}

#[cfg(debug_assertions)]
impl Drop for ElyForm {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.password);
    }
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
    /// The Fabric versions on disk.
    pub fabric: Vec<FabricVersion>,
    /// What Fabric supports, once asked.
    pub fabric_games: Option<std::result::Result<Vec<String>, Problem>>,
    loading_fabric_games: bool,
    pub force_update: bool,
    pub screen: Screen,
    pub draft: Draft,
    pub form_error: Option<&'static str>,
    pub version_row: Option<String>,
    pub account_row: Option<Account>,
    #[cfg(debug_assertions)]
    pub ely_form: Option<ElyForm>,
    /// Said by the last launch, shown while the game runs.
    pub notice: Option<String>,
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
        // The version list offers Fabric for the versions it supports.
        worker.load_fabric_games();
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
            fabric: Vec::new(),
            fabric_games: None,
            loading_fabric_games: true,
            force_update: false,
            screen: Screen::Home,
            draft,
            form_error: None,
            version_row: None,
            account_row: None,
            #[cfg(debug_assertions)]
            ely_form: None,
            notice: None,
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
                Event::Local(local, fabric) => {
                    self.local = local;
                    self.fabric = fabric;
                }
                Event::FabricGames(games) => {
                    self.loading_fabric_games = false;
                    // A list that arrived once is better than a later failure.
                    if games.is_ok() || !matches!(self.fabric_games, Some(Ok(_))) {
                        self.fabric_games = Some(games);
                    }
                }
                Event::FabricInstalled { game, id } => self.fabric_installed(&game, id),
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
                Event::Player { account, notice } => {
                    self.notice = notice;
                    // Ely.by lets players change their name.
                    #[cfg(debug_assertions)]
                    if self
                        .settings
                        .accounts()
                        .iter()
                        .any(|a| a.is_same(&account) && *a != account)
                    {
                        let selected = self.settings.account();
                        self.settings.add(account);
                        if let Some(selected) = selected {
                            self.settings.select_account(&selected);
                        }
                        self.save();
                    }
                    #[cfg(not(debug_assertions))]
                    let _ = account;
                }
                #[cfg(debug_assertions)]
                Event::SignedIn(result) => self.signed_in(result),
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
    pub fn selected_version(&self) -> Option<Selected<'_>> {
        let manifest = self.manifest.as_ref()?;
        let chosen = self.settings.version.as_deref();
        chosen
            .and_then(|id| chosen_version(manifest, &self.fabric, id))
            .or_else(|| {
                manifest
                    .find(&manifest.latest.release)
                    .map(Selected::Vanilla)
            })
    }

    /// The versions to choose from.
    pub fn version_list(&self) -> Vec<Selected<'_>> {
        let Some(manifest) = &self.manifest else {
            return Vec::new();
        };
        let supported = match &self.fabric_games {
            Some(Ok(games)) => games.as_slice(),
            _ => &[],
        };
        let preferences = &self.settings.preferences;
        version_list(manifest, preferences, &self.local, &self.fabric, supported)
    }

    /// Why Fabric is missing from the version list, if that matters: there is no
    /// saved list either, and uninstalled Fabric versions would be listed.
    pub fn fabric_problem(&self) -> Option<&Problem> {
        let preferences = &self.settings.preferences;
        let offered = preferences.modified && !preferences.only_installed;
        match &self.fabric_games {
            Some(Err(problem)) if offered => Some(problem),
            _ => None,
        }
    }

    /// Keeps the choice on Fabric when its loader, and so its ID, changed.
    fn fabric_installed(&mut self, game: &str, id: String) {
        let replaced = |chosen: &str| {
            chosen.strip_prefix(NEW_FABRIC) == Some(game)
                || self
                    .fabric
                    .iter()
                    .any(|old| old.id == chosen && old.game == game && old.id != id)
        };
        if self.settings.version.as_deref().is_some_and(replaced) {
            self.settings.version = Some(id.clone());
            self.save();
        }
        if self.version_row.as_deref().is_some_and(replaced) {
            self.version_row = Some(id);
        }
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
            self.ely_form = None;
        }
        self.screen = screen;
        if screen == Screen::Versions && !matches!(self.fabric_games, Some(Ok(_))) {
            self.load_fabric_games();
        }
    }

    fn load_fabric_games(&mut self) {
        if !self.loading_fabric_games {
            self.loading_fabric_games = true;
            if !matches!(self.fabric_games, Some(Ok(_))) {
                self.fabric_games = None;
            }
            self.worker.load_fabric_games();
        }
    }

    /// Installs `id`, and then starts it if the purpose is to play. With `force`,
    /// every file is downloaded again.
    pub fn start(&mut self, purpose: Purpose, id: &str, force: bool) {
        if let Some(game) = id.strip_prefix(NEW_FABRIC) {
            return self.start_fabric(purpose, game, force);
        }
        let fabric = self.fabric.iter().find(|version| version.id == id);
        let name = match fabric {
            Some(version) => format!("{} with Fabric", version.game),
            None => id.to_owned(),
        };
        self.start_job(purpose, id, name, None, force);
    }

    /// Installs Fabric for the Minecraft version `game`, or updates its loader.
    pub fn install_fabric(&mut self, game: &str) {
        self.start_fabric(Purpose::Install, game, false);
    }

    /// Installs Fabric, and then starts it if the purpose is to play.
    fn start_fabric(&mut self, purpose: Purpose, game: &str, force: bool) {
        let game_dir = self.settings.game_dir(&self.data_dir);
        let name = format!("{game} with Fabric");
        self.start_job(purpose, game, name, Some(game_dir), force);
    }

    fn start_job(
        &mut self,
        purpose: Purpose,
        id: &str,
        name: String,
        fabric: Option<PathBuf>,
        force: bool,
    ) {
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
                let Some(account) = self.settings.account() else {
                    return;
                };
                let preferences = &self.settings.preferences;
                Some(Launch {
                    account,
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
        self.notice = None;
        let Some(job) = self.jobs.begin(purpose, &name) else {
            return;
        };
        let request = Request {
            manifest,
            id: version,
            name,
            fabric,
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

    pub fn delete_fabric(&mut self, game: String) {
        if !self.idle() {
            return;
        }
        self.deleting = true;
        let game_dir = self.settings.game_dir(&self.data_dir);
        self.worker.delete_fabric(game, game_dir);
    }

    pub fn refresh(&mut self) {
        if !self.checking {
            self.checking = true;
            self.worker.load_manifest(false);
            self.worker.scan();
            self.load_fabric_games();
        }
    }

    #[cfg(debug_assertions)]
    fn signed_in(&mut self, result: Result<Account, crate::worker::SignInError>) {
        match result {
            // Added even if the form was left: the token is saved already.
            Ok(account) => {
                self.settings.add(account.clone());
                self.account_row = Some(account);
                self.save();
                if self.ely_form.is_some() {
                    self.show(Screen::Accounts);
                }
            }
            Err(error) => {
                if let Some(form) = &mut self.ely_form {
                    form.busy = false;
                    // The password stays for the one retry that adds the code.
                    if error.two_factor && !form.needs_code {
                        form.needs_code = true;
                    } else {
                        zeroize::Zeroize::zeroize(&mut form.password);
                    }
                    form.code.clear();
                    form.error = Some(error.message);
                }
            }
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
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive();
        // The undo history of the password field holds copies of what was
        // typed, so it goes when the field is wiped or closed.
        #[cfg(debug_assertions)]
        if (self.ely_form.as_ref()).is_none_or(|form| form.password.is_empty()) {
            let id = egui::Id::unique(screens::PASSWORD_ID);
            ctx.data_mut(|data| data.remove::<egui::text_edit::TextEditState>(id));
        }
        #[cfg(not(debug_assertions))]
        let _ = ctx;
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        screens::draw(self, ui, frame);
    }
}
