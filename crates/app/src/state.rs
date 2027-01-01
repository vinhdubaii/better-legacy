//! What the launcher is doing, separate from how it is drawn.

use std::path::PathBuf;

use better_legacy_core::{FabricVersion, Progress, Stage, current_fabric};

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
                    ..
                },
                event,
            ) if *current == job => match event {
                JobEvent::Stage(next) => {
                    *stage = next;
                    *progress = Progress::default();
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

/// The Fabric version that the saved choice `id` means. A choice whose loader
/// was updated elsewhere, such as by the command line tool, follows the update.
pub fn chosen_fabric<'a>(versions: &'a [FabricVersion], id: &str) -> Option<&'a FabricVersion> {
    if let Some(version) = versions.iter().find(|version| version.id == id) {
        return Some(version);
    }
    let rest = id.strip_prefix("fabric-loader-")?;
    current_fabric(versions).into_iter().find(|version| {
        rest.strip_suffix(version.game.as_str())
            .is_some_and(|loader| loader.ends_with('-'))
    })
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
        let version = |loader: &str, game: &str| FabricVersion {
            id: format!("fabric-loader-{loader}-{game}"),
            game: game.to_owned(),
            loader: loader.to_owned(),
            state: better_legacy_core::LocalVersion::Installed,
        };
        let versions = [version("0.20.1", "1.20.1"), version("0.20.1", "26.4.1")];
        let game = |id| chosen_fabric(&versions, id).map(|version| version.game.as_str());

        assert_eq!(game("fabric-loader-0.20.1-26.4.1"), Some("26.4.1"));
        assert_eq!(game("fabric-loader-0.19.0-1.20.1"), Some("1.20.1"));
        assert_eq!(game("fabric-loader-0.19.0-1.21"), None);
        assert_eq!(game("1.20.1"), None);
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
