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

use std::collections::HashMap;
use std::process::Stdio;

use jiff::Timestamp;

use gmail_native::config::Config;
use gmail_native::errors::AppError;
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

/// Consecutive "signed out" answers tolerated before the notifier gives up. A single
/// transient auth hiccup (token endpoint blip, keyring briefly unavailable) used to
/// kill the daemon permanently, after which no mail was ever announced again.
const MAX_SIGNED_OUT_STRIKES: u32 = 20;

/// Per-conversation state remembered between polls: (message count, newest message time).
/// A conversation is announced again whenever either of these grows, so a *new message in
/// an existing conversation* (same sender + subject threads together in Gmail) is
/// noticed, not only brand-new conversation ids.
type Seen = HashMap<String, (u32, Timestamp)>;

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

    let mut known: Option<Seen> = None;
    // Thread id -> Gmail's `historyId` as of the last successful check. `threads.list`
    // (10 quota units) reports it per row, so an idle poll costs one cheap call and the
    // pricier `threads.get` runs only for conversations that are new or changed. That is
    // what makes a 2-5 second interval affordable.
    let mut versions: HashMap<String, String> = HashMap::new();
    let mut signed_out_strikes: u32 = 0;
    loop {
        // Re-read settings every tick (not just once at start-up): a change made in the
        // GUI (notifications toggled off, the blacklist edited, the interval) should take
        // effect on this daemon's very next poll, not just the next time it is restarted.
        let config = Config::load();
        let settings = config.notifications.clone();
        if settings.enabled {
            match check_mail(&client, &email, &settings, &mut known, &mut versions).await {
                Ok(()) => signed_out_strikes = 0,
                Err(error) if error.is_signed_out() => {
                    signed_out_strikes += 1;
                    tracing::warn!(
                        strikes = signed_out_strikes,
                        "new-mail check rejected as signed out"
                    );
                    if signed_out_strikes >= MAX_SIGNED_OUT_STRIKES {
                        tracing::warn!("signed out; stopping the background notifier");
                        return;
                    }
                }
                Err(error) => {
                    // Warn (not debug) so a failing check is visible in the logs
                    // instead of silently looking like "no new mail".
                    tracing::warn!(error = %error.user_message(), "new-mail check failed")
                }
            }
        } else {
            // Notifications switched off: forget the baseline so that turning them back
            // on does not announce everything that arrived in the meantime.
            known = None;
            versions.clear();
        }
        // No self-check for a GUI that came back: `ipc::stop_daemon_if_running` (the
        // GUI calls it once at start-up, before doing anything else) kills this
        // process outright by pid.
        tokio::time::sleep(config.sync.background_poll_interval()).await;
    }
}

