//! Manage accounts: the list on the left, help or "Add account" on the right.

use eframe::egui::{Ui, vec2};

use crate::app::{App, CAN_LOG_IN};
use crate::icons::{self, Icon};
use crate::state::Screen;

pub fn list(app: &mut App, ui: &mut Ui) {
    let accounts: Vec<String> = app
        .settings
        .accounts()
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    super::list_box(ui, 34.0, |ui| {
        for name in &accounts {
            let selected = app.account_row.as_ref() == Some(name);
            if super::row(ui, selected, name, "offline").clicked() {
                app.account_row = Some(name.clone());
            }
        }
    });
    let selected = app
        .account_row
        .clone()
        .filter(|name| accounts.contains(name));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let size = vec2(ui.available_width() / 3.0, 30.0);
        if icons::button(ui, size, Icon::Plus, "Add account", true).clicked() {
            app.show(Screen::AddAccount);
        }
        let can_remove = app.idle() && selected.is_some();
        if icons::button(ui, size, Icon::Trash, "Remove account", can_remove).clicked()
            && let Some(name) = &selected
        {
            app.settings.remove_account(name);
            app.account_row = None;
            app.save();
        }
        if icons::button(ui, size, Icon::Home, "Home", true).clicked() {
            app.show(Screen::Home);
        }
    });
}

pub fn help(_app: &mut App, ui: &mut Ui) {
    ui.heading("Manage accounts");
    ui.add_space(6.0);
    ui.label("You can manage accounts in this menu.");
    ui.add_space(12.0);
    let line = |ui: &mut Ui, before: &str, icon, after: &str| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            ui.label(before);
            icons::inline(ui, icon);
            ui.label(after);
        });
    };
    line(ui, "To add an account, click", Icon::Plus, ".");
    line(ui, "To remove the selected one, click", Icon::Trash, ".");
    ui.add_space(12.0);
    line(ui, "To return to the main menu, click", Icon::Home, ".");
}

pub fn add(app: &mut App, ui: &mut Ui) {
    ui.horizontal(|ui| {
        if icons::button(ui, vec2(24.0, 26.0), Icon::Back, "Back", true).clicked() {
            app.show(Screen::Accounts);
        }
        ui.heading("Add account");
    });
    ui.add_space(6.0);
    let option = vec2(ui.available_width(), 40.0);
    #[cfg(debug_assertions)]
    offline(app, ui, option);
    if !CAN_LOG_IN {
        ui.label(
            "Account sign-in is not available yet. You can still download versions from the \
             main screen or from Manage versions.",
        );
        ui.add_space(6.0);
    }
    icons::labelled(ui, option, Icon::Lock, "Microsoft (coming later)", false);
}

/// Development builds only. Release builds do not contain this.
#[cfg(debug_assertions)]
fn offline(app: &mut App, ui: &mut Ui, option: eframe::egui::Vec2) {
    use eframe::egui::{Button, Key, RichText, TextEdit};

    use crate::app::NewAccount;
    use crate::theme;

    if icons::labelled(ui, option, Icon::Person, "Offline (development)", true).clicked() {
        app.new_account.get_or_insert_with(NewAccount::default);
    }
    let Some(form) = &mut app.new_account else {
        return;
    };
    let mut add = false;
    ui.horizontal(|ui| {
        let button = vec2(64.0, 22.0);
        let width = ui.available_width() - button.x - ui.spacing().item_spacing.x - 8.0;
        let field = TextEdit::singleline(&mut form.name)
            .hint_text("Username")
            .char_limit(16)
            .desired_width(width);
        let field = ui.add(field);
        add |= field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        add |= ui.add(Button::new("Add").min_size(button)).clicked();
    });
    if let Some(error) = &form.error {
        ui.label(RichText::new(error).small().color(theme::ERROR_TEXT));
    }
    if add {
        match app.settings.add_offline_account(form.name.trim()) {
            Ok(()) => {
                app.account_row = app.settings.account().map(str::to_owned);
                app.save();
                app.show(Screen::Accounts);
            }
            Err(_) => form.error = Some("Use 1 to 16 letters, digits or underscores.".to_owned()),
        }
    }
}
