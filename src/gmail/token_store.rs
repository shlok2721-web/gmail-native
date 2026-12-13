//! Refresh-token storage in the operating system's credential store (Windows Credential Manager, macOS Keychain, Linux Secret Service).
//! Tokens are never written to disk by this application and never logged.
//!
//! The OAuth client credentials use the same service in [`super::credential_store`].

use crate::errors::{AppError, Result};

pub(super) const SERVICE: &str = "io.github.gmailnative.GmailNative";

pub(super) fn keyring_error(error: impl std::fmt::Display) -> AppError {
    AppError::Keyring(error.to_string())
}

/// Maps a keyring failure to something a person can act on. Neither variant carries a
/// secret: they describe the credential-store failure only.
pub(super) fn from_keyring(error: crate::secret_store::Error) -> AppError {
    match error {
        crate::secret_store::Error::NoStorageAccess(_)
        | crate::secret_store::Error::PlatformFailure(_) => AppError::Keyring(
            "the system credential store could not be reached. On Linux make sure a Secret Service \
                 provider (GNOME Keyring, KWallet, KeePassXC...) is running and unlocked, then try again."
                .to_owned(),
        ),
        other => keyring_error(other),
    }
}

/// The keyring API is blocking (OS vault calls), so it always runs on the blocking pool.
pub(super) async fn blocking<T, F>(work: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(keyring_error)?
}

pub async fn save(account: &str, refresh_token: &str) -> Result<()> {
    let (account, token) = (account.to_owned(), refresh_token.to_owned());
    blocking(move || {
        crate::secret_store::entry(SERVICE, &account)
            .and_then(|entry| entry.set_password(&token))
            .map_err(from_keyring)
    })
    .await
}

pub async fn load(account: &str) -> Result<Option<String>> {
    let account = account.to_owned();
    blocking(move || {
        let entry = crate::secret_store::entry(SERVICE, &account).map_err(from_keyring)?;
        match entry.get_password() {
            Ok(token) => Ok(Some(token)),
            Err(crate::secret_store::Error::NoEntry) => Ok(None),
            Err(error) => Err(from_keyring(error)),
        }
    })
    .await
}

pub async fn delete(account: &str) -> Result<()> {
    let account = account.to_owned();
    blocking(move || {
        let entry = crate::secret_store::entry(SERVICE, &account).map_err(from_keyring)?;
        match entry.delete_credential() {
            Ok(()) | Err(crate::secret_store::Error::NoEntry) => Ok(()),
            Err(error) => Err(from_keyring(error)),
        }
    })
    .await
}
