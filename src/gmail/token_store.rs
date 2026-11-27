//! Refresh-token storage in the desktop Secret Service (GNOME Keyring / KWallet).
//! Tokens are never written to disk by this application and never logged.

use crate::errors::{AppError, Result};

const SERVICE: &str = "io.github.gmailnative.GmailNative";

fn keyring_error(error: impl std::fmt::Display) -> AppError {
    AppError::Keyring(error.to_string())
}

/// The keyring API is blocking (D-Bus), so it always runs on the blocking pool.
async fn blocking<T, F>(work: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| keyring_error(e))?
}

pub async fn save(account: &str, refresh_token: &str) -> Result<()> {
    let (account, token) = (account.to_owned(), refresh_token.to_owned());
    blocking(move || {
        keyring::Entry::new(SERVICE, &account)
            .and_then(|entry| entry.set_password(&token))
            .map_err(keyring_error)
    })
    .await
}

pub async fn load(account: &str) -> Result<Option<String>> {
    let account = account.to_owned();
    blocking(move || {
        let entry = keyring::Entry::new(SERVICE, &account).map_err(keyring_error)?;
        match entry.get_password() {
            Ok(token) => Ok(Some(token)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(keyring_error(error)),
        }
    })
    .await
}

pub async fn delete(account: &str) -> Result<()> {
    let account = account.to_owned();
    blocking(move || {
        let entry = keyring::Entry::new(SERVICE, &account).map_err(keyring_error)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(keyring_error(error)),
        }
    })
    .await
}
