//! The status strip at the bottom, and dialogs.

use better_legacy_core::{Progress, Stage};
use eframe::egui::{
    self, Align, Button, CollapsingHeader, Id, Label, Layout, Modal, ProgressBar, Rect, RichText,
    ScrollArea, Ui, UiBuilder, vec2,
};

use crate::app::{App, Dialog};
use crate::state::{Activity, Purpose};
use crate::theme;

const WIDTH: f32 = 540.0;
const MARGIN: f32 = 14.0;

pub fn status(app: &mut App, ui: &mut Ui, window: Rect) {
    let activity = app.jobs.activity().clone();
    let message = match &activity {
        Activity::Working { .. } => None,
        Activity::Running { version, .. } => Some(match &app.notice {
            Some(notice) => notice.clone(),
            None => format!("Minecraft {version} is running."),
        }),
        Activity::Idle => idle_message(app),
    };
    let height = match (&activity, &message) {
        (Activity::Working { .. }, _) => 84.0,
        (Activity::Running { .. }, Some(_)) if app.notice.is_some() => 48.0,
        (_, Some(_)) => 34.0,
        _ => return,
    };
    let rect = Rect::from_min_size(
        egui::pos2(
            window.center().x - WIDTH / 2.0,
            window.bottom() - height - MARGIN,
        ),
        vec2(WIDTH, height),
    );
    app.background.panel(ui.painter(), window, rect);
    let builder = UiBuilder::new()
        .id_salt("status")
        .max_rect(rect.shrink2(vec2(12.0, 6.0)));
    ui.scope_builder(builder, |ui| match &activity {
        &Activity::Working {
            purpose,
            ref version,
            stage,
            progress,
            ref output,
            cancelling,
            ..
        } => {
            ui.label(stage_text(purpose, stage, version));
            ui.add(ProgressBar::new(fraction(progress)).desired_height(14.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let text = if cancelling {
                    "Cancelling…"
                } else {
                    "Cancel"
                };
                let button = Button::new(text).min_size(vec2(96.0, 24.0));
                if ui.add_enabled(!cancelling, button).clicked() {
                    app.cancel();
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    // The installer has no total to show a fraction of.
                    let text = if stage == Stage::Loader && !output.is_empty() {
                        output.clone()
                    } else {
                        progress_text(progress)
                    };
                    let label = RichText::new(text).color(theme::WEAK_TEXT);
                    ui.add(Label::new(label).truncate());
                });
            });
        }
        Activity::Running { .. } | Activity::Idle => {
            let message = message.unwrap_or_default();
            // Why the list is out of date or missing, while that is the message.
            let problem = app
                .list_problem
                .as_ref()
                .or_else(|| app.fabric_problem())
                .filter(|_| activity == Activity::Idle && !app.checking && !app.deleting);
            match problem.cloned() {
                Some(problem) => {
                    ui.horizontal_centered(|ui| {
                        ui.label(message);
                        if ui.link("Details").clicked() {
                            app.dialog = Some(Dialog::Failed(problem));
                        }
                    });
                }
                None => {
                    ui.centered_and_justified(|ui| {
                        ui.label(message);
                    });
                }
            }
        }
    });
}

fn idle_message(app: &App) -> Option<String> {
    let message = if app.deleting {
        "Deleting…"
    } else if app.checking {
        "Updating the version list…"
    } else if app.list_problem.is_some() && app.manifest.is_some() {
        "Offline: showing the saved version list, which may be out of date."
    } else if app.list_problem.is_some() {
        "No version list. Connect to the internet and refresh."
    } else if app.fabric_problem().is_some() {
        "Could not get the Fabric versions. Refresh to try again."
    } else {
        return app.warning.clone();
    };
    Some(message.to_owned())
}

fn stage_text(purpose: Purpose, stage: Stage, version: &str) -> String {
    let step = match stage {
        Stage::Account => "Checking the account",
        Stage::Metadata => "Getting version information",
        Stage::GameFiles => "Checking and downloading game files",
        Stage::Java => "Checking and downloading Java",
        Stage::Loader => "Running the NeoForge installer",
        Stage::Starting => "Starting Minecraft",
    };
    let goal = match purpose {
        Purpose::Play => "Preparing",
        Purpose::Install => "Installing",
    };
    format!("{goal} {version}: {step}")
}

