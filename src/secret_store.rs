//! Process-wide Secret Service credential store (GNOME Keyring / KWallet).
//!
//! `keyring` 4 split the old all-in-one crate into `keyring-core` (the `Entry` API) and
//! one crate per credential store. This module wires the D-Bus Secret Service store, the
//! same libdbus backend `keyring` 3 used with `sync-secret-service`, as the default store
//! and is the only place that builds an [`Entry`], so every secret (refresh tokens, the
//! OAuth client, the cache key) goes through one initialisation path.

use std::sync::Mutex;

pub use keyring_core::{Entry, Error};

/// Whether the default store has been installed. A failed attempt is *not* remembered:
/// the keyring may simply not be running yet, so the next call tries again.
static STORE_READY: Mutex<bool> = Mutex::new(false);

/// Builds the keyring entry for `service` / `user`, installing the default store first.
pub fn entry(service: &str, user: &str) -> Result<Entry, Error> {
    ensure_store()?;
    Entry::new(service, user)
}

fn ensure_store() -> Result<(), Error> {
    // A poisoned lock only means another thread panicked after the flag was written;
    // the flag itself is still meaningful.
    let mut ready = STORE_READY.lock().unwrap_or_else(|e| e.into_inner());
    if !*ready {
        let store = dbus_secret_service_keyring_store::Store::new()?;
        keyring_core::set_default_store(store);
        *ready = true;
    }
    Ok(())
}
