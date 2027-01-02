//! What the launcher is doing, separate from how it is drawn.

use std::collections::HashSet;
use std::path::PathBuf;

use better_legacy_core::{
    Loader, LocalVersions, ManifestVersion, ModdedVersion, Preferences, Progress, Stage,
    VersionManifest, VersionType, current_modded, neoforge_game, visible_versions,
};

use crate::problem::Problem;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Screen {
    #[default]
    Home,
    /// Beside the main panel.
    Preferences,
    Versions,
    /// The account list with help beside it.
    Accounts,
    /// The account list with the ways to add one beside it.
    AddAccount,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Play,
    Install,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum Activity {
    #[default]
    Idle,
    /// Getting a version ready.
    Working {
        job: u64,
        purpose: Purpose,
        version: String,
        stage: Stage,
        progress: Progress,
        /// The newest line of a mod loader installer.
        output: String,
        /// Cancel was pressed and the job has not answered yet.
        cancelling: bool,
    },
    /// The game is running.
    Running { job: u64, version: String },
}

/// News from a job.
#[derive(Debug)]
pub enum JobEvent {
    Stage(Stage),
    Progress(Progress),
    /// A line a mod loader installer printed.
    Output(String),
    /// The end of an install without a launch.
    Installed,
    Cancelled,
    Failed(Problem),
    /// The game process is running.
    Started,
    Exited(Exit),
}

/// How a run of the game ended.
#[derive(Debug, Clone)]
pub struct Exit {
    pub success: bool,
    /// Such as "exit code: 1".
    pub status: String,
    /// The last lines the game printed.
    pub tail: Vec<String>,
    pub log: PathBuf,
}

/// Something the user has to be told about.
#[derive(Debug)]
pub enum Notice {
    Failed(Problem),
    Crashed(Exit),
}

/// Runs one job at a time.
#[derive(Debug, Default)]
pub struct Jobs {
    activity: Activity,
    last: u64,
}

impl Jobs {
    pub fn activity(&self) -> &Activity {
        &self.activity
    }

    pub fn is_idle(&self) -> bool {
        self.activity == Activity::Idle
    }

    /// The number of the new job, or `None` while another one is busy.
    pub fn begin(&mut self, purpose: Purpose, version: &str) -> Option<u64> {
        if !self.is_idle() {
            return None;
        }
        self.last += 1;
        self.activity = Activity::Working {
            job: self.last,
            purpose,
            version: version.to_owned(),
            stage: Stage::Metadata,
            progress: Progress::default(),
            output: String::new(),
            cancelling: false,
        };
        Some(self.last)
    }

    /// Whether there was something to cancel. The job stays busy until it
    /// answers, because the game may have started in the meantime.
    pub fn cancel(&mut self) -> bool {
        match &mut self.activity {
            Activity::Working { cancelling, .. } if !*cancelling => {
                *cancelling = true;
                true
            }
            _ => false,
        }
    }

    /// Takes in news of `job`. News of any other job is out of date.
    pub fn apply(&mut self, job: u64, event: JobEvent) -> Option<Notice> {
        match (&mut self.activity, event) {
            (
                Activity::Working {
                    job: current,
                    stage,
                    progress,
                    output,
                    ..
                },
                event,
            ) if *current == job => match event {
                JobEvent::Stage(next) => {
                    *stage = next;
                    *progress = Progress::default();
                    output.clear();
                    None
                }
                JobEvent::Output(line) => {
                    *output = line;
                    None
                }
                JobEvent::Progress(next) => {
                    *progress = next;
                    None
                }
                JobEvent::Started => {
                    let Activity::Working { version, .. } = std::mem::take(&mut self.activity)
                    else {
                        return None;
                    };
                    self.activity = Activity::Running { job, version };
                    None
                }
                JobEvent::Failed(problem) => {
                    self.activity = Activity::Idle;
                    Some(Notice::Failed(problem))
                }
                JobEvent::Installed | JobEvent::Cancelled | JobEvent::Exited(_) => {
                    self.activity = Activity::Idle;
                    None
                }
            },
            (Activity::Running { job: current, .. }, JobEvent::Exited(exit)) if *current == job => {
                self.activity = Activity::Idle;
                (!exit.success).then_some(Notice::Crashed(exit))
            }
            _ => None,
        }
    }
}

/// The loader version that the saved choice `id` means. A choice whose loader
/// was updated elsewhere, such as by the command line tool, follows the update.
pub fn chosen_modded<'a>(versions: &'a [ModdedVersion], id: &str) -> Option<&'a ModdedVersion> {
    if let Some(version) = versions.iter().find(|version| version.id == id) {
        return Some(version);
    }
    let loader = Loader::of_id(id)?;
    let rest = id.strip_prefix(loader.id_prefix())?;
    current_modded(versions).into_iter().find(|version| {
        version.loader == loader
            && match loader {
                // Its ID does not name the Minecraft version.
                Loader::NeoForge => neoforge_game(rest).as_ref() == Some(&version.game),
                Loader::Fabric | Loader::Quilt => rest
                    .strip_suffix(version.game.as_str())
                    .is_some_and(|version| version.ends_with('-')),
            }
    })
}

