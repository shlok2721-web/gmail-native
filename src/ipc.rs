//! Hand-off between the window and the background notifier, with no D-Bus, GIO, signals or
//! `/proc` involved, so it behaves the same on Linux, Windows and macOS. Only a couple of
//! small files in the per-user runtime directory and OS file locks are used.
//!
//! * The window holds an exclusive lock on `gui.lock` for as long as it runs ([`GuiLock`]).
//!   The background notifier looks at that lock on every tick and quits as soon as a window
//!   exists, so the two are never polling Gmail at the same time. A lock is released by the
//!   operating system even if the window crashes, so nothing can get stuck.
//! * The notifier holds `notifier.lock` ([`NotifierLock`]), so a second one never starts.
//! * [`write_pending_open`] / [`take_pending_open`]: when a notification is clicked while no
//!   window is open, the notifier records the conversation id and starts the window, which
//!   reads (and deletes) it at start-up.
//!
//! Everything here is best effort: a failure only means a notification click does not raise
//! the window, never a crash.

use std::fs::{self, File, OpenOptions};
use std::path::PathBuf;
use std::process::{Command, Stdio};

const PENDING_OPEN_FILE: &str = "pending-open-thread";
const GUI_LOCK_FILE: &str = "gui.lock";
const NOTIFIER_LOCK_FILE: &str = "notifier.lock";

/// The command-line flag that makes the executable run as the headless notifier.
pub const BACKGROUND_FLAG: &str = "--background";

fn runtime_dir() -> PathBuf {
    crate::platform::runtime_dir()
}

fn ensure_runtime_dir() -> std::io::Result<PathBuf> {
    let dir = runtime_dir();
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn open_lock_file(name: &str) -> std::io::Result<File> {
    let dir = ensure_runtime_dir()?;
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(name))
}

/// A held lock; dropping it (or the process ending) releases it.
#[derive(Debug)]
pub struct HeldLock {
    _file: File,
}

fn try_hold(name: &str) -> Option<HeldLock> {
    let file = open_lock_file(name).ok()?;
    file.try_lock().ok()?;
    Some(HeldLock { _file: file })
}

/// Whether some process currently holds `name`.
fn is_held(name: &str) -> bool {
    let Ok(file) = open_lock_file(name) else {
        return false;
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(_) => true,
    }
}

/// Marks this process as "the window is open". Keep the value alive for the whole run.
pub fn hold_gui_lock() -> Option<HeldLock> {
    try_hold(GUI_LOCK_FILE)
}

/// Whether a window is currently open.
pub fn gui_is_running() -> bool {
    is_held(GUI_LOCK_FILE)
}

/// Claims the single background-notifier slot; `None` if one is already running.
pub fn hold_notifier_lock() -> Option<HeldLock> {
    try_hold(NOTIFIER_LOCK_FILE)
}

// ---- click-to-open: the notifier tells the window which conversation to show -------------

/// Records that `thread_id` should be opened the next time the window starts. An empty id
/// just means "show the window".
pub fn write_pending_open(thread_id: &str) {
    let Ok(dir) = ensure_runtime_dir() else {
        return;
    };
    if let Err(error) = crate::store::write_private(&dir.join(PENDING_OPEN_FILE), thread_id) {
        tracing::warn!(%error, "could not record the clicked conversation");
    }
}

/// Reads and removes the pending conversation id, if any.
pub fn take_pending_open() -> Option<String> {
    let path = runtime_dir().join(PENDING_OPEN_FILE);
    let text = fs::read_to_string(&path).ok()?;
    let _ = fs::remove_file(&path);
    Some(text.trim().to_owned())
}

// ---- starting the other half ---------------------------------------------------------------

fn detach(command: &mut Command) -> &mut Command {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own process group, so it is not taken down with the window's terminal.
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    command
}

/// Starts the background notifier (this same executable with [`BACKGROUND_FLAG`]), detached.
/// Does nothing if one is already running.
pub fn spawn_daemon() {
    if is_held(NOTIFIER_LOCK_FILE) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    match detach(Command::new(exe).arg(BACKGROUND_FLAG)).spawn() {
        Ok(_child) => tracing::info!("started the background notifier"),
        Err(error) => tracing::warn!(%error, "could not start the background notifier"),
    }
}

/// Starts the window, detached, so a clicked notification's process can exit right after.
pub fn relaunch_main() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if let Err(error) = detach(&mut Command::new(exe)).spawn() {
        tracing::warn!(%error, "could not reopen the window");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_lock_is_seen_by_a_second_handle_and_released_on_drop() {
        let name = format!("test-{}.lock", std::process::id());
        let held = try_hold(&name).expect("first lock");
        assert!(is_held(&name));
        assert!(try_hold(&name).is_none());
        drop(held);
        assert!(!is_held(&name));
        let _ = fs::remove_file(runtime_dir().join(&name));
    }
}
