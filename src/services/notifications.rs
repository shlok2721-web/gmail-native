//! Desktop notifications through the operating system's own mechanism: the freedesktop
//! notification service on Linux, toast notifications on Windows, the notification centre on
//! macOS (all through `notify-rust`; no GTK or GIO).
//!
//! On Linux a click on a notification is reported back (`on_click` with the conversation id,
//! empty meaning "just show the window"). Windows and macOS toasts are shown without click
//! handling; opening the window from the taskbar or dock works as usual.

use crate::models::notify::Notice;

const APP_NAME: &str = "Gmail Native";
/// How long a notification stays up, in milliseconds.
const EXPIRE_MS: u32 = 15_000;

/// FNV-1a hash of the notice key, used as a replace id so a newer notice about the same
/// conversation replaces the older one instead of stacking.
#[cfg(all(unix, not(target_os = "macos")))]
fn replace_id(key: &str) -> u32 {
    let mut hash: u32 = 2_166_136_261;
    for byte in key.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(16_777_619);
    }
    hash.max(1)
}

/// Shows `notice` and blocks until it is dismissed, clicked or expires. Call from a thread
/// that may block (a plain `std::thread` or `spawn_blocking`).
pub fn show_blocking(notice: &Notice, on_click: impl FnOnce(String)) {
    let mut note = notify_rust::Notification::new();
    note.appname(APP_NAME)
        .summary(&notice.title)
        .timeout(notify_rust::Timeout::Milliseconds(EXPIRE_MS));
    if !notice.body.is_empty() {
        note.body(&notice.body);
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        note.id(replace_id(&notice.key));
        let thread = notice.thread.as_ref().map(|id| id.as_str().to_owned());
        if thread.is_some() {
            note.action("default", "Open");
        }
        match note.show() {
            Ok(handle) => {
                handle.wait_for_action(|action| {
                    if action == "default" {
                        on_click(thread.clone().unwrap_or_default());
                    }
                });
            }
            Err(error) => tracing::warn!(%error, "could not show a notification"),
        }
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        let _ = on_click;
        if let Err(error) = note.show() {
            tracing::warn!(%error, "could not show a notification");
        }
    }
}

/// Shows `notice` on its own thread; `on_click` runs there when the person clicks it.
pub fn send(notice: Notice, on_click: impl FnOnce(String) + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("gmail-native-notice".into())
        .spawn(move || show_blocking(&notice, on_click));
    if let Err(error) = spawned {
        tracing::warn!(%error, "could not start the notification thread");
    }
}
