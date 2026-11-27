//! Welcome / sign-in page, also used while restoring a saved session.

use relm4::gtk::prelude::*;
use relm4::prelude::*;
use relm4::{adw, gtk};

use crate::config::Config;
use crate::ui::icons::Icon;

pub struct SignIn {
    state: SignInState,
}

#[derive(Debug, Clone)]
pub enum SignInState {
    Idle,
    /// A sign-in or restore is in progress; the text says what the user should do.
    Busy(String),
    Failed(String),
    /// No Google OAuth client has been configured yet.
    NotConfigured,
}

#[derive(Debug)]
pub enum SignInInput {
    SetState(SignInState),
}

#[derive(Debug)]
pub enum SignInOutput {
    SignInRequested,
}

pub struct SignInWidgets {
    page: adw::StatusPage,
    button: gtk::Button,
}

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

        let button = gtk::Button::with_label("Sign in with Google");
        button.add_css_class("pill");
        button.add_css_class("suggested-action");
        button.set_halign(gtk::Align::Center);
        button.connect_clicked(move |_| {
            let _ = sender.output(SignInOutput::SignInRequested);
        });

        let page = adw::StatusPage::builder()
            .vexpand(true)
            .child(&button)
            .build();
        page.set_icon_name(Some(Icon::Inbox.name()));
        root.set_content(Some(&page));

        let widgets = SignInWidgets { page, button };
        apply(&widgets, &state);
        ComponentParts {
            model: SignIn { state },
            widgets,
        }
    }

    fn update(&mut self, message: Self::Input, _sender: ComponentSender<Self>) {
        match message {
            SignInInput::SetState(state) => self.state = state,
        }
    }

    fn update_view(&self, widgets: &mut Self::Widgets, _sender: ComponentSender<Self>) {
        apply(widgets, &self.state);
    }
}

fn apply(widgets: &SignInWidgets, state: &SignInState) {
    let page = &widgets.page;
    let button = &widgets.button;
    page.set_title("Welcome to Gmail Native");

    match state {
        SignInState::Idle => {
            page.set_description(Some(
                "Connect your Google account. Authorization happens in your web browser, and \
                 your password is never shared with this app.",
            ));
            button.set_label("Sign in with Google");
            button.set_visible(true);
            button.set_sensitive(true);
        }
        SignInState::Busy(message) => {
            page.set_description(Some(message));
            button.set_label("Waiting…");
            button.set_visible(true);
            button.set_sensitive(false);
        }
        SignInState::Failed(message) => {
            page.set_description(Some(message));
            button.set_label("Try again");
            button.set_visible(true);
            button.set_sensitive(true);
        }
        SignInState::NotConfigured => {
            let description = format!(
                "No Google OAuth client is configured. Create a \"Desktop app\" OAuth client in \
                 the Google Cloud Console, then set client_id and client_secret under [oauth] in \
                 {} (or the GMAIL_NATIVE_CLIENT_ID / GMAIL_NATIVE_CLIENT_SECRET environment \
                 variables) and restart.",
                Config::path().display()
            );
            page.set_description(Some(&description));
            button.set_visible(false);
        }
    }
}
