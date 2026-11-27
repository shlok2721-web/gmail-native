//! Process start-up: logging, configuration, global CSS, theme, then the main window.

use relm4::gtk::{self, gdk};
use relm4::RelmApp;
use tracing_subscriber::EnvFilter;

use crate::config::Config;
use crate::ui;
use crate::ui::window::Window;

pub const APP_ID: &str = "io.github.gmailnative.GmailNative";
pub const APP_NAME: &str = "Gmail Native";

const STYLESHEET: &str = include_str!("../data/styles/style.css");

pub fn run() {
    init_logging();

    let config = Config::load();

    // `RelmApp::new` initialises GTK and libadwaita, so the display exists after it.
    let app = RelmApp::new(APP_ID);
    install_stylesheet();
    ui::icons::install_icon_directory();
    gtk::Window::set_default_icon_name(APP_ID);
    ui::apply_color_scheme(config.color_scheme);

    app.run::<Window>(config);
}

fn init_logging() {
    // Never log tokens, message bodies or attachment contents (see security notes).
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("gmail_native=info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

fn install_stylesheet() {
    let Some(display) = gdk::Display::default() else {
        tracing::warn!("no display available; skipping stylesheet");
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(STYLESHEET);
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}