fn fraction(progress: Progress) -> f32 {
    if progress.bytes_total == 0 {
        return 0.0;
    }
    (progress.bytes_done as f64 / progress.bytes_total as f64) as f32
}

fn progress_text(progress: Progress) -> String {
    if progress.files_total == 0 {
        return String::new();
    }
    let mib = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
    format!(
        "{} of {} files, {:.1} of {:.1} MiB",
        progress.files_done,
        progress.files_total,
        mib(progress.bytes_done),
        mib(progress.bytes_total)
    )
}

pub fn dialog(app: &mut App, context: &egui::Context) {
    let Some(dialog) = app.dialog.take() else {
        return;
    };
    let mut close = false;
    let mut delete = None;
    let mut delete_loader = None;
    let mut open_log = None;
    let frame = egui::Frame::popup(&context.global_style()).inner_margin(16);
    let modal = Modal::new(Id::unique("dialog"))
        .frame(frame)
        .show(context, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            match &dialog {
                Dialog::Failed(problem) => {
                    ui.set_width(440.0);
                    ui.heading(&problem.title);
                    ui.label(&problem.message);
                    CollapsingHeader::new("Details").show(ui, |ui| {
                        output(ui, &problem.details, 160.0);
                    });
                    ui.horizontal(|ui| {
                        close = ui.button("Close").clicked();
                        if ui.button("Copy details").clicked() {
                            ui.ctx().copy_text(problem.details.clone());
                        }
                    });
                }
                Dialog::Crashed(exit) => {
                    ui.set_width(720.0);
                    ui.heading("Minecraft exited with an error");
                    ui.label(format!(
                        "The game stopped ({}). The last lines it printed:",
                        exit.status
                    ));
                    let tail = exit.tail.join("\n");
                    output(ui, &tail, 300.0);
                    ui.horizontal(|ui| {
                        close = ui.button("Close").clicked();
                        if ui.button("Copy").clicked() {
                            ui.ctx().copy_text(tail.clone());
                        }
                        if ui.button("Open log folder").clicked() {
                            open_log = exit.log.parent().map(ToOwned::to_owned);
                        }
                    });
                }
                Dialog::ConfirmDelete(id) => {
                    ui.set_width(380.0);
                    ui.heading(format!("Delete Minecraft {id}?"));
                    ui.label(
                        "Only the folder of this version is deleted. Libraries, assets, Java and \
                     your worlds are kept.",
                    );
                    ui.horizontal(|ui| {
                        if ui.button("Delete").clicked() {
                            delete = Some(id.clone());
                        }
                        close = ui.button("Cancel").clicked();
                    });
                }
                Dialog::ConfirmDeleteLoader(loader, game) => {
                    ui.set_width(380.0);
                    ui.heading(format!("Delete {} {game}?", loader.name()));
                    ui.label(format!(
                        "Only the {} version folder is deleted. Your mods, worlds, Minecraft \
                         itself, libraries and assets are kept.",
                        loader.name()
                    ));
                    ui.horizontal(|ui| {
                        if ui.button("Delete").clicked() {
                            delete_loader = Some((*loader, game.clone()));
                        }
                        close = ui.button("Cancel").clicked();
                    });
                }
            }
        });
    if let Some(folder) = open_log {
        app.open_folder(&folder);
    }
    if let Some(id) = delete {
        app.delete(id);
    } else if let Some((loader, game)) = delete_loader {
        app.delete_loader(loader, game);
    } else if !close && !modal.should_close() && app.dialog.is_none() {
        app.dialog = Some(dialog);
    }
}

/// Technical text that can be scrolled and selected.
fn output(ui: &mut Ui, text: &str, height: f32) {
    egui::Frame::new()
        .fill(theme::WELL)
        .inner_margin(6)
        .show(ui, |ui| {
            ScrollArea::both()
                .max_height(height)
                .auto_shrink([false, true])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    let text = RichText::new(text).monospace();
                    ui.add(Label::new(text).extend().selectable(true));
                    // Room for the horizontal scroll bar under the last line.
                    ui.add_space(10.0);
                });
        });
}
