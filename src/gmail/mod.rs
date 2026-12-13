//! Everything that talks to Google. No GTK types appear in this module.
//!
//! Network policy: only `accounts.google.com` (consent page, opened in the user's
//! browser), `oauth2.googleapis.com` (token exchange) and `gmail.googleapis.com`
//! (the REST API, including its `/upload/` endpoints on the same host) are ever contacted,
//! always over HTTPS. Compose, drafts and sending add no new host. The one addition is
//! the optional profile photo (`profile.rs`): `www.googleapis.com` (the `userinfo`
//! endpoint) and `*.googleusercontent.com` (the picture itself), both Google's, and
//! switched off by the "Show profile photos" setting.

pub mod actions;
pub mod attachments;
pub mod auth;
pub mod bodies;
pub mod client;
pub mod credential_store;
pub mod drafts;
pub mod history;
pub mod labels;
pub mod mime;
pub mod models;
pub mod profile;
pub mod quota;
pub mod send;
pub mod sendas;
pub mod threads;
pub mod token_store;
pub mod upload;

pub const API_BASE: &str = "https://gmail.googleapis.com/gmail/v1";
/// Media/multipart upload endpoints (message bodies are posted as `message/rfc822`).
pub const UPLOAD_BASE: &str = "https://gmail.googleapis.com/upload/gmail/v1";