/// Starts the saved choice of a Fabric version that is not installed yet, before
/// its Minecraft version. No version ID has a colon.
pub const NEW_FABRIC: &str = "fabric:";

/// A version that can be chosen.
#[derive(Debug, Clone, Copy)]
pub enum Selected<'a> {
    Vanilla(&'a ManifestVersion),
    Modded(&'a ModdedVersion),
    /// Fabric for a Minecraft version it is not installed for yet.
    NewFabric(&'a ManifestVersion),
}

impl<'a> Selected<'a> {
    /// What is saved as the choice, and what installing or starting takes.
    pub fn id(self) -> String {
        match self {
            Self::Vanilla(version) => version.id.clone(),
            Self::Modded(version) => version.id.clone(),
            Self::NewFabric(version) => format!("{NEW_FABRIC}{}", version.id),
        }
    }

    /// The loader and the Minecraft version, if this is not vanilla.
    pub fn loader_game(self) -> Option<(Loader, &'a str)> {
        match self {
            Self::Vanilla(_) => None,
            Self::Modded(version) => Some((version.loader, &version.game)),
            Self::NewFabric(version) => Some((Loader::Fabric, &version.id)),
        }
    }
}

/// What the saved choice `id` means now, if it still means something.
pub fn chosen_version<'a>(
    manifest: &'a VersionManifest,
    modded: &'a [ModdedVersion],
    id: &str,
) -> Option<Selected<'a>> {
    if let Some(game) = id.strip_prefix(NEW_FABRIC) {
        // It may have been installed since.
        let mut versions = current_modded(modded).into_iter();
        return match versions
            .find(|version| version.loader == Loader::Fabric && version.game == game)
        {
            Some(version) => Some(Selected::Modded(version)),
            None => manifest.find(game).map(Selected::NewFabric),
        };
    }
    chosen_modded(modded, id)
        .map(Selected::Modded)
        .or_else(|| manifest.find(id).map(Selected::Vanilla))
        .or_else(|| vanilla_of(manifest, id).map(Selected::Vanilla))
}

/// The Minecraft version of a loader choice whose loader version is gone.
fn vanilla_of<'a>(manifest: &'a VersionManifest, id: &str) -> Option<&'a ManifestVersion> {
    let loader = Loader::of_id(id)?;
    let rest = id.strip_prefix(loader.id_prefix())?;
    if loader == Loader::NeoForge {
        return manifest.find(&neoforge_game(rest)?);
    }
    // Both the loader and the Minecraft version may contain `-`, so the longest
    // listed version the ID ends with is the one.
    manifest
        .versions
        .iter()
        .filter(|version| {
            rest.strip_suffix(version.id.as_str())
                .is_some_and(|loader| loader.ends_with('-'))
        })
        .max_by_key(|version| version.id.len())
}

