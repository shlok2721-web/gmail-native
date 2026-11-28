//! Process start-up: logging, configuration, global CSS, theme, then the main window.

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk::{self, gdk};
use relm4::RelmApp;
use tracing_subscriber::EnvFilter;

use crate::config::Config;
use crate::ui;
use crate::ui::window::Window;

pub const APP_ID: &str = "io.github.gmailnative.GmailNative";
pub const APP_NAME: &str = "Gmail Native";

const STYLESHEET: &str = include_str!("../data/styles/style.css");
/// Named colours (surfaces, accent, status) for each appearance. GTK CSS has no
/// "prefers dark" query, so the matching one is swapped in when the scheme changes.
const PALETTE_DARK: &str = include_str!("../data/styles/palette-dark.css");
const PALETTE_LIGHT: &str = include_str!("../data/styles/palette-light.css");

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

    // Palette first, then the structural stylesheet, so the latter can use the named colours.
    let palette = gtk::CssProvider::new();
    palette.load_from_string(palette_for(adw::StyleManager::default().is_dark()));
    gtk::style_context_add_provider_for_display(
        &display,
        &palette,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    let provider = gtk::CssProvider::new();
    provider.load_from_string(STYLESHEET);
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    // Follow the system / Settings choice live.
    adw::StyleManager::default().connect_dark_notify(move |manager| {
        palette.load_from_string(palette_for(manager.is_dark()));
    });
}

fn palette_for(dark: bool) -> &'static str {
    if dark {
        PALETTE_DARK
    } else {
        PALETTE_LIGHT
    }
}
