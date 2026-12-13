//! The top bar: sidebar toggle, search, account menu, settings and shortcut help.

use egui::{Align, Layout, RichText, Ui};

use crate::models::account::{Account, AccountEntry};

use super::app::WindowInput;
use super::icons;
use super::images::Avatars;
use super::msg::Tx;
use super::widgets::{avatar, icon_button};

pub enum HeaderInput {
    SetAccount(Option<Account>),
    SetAccounts {
        current: Option<String>,
        accounts: Vec<AccountEntry>,
    },
    FocusSearch,
}

pub struct Header {
    tx: Tx,
    account: Option<Account>,
    current: Option<String>,
    accounts: Vec<AccountEntry>,
    search: String,
    focus_search: bool,
}

impl Header {
    pub fn new(tx: Tx) -> Self {
        Self {
            tx,
            account: None,
            current: None,
            accounts: Vec::new(),
            search: String::new(),
            focus_search: false,
        }
    }

    pub fn emit(&mut self, input: HeaderInput) {
        match input {
            HeaderInput::SetAccount(account) => self.account = account,
            HeaderInput::SetAccounts { current, accounts } => {
                self.current = current;
                self.accounts = accounts;
            }
            HeaderInput::FocusSearch => self.focus_search = true,
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, sidebar_visible: bool, avatars: &Avatars) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if icon_button(ui, icons::LIST, "Show or hide the sidebar").clicked() {
                self.tx.emit(WindowInput::ToggleSidebar(!sidebar_visible));
            }
            ui.label(RichText::new("Gmail").strong().size(18.0));

            let width = (ui.available_width() - 190.0).clamp(120.0, 620.0);
            ui.add_space(8.0);
            let search = ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text(format!("{}  Search mail", icons::MAGNIFYING_GLASS))
                    .desired_width(width),
            );
            if std::mem::take(&mut self.focus_search) {
                search.request_focus();
            }
            if search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                self.tx
                    .emit(WindowInput::Search(self.search.trim().to_owned()));
            }
            if search.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                if !self.search.is_empty() {
                    self.search.clear();
                    self.tx.emit(WindowInput::Search(String::new()));
                }
                search.surrender_focus();
            }
            if !self.search.is_empty() && icon_button(ui, icons::X, "Clear search").clicked() {
                self.search.clear();
                self.tx.emit(WindowInput::Search(String::new()));
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.account_menu(ui, avatars);
                if icon_button(ui, icons::GEAR, "Settings").clicked() {
                    self.tx.emit(WindowInput::OpenSettings);
                }
                if icon_button(ui, icons::KEYBOARD, "Keyboard shortcuts").clicked() {
                    self.tx.emit(WindowInput::OpenShortcuts);
                }
            });
        });
    }

    fn account_menu(&mut self, ui: &mut Ui, avatars: &Avatars) {
        let email = self
            .account
            .as_ref()
            .map(|a| a.email_address.clone())
            .unwrap_or_default();
        let name = self
            .account
            .as_ref()
            .map(|a| a.display_name.clone())
            .unwrap_or_default();
        let button = super::widgets::flat_until_hovered(ui, |ui| {
            ui.add(
                egui::Button::new("")
                    .frame(true)
                    .corner_radius(17.0)
                    .min_size(egui::vec2(34.0, 34.0)),
            )
        });
        let rect = button.rect.shrink(2.0);
        let mut painter_ui = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        avatar(&mut painter_ui, avatars, &email, &name, rect.height());
        egui::Popup::menu(&button).show(|ui| {
            ui.set_min_width(240.0);
            ui.label(RichText::new(&name).strong());
            ui.weak(&email);
            ui.separator();
            for entry in self.accounts.clone() {
                if Some(&entry.email) == self.current.as_ref() {
                    continue;
                }
                ui.horizontal(|ui| {
                    avatar(ui, avatars, &entry.email, &entry.display_name, 24.0);
                    if ui.button(&entry.email).clicked() {
                        self.tx
                            .emit(WindowInput::SwitchAccount(entry.email.clone()));
                        ui.close();
                    }
                });
            }
            if ui
                .button(format!("{}  Add another account", icons::PLUS))
                .clicked()
            {
                self.tx.emit(WindowInput::AddAccountRequested);
                ui.close();
            }
            ui.separator();
            if ui
                .button(format!("{}  Sign out", icons::SIGN_OUT))
                .clicked()
            {
                self.tx.emit(WindowInput::SignOutRequested);
                ui.close();
            }
            if ui.button("Quit").clicked() {
                self.tx.emit(WindowInput::Quit);
                ui.close();
            }
        });
    }
}
