//! Profile-photo thumbnails: 64x64, one per address, kept in `db::profiles`.
//!
//! Resizing and re-encoding use gdk-pixbuf, which GTK already links in, so there is no
//! extra image crate and no ImageMagick to install: decode whatever the server sent, cut
//! the largest centred square out of it, scale that to 64x64 and write it back as PNG.

use relm4::gtk::gdk_pixbuf::prelude::PixbufLoaderExt;
use relm4::gtk::gdk_pixbuf::{InterpType, PixbufLoader};

use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::db::profiles;
use crate::gmail::client::GmailClient;

/// Edge of the stored thumbnail in pixels. Small enough that a few hundred of them are
/// still only a few hundred kilobytes, sharp enough for a 36 px avatar on a HiDPI screen.
pub const THUMB_PX: i32 = 64;
/// A stored photo is looked at again after a week, so a changed profile picture follows.
const REFRESH_AFTER_SECS: i64 = 7 * 24 * 60 * 60;

/// Decodes `bytes` (any format gdk-pixbuf knows: JPEG, PNG, WebP, ...) and returns a
/// [`THUMB_PX`] square PNG, or `None` when the bytes are not an image.
///
/// Blocking and CPU-bound: call it from `spawn_blocking`.
pub fn make_thumbnail(bytes: &[u8]) -> Option<Vec<u8>> {
    let loader = PixbufLoader::new();
    loader.write(bytes).ok()?;
    loader.close().ok()?;
    let pixbuf = loader.pixbuf()?;

    let (width, height) = (pixbuf.width(), pixbuf.height());
    let side = width.min(height);
    if side <= 0 {
        return None;
    }
    let square = pixbuf.new_subpixbuf((width - side) / 2, (height - side) / 2, side, side);
    let thumb = square.scale_simple(THUMB_PX, THUMB_PX, InterpType::Hyper)?;
    thumb.save_to_bufferv("png", &[]).ok()
}

/// Makes sure `email` has a recent thumbnail: nothing happens when the stored one is
/// younger than a week, otherwise the account's current photo is downloaded, shrunk and
/// stored over the old one. Returns whether a new thumbnail was stored.
///
/// Every failure (no scope granted, offline, not an image) returns `false` and is logged
/// (`RUST_LOG=gmail_native=info`): the person sees initials instead of a photo, which is a fine
/// fallback, but the reason must not stay invisible.
pub async fn refresh(client: &GmailClient, email: &str) -> bool {
    let key = email.to_owned();
    let stored = tokio::task::spawn_blocking(move || profiles::avatar(&key))
        .await
        .ok()
        .flatten();
    if let Some(stored) = stored {
        if jiff::Timestamp::now().as_second() - stored.saved_at < REFRESH_AFTER_SECS {
            return false;
        }
    }

    let url = match client.profile_picture_url().await {
        Ok(Some(url)) => url,
        Ok(None) => {
            tracing::info!("profile photo: the account has no picture (initials are shown)");
            return false;
        }
        Err(error) => {
            // 401/403 here means the saved sign-in was granted before the photo scope existed,
            // or the "profile" box was unticked on Google's consent page. Signing out and in
            // again asks for it.
            tracing::warn!(
                %error,
                "profile photo: could not read the picture address; sign out and in again to grant the profile permission"
            );
            return false;
        }
    };
    let bytes = match client.download_picture(&url).await {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::warn!(%error, "profile photo: download failed");
            return false;
        }
    };
    let key = email.to_owned();
    let stored = tokio::task::spawn_blocking(move || match make_thumbnail(&bytes) {
        None => {
            tracing::warn!("profile photo: the download is not an image this system can decode");
            false
        }
        Some(png) => match profiles::save_avatar(&key, &png) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, "profile photo: could not store the thumbnail");
                false
            }
        },
    })
    .await
    .unwrap_or(false);
    if stored {
        tracing::info!("profile photo stored");
    }
    stored
}

