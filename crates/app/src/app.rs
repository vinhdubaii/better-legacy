//! The state behind the window and what the buttons do.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use better_legacy_core::{
    Account, GameWindow, HttpFetcher, Loader, LocalVersion, LocalVersions, ModdedVersion, Settings,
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
    /// A mod loader for this Minecraft version.
    ConfirmDeleteLoader(Loader, String),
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
    /// The mod loader versions on disk.
    pub modded: Vec<ModdedVersion>,
    /// What each loader supports, once asked.
    pub loader_games: BTreeMap<Loader, std::result::Result<Vec<String>, Problem>>,
    loading_games: BTreeSet<Loader>,
    /// The Minecraft versions NeoForge has only betas for.
    pub beta_games: Vec<String>,
    /// The loader that Manage versions would install.
    pub loader_choice: Loader,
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
        for loader in Loader::ALL {
            worker.load_loader_games(loader);
        }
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
            modded: Vec::new(),
            loader_games: BTreeMap::new(),
            loading_games: BTreeSet::from(Loader::ALL),
            beta_games: Vec::new(),
            loader_choice: Loader::Fabric,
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
                Event::Local(local, modded) => {
                    self.local = local;
                    self.modded = modded;
                }
                Event::LoaderGames(loader, games) => {
                    self.loading_games.remove(&loader);
                    // A list that arrived once is better than a later failure.
                    if games.is_ok() || !matches!(self.loader_games.get(&loader), Some(Ok(_))) {
                        self.loader_games.insert(loader, games);
                    }
                }
                Event::BetaGames(games) => self.beta_games = games,
                Event::LoaderInstalled { loader, game, id } => {
                    self.loader_installed(loader, &game, id);
                }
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
            .and_then(|id| chosen_version(manifest, &self.modded, id))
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
        let supported = match self.loader_games.get(&Loader::Fabric) {
            Some(Ok(games)) => games.as_slice(),
            _ => &[],
        };
        let preferences = &self.settings.preferences;
        version_list(manifest, preferences, &self.local, &self.modded, supported)
    }

    /// Why Fabric is missing from the version list, if that matters: there is no
    /// saved list either, and uninstalled Fabric versions would be listed.
    pub fn fabric_problem(&self) -> Option<&Problem> {
        let preferences = &self.settings.preferences;
        let offered = preferences.modified && !preferences.only_installed;
        match self.loader_games.get(&Loader::Fabric) {
            Some(Err(problem)) if offered => Some(problem),
            _ => None,
        }
    }

    /// Keeps the choice on the loader when its version, and so its ID, changed.
    fn loader_installed(&mut self, loader: Loader, game: &str, id: String) {
        let replaced = |chosen: &str| {
            (loader == Loader::Fabric && chosen.strip_prefix(NEW_FABRIC) == Some(game))
                || self.modded.iter().any(|old| {
                    old.id == chosen && old.loader == loader && old.game == game && old.id != id
                })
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
        if screen == Screen::Versions {
            self.load_loader_games();
        }
    }

    /// Asks again for the lists that did not arrive.
    fn load_loader_games(&mut self) {
        for loader in Loader::ALL {
            if !matches!(self.loader_games.get(&loader), Some(Ok(_)))
                && self.loading_games.insert(loader)
            {
                self.loader_games.remove(&loader);
                self.worker.load_loader_games(loader);
            }
        }
    }

    /// Installs `id`, and then starts it if the purpose is to play. With `force`,
    /// every file is downloaded again.
    pub fn start(&mut self, purpose: Purpose, id: &str, force: bool) {
        if let Some(game) = id.strip_prefix(NEW_FABRIC) {
            return self.start_loader(purpose, Loader::Fabric, game, force);
        }
        let modded = self.modded.iter().find(|version| version.id == id);
        let name = match modded {
            Some(version) => format!("{} with {}", version.game, version.loader.name()),
            None => id.to_owned(),
        };
        self.start_job(purpose, id, name, None, force);
    }

    /// Installs `loader` for the Minecraft version `game`, or updates it.
    pub fn install_loader(&mut self, loader: Loader, game: &str) {
        self.start_loader(Purpose::Install, loader, game, false);
    }

    /// Installs a loader, and then starts it if the purpose is to play.
    fn start_loader(&mut self, purpose: Purpose, loader: Loader, game: &str, force: bool) {
        let game_dir = self.settings.game_dir(&self.data_dir);
        let name = format!("{game} with {}", loader.name());
        self.start_job(purpose, game, name, Some((loader, game_dir)), force);
    }

    fn start_job(
        &mut self,
        purpose: Purpose,
        id: &str,
        name: String,
        loader: Option<(Loader, PathBuf)>,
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
            loader,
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

    pub fn delete_loader(&mut self, loader: Loader, game: String) {
        if !self.idle() {
            return;
        }
        self.deleting = true;
        let game_dir = self.settings.game_dir(&self.data_dir);
        self.worker.delete_loader(loader, game, game_dir);
    }

    pub fn refresh(&mut self) {
        if !self.checking {
            self.checking = true;
            self.worker.load_manifest(false);
            self.worker.scan();
            self.load_loader_games();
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
