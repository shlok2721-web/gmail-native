//! The welcome / sign-in page, including the one-time Google OAuth client setup.

use egui::{Align, Layout, RichText, Ui};

use crate::gmail::auth::OAuthClient;
use crate::gmail::credential_store;

use super::app::WindowInput;
use super::msg::Tx;
use super::theme;

#[derive(Debug, Clone)]
pub enum SignInState {
    Idle,
    Busy(String),
    Failed(String),
    Setup {
        can_cancel: bool,
        error: Option<String>,
    },
}

#[derive(Debug)]
pub enum SignInInput {
    SetState(SignInState),
    SetAccounts(Vec<String>),
}

const SETUP_HELP: &str = "Gmail Native uses your own Google Cloud project, so no one else sees \
your mail traffic. In the Google Cloud Console enable the Gmail API, then create an OAuth client \
of type “Desktop app” and paste its client ID and secret below. They are stored in your \
operating system's credential store, never in a file. Each account remembers the client it \
signed in with, so different accounts can use different clients.";

pub struct SignIn {
    tx: Tx,
    state: SignInState,
    accounts: Vec<String>,
    client_id: String,
    client_secret: String,
    form_error: Option<String>,
}

impl SignIn {
    pub fn new(tx: Tx, state: SignInState) -> Self {
        Self {
            tx,
            state,
            accounts: Vec::new(),
            client_id: String::new(),
            client_secret: String::new(),
            form_error: None,
        }
    }

    pub fn emit(&mut self, input: SignInInput) {
        match input {
            SignInInput::SetState(state) => {
                if !matches!(state, SignInState::Setup { .. }) {
                    self.client_id.clear();
                    self.client_secret.clear();
                    self.form_error = None;
                }
                self.state = state;
            }
            SignInInput::SetAccounts(accounts) => self.accounts = accounts,
        }
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.set_max_width(480.0);
            ui.add_space((ui.available_height() * 0.18).max(20.0));
            ui.label(
                RichText::new(super::icons::TRAY)
                    .size(54.0)
                    .color(theme::accent()),
            );
            ui.add_space(8.0);
            ui.label(RichText::new("Welcome to Gmail Native").size(24.0).strong());
            ui.add_space(8.0);

            let state = self.state.clone();
            match state {
                SignInState::Idle => {
                    ui.label(
                        "Connect your Google account. Authorization happens in your web \
                         browser, and your password is never shared with this app.",
                    );
                    self.buttons(ui, "Sign in with Google", true);
                }
                SignInState::Busy(message) => {
                    ui.label(message);
                    ui.add_space(10.0);
                    ui.spinner();
                }
                SignInState::Failed(message) => {
                    ui.colored_label(ui.visuals().error_fg_color, message);
                    self.buttons(ui, "Try again", true);
                }
                SignInState::Setup { can_cancel, error } => {
                    ui.label(SETUP_HELP);
                    ui.add_space(10.0);
                    if let Some(message) = error.as_ref().or(self.form_error.as_ref()) {
                        ui.colored_label(ui.visuals().error_fg_color, message);
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut self.client_id)
                            .hint_text("Client ID")
                            .desired_width(f32::INFINITY),
                    );
                    let secret = ui.add(
                        egui::TextEdit::singleline(&mut self.client_secret)
                            .hint_text("Client secret")
                            .password(true)
                            .desired_width(f32::INFINITY),
                    );
                    let submit =
                        secret.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.button("Open Google Cloud Console").clicked() {
                        self.tx.emit(WindowInput::OpenConsole);
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if can_cancel {
                            if ui.button("Cancel").clicked() {
                                self.tx.emit(WindowInput::OAuthSetupCancelled);
                            }
                            if ui.button("Remove stored client").clicked() {
                                self.tx.emit(WindowInput::OAuthForgetRequested);
                            }
                        }
                        let save =
                            ui.add(egui::Button::new("Save and continue").fill(theme::accent()));
                        if save.clicked() || submit {
                            match credential_store::validate(&self.client_id, &self.client_secret) {
                                Ok(client) => {
                                    self.form_error = None;
                                    self.tx.emit(WindowInput::OAuthSaveRequested(client));
                                }
                                Err(message) => self.form_error = Some(message),
                            }
                        }
                    });
                }
            }
        });
        let _ = Layout::top_down(Align::Center);
    }

    fn buttons(&mut self, ui: &mut Ui, label: &str, enabled: bool) {
        ui.add_space(12.0);
        for email in self.accounts.clone() {
            if ui.button(format!("Continue as {email}")).clicked() {
                self.tx.emit(WindowInput::SwitchAccount(email));
            }
        }
        ui.add_space(4.0);
        if ui
            .add_enabled(
                enabled,
                egui::Button::new(RichText::new(label).strong()).fill(theme::accent()),
            )
            .clicked()
        {
            self.tx.emit(WindowInput::SignInRequested);
        }
        ui.add_space(4.0);
        if ui
            .add(
                egui::Button::new("Use a different OAuth client for the next account…")
                    .frame(false),
            )
            .on_hover_text(
                "Sign in with another Google OAuth client; accounts already signed in keep theirs",
            )
            .clicked()
        {
            self.tx.emit(WindowInput::OAuthChangeRequested);
        }
    }
}

#[allow(dead_code)]
fn _client_type(_: OAuthClient) {}
