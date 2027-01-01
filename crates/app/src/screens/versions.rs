//! Manage versions: what is installed, downloading and deleting.

use better_legacy_core::{LocalVersion, VersionId, visible_versions};
use eframe::egui::{ScrollArea, Ui, vec2};

use crate::app::{App, Dialog};
use crate::icons::{self, Icon};
use crate::state::{Purpose, Screen};
use crate::theme;

pub fn show(app: &mut App, ui: &mut Ui) {
    ui.label("Version list:");
    let manifest = app.manifest.clone();
    let versions = manifest.as_ref().map_or_else(Vec::new, |manifest| {
        visible_versions(manifest, &app.settings.preferences, &app.local)
    });
    let mut clicked = None;
    super::list_box(ui, 34.0, |ui| {
        if versions.is_empty() {
            let text = if app.checking && manifest.is_none() {
                "Loading versions…"
            } else {
                "No versions to show."
            };
            ui.colored_label(theme::WEAK_TEXT, text);
        }
        ScrollArea::vertical().auto_shrink(false).show_rows(
            ui,
            18.0,
            versions.len(),
            |ui, range| {
                for version in &versions[range] {
                    let note = match app.local.get(&version.id) {
                        Some(LocalVersion::Installed) => "installed",
                        Some(LocalVersion::Incomplete) => "incomplete",
                        None => "",
                    };
                    let selected = app.version_row.as_ref() == Some(&version.id);
                    if super::row(ui, selected, &super::title(version), note).clicked() {
                        clicked = Some(version.id.clone());
                    }
                }
            },
        );
    });
    if clicked.is_some() {
        app.version_row = clicked;
    }

    // Buttons act only on a version that is still listed.
    let row = app.version_row.as_ref();
    let selected = versions
        .iter()
        .find(|version| Some(&version.id) == row)
        .map(|version| version.id.clone());
    let on_disk = selected
        .as_ref()
        .is_some_and(|id| app.local.contains_key(id));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let size = vec2(ui.available_width() / 4.0, 30.0);
        let can_refresh = app.idle() && !app.checking;
        if icons::button(ui, size, Icon::Refresh, "Refresh version list", can_refresh).clicked() {
            app.refresh();
        }
        let can_download = app.idle() && selected.is_some();
        if icons::button(ui, size, Icon::Download, "Download", can_download).clicked()
            && let Some(id) = &selected
        {
            app.start(Purpose::Install, id, false);
        }
        let can_delete = app.idle() && on_disk;
        if icons::button(ui, size, Icon::Cross, "Delete", can_delete).clicked()
            && let Some(Ok(id)) = selected.as_deref().map(VersionId::new)
        {
            app.dialog = Some(Dialog::ConfirmDelete(id));
        }
        if icons::button(ui, size, Icon::Home, "Home", true).clicked() {
            app.show(Screen::Home);
        }
    });
}
