//! Gmail Native: a small cross-platform Gmail client.
//!
//! * `gmail`, `models`, `db`, `sync`, `session`, `mail`: Gmail API, domain types, the encrypted
//!   local cache and the HTML-mail pipeline. Free of any UI toolkit and of any OS-specific API.
//! * `platform`, `secret_store`, `ipc`, `integration`, `services`: the few places that touch the operating
//!   system (paths, credential vault, notifications, process hand-off).
//! * `gui`: the egui user interface. `notifier`: the headless background mode.

pub mod config;
pub mod db;
pub mod errors;
pub mod gmail;
pub mod gui;
pub mod integration;
pub mod ipc;
pub mod mail;
pub mod models;
pub mod notifier;
pub mod platform;
pub mod secret_store;
pub mod services;
pub mod session;
pub mod store;
pub mod sync;

pub const APP_ID: &str = "io.github.gmailnative.GmailNative";
pub const APP_NAME: &str = "Gmail Native";
/// The project's home on GitHub, shown in Settings -> About.
pub const REPOSITORY_URL: &str = "https://github.com/shlok2721-web/gmail-native";

/// Logging for both modes. Never logs tokens, message bodies or attachment contents.
pub fn init_logging() {
    use tracing_subscriber::EnvFilter;
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("gmail_native=info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}
