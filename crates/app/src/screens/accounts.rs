//! Manage accounts: the list on the left, help or "Add account" on the right.

use eframe::egui::{Ui, vec2};

use crate::app::{App, CAN_LOG_IN};
use crate::icons::{self, Icon};
use crate::state::Screen;

pub fn list(app: &mut App, ui: &mut Ui) {
    let accounts = app.settings.accounts();
    super::list_box(ui, 34.0, |ui| {
        for account in &accounts {
            let selected = app.account_row.as_ref() == Some(account);
            if super::row(ui, selected, &account.name, account.kind.label()).clicked() {
                app.account_row = Some(account.clone());
            }
        }
    });
    let selected = app
        .account_row
        .clone()
        .filter(|account| accounts.contains(account));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let size = vec2(ui.available_width() / 3.0, 30.0);
        if icons::button(ui, size, Icon::Plus, "Add account", true).clicked() {
            app.show(Screen::AddAccount);
        }
        let can_remove = app.idle() && selected.is_some();
        if icons::button(ui, size, Icon::Trash, "Remove account", can_remove).clicked()
            && let Some(account) = &selected
        {
            app.settings.remove_account(account);
            #[cfg(debug_assertions)]
            app.worker.sign_out(account.clone());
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
    {
        // The Ely.by form takes the place of the choices.
        if app.ely_form.is_some() {
            ely(app, ui);
            return;
        }
        if icons::labelled(ui, option, Icon::Person, "Ely.by", true).clicked() {
            app.new_account = None;
            app.ely_form = Some(Default::default());
        }
        offline(app, ui, option);
    }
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
                app.account_row = app.settings.account();
                app.save();
                app.show(Screen::Accounts);
            }
            Err(_) => form.error = Some("Use 1 to 16 letters, digits or underscores.".to_owned()),
        }
    }
}

/// Development builds only, like the offline account.
#[cfg(debug_assertions)]
fn ely(app: &mut App, ui: &mut Ui) {
    use eframe::egui::text_edit::TextEditState;
    use eframe::egui::{Button, Id, Key, RichText, Spinner, TextEdit};
    use zeroize::Zeroizing;

    use crate::theme;

    let Some(form) = &mut app.ely_form else {
        return;
    };
    let password_id = Id::unique(super::PASSWORD_ID);
    let width = ui.available_width() - 16.0;
    let mut submit = false;
    ui.label("Sign in with Ely.by");
    ui.add_enabled_ui(!form.busy, |ui| {
        let mut field = |ui: &mut Ui, edit: TextEdit<'_>| {
            let response = ui.add(edit.desired_width(width));
            submit |= response.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        };
        let username = TextEdit::singleline(&mut form.username).hint_text("Username or e-mail");
        field(ui, username.char_limit(254));
        let password = TextEdit::singleline(&mut form.password)
            .id(password_id)
            .password(true)
            .hint_text("Password")
            .char_limit(128);
        field(ui, password);
        if form.needs_code {
            let code = TextEdit::singleline(&mut form.code).hint_text("Two factor code");
            field(ui, code.char_limit(6));
        }
        let size = vec2(96.0, 24.0);
        submit |= ui.add(Button::new("Sign in").min_size(size)).clicked();
    });
    if form.busy {
        ui.add(Spinner::new());
    }
    if let Some(error) = &form.error {
        ui.label(RichText::new(error).small().color(theme::ERROR_TEXT));
    }
    if !submit || form.busy {
        return;
    }
    let username = form.username.trim().to_owned();
    let code = form.needs_code.then(|| form.code.trim().to_owned());
    if username.is_empty() || form.password.is_empty() {
        form.error = Some("Enter your username and password.".to_owned());
        return;
    }
    // Caught here, so that a typo does not wipe the password.
    let six_digits = |code: &String| code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit());
    if code.as_ref().is_some_and(|code| !six_digits(code)) {
        form.error = Some("The two factor code is 6 digits.".to_owned());
        return;
    }
    let password = Zeroizing::new(form.password.clone());
    form.busy = true;
    form.error = None;
    // The undo history of the field holds copies of the password.
    ui.data_mut(|data| data.remove::<TextEditState>(password_id));
    app.worker.sign_in(username, password, code);
}
