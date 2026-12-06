//! Welcome / sign-in page, also used while restoring a saved session.
//!
//! When no Google OAuth client is known yet, the page turns into a short setup form. The
//! client ID and secret typed there go straight to the Secret Service (GNOME Keyring); the
//! window does the saving, this component only validates the shape of the input.

use relm4::adw::prelude::*;
use relm4::prelude::*;
use relm4::{adw, gtk};

use crate::gmail::auth::OAuthClient;
use crate::gmail::credential_store;
use crate::ui::icons::Icon;

pub struct SignIn {
    state: SignInState,
    /// Accounts already signed in on this computer; one click re-opens them.
    accounts: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum SignInState {
    Idle,
    /// A sign-in or restore is in progress; the text says what the user should do.
    Busy(String),
    Failed(String),
    /// The OAuth client form. `can_cancel` is true when a client already exists and the
    /// user opened the form to replace it; `error` is shown above the fields.
    Setup {
        can_cancel: bool,
        error: Option<String>,
    },
}

#[derive(Debug)]
pub enum SignInInput {
    SetState(SignInState),
    /// The emails of the saved accounts, offered as "continue as" buttons.
    SetAccounts(Vec<String>),
}

#[derive(Debug)]
pub enum SignInOutput {
    SignInRequested,
    /// Validated client credentials, to be stored in the keyring.
    SaveClient(OAuthClient),
    /// Open the form to replace the stored client.
    ChangeClient,
    /// Leave the form without changing anything.
    CancelSetup,
    /// Delete the stored client from the keyring.
    ForgetClient,
    /// Open the Google Cloud Console credentials page in the browser.
    OpenConsole,
    /// Continue with an account that is already saved (no new browser consent).
    UseAccount(String),
}

pub struct SignInWidgets {
    saved: gtk::Box,
    page: adw::StatusPage,
    sign_in: gtk::Button,
    change_client: gtk::Button,
    form: adw::Clamp,
    error: gtk::Label,
    client_id: adw::EntryRow,
    client_secret: adw::PasswordEntryRow,
    cancel: gtk::Button,
    forget: gtk::Button,
}

const SETUP_HELP: &str = "Gmail Native uses your own Google Cloud project, so no one else sees \
your mail traffic. In the Google Cloud Console enable the Gmail API, then create an OAuth \
client of type “Desktop app” and paste its client ID and secret below. They are stored in \
your system keyring (GNOME Keyring), never in a file. Each account remembers the client it \
signed in with, so different accounts can use different clients.";

impl SimpleComponent for SignIn {
    type Init = SignInState;
    type Input = SignInInput;
    type Output = SignInOutput;
    type Root = adw::ToolbarView;
    type Widgets = SignInWidgets;

    fn init_root() -> Self::Root {
        adw::ToolbarView::new()
    }

    fn init(
        state: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        // An empty flat header keeps the window draggable and shows window controls.
        let bar = adw::HeaderBar::new();
        bar.add_css_class("flat");
        bar.set_title_widget(Some(&gtk::Label::new(None)));
        root.add_top_bar(&bar);

        let sign_in = gtk::Button::with_label("Sign in with Google");
        sign_in.add_css_class("pill");
        sign_in.add_css_class("suggested-action");
        sign_in.set_halign(gtk::Align::Center);
        {
            let sender = sender.clone();
            sign_in.connect_clicked(move |_| {
                let _ = sender.output(SignInOutput::SignInRequested);
            });
        }

        let change_client = gtk::Button::with_label("Use a different OAuth client for the next account…");
        change_client.add_css_class("flat");
        change_client.set_halign(gtk::Align::Center);
        change_client.set_tooltip_text(Some(
            "Sign in with another Google OAuth client; accounts already signed in keep theirs",
        ));
        {
            let sender = sender.clone();
            change_client.connect_clicked(move |_| {
                let _ = sender.output(SignInOutput::ChangeClient);
            });
        }

        // ---- setup form ----
        let error = gtk::Label::new(None);
        error.set_wrap(true);
        error.set_xalign(0.0);
        error.add_css_class("gm-setup-error");
        error.set_visible(false);

        let client_id = adw::EntryRow::new();
        client_id.set_title("Client ID");
        let client_secret = adw::PasswordEntryRow::new();
        client_secret.set_title("Client secret");

        let rows = gtk::ListBox::new();
        rows.add_css_class("boxed-list");
        rows.set_selection_mode(gtk::SelectionMode::None);
        rows.append(&client_id);
        rows.append(&client_secret);

        let console = gtk::Button::with_label("Open Google Cloud Console");
        console.add_css_class("flat");
        {
            let sender = sender.clone();
            console.connect_clicked(move |_| {
                let _ = sender.output(SignInOutput::OpenConsole);
            });
        }

        let save = gtk::Button::with_label("Save and continue");
        save.add_css_class("suggested-action");
        save.add_css_class("pill");
        {
            let sender = sender.clone();
            let (id_row, secret_row) = (client_id.clone(), client_secret.clone());
            let save_error = error.clone();
            let submit = move || match credential_store::validate(
                id_row.text().as_str(),
                secret_row.text().as_str(),
            ) {
                Ok(client) => {
                    save_error.set_visible(false);
                    let _ = sender.output(SignInOutput::SaveClient(client));
                }
                Err(message) => {
                    save_error.set_label(&message);
                    save_error.set_visible(true);
                }
            };
            let submit = std::rc::Rc::new(submit);
            {
                let submit = submit.clone();
                save.connect_clicked(move |_| submit());
            }
            {
                let submit = submit.clone();
                client_secret.connect_entry_activated(move |_| submit());
            }
        }

        let cancel = gtk::Button::with_label("Cancel");
        cancel.add_css_class("flat");
        {
            let sender = sender.clone();
            cancel.connect_clicked(move |_| {
                let _ = sender.output(SignInOutput::CancelSetup);
            });
        }
        let forget = gtk::Button::with_label("Remove stored client");
        forget.add_css_class("flat");
        forget.add_css_class("destructive-action");
        {
            let sender = sender.clone();
            forget.connect_clicked(move |_| {
                let _ = sender.output(SignInOutput::ForgetClient);
            });
        }

        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        actions.set_halign(gtk::Align::Center);
        actions.append(&cancel);
        actions.append(&forget);
        actions.append(&save);

        let form = gtk::Box::new(gtk::Orientation::Vertical, 12);
        form.append(&error);
        form.append(&rows);
        form.append(&console);
        form.append(&actions);
        let clamp = adw::Clamp::builder().maximum_size(460).child(&form).build();

        // Saved accounts, filled by `update_view`.
        let saved = gtk::Box::new(gtk::Orientation::Vertical, 6);
        saved.set_halign(gtk::Align::Center);
        saved.set_visible(false);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        content.set_halign(gtk::Align::Fill);
        content.append(&saved);
        content.append(&sign_in);
        content.append(&change_client);
        content.append(&clamp);

        let page = adw::StatusPage::builder()
            .vexpand(true)
            .child(&content)
            .build();
        page.set_icon_name(Some(Icon::Inbox.name()));
        root.set_content(Some(&page));

        let widgets = SignInWidgets {
            saved,
            page,
            sign_in,
            change_client,
            form: clamp,
            error,
            client_id,
            client_secret,
            cancel,
            forget,
        };
        apply(&widgets, &state);
        ComponentParts {
            model: SignIn {
                state,
                accounts: Vec::new(),
            },
            widgets,
        }
    }

