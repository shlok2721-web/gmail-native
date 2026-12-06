//! `gmail-native-notifier` — the GTK-free background half of Gmail Native.
//!
//! Started by the GUI (`crate::ipc::spawn_daemon`) when the window is closed in
//! background mode, and stopped by it again the next time the GUI starts
//! (`crate::ipc::stop_daemon_if_running`), so the two are never polling Gmail at once.
//!
//! What this process deliberately does *not* do, to keep its resident memory as small
//! as possible, even at the cost of some capability while the window is closed:
//! - No GTK, libadwaita, Pango or Cairo *initialised*: this file never calls into
//!   `relm4`/`gtk`/`adw` (no `gtk::init`, no window, no widgets, no CSS/theme, no event
//!   loop), so none of their memory use exists here — by far the biggest cost of
//!   keeping the GUI resident. Whether their shared libraries are merely *mapped* (not
//!   used) depends on your toolchain's linking; see the note in `Cargo.toml`.
//! - No local SQLCipher cache: unlike the GUI (`crate::session::restore`), it never
//!   opens the encrypted mail database, so new mail discovered here is not written to
//!   disk — the next GUI launch re-syncs it from Gmail the normal way. This trades
//!   "instant list on next open" for a much smaller, simpler, more honestly background
//!   process.
//! - No snoozed-conversation wake-up: that needs a live timer and is a small enough
//!   feature to leave for whenever the GUI is actually open.
//! - Desktop notifications through `notify-send` (a short-lived child process per
//!   notification) rather than GIO/`GNotification`, which needs a registered
//!   `GApplication` — i.e. the GTK machinery this binary exists to avoid.
//!
//! Single instance: guarded by the GUI (it kills a stale daemon on start-up) and by a
//! pidfile this process writes/removes itself (`crate::ipc`), not by anything exotic.

use std::collections::HashSet;
use std::process::Stdio;

use gmail_native::config::Config;
use gmail_native::gmail::client::{build_http_client, GmailClient};
use gmail_native::gmail::credential_store;
use gmail_native::gmail::threads::ThreadQuery;
use gmail_native::gmail::token_store;
use gmail_native::ipc;
use gmail_native::models::notify::{self, NotifySettings};
use gmail_native::models::thread::ThreadSummary;
use tokio::process::Command;

/// How long a notification stays up before `notify-send -w` gives up waiting for a
/// click and this process moves on (it does not block the next poll either way, since
/// each notification is awaited on its own task).
const NOTIFY_WAIT: &str = "15000";

#[tokio::main(flavor = "current_thread")]
async fn main() {
    // Never log tokens, message bodies or attachment contents.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("gmail_native=info")),
        )
        .init();

    ipc::write_daemon_pid();
    // Best-effort: if this process is killed (SIGKILL, crash, power loss) the pidfile
    // is simply stale, and the next GUI start-up / daemon spawn already tolerates that
    // (`ipc::pid_is_alive` is checked before trusting it).
    let _cleanup = CleanupPid;

    let config = Config::load();
    if !config.background {
        tracing::info!("background mode is off; nothing to do");
        return;
    }
    let Some(email) = config.account.clone() else {
        tracing::info!("no signed-in account; nothing to do");
        return;
    };

    let Some(client) = build_client(&config, &email).await else {
        return;
    };

    let mut known: Option<HashSet<String>> = None;
    let poll_interval = config.sync.poll_interval();
    loop {
        // Re-read settings every tick (not just once at start-up): a change made in the
        // GUI (notifications toggled off, the blacklist edited) should take effect on
        // this daemon's very next poll, not just the next time it is restarted.
        let settings = Config::load().notifications;
        if settings.enabled {
            match client
                .list_thread_page(&ThreadQuery::unread_inbox(settings.scope), &email)
                .await
            {
                Ok(page) => handle_page(page.threads, &mut known, &settings).await,
                Err(error) if error.is_signed_out() => {
                    tracing::warn!("signed out; stopping the background notifier");
                    return;
                }
                Err(error) => {
                    tracing::debug!(error = %error.user_message(), "new-mail check failed")
                }
            }
        }
        // No self-check for a GUI that came back: `ipc::stop_daemon_if_running` (the
        // GUI calls it once at start-up, before doing anything else) kills this
        // process outright by pid, which is simpler and immediate rather than this
        // loop noticing on its next tick.
        tokio::time::sleep(poll_interval).await;
    }
}

