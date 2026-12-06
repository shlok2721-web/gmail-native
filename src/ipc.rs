//! Hand-off between the two binaries, with no GTK, D-Bus actions or GIO involved —
//! just a couple of small files under the user's runtime directory and the `kill`
//! command. Kept deliberately simple (see `config.rs`'s module doc for why: anything
//! here that fails just means a notification click does not raise the window, never a
//! crash).
//!
//! - [`spawn_daemon`] / [`stop_daemon_if_running`]: the GUI launches
//!   `gmail-native-notifier` when the window closes in background mode, and kills it
//!   again on the next start-up so the two are never polling Gmail at the same time.
//! - [`write_pending_open`] / [`take_pending_open`]: when a notification is clicked
//!   while the GUI is not running, the notifier writes the conversation id here and
//!   starts `gmail-native`; the GUI reads (and deletes) it at start-up and when the
//!   desktop re-activates an already-running instance.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Binary name of the full GTK client (must be on `PATH`; see `install.sh` / the
/// AUR/Arch `PKGBUILD`, which install both binaries next to each other).
pub const MAIN_BIN: &str = "gmail-native";
/// Binary name of the GTK-free background helper.
pub const DAEMON_BIN: &str = "gmail-native-notifier";

const PENDING_OPEN_FILE: &str = "pending-open-thread";
const DAEMON_PID_FILE: &str = "notifier.pid";

/// A private, ephemeral directory for these small hand-off files: `$XDG_RUNTIME_DIR`
/// when it exists (it does on every systemd-logind desktop session, and is already
/// assumed elsewhere — the Secret Service / dbus session bus need it too), otherwise a
/// per-user folder under the system temp directory so two users on the same machine
/// never collide.
fn runtime_dir() -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let uid = std::env::var("UID")
                .ok()
                .or_else(|| std::env::var("USER").ok())
                .unwrap_or_else(|| "shared".to_owned());
            std::env::temp_dir().join(format!("gmail-native-{uid}"))
        });
    base.join("gmail-native")
}

fn ensure_runtime_dir() -> std::io::Result<PathBuf> {
    let dir = runtime_dir();
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

// ---- click-to-open: the notifier tells the GUI which conversation to show ------------

/// Records that `thread_id` should be opened the next time the GUI starts or is
/// re-activated. An empty id just means "show the window".
pub fn write_pending_open(thread_id: &str) {
    let Ok(dir) = ensure_runtime_dir() else {
        return;
    };
    if let Err(error) = crate::store::write_private(&dir.join(PENDING_OPEN_FILE), thread_id) {
        tracing::warn!(%error, "could not record the clicked conversation");
    }
}

/// Reads and removes the pending conversation id, if any. Returns `None` once consumed,
/// so calling this from both start-up and the activation handler never opens a
/// conversation twice.
pub fn take_pending_open() -> Option<String> {
    let path = runtime_dir().join(PENDING_OPEN_FILE);
    let text = fs::read_to_string(&path).ok()?;
    let _ = fs::remove_file(&path);
    Some(text.trim().to_owned())
}

// ---- single background daemon ---------------------------------------------------------

/// Whether a process with this pid is alive, checked the simplest way available on
/// Linux (no `libc`/`nix` dependency for one `stat` call): `/proc/<pid>` exists only
/// while the process does, even across pid reuse racing this check (a reused pid is
/// still "alive", just not necessarily *our* daemon — harmless here, since the worst
/// case is skipping a redundant spawn or kill).
fn pid_is_alive(pid: u32) -> bool {
    if !std::path::Path::new(&format!("/proc/{pid}")).exists() {
        return false;
    }
    // A stale pidfile whose pid was reused by an unrelated process must not count as
    // "daemon running" (that would block spawning a new one, so no background mail ever
    // again). `comm` is truncated to 15 chars: "gmail-native-notifier" -> "gmail-native-no".
    match fs::read_to_string(format!("/proc/{pid}/comm")) {
        Ok(comm) => comm.trim().starts_with("gmail-native-n"),
        Err(_) => true,
    }
}

fn daemon_pid_path() -> PathBuf {
    runtime_dir().join(DAEMON_PID_FILE)
}

/// Called by the daemon itself right after it starts.
pub fn write_daemon_pid() {
    let Ok(dir) = ensure_runtime_dir() else {
        return;
    };
    let _ = fs::write(dir.join(DAEMON_PID_FILE), std::process::id().to_string());
}

/// Called by the daemon itself right before it exits.
pub fn clear_daemon_pid() {
    let _ = fs::remove_file(daemon_pid_path());
}

/// Starts the background notifier, detached from this process (its own session, no
/// inherited stdio), unless one is already running. Best-effort: a failure to spawn it
/// just means no background notifications, never a crash of the GUI that is closing.
pub fn spawn_daemon() {
    if let Some(pid) = read_daemon_pid() {
        if pid_is_alive(pid) {
            return; // already running
        }
    }
    use std::os::unix::process::CommandExt;
    match Command::new(DAEMON_BIN)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Own process group, so it is not taken down with the GUI's group/terminal.
        .process_group(0)
        .spawn()
    {
        Ok(_child) => tracing::info!("started the background notifier"),
        Err(error) => tracing::warn!(%error, "could not start the background notifier"),
    }
}

fn read_daemon_pid() -> Option<u32> {
    fs::read_to_string(daemon_pid_path())
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Stops a previously spawned daemon, if one is running. The GUI calls this once at
/// start-up so the two never poll Gmail (and show notifications) at the same time.
pub fn stop_daemon_if_running() {
    let Some(pid) = read_daemon_pid() else {
        return;
    };
    if pid_is_alive(pid) {
        // No `libc`/`nix` dependency for a single `SIGTERM`: every desktop Linux has
        // `kill` (coreutils/procps). The daemon also double-checks for a live GUI on
        // its own poll tick, so a missing `kill` binary only delays the hand-off.
        let _ = Command::new("kill").arg(pid.to_string()).status();
    }
    let _ = fs::remove_file(daemon_pid_path());
}

/// Starts the full GUI, detached, so a clicked notification's parent (the daemon) can
/// exit immediately afterwards instead of waiting on it.
pub fn relaunch_main() {
    match Command::new(MAIN_BIN)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(_child) => {}
        Err(error) => tracing::warn!(%error, "could not reopen the window"),
    }
}