    fn update(&mut self, message: Self::Input, _sender: ComponentSender<Self>) {
        match message {
            SignInInput::SetState(state) => self.state = state,
            SignInInput::SetAccounts(accounts) => self.accounts = accounts,
        }
    }

    fn update_view(&self, widgets: &mut Self::Widgets, sender: ComponentSender<Self>) {
        apply(widgets, &self.state);

        // Saved accounts are only offered while the page is idle (or after a failure).
        while let Some(child) = widgets.saved.first_child() {
            widgets.saved.remove(&child);
        }
        let idle = matches!(self.state, SignInState::Idle | SignInState::Failed(_));
        widgets.saved.set_visible(idle && !self.accounts.is_empty());
        if idle {
            for email in &self.accounts {
                let button = gtk::Button::with_label(&format!("Continue as {email}"));
                button.add_css_class("pill");
                let (sender, email) = (sender.clone(), email.clone());
                button.connect_clicked(move |_| {
                    let _ = sender.output(SignInOutput::UseAccount(email.clone()));
                });
                widgets.saved.append(&button);
            }
        }
    }
}

fn apply(widgets: &SignInWidgets, state: &SignInState) {
    let page = &widgets.page;
    page.set_title("Welcome to Gmail Native");

    let setup = matches!(state, SignInState::Setup { .. });
    widgets.form.set_visible(setup);
    widgets.sign_in.set_visible(!setup);
    widgets
        .change_client
        .set_visible(matches!(state, SignInState::Idle | SignInState::Failed(_)));

    match state {
        SignInState::Idle => {
            page.set_description(Some(
                "Connect your Google account. Authorization happens in your web browser, and \
                 your password is never shared with this app.",
            ));
            widgets.sign_in.set_label("Sign in with Google");
            widgets.sign_in.set_sensitive(true);
            clear_form(widgets);
        }
        SignInState::Busy(message) => {
            page.set_description(Some(message));
            widgets.sign_in.set_label("Waiting…");
            widgets.sign_in.set_sensitive(false);
            widgets.change_client.set_visible(false);
        }
        SignInState::Failed(message) => {
            page.set_description(Some(message));
            widgets.sign_in.set_label("Try again");
            widgets.sign_in.set_sensitive(true);
            clear_form(widgets);
        }
        SignInState::Setup { can_cancel, error } => {
            page.set_description(Some(SETUP_HELP));
            widgets.cancel.set_visible(*can_cancel);
            widgets.forget.set_visible(*can_cancel);
            match error {
                Some(message) => {
                    widgets.error.set_label(message);
                    widgets.error.set_visible(true);
                }
                None => widgets.error.set_visible(false),
            }
        }
    }
}

/// Typed credentials never linger in widgets once the form is closed.
fn clear_form(widgets: &SignInWidgets) {
    widgets.client_id.set_text("");
    widgets.client_secret.set_text("");
    widgets.error.set_visible(false);
}
