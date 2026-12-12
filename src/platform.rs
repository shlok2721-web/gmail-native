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