/// One new-mail check: list the unread inbox ids (cheap), fetch details only for
/// conversations that are new or whose `historyId` changed, then announce arrivals.
/// `versions` is updated only after the detail fetch succeeded, so a failed fetch is
/// retried on the next tick instead of being skipped.
async fn check_mail(
    client: &GmailClient,
    email: &str,
    settings: &NotifySettings,
    known: &mut Option<Seen>,
    versions: &mut HashMap<String, String>,
) -> Result<(), AppError> {
    let page = client
        .list_thread_id_page(&ThreadQuery::unread_inbox(settings.scope))
        .await?;
    let baseline = known.is_none();
    let changed: Vec<String> = page
        .ids
        .iter()
        .filter(|id| {
            baseline
                || match (page.versions.get(*id), versions.get(*id)) {
                    (Some(now), Some(before)) => now != before,
                    // New to us, or Gmail gave no version: look at it.
                    _ => true,
                }
        })
        .cloned()
        .collect();

    if !changed.is_empty() {
        let (threads, _seen) = client.fetch_summaries(changed, email).await?;
        handle_page(threads, known, settings).await;
    } else if baseline {
        // Nothing unread at start-up: still establish the baseline.
        *known = Some(Seen::new());
    }
    *versions = page.versions;
    Ok(())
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
    // The client this account signed in with (each account may use its own), else the
    // shared default.
    let resolved = credential_store::resolve_for(
        Some(email),
        Config::env_oauth_client(),
        config.file_oauth_client(),
    )
    .await;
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
    known: &mut Option<Seen>,
    settings: &NotifySettings,
) {
    let is_candidate = |t: &ThreadSummary| t.unread && t.has_label("INBOX");
    let current: Seen = threads
        .iter()
        .filter(|t| is_candidate(t))
        .map(|t| (t.id.as_str().to_owned(), (t.message_count, t.last_message_at)))
        .collect();

    match known {
        // First look after this daemon (or the GUI) last ran: remember what is already
        // unread without announcing it, exactly like the GUI's own first check.
        None => *known = Some(current),
        Some(previous) => {
            // New = a conversation not seen before, OR one that gained a message / has a
            // newer message than last time. Tracking only the thread id (the old
            // behaviour) meant a second message in the same conversation — or a new
            // message in a conversation that had been read in between — was never
            // announced, which is why only the first test message ever showed up.
            let arrivals: Vec<&ThreadSummary> = threads
                .iter()
                .filter(|t| is_candidate(t))
                .filter(|t| match previous.get(t.id.as_str()) {
                    None => true,
                    Some(&(count, at)) => t.message_count > count || t.last_message_at > at,
                })
                .filter(|t| !notify::is_blacklisted(&t.sender_emails, &settings.blacklist))
                .collect();
            let notices = notify::notices(&arrivals, settings.content, 3);

            // Merge rather than replace: the page only holds the newest few unread
            // conversations, and an older one sliding into view must not look "new".
            // Entries only ever move forward, so a later message still compares as newer.
            if previous.len() > 2000 {
                *previous = current;
            } else {
                previous.extend(current);
            }

            for notice in notices {
                send_notification(notice).await;
            }
        }
    }
}

/// Shows one notification via `notify-send` and, if it supports actions (as 0.8.x
/// does), waits for a click in its own task so the poll loop is never blocked by it.
async fn send_notification(notice: notify::Notice) {
    let thread = notice.thread.as_ref().map(|id| id.as_str().to_owned());
    let with_actions = thread.is_some();
    let child = match spawn_notify_send(&notice, with_actions) {
        Ok(child) => child,
        Err(error) => {
            tracing::warn!(%error, "notify-send is not available; no notification shown");
            return;
        }
    };
    tokio::spawn(async move {
        let Ok(output) = child.wait_with_output().await else {
            return;
        };
        if !output.status.success() {
            // Older `notify-send` builds reject `--wait`/`--action` and exit with an
            // error without showing anything. Retry once as a plain notification so
            // the mail is still announced (a click just cannot open it then).
            tracing::warn!("notify-send failed; retrying without click actions");
            if let Ok(mut plain) = spawn_notify_send(&notice, false) {
                let _ = plain.wait().await;
            }
            return;
        }
        let clicked = String::from_utf8_lossy(&output.stdout);
        if let Some(thread) = thread {
            if clicked.trim() == "default" {
                ipc::write_pending_open(&thread);
                ipc::relaunch_main();
            }
        }
    });
}

fn spawn_notify_send(
    notice: &notify::Notice,
    with_actions: bool,
) -> std::io::Result<tokio::process::Child> {
    let mut command = Command::new("notify-send");
    command
        .arg("--app-name=Gmail Native")
        .arg("--expire-time")
        .arg(NOTIFY_WAIT)
        .arg(format!("--replace-id={}", id_for_replace(&notice.key)));
    if with_actions {
        // `--action=id=label` plus `--wait`: notify-send prints the chosen action's id to
        // stdout and exits once the notification is closed or clicked.
        command.arg("--wait").arg("--action=default=Open");
    }
    // `--` so a subject starting with "-" is never parsed as an option.
    command.arg("--").arg(&notice.title);
    if !notice.body.is_empty() {
        command.arg(&notice.body);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(false);
    command.spawn()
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
