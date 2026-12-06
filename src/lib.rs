//! Gmail Native as a library, so two binaries can share it:
//!
//! - `gmail-native` (`src/main.rs`): the full GTK4 / libadwaita client.
//! - `gmail-native-notifier` (`src/bin/notifier.rs`): a GTK-free background process that
//!   polls for new mail and shows notifications via `notify-send` while the window is
//!   closed, so the desktop app does not have to stay resident (GTK, libadwaita, Pango,
//!   Cairo…) just to tell you mail arrived. It links only `gmail`, `models`, `config`,
//!   `secret_store`, `ipc` and `errors` — never `ui` or `app` — so none of GTK is ever
//!   initialised in that process.
//!
//! `pub(crate)` items still resolve across this boundary: both binaries are part of the
//! same crate (`gmail_native`), just entered through different `main`s.

pub mod app;
pub mod config;
pub mod db;
pub mod errors;
pub mod gmail;
pub mod ipc;
pub mod mail;
pub mod models;
pub mod secret_store;
pub mod services;
pub mod session;
pub mod store;
pub mod sync;
pub mod ui;
