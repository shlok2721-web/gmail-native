//! The SQLCipher database key: 32 random bytes, generated once per account, stored in
//! the system credential store (same mechanism as the refresh token in
//! `gmail::token_store`, but a different keyring entry so the two are deleted and
//! rotated independently). The key itself never touches disk outside the keyring and
//! is never logged; only its presence/absence is.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rand::RngCore;

use crate::errors::{AppError, Result};

/// A service name distinct from `gmail::token_store::SERVICE`, so wiping the cache key
/// can never be confused with (or accidentally delete) the OAuth refresh token.
const SERVICE: &str = "io.github.gmailnative.GmailNative.CacheKey";
const KEY_BYTES: usize = 32;

fn keyring_error(error: impl std::fmt::Display) -> AppError {
    AppError::Keyring(error.to_string())
}

fn from_keyring(error: crate::secret_store::Error) -> AppError {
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

async fn blocking<T, F>(work: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(keyring_error)?
}

/// Returns the existing key for `account`, or generates, stores and returns a fresh
/// random one if none exists yet (first run, or after a previous sign-out deleted it).
/// The key is returned as the raw bytes SQLCipher's `PRAGMA key` wants (see
/// `db::open`), never as the base64 text that sits in the keyring entry.
pub async fn load_or_create(account: &str) -> Result<[u8; KEY_BYTES]> {
    let account = account.to_owned();
    let encoded = blocking(move || {
        let entry = crate::secret_store::entry(SERVICE, &account).map_err(from_keyring)?;
        match entry.get_password() {
            Ok(existing) => Ok(existing),
            Err(crate::secret_store::Error::NoEntry) => {
                let mut bytes = [0u8; KEY_BYTES];
                rand::thread_rng().fill_bytes(&mut bytes);
                let encoded = STANDARD.encode(bytes);
                entry.set_password(&encoded).map_err(from_keyring)?;
                Ok(encoded)
            }
            Err(error) => Err(from_keyring(error)),
        }
    })
    .await?;

    let bytes = STANDARD
        .decode(encoded.trim())
        .map_err(|_| AppError::Keyring("the stored cache key was unreadable".to_owned()))?;
    bytes
        .try_into()
        .map_err(|_| AppError::Keyring("the stored cache key had the wrong length".to_owned()))
}

/// Removes the key (sign-out). Without it the SQLCipher file left on disk, if any, is
/// unreadable ciphertext, so deleting the key is itself a safe "forget this mailbox"
/// even before the file is also deleted (see `db::delete_for_account`).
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
