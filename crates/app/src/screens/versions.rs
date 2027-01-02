//! Manage versions: what is installed, downloading, deleting and mod loaders.

use better_legacy_core::{Loader, LocalVersion, VersionId};
use eframe::egui::{Button, ScrollArea, Ui, vec2};

use crate::app::{App, Dialog};
use crate::icons::{self, Icon};
use crate::state::{Purpose, Screen, Selected};
use crate::theme;

/// A line of the list.
struct Row {
    id: String,
    title: String,
    note: String,
    /// The Minecraft version.
    game: String,
    /// The loader installed as this line, even if only partly.
    loader: Option<Loader>,
}

fn rows(app: &App) -> Vec<Row> {
    let note = |state: Option<&LocalVersion>| match state {
        Some(LocalVersion::Installed) => "installed",
        Some(LocalVersion::Incomplete) => "incomplete",
        None => "",
    };
    app.version_list()
        .into_iter()
        .filter(|choice| match choice {
            Selected::Modded(version) => {
                !app.settings.preferences.only_installed || version.state == LocalVersion::Installed
            }
            _ => true,
        })
        .map(|choice| {
            let (game, note, loader) = match choice {
                Selected::Vanilla(version) => {
                    let state = note(app.local.get(&version.id));
                    (version.id.clone(), state.to_owned(), None)
                }
                Selected::Modded(version) => {
                    let state = note(Some(&version.state));
                    let text = format!("loader {}, {state}", version.version);
                    (version.game.clone(), text, Some(version.loader))
                }
                Selected::NewFabric(version) => (version.id.clone(), String::new(), None),
            };
            Row {
                id: choice.id(),
                title: super::choice_title(choice),
                note,
                game,
                loader,
            }
        })
        .collect()
}

pub fn show(app: &mut App, ui: &mut Ui) {
    ui.label("Version list:");
    let rows = rows(app);
    let mut clicked = None;
    // The NeoForge note takes a line of its own.
    super::list_box(ui, 106.0, |ui| {
        if rows.is_empty() {
            let text = if app.checking && app.manifest.is_none() {
                "Loading versions…"
            } else {
                "No versions to show."
            };
            ui.colored_label(theme::WEAK_TEXT, text);
        }
        ScrollArea::vertical()
            .auto_shrink(false)
            .show_rows(ui, 18.0, rows.len(), |ui, range| {
                for row in &rows[range] {
                    let selected = app.version_row.as_ref() == Some(&row.id);
                    if super::row(ui, selected, &row.title, &row.note).clicked() {
                        clicked = Some(row.id.clone());
                    }
                }
            });
    });
    if clicked.is_some() {
        app.version_row = clicked;
    }

    // Buttons act only on a version that is still listed.
    let chosen = app.version_row.as_ref();
    let selected = rows.iter().find(|row| Some(&row.id) == chosen);
    loader_controls(app, ui, selected);

    let on_disk = selected.is_some_and(|row| app.local.contains_key(&row.id));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let size = vec2(ui.available_width() / 4.0, 30.0);
        let can_refresh = app.idle() && !app.checking;
        if icons::button(ui, size, Icon::Refresh, "Refresh version list", can_refresh).clicked() {
            app.refresh();
        }
        let can_download = app.idle() && selected.is_some();
        if icons::button(ui, size, Icon::Download, "Download", can_download).clicked()
            && let Some(row) = selected
        {
            app.start(Purpose::Install, &row.id, false);
        }
        let can_delete = app.idle() && on_disk;
        if icons::button(ui, size, Icon::Cross, "Delete", can_delete).clicked()
            && let Some(row) = selected
        {
            if let Some(loader) = row.loader {
                app.dialog = Some(Dialog::ConfirmDeleteLoader(loader, row.game.clone()));
            } else if let Ok(id) = VersionId::new(&row.id) {
                app.dialog = Some(Dialog::ConfirmDelete(id));
            }
        }
        if icons::button(ui, size, Icon::Home, "Home", true).clicked() {
            app.show(Screen::Home);
        }
    });
}

/// The choice of loader, and "Install" for a Minecraft version or "Update
/// loader" for a loader version.
fn loader_controls(app: &mut App, ui: &mut Ui, selected: Option<&Row>) {
    let installed = selected.and_then(|row| row.loader);
    ui.add_enabled_ui(installed.is_none(), |ui| {
        ui.horizontal(|ui| {
            for loader in Loader::ALL {
                ui.selectable_value(&mut app.loader_choice, loader, loader.name());
            }
        });
    });
    let loader = installed.unwrap_or(app.loader_choice);
    if loader == Loader::NeoForge {
        ui.small("NeoForge keeps its own worlds and settings.");
    }
    let (label, problem) = match selected {
        Some(_) if installed.is_some() => ("Update loader".to_owned(), None),
        Some(row) => (
            if loader == Loader::NeoForge && app.beta_games.contains(&row.game) {
                "Install NeoForge (beta)".to_owned()
            } else {
                format!("Install {}", loader.name())
            },
            cannot_install(app, loader, &row.game),
        ),
        None => (
            format!("Install {}", loader.name()),
            Some("Choose a version first.".to_owned()),
        ),
    };
    let enabled = problem.is_none() && app.idle() && app.manifest.is_some();
    let size = vec2(ui.available_width(), 24.0);
    let button = ui
        .add_enabled_ui(enabled, |ui| ui.add_sized(size, Button::new(label)))
        .inner;
    let button = match problem {
        Some(problem) => button.on_disabled_hover_text(problem),
        None => button,
    };
    if button.clicked()
        && let Some(row) = selected
    {
        app.install_loader(loader, &row.game);
    }
}

/// Why `loader` cannot be installed for the Minecraft version `game`.
fn cannot_install(app: &App, loader: Loader, game: &str) -> Option<String> {
    let name = loader.name();
    let installed = app.modded.iter().any(|version| {
        version.loader == loader && version.game == game && version.state == LocalVersion::Installed
    });
    if installed {
        return Some(format!(
            "{name} is installed. Choose it in the list to update the loader."
        ));
    }
    match app.loader_games.get(&loader) {
        None => Some(format!("Asking which versions {name} supports…")),
        Some(Err(_)) => Some(format!(
            "Could not ask which versions {name} supports. Refresh to try again."
        )),
        Some(Ok(games)) if !games.iter().any(|known| known == game) => {
            Some(format!("{name} does not support this version."))
        }
        Some(Ok(_)) => None,
    }
}