/// The stored thumbnails of `emails`, in the same order (`None` where there is none).
/// Blocking; call from `spawn_blocking`.
pub fn stored_thumbnails(emails: &[String]) -> Vec<Option<Vec<u8>>> {
    emails
        .iter()
        .map(|email| profiles::avatar(email).map(|stored| stored.png))
        .collect()
}

// ---- photos of message senders ------------------------------------------------------------

/// Settings > Privacy: may sender photos be looked up on Gravatar?
static ONLINE_LOOKUP: AtomicBool = AtomicBool::new(false);
/// Addresses Gravatar has no picture for, so a conversation is not re-checked on every redraw.
static NO_PHOTO: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
/// A looked-up sender photo is fetched again after a month.
const SENDER_REFRESH_AFTER_SECS: i64 = 30 * 24 * 60 * 60;
const MAX_SENDER_PHOTO_BYTES: usize = 512 * 1024;

/// Turns the Gravatar lookup on or off (the "Show sender photos" setting).
pub fn set_online_lookup(enabled: bool) {
    ONLINE_LOOKUP.store(enabled, Ordering::Relaxed);
}

/// Gravatar's address hash: SHA-256 of the trimmed, lower-cased e-mail address.
fn gravatar_hash(email: &str) -> String {
    let digest = Sha256::digest(email.trim().to_ascii_lowercase().as_bytes());
    digest
        .iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

async fn fetch_gravatar(email: &str) -> Option<Vec<u8>> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .https_only(true)
                .timeout(Duration::from_secs(10))
                .user_agent("Gmail Native/0.5 (sender photos)")
                .build()
                .ok()
        })
        .as_ref()?;
    // `d=404`: answer "not found" instead of a generic picture when there is none.
    let url = format!(
        "https://gravatar.com/avatar/{}?s=128&d=404",
        gravatar_hash(email)
    );
    let response = client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let bytes = response.bytes().await.ok()?;
    (bytes.len() <= MAX_SENDER_PHOTO_BYTES).then(|| bytes.to_vec())
}

/// The thumbnail to show for a message sender: the stored one (your own account photo, or an
/// earlier lookup) or, when the setting allows, a fresh Gravatar lookup. `None` means "show
/// initials". Never blocks the caller's thread; await it from the runtime.
pub async fn sender_thumbnail(email: &str) -> Option<Vec<u8>> {
    let key = email.trim().to_ascii_lowercase();
    if key.is_empty() {
        return None;
    }
    let lookup_key = key.clone();
    let stored = tokio::task::spawn_blocking(move || profiles::avatar(&lookup_key))
        .await
        .ok()
        .flatten();
    let fresh = stored
        .as_ref()
        .is_some_and(|s| jiff::Timestamp::now().as_second() - s.saved_at < SENDER_REFRESH_AFTER_SECS);
    if let Some(stored) = &stored {
        if fresh || !ONLINE_LOOKUP.load(Ordering::Relaxed) {
            return Some(stored.png.clone());
        }
    }
    if !ONLINE_LOOKUP.load(Ordering::Relaxed) {
        return None;
    }
    let missing = NO_PHOTO.get_or_init(Default::default);
    if missing
        .lock()
        .map(|set| set.contains(&key))
        .unwrap_or(false)
    {
        return stored.map(|s| s.png);
    }
    let Some(bytes) = fetch_gravatar(&key).await else {
        if let Ok(mut set) = missing.lock() {
            set.insert(key);
        }
        return stored.map(|s| s.png);
    };
    let save_key = key.clone();
    let png = tokio::task::spawn_blocking(move || {
        let png = make_thumbnail(&bytes)?;
        profiles::save_avatar(&save_key, &png).ok()?;
        Some(png)
    })
    .await
    .ok()
    .flatten();
    png.or_else(|| stored.map(|s| s.png))
}
