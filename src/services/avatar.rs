//! Profile-photo thumbnails: 64x64, one per address, kept in `db::profiles`.
//!
//! Resizing and re-encoding use gdk-pixbuf, which GTK already links in, so there is no
//! extra image crate and no ImageMagick to install: decode whatever the server sent, cut
//! the largest centred square out of it, scale that to 64x64 and write it back as PNG.

use relm4::gtk::gdk_pixbuf::prelude::PixbufLoaderExt;
use relm4::gtk::gdk_pixbuf::{InterpType, PixbufLoader};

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
/// Every failure (no scope granted, offline, not an image) just returns `false`: the
/// person sees initials instead of a photo, which is a fine fallback.
pub async fn refresh(client: &GmailClient, email: &str) -> bool {
    let key = email.to_owned();
    let stored = tokio::task::spawn_blocking(move || profiles::avatar(&key))
        .await
        .ok()
        .flatten();
    if let Some(stored) = stored {
        if chrono::Utc::now().timestamp() - stored.saved_at < REFRESH_AFTER_SECS {
            return false;
        }
    }

    let Ok(Some(url)) = client.profile_picture_url().await else {
        return false;
    };
    let Ok(bytes) = client.download_picture(&url).await else {
        return false;
    };
    let key = email.to_owned();
    tokio::task::spawn_blocking(move || {
        make_thumbnail(&bytes).is_some_and(|png| profiles::save_avatar(&key, &png).is_ok())
    })
    .await
    .unwrap_or(false)
}

/// The stored thumbnails of `emails`, in the same order (`None` where there is none).
/// Blocking; call from `spawn_blocking`.
pub fn stored_thumbnails(emails: &[String]) -> Vec<Option<Vec<u8>>> {
    emails
        .iter()
        .map(|email| profiles::avatar(email).map(|stored| stored.png))
        .collect()
}
