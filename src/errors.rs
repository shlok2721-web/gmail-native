//! Application-wide error type.
//!
//! Errors that cross into the UI go through [`AppError::user_message`], which never
//! contains tokens, request URLs (search queries live in them) or message content.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),

    #[error("invalid configuration file: {0}")]
    ConfigParse(#[from] toml::de::Error),

    #[error("could not serialise configuration: {0}")]
    ConfigSerialize(#[from] toml::ser::Error),

    #[error("network error: {0}")]
    Http(reqwest::Error),

    #[error("Gmail API error {status}: {message}")]
    Api { status: u16, message: String },

    #[error("authorization failed: {0}")]
    Auth(String),

    #[error("the saved Google authorization is no longer valid")]
    AuthExpired,

    #[error("the saved authorization lacks a required permission")]
    InsufficientScope,

    #[error("not signed in")]
    NotSignedIn,

    #[error("secret storage error: {0}")]
    Keyring(String),

    #[error("local cache error: {0}")]
    Db(String),

    #[error("unexpected response from Gmail")]
    Decode,

    #[error("{0}")]
    Draft(#[from] crate::models::draft::DraftError),
}

impl From<reqwest::Error> for AppError {
    fn from(error: reqwest::Error) -> Self {
        // Strip the URL: it can contain the user's search query.
        AppError::Http(error.without_url())
    }
}

impl From<rusqlite::Error> for AppError {
    fn from(error: rusqlite::Error) -> Self {
        AppError::Db(error.to_string())
    }
}

impl AppError {
    /// True when the user simply needs to (re-)authorise; not worth an error banner.
    pub fn is_signed_out(&self) -> bool {
        matches!(
            self,
            AppError::NotSignedIn | AppError::AuthExpired | AppError::InsufficientScope
        )
    }

    pub fn user_message(&self) -> String {
        match self {
            AppError::Http(e) if e.is_connect() || e.is_timeout() => {
                "Couldn't reach Google. Check your internet connection and try again.".to_owned()
            }
            AppError::Http(_) => "A network error occurred while talking to Google.".to_owned(),
            AppError::Api { status, message } => {
                format!("Gmail returned an error ({status}): {message}")
            }
            AppError::Auth(message) => message.clone(),
            AppError::InsufficientScope => {
                "This version needs permission to change and send your mail. \
                 Please sign in again to grant it."
                    .to_owned()
            }
            AppError::AuthExpired | AppError::NotSignedIn => {
                "Your Google authorization has expired. Please sign in again.".to_owned()
            }
            AppError::Decode => "Gmail sent a response this app could not read.".to_owned(),
            AppError::Draft(error) => error.to_string(),
            AppError::Keyring(message) => {
                format!("Couldn't use the system keyring (Secret Service): {message}")
            }
            AppError::Db(_) => {
                "Couldn't read or write the local message cache. Mail still works over the \
                 network, but it will reload from Gmail each time until this is fixed."
                    .to_owned()
            }
            other => other.to_string(),
        }
    }
}

pub type Result<T> = std::result::Result<T, AppError>;
