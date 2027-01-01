//! The main panel: account, version and the large button.

use better_legacy_core::{Account, LocalVersion, VersionId, mods_dir, visible_versions};
use eframe::egui::{
    self, Align2, Button, Checkbox, ComboBox, FontId, OpenUrl, Popup, RichText, Role, Sense,
    TextStyle, Ui, WidgetInfo, vec2,
};

use crate::app::{App, CAN_LOG_IN, Selected};
use crate::icons::{self, Icon};
use crate::state::{Action, Purpose, Screen, play_button};
use crate::theme;

const ISSUES_URL: &str = "https://github.com/vinhdubaii/better-legacy/issues";
const NO_ACCOUNT: &str = "(create at least one account)";

pub fn show(app: &mut App, ui: &mut Ui) {
    let width = ui.available_width();
    super::separator(ui);
    account_box(app, ui, width);
    version_box(app, ui, width);
    super::separator(ui);
    if !CAN_LOG_IN {
        let note = RichText::new("Sign-in is not available yet.")
            .small()
            .color(theme::WEAK_TEXT);
        ui.label(note);
    }
    let idle = app.idle();
    let checkbox = Checkbox::new(&mut app.force_update, "Force update");
    ui.add_enabled(idle, checkbox)
        .on_hover_text("Download every file of this version again");
    super::separator(ui);
    large_button(app, ui, width);
    icon_row(app, ui, width);
}

fn account_box(app: &mut App, ui: &mut Ui, width: f32) {
    let current = app.settings.account();
    let text = |account: &Account| format!("{} ({})", account.name, account.kind.label());
    let selected_text = current.as_ref().map_or(NO_ACCOUNT.to_owned(), text);
    let mut chosen = None;
    let mut manage = false;
    ui.add_enabled_ui(app.idle(), |ui| {
        ComboBox::from_id_salt("account")
            .width(width)
            .truncate()
            .selected_text(selected_text)
            .show_ui(ui, |ui| {
                let accounts = app.settings.accounts();
                if accounts.is_empty() {
                    let _ = ui.selectable_label(true, NO_ACCOUNT);
                }
                for account in accounts {
                    let selected = current.as_ref() == Some(&account);
                    if ui.selectable_label(selected, text(&account)).clicked() {
                        chosen = Some(account);
                    }
                }
                manage = manage_accounts_row(ui);
            });
    });
    if let Some(account) = chosen {
        app.settings.select_account(&account);
        app.save();
    }
    if manage {
        app.show(Screen::Accounts);
    }
}

fn manage_accounts_row(ui: &mut Ui) -> bool {
    const TEXT: &str = "Create and manage accounts…";
    let size = vec2(ui.available_width(), 22.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, TEXT));
    if response.hovered() {
        let fill = ui.visuals().widgets.hovered.bg_fill;
        ui.painter().rect_filled(rect, 3.0, fill);
    }
    let icon = egui::Rect::from_center_size(rect.left_center() + vec2(11.0, 0.0), vec2(13.0, 13.0));
    icons::paint(ui.painter(), icon, Icon::Gear, theme::TEXT);
    ui.painter().text(
        rect.left_center() + vec2(23.0, 0.0),
        Align2::LEFT_CENTER,
        TEXT,
        TextStyle::Body.resolve(ui.style()),
        theme::TEXT,
    );
    response.clicked()
}

