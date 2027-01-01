//! Manage versions: what is installed, downloading, deleting and Fabric.

use better_legacy_core::{LocalVersion, VersionId, visible_versions};
use eframe::egui::{Button, ScrollArea, Ui, vec2};

use crate::app::{App, Dialog};
use crate::icons::{self, Icon};
use crate::state::{Purpose, Screen};
use crate::theme;

/// A line of the list.
struct Row {
    id: String,
    title: String,
    note: String,
    /// The Minecraft version.
    game: String,
    fabric: bool,
}

fn rows(app: &App) -> Vec<Row> {
    let only_installed = app.settings.preferences.only_installed;
    let mut rows: Vec<Row> = super::fabric_list(app)
        .into_iter()
        .filter(|version| !only_installed || version.state == LocalVersion::Installed)
        .map(|version| {
            let state = match version.state {
                LocalVersion::Installed => "installed",
                LocalVersion::Incomplete => "incomplete",
            };
            Row {
                id: version.id.clone(),
                title: super::fabric_title(version),
                note: format!("loader {}, {state}", version.loader),
                game: version.game.clone(),
                fabric: true,
            }
        })
        .collect();
    if let Some(manifest) = &app.manifest {
        let versions = visible_versions(manifest, &app.settings.preferences, &app.local);
        rows.extend(versions.into_iter().map(|version| {
            let note = match app.local.get(&version.id) {
                Some(LocalVersion::Installed) => "installed",
                Some(LocalVersion::Incomplete) => "incomplete",
                None => "",
            };
            Row {
                id: version.id.clone(),
                title: super::title(version),
                note: note.to_owned(),
                game: version.id.clone(),
                fabric: false,
            }
        }));
    }
    rows
}

pub fn show(app: &mut App, ui: &mut Ui) {
    ui.label("Version list:");
    let rows = rows(app);
    let mut clicked = None;
    super::list_box(ui, 64.0, |ui| {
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
    fabric_button(app, ui, selected);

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
            if row.fabric {
                app.dialog = Some(Dialog::ConfirmDeleteFabric(row.game.clone()));
            } else if let Ok(id) = VersionId::new(&row.id) {
                app.dialog = Some(Dialog::ConfirmDelete(id));
            }
        }
        if icons::button(ui, size, Icon::Home, "Home", true).clicked() {
            app.show(Screen::Home);
        }
    });
}

/// "Install Fabric" for a Minecraft version, "Update loader" for a Fabric one.
fn fabric_button(app: &mut App, ui: &mut Ui, selected: Option<&Row>) {
    let (label, problem) = match selected {
        Some(row) if row.fabric => ("Update loader", None),
        Some(row) => ("Install Fabric", cannot_install(app, &row.game)),
        None => ("Install Fabric", Some("Choose a version first.")),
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
        app.install_fabric(&row.game);
    }
}

/// Why Fabric cannot be installed for the Minecraft version `game`.
fn cannot_install(app: &App, game: &str) -> Option<&'static str> {
    let installed = app
        .fabric
        .iter()
        .any(|version| version.game == game && version.state == LocalVersion::Installed);
    if installed {
        return Some("Fabric is installed. Choose it in the list to update the loader.");
    }
    match &app.fabric_games {
        None => Some("Asking which versions Fabric supports…"),
        Some(Err(_)) => Some("Could not ask which versions Fabric supports. Refresh to try again."),
        Some(Ok(games)) if !games.iter().any(|known| known == game) => {
            Some("Fabric does not support this version.")
        }
        Some(Ok(_)) => None,
    }
}