/// The versions to choose from, newest first, with the loaders directly above
/// the Minecraft version they are for, as in Legacy Launcher.
///
/// Fabric is offered for every listed release in `supported`; other loaders are
/// listed only once installed, and are installed from Manage versions. An
/// installed loader is listed whether or not its Minecraft version is.
pub fn version_list<'a>(
    manifest: &'a VersionManifest,
    preferences: &Preferences,
    local: &LocalVersions,
    modded: &'a [ModdedVersion],
    supported: &[String],
) -> Vec<Selected<'a>> {
    let visible: HashSet<&str> = visible_versions(manifest, preferences, local)
        .into_iter()
        .map(|version| version.id.as_str())
        .collect();
    let mut installed = if preferences.modified {
        current_modded(modded)
    } else {
        Vec::new()
    };
    let offer = preferences.modified && !preferences.only_installed;

    let mut list = Vec::new();
    for version in &manifest.versions {
        let shown = visible.contains(version.id.as_str());
        // Already in the order of the loaders.
        let (here, elsewhere): (Vec<_>, Vec<_>) = installed
            .into_iter()
            .partition(|known| known.game == version.id);
        installed = elsewhere;
        if offer
            && shown
            && version.kind == VersionType::Release
            && !here.iter().any(|known| known.loader == Loader::Fabric)
            && supported.contains(&version.id)
        {
            list.push(Selected::NewFabric(version));
        }
        list.extend(here.into_iter().map(Selected::Modded));
        if shown {
            list.push(Selected::Vanilla(version));
        }
    }
    // Loaders for versions that are no longer in the manifest.
    list.extend(installed.into_iter().map(Selected::Modded));
    list
}

/// What the large button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Play,
    Install,
    /// There is nobody to play as yet.
    AddAccount,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayButton {
    pub label: &'static str,
    pub enabled: bool,
    pub action: Action,
}

