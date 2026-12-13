//! Everything that differs between operating systems, in one place: where files live, how a
//! link is opened, and the shared background async runtime.
//!
//! Nothing here depends on a desktop environment (no GTK, GIO, GNOME or D-Bus API is used
//! directly), so the same code runs on Linux, Windows and macOS.

use std::future::Future;
use std::path::PathBuf;
use std::sync::OnceLock;

use tokio::runtime::{Builder, Handle};
use tokio::task::JoinHandle;

const APP_DIR: &str = "gmail-native";

/// `~/.config/gmail-native` (Linux), `%APPDATA%\gmail-native` (Windows),
/// `~/Library/Application Support/gmail-native` (macOS).
pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(APP_DIR)
}

/// `~/.local/share/gmail-native` (Linux), `%APPDATA%\gmail-native` (Windows), ...
pub fn data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(APP_DIR)
}

/// A private, ephemeral directory for the small hand-off files in `ipc`.
pub fn runtime_dir() -> PathBuf {
    let base = dirs::runtime_dir()
        .or_else(dirs::cache_dir)
        .unwrap_or_else(std::env::temp_dir);
    base.join(APP_DIR)
}

/// Opens `uri` in the user's default browser / mail client. Only `http`, `https` and
/// `mailto` are ever handed to the operating system.
pub fn open_uri(uri: &str) -> std::io::Result<()> {
    let allowed = url::Url::parse(uri.trim())
        .map(|u| matches!(u.scheme(), "http" | "https" | "mailto"))
        .unwrap_or(false);
    if !allowed {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "refusing to open a link with an unexpected scheme",
        ));
    }
    open::that_detached(uri.trim())
}

/// Query parameters that exist only to tell the sender who clicked and where from.
const TRACKING_PARAMS: &[&str] = &[
    "fbclid",
    "gclid",
    "gclsrc",
    "dclid",
    "msclkid",
    "yclid",
    "mc_eid",
    "mc_cid",
    "_hsenc",
    "_hsmi",
    "mkt_tok",
    "igshid",
    "oly_enc_id",
    "oly_anon_id",
    "vero_id",
    "vero_conv",
    "wickedid",
];

/// Removes well-known tracking parameters (`utm_*`, `fbclid`, `gclid`, `mc_eid`, ...) from an
/// `http(s)` link before it is opened. Anything else, including other schemes, is returned
/// unchanged. Redirect-style trackers that hide the identifier in the path cannot be cleaned.
pub fn strip_tracking_params(uri: &str) -> String {
    let trimmed = uri.trim();
    let Ok(mut url) = url::Url::parse(trimmed) else {
        return trimmed.to_owned();
    };
    if !matches!(url.scheme(), "http" | "https") || url.query().is_none() {
        return trimmed.to_owned();
    }
    let all: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let kept: Vec<&(String, String)> = all
        .iter()
        .filter(|(key, _)| {
            let key = key.to_ascii_lowercase();
            !(key.starts_with("utm_") || TRACKING_PARAMS.contains(&key.as_str()))
        })
        .collect();
    if kept.len() == all.len() {
        return trimmed.to_owned();
    }
    if kept.is_empty() {
        url.set_query(None);
    } else {
        url.query_pairs_mut()
            .clear()
            .extend_pairs(kept.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    }
    url.to_string()
}

static RUNTIME: OnceLock<Handle> = OnceLock::new();

/// The process-wide async runtime: a single dedicated thread (plus tokio's blocking pool for
/// SQLite and file work). Started lazily on first use.
pub fn runtime() -> &'static Handle {
    RUNTIME.get_or_init(|| {
        let rt = Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("could not start the async runtime");
        let handle = rt.handle().clone();
        std::thread::Builder::new()
            .name("gmail-native-async".into())
            .spawn(move || {
                // Parks forever, driving every spawned task.
                rt.block_on(std::future::pending::<()>());
            })
            .expect("could not start the async thread");
        handle
    })
}

/// Spawns `future` on the shared runtime.
pub fn spawn<F>(future: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    runtime().spawn(future)
}

#[cfg(test)]
mod tests {
    use super::strip_tracking_params;

    #[test]
    fn removes_tracking_parameters_and_keeps_the_rest() {
        assert_eq!(
            strip_tracking_params(
                "https://shop.example/p?id=7&utm_source=mail&fbclid=abc&color=red"
            ),
            "https://shop.example/p?id=7&color=red"
        );
        assert_eq!(
            strip_tracking_params("https://shop.example/p?utm_campaign=x&mc_eid=1"),
            "https://shop.example/p"
        );
    }

    #[test]
    fn leaves_clean_links_and_other_schemes_alone() {
        assert_eq!(
            strip_tracking_params("https://shop.example/p?id=7"),
            "https://shop.example/p?id=7"
        );
        assert_eq!(
            strip_tracking_params("mailto:a@example.com?subject=utm_x"),
            "mailto:a@example.com?subject=utm_x"
        );
        assert_eq!(strip_tracking_params("not a url"), "not a url");
    }
}
