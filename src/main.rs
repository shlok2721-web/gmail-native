//! Gmail Native — a Gmail-only, native GTK4 / libadwaita desktop client.

mod app;
mod config;
mod errors;
mod gmail;
mod models;
mod services;
mod session;
mod store;
mod ui;

fn main() {
    app::run();
}
