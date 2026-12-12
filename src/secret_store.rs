//! Process-wide credential store, backed by the operating system's own vault:
//!
//! * Windows: Credential Manager
//! * macOS: Keychain
//! * Linux / BSD: the freedesktop Secret Service (GNOME Keyring, KWallet, KeePassXC, ...),
//!   reached through a pure-Rust client, so no libdbus and no GNOME library is linked.
//!
//! This is the only place that builds an [`Entry`], so every secret (refresh tokens, the OAuth
//! client, the cache key) goes through one initialisation path.

use std::sync::Mutex;

pub use keyring_core::{Entry, Error};

/// Whether the default store has been installed. A failed attempt is *not* remembered: the
/// vault may simply not be running yet, so the next call tries again.
static STORE_READY: Mutex<bool> = Mutex::new(false);

/// Builds the keyring entry for `service` / `user`, installing the default store first.
pub fn entry(service: &str, user: &str) -> Result<Entry, Error> {
    ensure_store()?;
    Entry::new(service, user)
}

fn ensure_store() -> Result<(), Error> {
    // A poisoned lock only means another thread panicked after the flag was written.
    let mut ready = STORE_READY.lock().unwrap_or_else(|e| e.into_inner());
    if !*ready {
        install_store()?;
        *ready = true;
    }
    Ok(())
}

#[cfg(windows)]
fn install_store() -> Result<(), Error> {
    keyring_core::set_default_store(windows_native_keyring_store::Store::new()?);
    Ok(())
}

#[cfg(target_os = "macos")]
fn install_store() -> Result<(), Error> {
    keyring_core::set_default_store(apple_native_keyring_store::keychain::Store::new()?);
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn install_store() -> Result<(), Error> {
    keyring_core::set_default_store(zbus_secret_service_keyring_store::Store::new()?);
    Ok(())
}
