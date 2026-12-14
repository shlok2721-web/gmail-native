//! Headless new-mail notifier: `gmail-native --background`.
//!
//! Started by the window when it closes in background mode, and at login by the entry that
//! `integration` creates, so notifications work after a reboot. It never creates a window or any
//! UI state; it polls Gmail every few seconds, shows desktop notifications, and quits as soon
//! as a window is open again (see `ipc`). A click on a notification (Linux) reopens the window
//! at that conversation.

use std::collections::HashMap;

use jiff::Timestamp;

use crate::config::Config;
use crate::errors::AppError;
use crate::gmail::client::{build_http_client, GmailClient};
use crate::gmail::credential_store;
use crate::gmail::threads::ThreadQuery;
use crate::gmail::token_store;
use crate::ipc;
use crate::models::notify::{self, NotifySettings};
use crate::models::thread::ThreadSummary;
use crate::services;

/// Consecutive "signed out" answers tolerated before the notifier gives up. A single
/// transient auth hiccup (token endpoint blip, keyring briefly unavailable) used to
/// kill the daemon permanently, after which no mail was ever announced again.
const MAX_SIGNED_OUT_STRIKES: u32 = 20;

/// Per-conversation state remembered between polls: (message count, newest message time).
/// A conversation is announced again whenever either of these grows, so a *new message in
/// an existing conversation* (same sender + subject threads together in Gmail) is
/// noticed, not only brand-new conversation ids.
type Seen = HashMap<String, (u32, Timestamp)>;

/// How long to wait between attempts to read the credential store at start-up (about nine
/// minutes in all). Only the notifier started at login needs this: the session's keyring can
/// come up a little after the autostart entries run.
static STARTUP_RETRY_DELAYS: [std::time::Duration; 8] = [
    std::time::Duration::from_secs(5),
    std::time::Duration::from_secs(10),
    std::time::Duration::from_secs(15),
    std::time::Duration::from_secs(30),
    std::time::Duration::from_secs(60),
    std::time::Duration::from_secs(120),
    std::time::Duration::from_secs(120),
    std::time::Duration::from_secs(180),
];

pub fn run() {
    let Some(_notifier_slot) = ipc::hold_notifier_lock() else {
        return; // one is already running
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("could not start the async runtime");
    runtime.block_on(run_loop());
}

async fn run_loop() {
    let config = Config::load();
    if !config.background {
        tracing::info!("background mode is off; nothing to do");
        return;
    }
    let Some(email) = config.account.clone() else {
        tracing::info!("no signed-in account; nothing to do");
        return;
    };

    // Started at login, the keyring may not be unlocked yet. Wait for it instead of giving up
    // for good on the first failed read.
    let mut waits = STARTUP_RETRY_DELAYS.iter();
    let client = loop {
        match build_client(&config, &email).await {
            Startup::Ready(client) => break client,
            Startup::Nothing => return,
            Startup::Retry => {
                let Some(delay) = waits.next() else {
                    tracing::warn!("the credential store stayed unavailable; giving up");
                    return;
                };
                tracing::info!(
                    seconds = delay.as_secs(),
                    "credential store not ready; waiting"
                );
                tokio::time::sleep(*delay).await;
                // A window may have opened meanwhile; it does the job itself.
                if ipc::gui_is_running() {
                    return;
                }
            }
        }
    };

    let mut known: Option<Seen> = None;
    // Thread id -> Gmail's `historyId` as of the last successful check. `threads.list`
    // (10 quota units) reports it per row, so an idle poll costs one cheap call and the
    // pricier `threads.get` runs only for conversations that are new or changed. That is
    // what makes a 2-5 second interval affordable.
    let mut versions: HashMap<String, String> = HashMap::new();
    let mut signed_out_strikes: u32 = 0;
    loop {
        // A window took over: hand the job back to it.
        if ipc::gui_is_running() {
            tracing::info!("a window is open; stopping the background notifier");
            return;
        }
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

/// Resolves the OAuth client and refresh token and builds a [`GmailClient`], exactly as
/// `crate::session::restore` does, but without opening the local SQLCipher cache (see
/// the module doc).
/// What [`build_client`] found.
enum Startup {
    Ready(GmailClient),
    /// Nothing to do, and nothing that waiting would change (no account, no credential, ...).
    Nothing,
    /// The credential store could not be read; it may simply not be unlocked yet.
    Retry,
}

async fn build_client(config: &Config, email: &str) -> Startup {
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
        return Startup::Nothing;
    };
    let refresh_token = match token_store::load(email).await {
        Ok(Some(token)) => token,
        Ok(None) => {
            tracing::info!("no stored credential for {email}; nothing to do");
            return Startup::Nothing;
        }
        Err(error) => {
            tracing::warn!(%error, "could not read the stored credential");
            return Startup::Retry;
        }
    };
    let http = match build_http_client() {
        Ok(http) => http,
        Err(error) => {
            tracing::warn!(%error, "could not build the HTTP client");
            return Startup::Nothing;
        }
    };
    Startup::Ready(GmailClient::new(http, oauth, refresh_token, None))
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
        .map(|t| {
            (
                t.id.as_str().to_owned(),
                (t.message_count, t.last_message_at),
            )
        })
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

/// Shows one notification. Where the platform reports clicks (Linux), a click reopens the
/// window at that conversation; the wait happens on its own thread, so polling never stalls.
async fn send_notification(notice: notify::Notice) {
    // The notification call blocks until it is closed, so it gets its own thread.
    services::notifications::send(notice, |thread| {
        if !thread.is_empty() {
            ipc::write_pending_open(&thread);
        }
        ipc::relaunch_main();
    });
}