/// `can_log_in` is false in release builds until login is supported. `ready`
/// means nothing else is going on and a version can be chosen.
pub fn play_button(
    installed: bool,
    has_account: bool,
    can_log_in: bool,
    ready: bool,
) -> PlayButton {
    let button = |label, enabled, action| PlayButton {
        label,
        enabled,
        action,
    };
    if !can_log_in {
        return if installed {
            button("Play", false, Action::Play)
        } else {
            button("Install", ready, Action::Install)
        };
    }
    let label = if !has_account {
        "Add account"
    } else if installed {
        "Play"
    } else {
        "Install and play"
    };
    let action = if has_account {
        Action::Play
    } else {
        Action::AddAccount
    };
    // Adding an account needs no version and conflicts with no other work.
    button(label, ready || action == Action::AddAccount, action)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problem() -> Problem {
        Problem {
            title: "t".to_owned(),
            message: "m".to_owned(),
            details: "d".to_owned(),
        }
    }

    fn exit(success: bool) -> Exit {
        Exit {
            success,
            status: "exit code: 1".to_owned(),
            tail: vec!["last".to_owned()],
            log: PathBuf::from("game.log"),
        }
    }

    fn stage_of(jobs: &Jobs) -> Option<(Stage, u64, bool)> {
        match jobs.activity() {
            Activity::Working {
                stage,
                progress,
                cancelling,
                ..
            } => Some((*stage, progress.files_done, *cancelling)),
            _ => None,
        }
    }

    #[test]
    fn a_launch_goes_through_working_and_running_back_to_idle() {
        let mut jobs = Jobs::default();
        let job = jobs.begin(Purpose::Play, "26.4.1").unwrap();
        assert_eq!(jobs.begin(Purpose::Install, "1.21"), None);

        let progress = Progress {
            files_done: 3,
            ..Progress::default()
        };
        jobs.apply(job, JobEvent::Stage(Stage::GameFiles));
        jobs.apply(job, JobEvent::Progress(progress));
        assert_eq!(stage_of(&jobs), Some((Stage::GameFiles, 3, false)));
        jobs.apply(job, JobEvent::Stage(Stage::Java));
        assert_eq!(stage_of(&jobs), Some((Stage::Java, 0, false)));

        jobs.apply(job, JobEvent::Started);
        assert!(matches!(jobs.activity(), Activity::Running { .. }));
        assert_eq!(jobs.begin(Purpose::Play, "26.4.1"), None);
        assert!(!jobs.cancel());

        assert!(jobs.apply(job, JobEvent::Exited(exit(true))).is_none());
        assert!(jobs.is_idle());
    }

    #[test]
    fn a_crash_and_a_failure_are_reported() {
        let mut jobs = Jobs::default();
        let job = jobs.begin(Purpose::Play, "26.4.1").unwrap();
        jobs.apply(job, JobEvent::Started);
        let notice = jobs.apply(job, JobEvent::Exited(exit(false)));
        assert!(matches!(notice, Some(Notice::Crashed(_))));

        let job = jobs.begin(Purpose::Install, "26.4.1").unwrap();
        let notice = jobs.apply(job, JobEvent::Failed(problem()));
        assert!(matches!(notice, Some(Notice::Failed(_))));
        assert!(jobs.is_idle());
    }

    #[test]
    fn cancelling_waits_for_the_answer() {
        let mut jobs = Jobs::default();
        let job = jobs.begin(Purpose::Install, "26.4.1").unwrap();

        assert!(jobs.cancel());
        assert!(!jobs.cancel());
        assert_eq!(stage_of(&jobs), Some((Stage::Metadata, 0, true)));
        assert_eq!(jobs.begin(Purpose::Play, "26.4.1"), None);

        jobs.apply(job, JobEvent::Cancelled);
        assert!(jobs.is_idle());
    }

    #[test]
    fn a_game_that_started_despite_cancel_counts_as_running() {
        let mut jobs = Jobs::default();
        let job = jobs.begin(Purpose::Play, "26.4.1").unwrap();
        jobs.cancel();

        jobs.apply(job, JobEvent::Started);

        assert!(matches!(jobs.activity(), Activity::Running { .. }));
    }

    #[test]
    fn late_news_of_an_old_job_is_ignored() {
        let mut jobs = Jobs::default();
        let old = jobs.begin(Purpose::Install, "1.21").unwrap();
        jobs.apply(old, JobEvent::Cancelled);
        jobs.begin(Purpose::Install, "26.4.1").unwrap();

        assert!(jobs.apply(old, JobEvent::Failed(problem())).is_none());
        jobs.apply(old, JobEvent::Stage(Stage::Java));

        assert_eq!(stage_of(&jobs), Some((Stage::Metadata, 0, false)));
    }

    #[test]
    fn a_saved_fabric_choice_follows_a_new_loader() {
        let version = |loader: &str, game: &str| ModdedVersion {
            loader: Loader::Fabric,
            id: format!("fabric-loader-{loader}-{game}"),
            game: game.to_owned(),
            version: loader.to_owned(),
            state: better_legacy_core::LocalVersion::Installed,
        };
        let versions = [version("0.20.1", "1.20.1"), version("0.20.1", "26.4.1")];
        let game = |id| chosen_modded(&versions, id).map(|version| version.game.as_str());

        assert_eq!(game("fabric-loader-0.20.1-26.4.1"), Some("26.4.1"));
        assert_eq!(game("fabric-loader-0.19.0-1.20.1"), Some("1.20.1"));
        assert_eq!(game("fabric-loader-0.19.0-1.21"), None);
        assert_eq!(game("1.20.1"), None);
    }

    fn manifest() -> VersionManifest {
        let version = |id: &str, kind: &str| {
            serde_json::json!({
                "id": id, "type": kind, "url": "u", "time": "t", "releaseTime": "r", "sha1": "0"
            })
        };
        serde_json::from_value(serde_json::json!({
            "latest": { "release": "26.4.1", "snapshot": "26.4.1" },
            "versions": [
                version("26.4.1", "release"),
                version("26.4.1-rc-1", "snapshot"),
                version("26.4", "release"),
                version("1.20.1", "release"),
                version("1.12.2", "release"),
            ]
        }))
        .unwrap()
    }

    fn installed_fabric(game: &str) -> ModdedVersion {
        ModdedVersion {
            loader: Loader::Fabric,
            id: format!("fabric-loader-0.20.1-{game}"),
            game: game.to_owned(),
            version: "0.20.1".to_owned(),
            state: better_legacy_core::LocalVersion::Installed,
        }
    }

    /// Fabric supports all but 1.12.2.
    fn supported() -> Vec<String> {
        ["26.4.1", "26.4.1-rc-1", "26.4", "1.20.1"]
            .map(str::to_owned)
            .to_vec()
    }

    fn names(preferences: &Preferences, fabric: &[ModdedVersion]) -> Vec<String> {
        let manifest = manifest();
        let local = LocalVersions::new();
        version_list(&manifest, preferences, &local, fabric, &supported())
            .into_iter()
            .map(Selected::id)
            .collect()
    }

    #[test]
    fn fabric_is_listed_above_its_release_installed_or_not() {
        let preferences = Preferences {
            snapshots: true,
            ..Preferences::default()
        };
        let fabric = [installed_fabric("26.4")];

        assert_eq!(
            names(&preferences, &fabric),
            [
                "fabric:26.4.1",
                "26.4.1",
                // Not offered for snapshots.
                "26.4.1-rc-1",
                "fabric-loader-0.20.1-26.4",
                "26.4",
                "fabric:1.20.1",
                "1.20.1",
                "1.12.2",
            ]
        );
    }

    #[test]
    fn other_loaders_are_listed_only_once_installed() {
        let quilt = ModdedVersion {
            loader: Loader::Quilt,
            id: "quilt-loader-0.30.2-26.4".to_owned(),
            ..installed_fabric("26.4")
        };
        let list = names(&Preferences::default(), &[quilt]);

        assert_eq!(
            list[..4],
            [
                "fabric:26.4.1",
                "26.4.1",
                "fabric:26.4",
                "quilt-loader-0.30.2-26.4"
            ]
        );
        assert_eq!(list.iter().filter(|id| id.starts_with("quilt")).count(), 1);
    }

    #[test]
    fn a_neoforge_choice_follows_updates_and_deletion() {
        let manifest = manifest();
        let neoforge = ModdedVersion {
            loader: Loader::NeoForge,
            id: "neoforge-26.4.1.9-beta".to_owned(),
            version: "26.4.1.9-beta".to_owned(),
            ..installed_fabric("26.4.1")
        };
        let chosen = |modded: &[ModdedVersion], id: &str| {
            chosen_version(&manifest, modded, id).map(Selected::id)
        };

        assert_eq!(
            chosen(std::slice::from_ref(&neoforge), "neoforge-26.4.1.3-beta"),
            Some(neoforge.id.clone())
        );
        assert_eq!(
            chosen(&[], "neoforge-26.4.1.3-beta"),
            Some("26.4.1".to_owned())
        );
    }

    #[test]
    fn the_preferences_hide_fabric_or_what_is_not_installed() {
        let fabric = [installed_fabric("26.4")];
        let hidden = Preferences {
            modified: false,
            ..Preferences::default()
        };
        assert_eq!(
            names(&hidden, &fabric),
            ["26.4.1", "26.4", "1.20.1", "1.12.2"]
        );

        let installed = Preferences {
            only_installed: true,
            ..Preferences::default()
        };
        assert_eq!(names(&installed, &fabric), ["fabric-loader-0.20.1-26.4"]);
    }

    #[test]
    fn a_choice_of_new_fabric_becomes_the_installed_one() {
        let manifest = manifest();
        let chosen = |fabric: &[ModdedVersion], id: &str| {
            chosen_version(&manifest, fabric, id).map(Selected::id)
        };

        assert_eq!(chosen(&[], "fabric:26.4"), Some("fabric:26.4".to_owned()));
        assert_eq!(
            chosen(&[installed_fabric("26.4")], "fabric:26.4"),
            Some("fabric-loader-0.20.1-26.4".to_owned())
        );
        assert_eq!(chosen(&[], "fabric:9.9"), None);
        // A deleted Fabric version leaves its Minecraft version chosen.
        assert_eq!(
            chosen(&[], "fabric-loader-0.20.1-26.4"),
            Some("26.4".to_owned())
        );
        assert_eq!(
            chosen(&[], "fabric-loader-0.21.0-beta.1-26.4.1-rc-1"),
            Some("26.4.1-rc-1".to_owned())
        );
        assert_eq!(chosen(&[], "26.4"), Some("26.4".to_owned()));
    }

    #[test]
    fn the_button_follows_the_build_the_account_and_the_files() {
        let button = |installed, account, can_log_in| {
            let button = play_button(installed, account, can_log_in, true);
            (button.label, button.enabled, button.action)
        };

        // Development builds.
        assert_eq!(
            button(false, true, true),
            ("Install and play", true, Action::Play)
        );
        assert_eq!(button(true, true, true), ("Play", true, Action::Play));
        assert_eq!(
            button(true, false, true),
            ("Add account", true, Action::AddAccount)
        );
        // Release builds install but cannot play.
        assert_eq!(
            button(false, false, false),
            ("Install", true, Action::Install)
        );
        assert_eq!(button(true, false, false), ("Play", false, Action::Play));
        // Without a version list, an account can still be added.
        assert!(play_button(false, false, true, false).enabled);
        // Busy.
        assert!(!play_button(true, true, true, false).enabled);
    }
}
