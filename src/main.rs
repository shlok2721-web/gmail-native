//! Gmail Native — a Gmail-only, native GTK4 / libadwaita desktop client.

mod app;
mod config;
mod db;
mod errors;
mod gmail;
mod mail;
mod models;
mod secret_store;
mod services;
mod session;
mod store;
mod sync;
mod ui;

fn main() {
    app::run();
}