struct CleanupPid;
impl Drop for CleanupPid {
    fn drop(&mut self) {
        ipc::clear_daemon_pid();
    }
}

/// Resolves the OAuth client and refresh token and builds a [`GmailClient`], exactly as
/// `crate::session::restore` does, but without opening the local SQLCipher cache (see
/// the module doc).
async fn build_client(config: &Config, email: &str) -> Option<GmailClient> {
    let resolved =
        credential_store::resolve(Config::env_oauth_client(), config.file_oauth_client()).await;
    let Some(oauth) = resolved.client else {
        tracing::info!("no OAuth client configured; nothing to do");
        return None;
    };
    let refresh_token = match token_store::load(email).await {
        Ok(Some(token)) => token,
        Ok(None) => {
            tracing::info!("no stored credential for {email}; nothing to do");
            return None;
        }
        Err(error) => {
            tracing::warn!(%error, "could not read the stored credential");
            return None;
        }
    };
    let http = match build_http_client() {
        Ok(http) => http,
        Err(error) => {
            tracing::warn!(%error, "could not build the HTTP client");
            return None;
        }
    };
    Some(GmailClient::new(http, oauth, refresh_token, None))
}

async fn handle_page(
    threads: Vec<ThreadSummary>,
    known: &mut Option<HashSet<String>>,
    settings: &NotifySettings,
) {
    match known {
        // First look after this daemon (or the GUI) last ran: remember what is already
        // unread without announcing it, exactly like the GUI's own first check.
        None => {
            let mut set = HashSet::new();
            notify::remember(&mut set, &threads);
            *known = Some(set);
        }
        Some(set) => {
            let arrivals = notify::new_arrivals(set, &threads, &settings.blacklist);
            let notices = notify::notices(&arrivals, settings.content, 3);
            notify::remember(set, &threads);
            for notice in notices {
                send_notification(notice).await;
            }
        }
    }
}

/// Shows one notification via `notify-send` and, if it supports actions (as 0.8.x
/// does), waits for a click in its own task so the poll loop is never blocked by it.
async fn send_notification(notice: notify::Notice) {
    let thread = notice.thread.map(|id| id.as_str().to_owned());
    let mut command = Command::new("notify-send");
    command
        .arg("--app-name=Gmail Native")
        .arg("--expire-time")
        .arg(NOTIFY_WAIT)
        .arg(format!("--replace-id={}", id_for_replace(&notice.key)));
    if thread.is_some() {
        // `-A id,label` plus `-w` (wait): notify-send prints the chosen action's id to
        // stdout and exits once the notification is closed or clicked. Without this,
        // clicking a notification would do nothing (no GApplication is registered to
        // receive it, by design).
        command.arg("--wait").arg("--action=default=Open");
    }
    command.arg(&notice.title);
    if !notice.body.is_empty() {
        command.arg(&notice.body);
    }
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());

    let child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            tracing::warn!(%error, "notify-send is not available; no notification shown");
            return;
        }
    };
    let Some(thread) = thread else {
        return; // nothing to open; do not bother waiting on the child
    };
    tokio::spawn(async move {
        let Ok(output) = child.wait_with_output().await else {
            return;
        };
        let clicked = String::from_utf8_lossy(&output.stdout);
        if clicked.trim() == "default" {
            ipc::write_pending_open(&thread);
            ipc::relaunch_main();
        }
    });
}

/// A stable small integer id for `notify-send --replace-id`, so re-notifying the same
/// conversation (or the same "N new messages" summary) replaces the earlier bubble
/// instead of stacking another one. `notify-send` takes an unsigned 32-bit id; this
/// folds the key down to one with a cheap, allocation-free hash.
fn id_for_replace(key: &str) -> u32 {
    let mut hash: u32 = 2166136261;
    for byte in key.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(16777619);
    }
    // 0 is reserved by notify-send's protocol for "do not replace anything"; nudge off it.
    hash.max(1)
}