fn version_box(app: &mut App, ui: &mut Ui, width: f32) {
    let manifest = app.manifest.clone();
    let text = match (&manifest, app.selected_version()) {
        (Some(manifest), Some(_)) if app.settings.version.is_none() => {
            format!("Latest release {}", manifest.latest.release)
        }
        (_, Some(Selected::Vanilla(version))) => super::title(version),
        (_, Some(Selected::Fabric(version))) => super::fabric_title(version),
        _ if app.checking => "Loading versions…".to_owned(),
        _ => "No version list".to_owned(),
    };
    // `Some(None)` chooses the latest release.
    let mut chosen: Option<Option<String>> = None;
    ui.add_enabled_ui(app.idle() && manifest.is_some(), |ui| {
        ComboBox::from_id_salt("version")
            .width(width)
            .truncate()
            .selected_text(text)
            .show_ui(ui, |ui| {
                let Some(manifest) = &manifest else {
                    return;
                };
                let current = app.settings.version.as_deref();
                let latest = format!("Latest release {}", manifest.latest.release);
                if ui.selectable_label(current.is_none(), latest).clicked() {
                    chosen = Some(None);
                }
                for version in super::fabric_list(app) {
                    if version.state != LocalVersion::Installed {
                        continue;
                    }
                    let selected = current == Some(version.id.as_str());
                    if ui
                        .selectable_label(selected, super::fabric_title(version))
                        .clicked()
                    {
                        chosen = Some(Some(version.id.clone()));
                    }
                }
                let preferences = &app.settings.preferences;
                for version in visible_versions(manifest, preferences, &app.local) {
                    let selected = current == Some(version.id.as_str());
                    if ui
                        .selectable_label(selected, super::title(version))
                        .clicked()
                    {
                        chosen = Some(Some(version.id.clone()));
                    }
                }
            });
    });
    if let Some(version) = chosen {
        app.settings.version = version;
        app.save();
    }
}

fn large_button(app: &mut App, ui: &mut Ui, width: f32) {
    let id = app
        .selected_version()
        .map(|version| version.id().to_owned());
    let button = play_button(
        id.as_deref().is_some_and(|id| app.installed(id)),
        app.settings.account().is_some(),
        CAN_LOG_IN,
        app.idle() && id.is_some(),
    );
    let text = RichText::new(button.label).font(FontId::new(17.0, theme::bold()));
    let clicked = ui
        .add_enabled_ui(button.enabled, |ui| {
            ui.add_sized([width, 46.0], Button::new(text)).clicked()
        })
        .inner;
    if !clicked {
        return;
    }
    let force = app.force_update;
    match (button.action, id) {
        (Action::AddAccount, _) => app.show(Screen::AddAccount),
        (Action::Play, Some(id)) => app.start(Purpose::Play, &id, force),
        (Action::Install, Some(id)) => app.start(Purpose::Install, &id, force),
        (_, None) => {}
    }
}

fn icon_row(app: &mut App, ui: &mut Ui, width: f32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let size = vec2(width / 4.0, 30.0);
        if icons::button(ui, size, Icon::Feedback, "Send feedback", true).clicked() {
            ui.ctx().open_url(OpenUrl::new_tab(ISSUES_URL));
        }
        // With Fabric chosen, the folder people want is the one for its mods.
        let game = match app.selected_version() {
            Some(Selected::Fabric(version)) => VersionId::new(&version.game).ok(),
            _ => None,
        };
        let tooltip = if game.is_some() {
            "Open mods folder"
        } else {
            "Open game folder"
        };
        if icons::button(ui, size, Icon::Folder, tooltip, true).clicked() {
            let mut folder = app.settings.game_dir(&app.data_dir);
            if let Some(game) = &game {
                folder = mods_dir(&folder, game);
            }
            app.open_folder(&folder);
        }
        let can_refresh = app.idle() && !app.checking;
        if icons::button(ui, size, Icon::Refresh, "Refresh version list", can_refresh).clicked() {
            app.refresh();
        }
        let menu = icons::button(ui, size, Icon::Menu, "Menu", true);
        Popup::menu(&menu).show(|ui| {
            for (text, screen) in [
                ("Launcher & game preferences", Screen::Preferences),
                ("Manage versions", Screen::Versions),
                ("Manage accounts", Screen::Accounts),
            ] {
                if ui.button(text).clicked() {
                    app.show(screen);
                }
            }
        });
    });
}
