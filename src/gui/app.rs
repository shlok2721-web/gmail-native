//! The application logic and main window: owns the account session, the list/conversation
//! state and every background task, and draws the whole UI each frame.
//!
//! Structure: widgets and background tasks post [`WindowInput`] messages (through [`Tx`]);
//! `Window::update` handles them one at a time; `Window::ui` draws the current state.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use jiff::{Timestamp, ZonedDateTime};

use crate::config::{ColorSchemePref, Config, Density, OAuthSettings, ReadingPane};
use crate::db::cache;
use crate::errors::AppError;
use crate::gmail::auth::OAuthClient;
use crate::gmail::bodies::{parse_draft, MAX_PREVIEW_BYTES};
use crate::gmail::credential_store;
use crate::gmail::labels;
use crate::gmail::mime::new_message_id;
use crate::gmail::send::{Confirmation, SendResult};
use crate::gmail::threads::ThreadQuery;
use crate::models::account::{own_addresses, Account, AccountEntry, SendAs};
use crate::models::action::ThreadAction;
use crate::models::body::MessageBody;
use crate::models::contacts::Contacts;
use crate::models::draft::{
    build_forward, build_reply, choose_identity, ComposeAction, ComposeSeed, OriginalMessage,
};
use crate::models::label::{
    check_state, Category, CheckState, Label, LabelEdit, LabelId, LabelsSnapshot, Mailbox,
    SystemLabel,
};
use crate::models::message::{Address, Conversation, MessageMeta};
use crate::models::notify;
use crate::models::shortcuts::{self, Command, Resolution};
use crate::models::snooze::{describe_wake, SnoozeStore};
use crate::models::thread::{ThreadId, ThreadPage, ThreadSummary};
use crate::services;
use crate::session::{self, Session};
use crate::store;
use crate::sync::{self, IncrementalOutcome, Stage};

use super::compose::{ComposeInit, ComposeInput, ComposeOutput, Composer, SendJob, SharedContacts};
use super::conversation::{ConversationInput, ConversationView};
use super::header::{Header, HeaderInput};
use super::images::{Avatars, ImageCache};
use super::inbox::{Inbox, InboxCommand, InboxInput};
use super::msg::Tx;
use super::settings::{SettingsOutput, SettingsWindow};
use super::sidebar::{Sidebar, SidebarInput};
use super::signin::{SignIn, SignInInput, SignInState};
use super::theme;
use super::widgets::{self, LabelDialog, LabelResult, SnoozeDialog, SnoozeResult};

const CONSENT_HOST_PREFIX: &str = "https://accounts.google.com/";
/// Opened (in the user's browser, never fetched by this app) from the OAuth setup form.
const CONSOLE_CREDENTIALS_URL: &str = "https://console.cloud.google.com/apis/credentials";
/// Desktop apps cannot receive push notifications, so changes are detected by polling
/// `history.list` (one tiny request) and the list is only reloaded when it reports a change.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// User-initiated: confirmation toast (with Undo where it makes sense).
    Normal,
    /// Housekeeping (e.g. marking as read on open): no toast.
    Silent,
    /// Reverting an earlier action: nothing optimistic, reload afterwards.
    Undo,
}

/// What the `z` shortcut reverses.
enum UndoKind {
    /// The inverse of an archive / trash / spam action.
    Action {
        ids: Vec<ThreadId>,
        action: ThreadAction,
    },
    Snooze(Vec<ThreadId>),
}

/// A message waiting out the undo-send delay (or already being sent).
struct PendingSend {
    job: SendJob,
    timer: Option<tokio::task::JoinHandle<()>>,
    /// `drafts.send` has been issued; undo is no longer possible.
    started: bool,
}

struct ComposerSlot {
    id: u64,
    /// Server draft being edited, so the same draft is never opened in two windows.
    draft_id: Option<String>,
    composer: Composer,
}

pub struct Toast {
    text: String,
    until: Instant,
    action: Option<(String, WindowInput)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum OverlayTarget {
    Threads(Vec<ThreadId>),
    Conversation,
}

enum Overlay {
    None,
    Snooze(SnoozeDialog),
    Labels(LabelDialog),
    Unsure(u64),
}

/// Mailboxes where a finished compose changes what the list shows.
fn affects_view(mailbox: &Mailbox) -> bool {
    matches!(
        mailbox,
        Mailbox::System(SystemLabel::Drafts | SystemLabel::Sent)
    )
}

pub struct Window {
    tx: Tx,
    rx: Receiver<WindowInput>,
    avatars: Avatars,
    images: ImageCache,
    toasts: Vec<Toast>,
    overlay: Overlay,
    show_shortcuts: bool,
    shortcut_pending: Option<(char, Instant)>,
    quitting: bool,
    window_active: bool,
    _gui_lock: Option<crate::ipc::HeldLock>,
    requested_photos: HashSet<String>,
    stored_photos_loaded: bool,
    identities: Vec<SendAs>,
    /// The conversation on screen, kept so replies can be built from it.
    shown: Option<Conversation>,
    contacts: SharedContacts,
    composers: Vec<ComposerSlot>,
    next_compose_id: u64,
    pending_sends: HashMap<u64, PendingSend>,
    config: Config,
    /// The Google OAuth client in use; resolved from the keyring at start-up.
    oauth: Option<OAuthClient>,
    session: Option<Session>,
    /// While the session is still being restored (or cannot be, offline), the account whose
    /// saved mail is already on screen. The mailbox page is shown for it.
    preview_email: Option<String>,
    /// The first load of the new session keeps the preview rows instead of clearing them.
    keep_preview: bool,
    mailbox: Mailbox,
    category: Category,
    query: Option<String>,
    /// Incremented for every list request; stale responses are dropped.
    generation: u64,
    /// Incremented whenever the person goes somewhere else (mailbox, tab, search, refresh,
    /// sign-out). Older-mail batches carry it, so one that outlived its view is dropped.
    view_id: u64,
    /// The first load of the current view (cache, then Gmail in batches of three).
    load_task: Option<tokio::task::JoinHandle<()>>,
    /// An incremental history sync of the current view.
    sync_task: Option<tokio::task::JoinHandle<()>>,
    /// The older-mail batch in flight, if any. Aborted the moment it stops being the most
    /// important thing: a view change, or a conversation being opened.
    more_task: Option<tokio::task::JoinHandle<()>>,
    /// Where infinite scroll continues for the current view.
    more: sync::MoreState,
    /// After a failed batch, wait a few seconds before trying again.
    more_blocked_until: Option<Instant>,
    history_id: Option<String>,
    poller: Option<tokio::task::JoinHandle<()>>,
    open_thread: Option<ThreadId>,
    signin: SignIn,
    header: Header,
    sidebar: Sidebar,
    inbox: Inbox,
    conversation: ConversationView,
    settings: SettingsWindow,
    /// The user's labels (pickers and the settings page read them).
    labels: Vec<Label>,
    /// Labels of the open conversation, kept in step with optimistic changes.
    open_labels: Vec<LabelId>,
    snoozes: SnoozeStore,
    /// A wake-up round is in flight; the next tick waits for it.
    waking: bool,
    snooze_timer: Option<tokio::task::JoinHandle<()>>,
    last_undo: Option<UndoKind>,
    /// Conversations already announced; `None` until the first check (the baseline).
    notify_known: Option<HashSet<String>>,
    /// Shared with the key handler, which only acts while a mailbox is on screen.
    /// Shared with the close handler: on close, hand off to `gmail-native --background`
    /// (see `crate::ipc`) and fully quit, instead of just staying resident and hidden.
    /// Set from `crate::ipc::take_pending_open` at start-up when the window is not
    /// ready yet (`self.session` is still `None`); replayed once sign-in finishes.
    pending_notification_thread: Option<String>,
}

#[derive(Debug)]
pub enum WindowInput {
    // shell
    ToggleSidebar(bool),
    DensityChanged(Density),
    ColorSchemeChanged(ColorSchemePref),
    // authentication
    SignInRequested,
    /// The start-up lookup of the OAuth client (environment / keyring / legacy file) ended.
    OAuthResolved(credential_store::Resolved),
    OAuthSaveRequested(OAuthClient),
    OAuthSaved(OAuthClient),
    OAuthSaveFailed(String),
    OAuthChangeRequested,
    OAuthSetupCancelled,
    OAuthForgetRequested,
    OAuthForgotten(Option<String>),
    OpenConsole,
    OpenUrl(String),
    /// A link the person clicked inside a message.
    OpenLink(String),
    SessionReady(Session),
    SessionFailed {
        message: String,
        silent: bool,
    },
    SessionExpired(String),
    SignOutRequested,
    // offline-first start-up
    /// Mail that is already on disk, shown before the session is ready.
    OfflinePreview {
        email: String,
        page: ThreadPage,
    },
    /// Restoring the session failed for a reason that is not "signed out" (no network).
    RestoreOffline {
        message: String,
    },
    RetryRestore,
    // accounts
    SwitchAccount(String),
    AddAccountRequested,
    /// The stored credential of this account is gone; stop offering it.
    AccountGone(String),
    AccountsLoaded(Vec<AccountEntry>),
    AvatarUpdated,
    // mailbox navigation
    MailboxSelected(Mailbox),
    CategorySelected(Category),
    Search(String),
    Refresh,
    /// Fetch the next batch of older conversations (infinite scroll, or the `]` shortcut).
    LoadMore,
    // async results
    LabelsLoaded(LabelsSnapshot),
    LabelsFailed(String),
    PageLoaded {
        generation: u64,
        page: ThreadPage,
        /// A background refresh of the newest rows (merged into the list), not a new view.
        refresh: bool,
    },
    MoreLoaded {
        view_id: u64,
        threads: Vec<ThreadSummary>,
        seen: Vec<Address>,
        state: sync::MoreState,
    },
    MoreFailed {
        view_id: u64,
        message: String,
    },
    PageFailed {
        generation: u64,
        message: String,
    },
    SyncFailedQuiet(String),
    // conversation
    OpenThread(ThreadId),
    ConversationCached(Conversation),
    ConversationLoaded(Conversation),
    ConversationFailed {
        id: ThreadId,
        message: String,
    },
    BackToList,
    // compose (M4)
    ComposeRequested,
    IdentitiesLoaded(Vec<SendAs>),
    BodiesLoaded {
        thread: String,
        bodies: Vec<(String, MessageBody)>,
    },
    ComposeFromMessage {
        message_id: String,
        action: ComposeAction,
    },
    DownloadAttachment {
        message_id: String,
        index: usize,
        filename: String,
    },
    /// Result of a save: the file name, or a message for the user.
    AttachmentSaved(Result<String, String>),
    ComposeBodyReady {
        message_id: String,
        action: ComposeAction,
        body: Option<MessageBody>,
    },
    DraftOpened(Box<Result<Option<ComposeSeed>, String>>),
    Composer(ComposeOutput),
    SendNow(u64),
    UndoSend(u64),
    SendFinished {
        job_id: u64,
        result: SendResult,
    },
    SendConfirmed {
        job_id: u64,
        outcome: Confirmation,
    },
    SendAgain(u64),
    UndoDelayChanged(u32),
    // actions
    Action {
        ids: Vec<ThreadId>,
        action: ThreadAction,
    },
    ConversationAction(ThreadAction),
    Undo {
        ids: Vec<ThreadId>,
        action: ThreadAction,
    },
    ActionFinished {
        result: Result<(), String>,
        reload: bool,
    },
    // change detection
    Poll,
    HistoryChecked {
        changed: bool,
        history_id: Option<String>,
    },
    IncrementalSynced {
        generation: u64,
        outcome: IncrementalOutcome,
    },
    ViewNeedsResync {
        generation: u64,
    },
    // M5: navigation, keys, settings
    GoTo(Mailbox),
    Shortcut(Command),
    OpenSettings,
    Settings(SettingsOutput),
    OpenShortcuts,
    Quit,
    Present,
    // M5: labels
    EditLabels {
        ids: Vec<ThreadId>,
        edit: LabelEdit,
    },
    ConversationEditLabels(LabelEdit),
    CreateLabel {
        name: String,
        ids: Vec<ThreadId>,
    },
    ConversationCreateLabel(String),
    LabelRemoved(LabelId),
    // M5: snooze
    Snooze {
        ids: Vec<ThreadId>,
        until: Timestamp,
    },
    ConversationSnooze(Timestamp),
    UndoSnooze {
        ids: Vec<ThreadId>,
    },
    SnoozeFinished {
        ids: Vec<ThreadId>,
        result: Result<(), String>,
    },
    SnoozeTick,
    SnoozeWoken {
        woken: Vec<String>,
        gone: Vec<String>,
        failure: Option<String>,
        signed_out: bool,
    },
    // M5: notifications
    NotifyChecked(Vec<ThreadSummary>),
    NotificationClicked(String),
    OpenSnooze(OverlayTarget),
    OpenLabels(OverlayTarget),
    NeedSenderPhoto(String),
    SenderPhoto {
        email: String,
        png: Option<Vec<u8>>,
    },
    StoredPhotos(Vec<(String, Vec<u8>)>),
    ComposerInput {
        id: u64,
        input: ComposeInput,
    },
    Toast(String),
}

impl Window {
    fn is_inbox_view(&self) -> bool {
        self.query.is_none() && self.mailbox == Mailbox::System(SystemLabel::Inbox)
    }

    /// Stable identity for the currently selected cached view.
    fn view_key(&self) -> String {
        if let Some(query) = &self.query {
            return cache::view_key_for_search(query);
        }
        let category = self.is_inbox_view().then_some(self.category.gmail_id());
        cache::view_key_for_mailbox(
            self.mailbox.gmail_label_id().unwrap_or("ALL_MAIL"),
            category,
        )
    }

    fn persist(&self) {
        if let Err(error) = self.config.save() {
            tracing::warn!(%error, "could not save configuration");
        }
    }

    fn toast(&mut self, message: &str) {
        self.push_toast(message, 3, None);
    }

    fn push_toast(&mut self, message: &str, seconds: u64, action: Option<(String, WindowInput)>) {
        self.toasts.push(Toast {
            text: message.to_owned(),
            until: Instant::now() + Duration::from_secs(seconds.max(1)),
            action,
        });
        self.tx
            .ctx()
            .request_repaint_after(Duration::from_secs(seconds.max(1)));
    }

    fn input(sender: &Tx) -> Tx {
        sender.clone()
    }

    // ---- authentication ------------------------------------------------------------

    fn start_sign_in(&mut self, sender: &Tx) {
        let Some(oauth) = self.oauth.clone() else {
            self.signin.emit(SignInInput::SetState(SignInState::Setup {
                can_cancel: false,
                error: None,
            }));
            return;
        };
        self.signin.emit(SignInInput::SetState(SignInState::Busy(
            "Finish signing in with Google in your web browser…".to_owned(),
        )));

        let input = Self::input(sender);
        crate::platform::spawn(async move {
            let open = {
                let input = input.clone();
                move |url: &str| input.emit(WindowInput::OpenUrl(url.to_owned()))
            };
            match session::sign_in(oauth, open).await {
                Ok(session) => input.emit(WindowInput::SessionReady(session)),
                Err(error) => input.emit(WindowInput::SessionFailed {
                    message: error.user_message(),
                    silent: false,
                }),
            }
        });
    }

    fn start_restore(email: String, oauth: OAuthClient, sender: &Tx) {
        let input = Self::input(sender);
        crate::platform::spawn(async move {
            match session::restore(oauth, &email).await {
                Ok(session) => input.emit(WindowInput::SessionReady(session)),
                Err(error) if matches!(error, AppError::NotSignedIn) => {
                    // First run without a stored token is not an error worth showing.
                    input.emit(WindowInput::AccountGone(email));
                    input.emit(WindowInput::SessionFailed {
                        silent: true,
                        message: error.user_message(),
                    });
                }
                Err(error) if error.is_signed_out() => {
                    // Revoked or expired: the stored credential is gone, so the switcher
                    // must stop offering this account.
                    input.emit(WindowInput::AccountGone(email));
                    input.emit(WindowInput::SessionFailed {
                        silent: false,
                        message: error.user_message(),
                    });
                }
                // Anything else (no network, Google unreachable) is not the end of the
                // session: saved mail stays on screen and the restore is tried again.
                Err(error) => input.emit(WindowInput::RestoreOffline {
                    message: error.user_message(),
                }),
            }
        });
    }

    /// Reads the saved thumbnails of every known account (off the UI thread) and hands the
    /// switcher its entries.
    fn load_accounts(&self, sender: &Tx) {
        let emails = self.config.accounts.clone();
        let input = Self::input(sender);
        crate::platform::spawn(async move {
            let entries = tokio::task::spawn_blocking(move || {
                let thumbs = crate::services::avatar::stored_thumbnails(&emails);
                emails
                    .iter()
                    .zip(thumbs)
                    .map(|(email, png)| AccountEntry::new(email, png))
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            input.emit(WindowInput::AccountsLoaded(entries));
        });
    }

    /// Makes sure the signed-in account has a recent 64x64 profile thumbnail.
    fn refresh_avatar(&self, sender: &Tx) {
        if !self.config.profile_photos {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        let input = Self::input(sender);
        crate::platform::spawn(async move {
            if crate::services::avatar::refresh(&session.client, &session.account.email_address)
                .await
            {
                input.emit(WindowInput::AvatarUpdated);
            }
        });
    }

    /// Asks where to save (native file dialog; portal-aware on Linux), then downloads and writes.
    fn save_attachment(&self, message_id: String, index: usize, filename: &str, sender: &Tx) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let input = Self::input(sender);
        let suggested = filename.to_owned();
        crate::platform::spawn(async move {
            let picked = rfd::AsyncFileDialog::new()
                .set_title("Save attachment")
                .set_file_name(suggested)
                .save_file()
                .await;
            let Some(file) = picked else { return }; // cancelled
            let path = file.path().to_path_buf();
            let client = session.client.clone();
            let outcome = match client.download_attachment(&message_id, index).await {
                Ok(attachment) => {
                    let name = attachment.filename;
                    let data = attachment.data;
                    match tokio::task::spawn_blocking(move || store::write_download(&path, &data))
                        .await
                    {
                        Ok(Ok(())) => Ok(name),
                        _ => Err("Couldn't write the file there.".to_owned()),
                    }
                }
                Err(error) => Err(error.user_message()),
            };
            input.emit(WindowInput::AttachmentSaved(outcome));
        });
    }

    fn open_in_browser(&mut self, url: &str) {
        // Only ever hand Google's consent page to the system browser.
        if !url.starts_with(CONSENT_HOST_PREFIX) {
            tracing::warn!("refusing to open an unexpected authorization URL");
            return;
        }
        if let Err(error) = crate::platform::open_uri(url) {
            tracing::warn!(%error, "could not launch the web browser");
            self.signin.emit(SignInInput::SetState(SignInState::Failed(
                "Couldn't open your web browser. Please check your default browser settings."
                    .to_owned(),
            )));
        }
    }

    /// Forgets the in-memory session and returns to the sign-in page. `forget_contacts`
    /// also deletes the account's saved recipient suggestions (sign-out, expiry); switching
    /// to another account keeps them for when the person comes back.
    fn clear_session(&mut self, state: SignInState, wipe_cache: bool, forget_contacts: bool) {
        // Consent and decoded remote/inline image textures are scoped to the current
        // authenticated account and must not survive sign-out or token expiry.
        self.images.forget_all();
        self.avatars.clear();
        self.requested_photos.clear();
        self.stored_photos_loaded = false;
        let previous_session = self.session.take();
        let previous_email = previous_session
            .as_ref()
            .map(|session| session.account.email_address.clone());
        self.preview_email = None;
        self.keep_preview = false;
        if wipe_cache {
            if let Some(session) = previous_session {
                crate::platform::spawn(session::wipe_cache(session));
            }
        }
        if let Some(poller) = self.poller.take() {
            poller.abort();
        }
        // Nothing of the old account may survive: close compose windows, stop pending
        // sends (their drafts stay safely on the server) and forget local contacts.
        for pending in self.pending_sends.values() {
            if let Some(timer) = &pending.timer {
                timer.abort();
            }
        }
        self.pending_sends.clear();
        self.composers.clear();
        if forget_contacts {
            if let Some(email) = &previous_email {
                store::delete(&Config::contacts_path_for(email));
            }
        }
        *self.contacts.borrow_mut() = Contacts::default();
        self.identities.clear();
        self.shown = None;
        self.history_id = None;
        self.open_thread = None;
        self.open_labels.clear();
        self.labels.clear();
        // The snooze schedule stays on disk on purpose: those conversations are archived and
        // must still return after signing back in. Only the in-memory copy goes.
        self.snoozes = SnoozeStore::default();
        self.waking = false;
        self.last_undo = None;
        self.notify_known = None;
        if let Some(timer) = self.snooze_timer.take() {
            timer.abort();
        }
        self.settings.set_labels(Vec::new());
        self.generation += 1; // drop any in-flight list responses
        self.view_id += 1;
        self.cancel_loading();
        self.config.account = None;
        self.persist();
        self.header.emit(HeaderInput::SetAccount(None));
        self.sidebar
            .emit(SidebarInput::SetLabels(LabelsSnapshot::default()));
        self.signin.emit(SignInInput::SetState(state));
    }

    fn start_poller(&mut self, sender: &Tx) {
        if let Some(previous) = self.poller.take() {
            previous.abort();
        }
        let input = Self::input(sender);
        let period = self.config.sync.poll_interval();
        self.poller = Some(crate::platform::spawn(async move {
            let mut interval = tokio::time::interval(period);
            interval.tick().await; // the first tick completes immediately
            loop {
                interval.tick().await;
                input.emit(WindowInput::Poll);
            }
        }));
    }

    // ---- loading -------------------------------------------------------------------

    fn load_labels(&self, sender: &Tx) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let input = Self::input(sender);
        crate::platform::spawn(async move {
            match labels::load_snapshot(&session.client).await {
                Ok(snapshot) => input.emit(WindowInput::LabelsLoaded(snapshot)),
                Err(error) if error.is_signed_out() => {
                    input.emit(WindowInput::SessionExpired(error.user_message()))
                }
                Err(error) => input.emit(WindowInput::LabelsFailed(error.user_message())),
            }
        });
    }

    /// Stops everything the current view is loading. Called first on every view change so
    /// the next view's requests do not queue behind (or compete with) the old view's.
    /// Aborting a task drops its futures, which cancels the HTTP requests in flight.
    fn cancel_loading(&mut self) {
        for task in [
            self.load_task.take(),
            self.sync_task.take(),
            self.more_task.take(),
        ]
        .into_iter()
        .flatten()
        {
            task.abort();
        }
        self.more = sync::MoreState::default();
        self.more_blocked_until = None;
    }

    fn is_loading_first_page(&self) -> bool {
        self.load_task.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// New view (mailbox, tab or search): whatever the old one was doing stops, and the
    /// new one starts at once.
    fn reload(&mut self, sender: &Tx) {
        self.inbox
            .emit(InboxInput::SetTabsVisible(self.is_inbox_view()));
        self.load_page(sender, false);
    }

    /// Fetches the current view's first page. `quiet` skips the spinner and keeps what the
    /// person has scrolled to (background refreshes).
    fn load_page(&mut self, sender: &Tx, quiet: bool) {
        let Some(session) = self.session.clone() else {
            return;
        };
        self.generation += 1;
        let generation = self.generation;

        // A background refresh that lands while the view's first load is still running takes
        // that load over: it must behave like the first load (replace, set up scrolling).
        let was_loading = self.is_loading_first_page();
        if let Some(task) = self.load_task.take() {
            task.abort();
        }
        if !quiet {
            self.view_id += 1;
            self.cancel_loading();
            // The saved mail that was already on screen before the session came up stays
            // (it is replaced in place as Gmail's answer arrives); any other new view starts
            // from the spinner.
            if !std::mem::take(&mut self.keep_preview) {
                self.inbox.emit(InboxInput::SetLoading);
            }
        }
        let refresh = quiet && !was_loading;

        let category = self.is_inbox_view().then_some(self.category);
        let query = ThreadQuery::for_view(&self.mailbox, category, self.query.as_deref());
        let input = Self::input(sender);
        let me = session.account.email_address.clone();

        let report = move |error: AppError, delivered: bool, input: &Tx| {
            if error.is_signed_out() {
                input.emit(WindowInput::SessionExpired(error.user_message()));
            } else if delivered {
                input.emit(WindowInput::SyncFailedQuiet(error.user_message()));
            } else {
                input.emit(WindowInput::PageFailed {
                    generation,
                    message: error.user_message(),
                });
            }
        };

        if !self.is_snoozed_view() && sync::is_cacheable(&query) {
            // Mailbox views: cache first, then Gmail in batches of three.
            let key = self.view_key();
            let keep_n = self.config.sync.clamped_max_cached_messages();
            let delivered = Arc::new(AtomicBool::new(false));
            let callback_delivered = delivered.clone();
            self.load_task = Some(crate::platform::spawn(async move {
                let result = sync::load_view(
                    &session.db,
                    &session.client,
                    &key,
                    &query,
                    &me,
                    keep_n,
                    |page| {
                        callback_delivered.store(true, Ordering::Relaxed);
                        input.emit(WindowInput::PageLoaded {
                            generation,
                            page,
                            refresh,
                        });
                        std::future::ready(())
                    },
                )
                .await;
                if let Err(error) = result {
                    report(error, delivered.load(Ordering::Relaxed), &input);
                }
            }));
            return;
        }

        if self.is_snoozed_view() {
            let local_snoozes = self.snoozes.pairs();
            self.load_task = Some(crate::platform::spawn(async move {
                match session.client.list_snoozed_page(&local_snoozes, &me).await {
                    Ok(page) => input.emit(WindowInput::PageLoaded {
                        generation,
                        page,
                        refresh,
                    }),
                    Err(error) => report(error, false, &input),
                }
            }));
            return;
        }

        // Search: always asked of Gmail, over all mail, never over what is loaded.
        let delivered = Arc::new(AtomicBool::new(false));
        let callback_delivered = delivered.clone();
        self.load_task = Some(crate::platform::spawn(async move {
            let result = sync::load_stream(&session.client, &query, &me, |page| {
                callback_delivered.store(true, Ordering::Relaxed);
                input.emit(WindowInput::PageLoaded {
                    generation,
                    page,
                    refresh,
                });
                std::future::ready(())
            })
            .await;
            if let Err(error) = result {
                report(error, delivered.load(Ordering::Relaxed), &input);
            }
        }));
    }

    /// One more batch of older conversations for the current view. The first load of the view
    /// has priority, and so does a batch already in flight: this never runs two at once.
    fn load_more(&mut self, sender: &Tx) {
        if self.more_task.as_ref().is_some_and(|t| !t.is_finished()) {
            return; // the inbox is already showing "loading"
        }
        let blocked = self
            .more_blocked_until
            .is_some_and(|until| Instant::now() < until);
        let Some(session) = self.session.clone() else {
            self.inbox.emit(InboxInput::SetLoadingMore(false));
            return;
        };
        if self.is_loading_first_page() || blocked || self.open_thread.is_some() {
            self.inbox.emit(InboxInput::SetLoadingMore(false));
            return;
        }
        if !self.more.has_more() {
            // Tell the list it has reached the real end so it stops asking.
            self.inbox.emit(InboxInput::AppendThreads {
                threads: Vec::new(),
                has_more: false,
                estimate: 0,
            });
            return;
        }

        let view_id = self.view_id;
        let state = self.more.clone();
        let category = self.is_inbox_view().then_some(self.category);
        let query = ThreadQuery::for_view(&self.mailbox, category, self.query.as_deref());
        let me = session.account.email_address.clone();
        let input = Self::input(sender);
        self.more_task = Some(crate::platform::spawn(async move {
            match sync::load_more_batch(&session.db, &session.client, &query, &me, state).await {
                Ok((threads, seen, state)) => input.emit(WindowInput::MoreLoaded {
                    view_id,
                    threads,
                    seen,
                    state,
                }),
                Err(error) if error.is_signed_out() => {
                    input.emit(WindowInput::SessionExpired(error.user_message()))
                }
                Err(error) => input.emit(WindowInput::MoreFailed {
                    view_id,
                    message: error.user_message(),
                }),
            }
        }));
    }

    fn open_conversation(&mut self, id: ThreadId, sender: &Tx) {
        let Some(session) = self.session.clone() else {
            return;
        };
        self.open_thread = Some(id.clone());
        self.conversation.emit(ConversationInput::SetLoading);
        // Opening a conversation outranks fetching older mail. The state is untouched, so
        // scrolling the list again simply resumes where it stopped.
        if let Some(task) = self.more_task.take() {
            task.abort();
        }
        self.inbox.emit(InboxInput::SetLoadingMore(false));

        let me = session.account.email_address.clone();
        let input = Self::input(sender);
        let callback_input = input.clone();
        crate::platform::spawn(async move {
            let result = sync::load_conversation(
                &session.db,
                &session.client,
                &id,
                &me,
                |conversation, stage| {
                    let input = callback_input.clone();
                    async move {
                        match stage {
                            Stage::Cached => {
                                input.emit(WindowInput::ConversationCached(conversation))
                            }
                            Stage::Fresh => {
                                input.emit(WindowInput::ConversationLoaded(conversation))
                            }
                        }
                    }
                },
            )
            .await;
            if let Err(error) = result {
                if error.is_signed_out() {
                    input.emit(WindowInput::SessionExpired(error.user_message()));
                } else {
                    input.emit(WindowInput::ConversationFailed {
                        id,
                        message: error.user_message(),
                    });
                }
            }
        });
    }

    // ---- compose -------------------------------------------------------------------

    fn identities_or_fallback(&self) -> Vec<SendAs> {
        if !self.identities.is_empty() {
            return self.identities.clone();
        }
        self.session
            .iter()
            .map(|s| SendAs::fallback(&s.account))
            .collect()
    }

    fn my_addresses(&self) -> Vec<String> {
        match &self.session {
            Some(session) => own_addresses(&session.account, &self.identities),
            None => Vec::new(),
        }
    }

    fn default_identity(&self) -> Option<SendAs> {
        let all = self.identities_or_fallback();
        all.iter()
            .find(|i| i.is_default)
            .or_else(|| all.first())
            .cloned()
    }

    /// Opens a compose window for `seed`.
    fn open_compose(&mut self, seed: ComposeSeed, _sender: &Tx) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let id = self.next_compose_id;
        self.next_compose_id += 1;
        let draft_id = seed.ids.as_ref().map(|ids| ids.draft_id.clone());
        let composer = Composer::new(
            self.tx.clone(),
            ComposeInit {
                id,
                seed,
                session,
                identities: self.identities_or_fallback(),
                contacts: self.contacts.clone(),
            },
        );
        self.composers.push(ComposerSlot {
            id,
            draft_id,
            composer,
        });
    }

    fn compose_new(&mut self, sender: &Tx) {
        let Some(identity) = self.default_identity() else {
            return;
        };
        let seed = crate::models::draft::new_message_seed(
            &identity,
            new_message_id(Some(&identity.email)),
        );
        self.open_compose(seed, sender);
    }

    /// Reply, reply-all or forward a message of the open conversation.
    fn compose_from_message(&mut self, message_id: &str, action: ComposeAction, sender: &Tx) {
        let Some(conversation) = &self.shown else {
            return;
        };
        let Some(message) = conversation.messages.iter().find(|m| m.id == message_id) else {
            return;
        };
        if message.body.is_some() {
            let (message, thread, subject) = (
                message.clone(),
                conversation.id.clone(),
                conversation.subject.clone(),
            );
            self.start_compose_from(&message, &thread, &subject, action, sender);
            return;
        }
        // The body has not arrived yet (or failed): fetch just this one, then continue.
        let Some(session) = self.session.clone() else {
            return;
        };
        let (id, input) = (message_id.to_owned(), Self::input(sender));
        crate::platform::spawn(async move {
            let body = sync::load_body(&session.db, &session.client, &id)
                .await
                .ok();
            input.emit(WindowInput::ComposeBodyReady {
                message_id: id,
                action,
                body,
            });
        });
    }

    fn start_compose_from(
        &mut self,
        message: &MessageMeta,
        thread: &ThreadId,
        conversation_subject: &str,
        action: ComposeAction,
        sender: &Tx,
    ) {
        let identities = self.identities_or_fallback();
        let Some(default) = self.default_identity() else {
            return;
        };
        let subject = if message.subject.is_empty() && conversation_subject != "(no subject)" {
            conversation_subject.to_owned()
        } else {
            message.subject.clone()
        };
        let original = OriginalMessage {
            thread_id: thread.as_str().to_owned(),
            message_id: message.message_id.clone(),
            references: message.references.clone(),
            from: message.from.clone(),
            reply_to: message.reply_to.clone(),
            to: message.to.clone(),
            cc: message.cc.clone(),
            subject,
            sent_at: message.sent_at,
            body: message
                .body
                .as_ref()
                .map(|b| b.text.clone())
                .unwrap_or_default(),
            attachment_count: message.body.as_ref().map_or(0, |b| b.attachments.len()),
        };
        let from = choose_identity(&identities, &original)
            .cloned()
            .unwrap_or(default);
        let offset = jiff::tz::TimeZone::system().to_offset(Timestamp::now());
        let message_id = new_message_id(Some(&from.email));
        let seed = match action {
            ComposeAction::Forward => build_forward(&original, &from, offset, message_id),
            _ => build_reply(
                &original,
                action,
                &self.my_addresses(),
                &from,
                offset,
                message_id,
            ),
        };
        self.open_compose(seed, sender);
    }

    /// The Drafts mailbox lists threads; clicking one reopens the draft for editing.
    fn open_draft_thread(&mut self, id: ThreadId, sender: &Tx) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let input = Self::input(sender);
        crate::platform::spawn(async move {
            let client = &session.client;
            let outcome: Result<Option<_>, AppError> = async {
                let thread = client.get_thread(id.as_str()).await?;
                let draft_messages: Vec<String> = thread
                    .messages
                    .iter()
                    .filter(|m| m.label_ids.iter().any(|l| l == "DRAFT"))
                    .map(|m| m.id.clone())
                    .collect();
                let Some(found) = client
                    .find_draft_for_thread(id.as_str(), &draft_messages)
                    .await?
                else {
                    return Ok(None);
                };
                let (ids, raw) = client.get_draft_raw(&found.draft_id).await?;
                let draft = parse_draft(&raw, ids.thread_id.as_deref()).ok_or(AppError::Decode)?;
                Ok(Some((ids, draft)))
            }
            .await;
            let result = match outcome {
                Ok(Some((ids, mut draft))) => {
                    if draft.from.is_none() {
                        draft.from = Some(Address {
                            name: None,
                            email: session.account.email_address.clone(),
                        });
                    }
                    let mid = new_message_id(draft.from.as_ref().map(|a| a.email.as_str()));
                    Ok(Some(ComposeSeed::existing(draft, ids, mid)))
                }
                Ok(None) => Ok(None),
                Err(error) if error.is_signed_out() => {
                    input.emit(WindowInput::SessionExpired(error.user_message()));
                    return;
                }
                Err(error) => Err(error.user_message()),
            };
            input.emit(WindowInput::DraftOpened(Box::new(result)));
        });
    }

    fn present_composer_of(&self, draft_id: &str) -> bool {
        match self
            .composers
            .iter()
            .find(|c| c.draft_id.as_deref() == Some(draft_id))
        {
            Some(slot) => {
                self.tx.ctx().move_to_top(egui::LayerId::new(
                    egui::Order::Middle,
                    egui::Id::unique(("compose", slot.id)),
                ));
                true
            }
            None => false,
        }
    }

    fn learn(&self, addresses: &[Address]) {
        let me = self.my_addresses();
        let now = Timestamp::now().as_second();
        let snapshot = {
            let mut contacts = self.contacts.borrow_mut();
            let before = contacts.len();
            contacts.observe_all(addresses, &me, now);
            (contacts.len() != before).then(|| contacts.clone())
        };
        if let Some(snapshot) = snapshot {
            save_contacts(snapshot);
        }
    }

    fn refresh_after_compose(&mut self, sender: &Tx) {
        self.load_labels(sender);
        if affects_view(&self.mailbox) && self.query.is_none() && self.open_thread.is_none() {
            self.load_page(sender, true);
        }
    }

    fn schedule_send(&mut self, job: SendJob, sender: &Tx) {
        let id = job.compose_id;
        let delay = self.config.compose.undo_delay_seconds();
        self.learn(&job.recipients.clone());
        if delay == 0 {
            self.pending_sends.insert(
                id,
                PendingSend {
                    job,
                    timer: None,
                    started: false,
                },
            );
            self.toast("Sending…");
            sender.input(WindowInput::SendNow(id));
            return;
        }
        self.push_toast(
            "Sending…",
            u64::from(delay),
            Some(("Undo".to_owned(), WindowInput::UndoSend(id))),
        );

        let input = Self::input(sender);
        let timer = crate::platform::spawn(async move {
            tokio::time::sleep(Duration::from_secs(u64::from(delay))).await;
            input.emit(WindowInput::SendNow(id));
        });
        self.pending_sends.insert(
            id,
            PendingSend {
                job,
                timer: Some(timer),
                started: false,
            },
        );
    }

    fn send_succeeded(&mut self, job_id: u64, sender: &Tx) {
        self.pending_sends.remove(&job_id);
        self.toast("Message sent");
        self.refresh_after_compose(sender);
    }

    /// Gmail definitely did not send it: nothing is lost, the draft is still there.
    fn send_failed(&mut self, job_id: u64, message: &str, sender: &Tx) {
        if let Some(pending) = self.pending_sends.remove(&job_id) {
            self.toast(&format!("Message not sent: {message}"));
            self.open_compose(pending.job.restore, sender);
        }
    }

    fn ask_unsure(&mut self, job_id: u64, _sender: &Tx) {
        self.overlay = Overlay::Unsure(job_id);
    }

    fn perform(&mut self, ids: Vec<ThreadId>, action: ThreadAction, mode: Mode, sender: &Tx) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if ids.is_empty() {
            return;
        }

        if mode != Mode::Undo {
            let remove = action.removes_from_view(&self.mailbox, self.query.is_some());
            self.inbox.emit(InboxInput::Apply {
                ids: ids.clone(),
                action,
                remove,
            });
        }
        if mode == Mode::Normal {
            self.announce(&ids, action, sender);
        }

        let reload = mode == Mode::Undo;
        let input = Self::input(sender);
        crate::platform::spawn(async move {
            match session.client.apply_action_to_all(ids, action).await {
                Ok(()) => input.emit(WindowInput::ActionFinished {
                    result: Ok(()),
                    reload,
                }),
                Err(error) if error.is_signed_out() => {
                    input.emit(WindowInput::SessionExpired(error.user_message()))
                }
                Err(error) => input.emit(WindowInput::ActionFinished {
                    result: Err(error.user_message()),
                    reload: true,
                }),
            }
        });
    }

    fn is_snoozed_view(&self) -> bool {
        self.query.is_none() && self.mailbox == Mailbox::System(SystemLabel::Snoozed)
    }

    /// Closes the open conversation and, in a split layout, shows the placeholder again.
    fn close_thread(&mut self) {
        self.open_thread = None;
        self.shown = None;
        self.open_labels.clear();
        if self.config.reading_pane.is_split() {
            self.conversation.emit(ConversationInput::Clear);
        }
    }

    /// Changes mailbox from outside the sidebar (keys, dialogs) and keeps the sidebar in step.
    fn go_to(&mut self, mailbox: Mailbox, sender: &Tx) {
        self.sidebar.emit(SidebarInput::Select(mailbox.clone()));
        self.mailbox = mailbox;
        self.query = None;
        self.close_thread();
        self.reload(sender);
    }

    /// An action on the open conversation (toolbar or keys), mirrored in its label state.
    fn conversation_action(&mut self, action: ThreadAction, sender: &Tx) {
        let Some(id) = self.open_thread.clone() else {
            return;
        };
        self.perform(vec![id], action, Mode::Normal, sender);
        action.apply_to_labels(&mut self.open_labels);
        self.conversation
            .emit(ConversationInput::SetThreadLabels(self.open_labels.clone()));
        if matches!(
            action,
            ThreadAction::Archive | ThreadAction::Trash | ThreadAction::ReportSpam
        ) {
            self.close_thread();
        }
    }

    // ---- labels ----------------------------------------------------------------------

    fn edit_labels(&mut self, ids: Vec<ThreadId>, edit: LabelEdit, sender: &Tx) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if ids.is_empty() || edit.is_empty() {
            return;
        }
        let remove = self.query.is_none() && edit.leaves_mailbox(&self.mailbox);
        self.inbox.emit(InboxInput::ApplyLabels {
            ids: ids.clone(),
            edit: edit.clone(),
            remove,
        });
        if self
            .open_thread
            .as_ref()
            .is_some_and(|open| ids.contains(open))
        {
            edit.apply_to(&mut self.open_labels);
            self.conversation
                .emit(ConversationInput::SetThreadLabels(self.open_labels.clone()));
        }

        let input = Self::input(sender);
        crate::platform::spawn(async move {
            match session.client.edit_labels(ids, edit).await {
                Ok(()) => input.emit(WindowInput::ActionFinished {
                    result: Ok(()),
                    reload: false,
                }),
                Err(error) if error.is_signed_out() => {
                    input.emit(WindowInput::SessionExpired(error.user_message()))
                }
                Err(error) => input.emit(WindowInput::ActionFinished {
                    result: Err(error.user_message()),
                    reload: true,
                }),
            }
        });
    }

    /// Creates a label and, if `ids` is not empty, applies it to those conversations.
    fn create_label(&self, name: String, ids: Vec<ThreadId>, sender: &Tx) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let input = Self::input(sender);
        crate::platform::spawn(async move {
            let outcome = async {
                let label = session.client.create_label(&name).await?;
                if !ids.is_empty() {
                    let edit = LabelEdit {
                        add: vec![LabelId::new(label.id)],
                        remove: Vec::new(),
                    };
                    session.client.edit_labels(ids, edit).await?;
                }
                Ok::<(), AppError>(())
            }
            .await;
            match outcome {
                Ok(()) => input.emit(WindowInput::ActionFinished {
                    result: Ok(()),
                    reload: true,
                }),
                Err(error) if error.is_signed_out() => {
                    input.emit(WindowInput::SessionExpired(error.user_message()))
                }
                Err(error) => input.emit(WindowInput::ActionFinished {
                    result: Err(error.user_message()),
                    reload: true,
                }),
            }
        });
    }

    fn rename_label(&self, id: LabelId, name: String, sender: &Tx) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let input = Self::input(sender);
        crate::platform::spawn(async move {
            match session.client.rename_label(id.as_str(), &name).await {
                Ok(()) => input.emit(WindowInput::ActionFinished {
                    result: Ok(()),
                    reload: true,
                }),
                Err(error) if error.is_signed_out() => {
                    input.emit(WindowInput::SessionExpired(error.user_message()))
                }
                Err(error) => input.emit(WindowInput::ActionFinished {
                    result: Err(error.user_message()),
                    reload: false,
                }),
            }
        });
    }

    fn delete_label(&self, id: LabelId, sender: &Tx) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let input = Self::input(sender);
        crate::platform::spawn(async move {
            match session.client.delete_label(id.as_str()).await {
                Ok(()) => input.emit(WindowInput::LabelRemoved(id)),
                Err(error) if error.is_signed_out() => {
                    input.emit(WindowInput::SessionExpired(error.user_message()))
                }
                Err(error) => input.emit(WindowInput::ActionFinished {
                    result: Err(error.user_message()),
                    reload: false,
                }),
            }
        });
    }

    // ---- snooze ----------------------------------------------------------------------

    /// Snoozes by archiving now and recording the wake-up time locally (see `models::snooze`).
    /// The local record is written *before* the server call, so a snoozed conversation can
    /// never be archived without a schedule.
    fn snooze_threads(&mut self, ids: Vec<ThreadId>, until: Timestamp, sender: &Tx) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if ids.is_empty() {
            return;
        }
        for id in &ids {
            self.snoozes.snooze(id.as_str(), until.as_second());
        }
        self.save_snoozes();

        if !self.is_snoozed_view() {
            let remove =
                ThreadAction::Archive.removes_from_view(&self.mailbox, self.query.is_some());
            self.inbox.emit(InboxInput::Apply {
                ids: ids.clone(),
                action: ThreadAction::Archive,
                remove,
            });
        }

        let when = describe_wake(
            &until.to_zoned_datetime(jiff::tz::TimeZone::system()),
            &ZonedDateTime::now(),
        );
        let noun = if ids.len() == 1 {
            "Conversation".to_owned()
        } else {
            format!("{} conversations", ids.len())
        };
        let text = format!("{noun} snoozed until {when}");
        self.push_toast(
            &text,
            6,
            Some((
                "Undo".to_owned(),
                WindowInput::UndoSnooze { ids: ids.clone() },
            )),
        );
        self.last_undo = Some(UndoKind::Snooze(ids.clone()));

        let input = Self::input(sender);
        crate::platform::spawn(async move {
            let result = session
                .client
                .apply_action_to_all(ids.clone(), ThreadAction::Archive)
                .await;
            match result {
                Ok(()) => input.emit(WindowInput::SnoozeFinished {
                    ids,
                    result: Ok(()),
                }),
                Err(error) if error.is_signed_out() => {
                    input.emit(WindowInput::SessionExpired(error.user_message()))
                }
                Err(error) => input.emit(WindowInput::SnoozeFinished {
                    ids,
                    result: Err(error.user_message()),
                }),
            }
        });
    }

    fn undo_snooze(&mut self, ids: Vec<ThreadId>, sender: &Tx) {
        for id in &ids {
            self.snoozes.remove(id.as_str());
        }
        self.save_snoozes();
        self.perform(ids, ThreadAction::MoveToInbox, Mode::Undo, sender);
    }

    /// Writes the schedule off the UI thread. A failure is logged, never fatal.
    fn save_snoozes(&self) {
        let snapshot = self.snoozes.clone();
        crate::platform::spawn(async move {
            let result = tokio::task::spawn_blocking(move || {
                store::save_snoozes(&Config::snooze_path_for(&snapshot.account), &snapshot)
            })
            .await;
            if !matches!(result, Ok(Ok(()))) {
                tracing::warn!("could not save the snooze schedule");
            }
        });
    }

    /// Checks twice a minute for due wake-ups. The first tick fires at once, which is the
    /// catch-up for anything that came due while the app was closed.
    fn start_snooze_timer(&mut self, sender: &Tx) {
        if let Some(previous) = self.snooze_timer.take() {
            previous.abort();
        }
        let input = Self::input(sender);
        self.snooze_timer = Some(crate::platform::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(30));
            loop {
                interval.tick().await;
                input.emit(WindowInput::SnoozeTick);
            }
        }));
    }

    // ---- notifications ---------------------------------------------------------------

    /// Fetches the newest unread inbox mail; `NotifyChecked` announces what is new.
    fn check_notifications(&mut self, sender: &Tx) {
        if !self.config.notifications.enabled {
            self.notify_known = None; // re-baseline when switched on again
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        let query = ThreadQuery::unread_inbox(self.config.notifications.scope);
        let input = Self::input(sender);
        crate::platform::spawn(async move {
            match session
                .client
                .list_thread_page(&query, &session.account.email_address)
                .await
            {
                Ok(page) => input.emit(WindowInput::NotifyChecked(page.threads)),
                Err(error) if error.is_signed_out() => {
                    input.emit(WindowInput::SessionExpired(error.user_message()))
                }
                Err(error) => {
                    tracing::debug!(error = %error.user_message(), "new-mail check failed")
                }
            }
        });
    }

    // ---- keyboard --------------------------------------------------------------------

    fn undo_last(&mut self, sender: &Tx) {
        match self.last_undo.take() {
            Some(UndoKind::Action { ids, action }) => self.perform(ids, action, Mode::Undo, sender),
            Some(UndoKind::Snooze(ids)) => self.undo_snooze(ids, sender),
            None => self.toast("Nothing to undo"),
        }
    }

    fn run_shortcut(&mut self, command: Command, sender: &Tx) {
        if self.session.is_none() {
            return;
        }
        let reading = self.open_thread.is_some();
        let split = self.config.reading_pane.is_split();
        // A full-width conversation hides the list, so list keys (j, k, x, …) do nothing there.
        let list_visible = split || !reading;
        // Actions go to the open conversation when it fills the window, otherwise to the list.
        let on_conversation = reading && !split;

        match command {
            Command::Next => {
                if list_visible {
                    self.inbox.emit(InboxInput::Command(InboxCommand::Next));
                }
            }
            Command::Previous => {
                if list_visible {
                    self.inbox.emit(InboxInput::Command(InboxCommand::Previous));
                }
            }
            Command::Open => {
                if list_visible {
                    self.inbox.emit(InboxInput::Command(InboxCommand::Open));
                }
            }
            Command::Select => {
                if list_visible {
                    self.inbox
                        .emit(InboxInput::Command(InboxCommand::ToggleSelect));
                }
            }
            Command::Back => {
                if reading {
                    self.close_thread();
                }
            }
            Command::Star => {
                if on_conversation {
                    let starred = self.open_labels.iter().any(|l| l.as_str() == "STARRED");
                    let action = if starred {
                        ThreadAction::Unstar
                    } else {
                        ThreadAction::Star
                    };
                    self.conversation_action(action, sender);
                } else if list_visible {
                    self.inbox
                        .emit(InboxInput::Command(InboxCommand::ToggleStar));
                }
            }
            Command::Archive
            | Command::Trash
            | Command::ReportSpam
            | Command::MarkRead
            | Command::MarkUnread => {
                let action = match command {
                    Command::Archive => ThreadAction::Archive,
                    Command::Trash => ThreadAction::Trash,
                    Command::ReportSpam => ThreadAction::ReportSpam,
                    Command::MarkRead => ThreadAction::MarkRead,
                    _ => ThreadAction::MarkUnread,
                };
                if on_conversation {
                    self.conversation_action(action, sender);
                } else if list_visible {
                    self.inbox
                        .emit(InboxInput::Command(InboxCommand::Action(action)));
                }
            }
            Command::Snooze => {
                if on_conversation {
                    self.tx
                        .emit(WindowInput::OpenSnooze(OverlayTarget::Conversation));
                } else if list_visible {
                    self.inbox.emit(InboxInput::Command(InboxCommand::Snooze));
                }
            }
            Command::Label => {
                if on_conversation {
                    self.tx
                        .emit(WindowInput::OpenLabels(OverlayTarget::Conversation));
                } else if list_visible {
                    self.inbox.emit(InboxInput::Command(InboxCommand::Label));
                }
            }
            Command::Compose => self.compose_new(sender),
            Command::Search => self.header.emit(HeaderInput::FocusSearch),
            Command::Reply | Command::ReplyAll | Command::Forward => {
                let last = self
                    .shown
                    .as_ref()
                    .and_then(|conversation| conversation.messages.last())
                    .map(|message| message.id.clone());
                if let Some(message_id) = last {
                    let action = match command {
                        Command::Reply => ComposeAction::Reply,
                        Command::ReplyAll => ComposeAction::ReplyAll,
                        _ => ComposeAction::Forward,
                    };
                    self.compose_from_message(&message_id, action, sender);
                }
            }
            Command::GoTo(label) => self.go_to(Mailbox::System(label), sender),
            Command::NextPage => sender.input(WindowInput::LoadMore),
            Command::PreviousPage => self.inbox.emit(InboxInput::Command(InboxCommand::Top)),
            Command::UndoLast => self.undo_last(sender),
            Command::Help => self.show_shortcuts = true,
        }
    }

    /// Confirmation toast; archive, trash and spam get an Undo button that sends the inverse.
    fn announce(&mut self, ids: &[ThreadId], action: ThreadAction, _sender: &Tx) {
        let Some(text) = action.confirmation(ids.len()) else {
            return;
        };
        let undoable = action.is_undoable();
        if undoable {
            self.last_undo = Some(UndoKind::Action {
                ids: ids.to_vec(),
                action: action.inverse(),
            });
        }
        let action = undoable.then(|| {
            (
                "Undo".to_owned(),
                WindowInput::Undo {
                    ids: ids.to_vec(),
                    action: action.inverse(),
                },
            )
        });
        self.push_toast(&text, 5, action);
    }

    pub fn update(&mut self, message: WindowInput) {
        let sender = self.tx.clone();
        match message {
            // ---- shell ----
            WindowInput::ToggleSidebar(visible) => {
                self.config.sidebar_visible = visible;
                self.persist();
            }
            WindowInput::DensityChanged(density) => {
                self.config.density = density;
                self.persist();
            }
            WindowInput::ColorSchemeChanged(pref) => {
                self.config.color_scheme = pref;
                theme::apply_color_scheme(self.tx.ctx(), pref);
                self.persist();
            }

            // ---- authentication ----
            WindowInput::SignInRequested => self.start_sign_in(&sender),
            WindowInput::OAuthResolved(resolved) => {
                tracing::debug!(
                    source = ?resolved.source,
                    migrated = resolved.migrated,
                    "resolved OAuth client credentials"
                );
                if resolved.scrub_config_file {
                    // The keyring holds the credentials now; drop the plain-text copy.
                    self.config.oauth = OAuthSettings::default();
                    self.persist();
                }
                if resolved.keyring_problem.is_some() {
                    tracing::warn!("keyring unavailable at start-up");
                    if resolved.client.is_some() {
                        self.toast(
                            "The system keyring is unavailable; saved sign-in may not work.",
                        );
                    }
                }
                self.oauth = resolved.client.clone();
                // An account from before the switcher existed becomes the first entry.
                if let Some(email) = self.config.account.clone() {
                    self.config.remember_account(&email);
                }
                self.load_accounts(&sender);
                match (resolved.client, self.config.account.clone()) {
                    (Some(oauth), Some(email)) => {
                        self.signin.emit(SignInInput::SetState(SignInState::Busy(
                            "Restoring your session…".to_owned(),
                        )));
                        // Offline first: what is already on disk goes on screen now, long
                        // before the sign-in handshake with Google has finished.
                        {
                            let (input, key) = (Self::input(&sender), self.view_key());
                            let keep_n = self.config.sync.clamped_max_cached_messages();
                            let preview_email = email.clone();
                            crate::platform::spawn(async move {
                                if let Some(page) =
                                    session::cached_preview(&preview_email, &key, keep_n).await
                                {
                                    input.emit(WindowInput::OfflinePreview {
                                        email: preview_email,
                                        page,
                                    });
                                }
                            });
                        }
                        Self::start_restore(email, oauth, &sender);
                    }
                    (Some(_), None) => self.signin.emit(SignInInput::SetState(SignInState::Idle)),
                    (None, _) => self.signin.emit(SignInInput::SetState(SignInState::Setup {
                        can_cancel: false,
                        error: resolved.keyring_problem,
                    })),
                }
            }
            WindowInput::OAuthSaveRequested(client) => {
                let input = Self::input(&sender);
                // Replacing the shared default must not break accounts that were relying
                // on it: their refresh tokens only work with the client that issued them.
                // So first pin each such account to the current default, then replace it.
                let accounts = self.config.accounts.clone();
                let (env, file) = (Config::env_oauth_client(), self.config.file_oauth_client());
                crate::platform::spawn(async move {
                    if let Some(previous) = credential_store::resolve(env, file).await.client {
                        for account in &accounts {
                            if matches!(credential_store::load_for(account).await, Ok(None)) {
                                let _ = credential_store::save_for(account, &previous).await;
                            }
                        }
                    }
                    match credential_store::save(&client).await {
                        Ok(()) => input.emit(WindowInput::OAuthSaved(client)),
                        Err(error) => {
                            input.emit(WindowInput::OAuthSaveFailed(error.user_message()))
                        }
                    }
                });
            }
            WindowInput::OAuthSaved(client) => {
                self.oauth = Some(client);
                if !self.config.oauth.is_empty() {
                    self.config.oauth = OAuthSettings::default();
                    self.persist();
                }
                self.signin.emit(SignInInput::SetState(SignInState::Idle));
            }
            WindowInput::OAuthSaveFailed(message) => {
                // Nothing is written to disk as a fallback: the secret stays in memory only.
                self.signin.emit(SignInInput::SetState(SignInState::Setup {
                    can_cancel: self.oauth.is_some(),
                    error: Some(message),
                }));
            }
            WindowInput::OAuthChangeRequested => {
                self.signin.emit(SignInInput::SetState(SignInState::Setup {
                    can_cancel: self.oauth.is_some(),
                    error: None,
                }));
            }
            WindowInput::OAuthSetupCancelled => {
                let state = if self.oauth.is_some() {
                    SignInState::Idle
                } else {
                    SignInState::Setup {
                        can_cancel: false,
                        error: None,
                    }
                };
                self.signin.emit(SignInInput::SetState(state));
            }
            WindowInput::OAuthForgetRequested => {
                let input = Self::input(&sender);
                crate::platform::spawn(async move {
                    let failure = credential_store::delete()
                        .await
                        .err()
                        .map(|error| error.user_message());
                    input.emit(WindowInput::OAuthForgotten(failure));
                });
            }
            WindowInput::OAuthForgotten(failure) => {
                self.oauth = None;
                self.signin.emit(SignInInput::SetState(SignInState::Setup {
                    can_cancel: false,
                    error: failure,
                }));
            }
            WindowInput::OpenConsole => {
                if let Err(error) = crate::platform::open_uri(CONSOLE_CREDENTIALS_URL) {
                    tracing::warn!(%error, "could not launch the web browser");
                    self.toast("Couldn't open your web browser.");
                }
            }
            WindowInput::OpenUrl(url) => self.open_in_browser(&url),
            WindowInput::OpenLink(url) => {
                // Only http(s)/mailto are ever opened (checked again in `open_uri`), with
                // well-known tracking parameters removed first.
                let cleaned = crate::platform::strip_tracking_params(&url);
                if let Err(error) = crate::platform::open_uri(&cleaned) {
                    tracing::warn!(%error, "could not open a message link");
                    self.toast("Couldn't open that link.");
                }
            }
            WindowInput::SessionReady(session) => {
                let email = session.account.email_address.clone();
                self.config.account = Some(email.clone());
                self.config.remember_account(&email);
                self.persist();
                // The saved mail already on screen (see `OfflinePreview`) stays until the
                // first load of this session replaces it, instead of blinking away.
                self.keep_preview = self
                    .preview_email
                    .take()
                    .is_some_and(|shown| shown.eq_ignore_ascii_case(&email));
                self.header
                    .emit(HeaderInput::SetAccount(Some(session.account.clone())));
                self.history_id = session.history_id.clone();
                // Each account has its own files; an older single-account file is only a
                // fallback for an account that has none yet.
                *self.contacts.borrow_mut() = {
                    let own = store::load(&Config::contacts_path_for(&email), &email);
                    if own.is_empty() {
                        store::load(&Config::contacts_path(), &email)
                    } else {
                        own
                    }
                };
                self.snoozes = {
                    let own = store::load_snoozes(&Config::snooze_path_for(&email), &email);
                    if own.is_empty() {
                        store::load_snoozes(&Config::snooze_path(), &email)
                    } else {
                        own
                    }
                };
                {
                    // Apply the database size cap from Settings to this account's cache.
                    let (db, limit_mb) = (session.db.clone(), self.config.sync.clamped_max_db_mb());
                    crate::platform::spawn(async move { db.apply_limit_mb(limit_mb).await });
                }
                {
                    let (client, input) = (session.client.clone(), Self::input(&sender));
                    crate::platform::spawn(async move {
                        // Without send-as access the app still composes from the account address.
                        if let Ok(list) = client.list_send_as().await {
                            input.emit(WindowInput::IdentitiesLoaded(list));
                        }
                    });
                }
                self.session = Some(session);
                self.start_poller(&sender);
                self.start_snooze_timer(&sender); // its first tick also wakes anything overdue
                self.notify_known = None; // the first check only records what is already there
                self.check_notifications(&sender);
                self.load_labels(&sender);
                self.reload(&sender);
                self.load_accounts(&sender);
                self.refresh_avatar(&sender);
                // A notification click (or `crate::ipc::take_pending_open` at start-up)
                // arrived before there was a session to open it with; do it now.
                if let Some(thread) = self.pending_notification_thread.take() {
                    self.open_conversation(ThreadId::new(thread), &sender);
                }
            }
            WindowInput::SessionFailed { message, silent } => {
                let state = if silent {
                    SignInState::Idle
                } else {
                    SignInState::Failed(message)
                };
                // The saved mail shown while restoring belonged to a session that will not
                // come back; the sign-in page takes over again.
                self.preview_email = None;
                self.signin.emit(SignInInput::SetState(state));
            }
            WindowInput::SessionExpired(message) => {
                self.clear_session(SignInState::Failed(message), true, true);
            }
            WindowInput::SignOutRequested => {
                let mut signed_out = None;
                if let Some(session) = self.session.clone() {
                    signed_out = Some(session.account.email_address.clone());
                    crate::platform::spawn(session::sign_out(session));
                }
                self.clear_session(SignInState::Idle, false, true);
                if let Some(email) = signed_out {
                    self.config.forget_account(&email);
                    let gone = email.clone();
                    let remaining = self.config.accounts.clone();
                    crate::platform::spawn(async move {
                        let _ = tokio::task::spawn_blocking(move || {
                            crate::db::profiles::delete_avatar(&gone);
                            // Photos looked up for senders are not tied to one account, so
                            // keep only those of the accounts that are still signed in.
                            crate::db::profiles::retain_only(&remaining);
                        })
                        .await;
                    });
                }
                // Another account is still signed in: continue with it.
                if let (Some(next), Some(oauth)) =
                    (self.config.accounts.first().cloned(), self.oauth.clone())
                {
                    self.config.account = Some(next.clone());
                    self.signin
                        .emit(SignInInput::SetState(SignInState::Busy(format!(
                            "Switching to {next}…"
                        ))));
                    Self::start_restore(next, oauth, &sender);
                }
                self.persist();
                self.load_accounts(&sender);
            }

            // ---- offline-first start-up ----
            WindowInput::OfflinePreview { email, page } => {
                // Only while the real session is not there yet, and only for the account
                // that is being restored.
                let wanted = self
                    .config
                    .account
                    .as_deref()
                    .is_some_and(|account| account.eq_ignore_ascii_case(&email));
                if self.session.is_none() && self.preview_email.is_none() && wanted {
                    self.preview_email = Some(email.clone());
                    self.header
                        .emit(HeaderInput::SetAccount(Some(Account::from_email(&email))));
                    self.inbox.emit(InboxInput::ShowPage(page));
                }
            }
            WindowInput::RestoreOffline { message } => {
                if self.preview_email.is_some() {
                    // Saved mail is on screen: stay there, say why nothing is new, and try
                    // again in a little while.
                    tracing::info!(%message, "session restore failed; will retry");
                    self.toast("You're offline — showing saved mail");
                    let input = Self::input(&sender);
                    crate::platform::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(20)).await;
                        input.emit(WindowInput::RetryRestore);
                    });
                } else {
                    self.signin
                        .emit(SignInInput::SetState(SignInState::Failed(message)));
                }
            }
            WindowInput::RetryRestore => {
                // Still waiting for a session, still showing saved mail.
                if self.session.is_none() && self.preview_email.is_some() {
                    if let (Some(oauth), Some(email)) =
                        (self.oauth.clone(), self.config.account.clone())
                    {
                        Self::start_restore(email, oauth, &sender);
                    }
                }
            }

            // ---- accounts ----
            WindowInput::SwitchAccount(email) => {
                let current = self
                    .session
                    .as_ref()
                    .map(|s| s.account.email_address.clone());
                if current
                    .as_deref()
                    .is_some_and(|c| c.eq_ignore_ascii_case(&email))
                {
                    return;
                }
                let Some(oauth) = self.oauth.clone() else {
                    return;
                };
                if !self.composers.is_empty() {
                    // Switching closes compose windows; never throw away a draft silently.
                    self.toast(
                        "Finish or close your open compose windows before switching accounts",
                    );
                    return;
                }
                self.close_thread();
                self.clear_session(
                    SignInState::Busy(format!("Switching to {email}…")),
                    false,
                    false,
                );
                self.config.account = Some(email.clone());
                self.persist();
                Self::start_restore(email, oauth, &sender);
            }
            WindowInput::AddAccountRequested => {
                if !self.composers.is_empty() {
                    self.toast("Finish or close your open compose windows first");
                    return;
                }
                // Back to the sign-in page, but the current account stays the one that is
                // restored at the next start: adding is optional and can be abandoned.
                let previous = self.config.account.clone();
                self.close_thread();
                self.clear_session(SignInState::Idle, false, false);
                self.config.account = previous;
                self.persist();
                self.load_accounts(&sender);
            }
            WindowInput::AccountGone(email) => {
                self.config.forget_account(&email);
                self.persist();
                self.load_accounts(&sender);
            }
            WindowInput::AccountsLoaded(entries) => {
                for entry in &entries {
                    if let Some(png) = &entry.avatar_png {
                        self.avatars.set_png(self.tx.ctx(), &entry.email, png);
                    }
                }
                let current = self.config.account.clone();
                let emails: Vec<String> = entries.iter().map(|e| e.email.clone()).collect();
                self.signin.emit(SignInInput::SetAccounts(emails));
                self.header.emit(HeaderInput::SetAccounts {
                    current,
                    accounts: entries,
                });
            }
            WindowInput::AvatarUpdated => self.load_accounts(&sender),

            // ---- navigation ----
            WindowInput::MailboxSelected(mailbox) => {
                self.mailbox = mailbox;
                self.query = None;
                self.close_thread();
                self.reload(&sender);
            }
            WindowInput::CategorySelected(category) => {
                self.category = category;
                self.reload(&sender);
            }
            WindowInput::Search(query) => {
                let trimmed = query.trim();
                self.query = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                self.close_thread();
                self.reload(&sender);
            }
            WindowInput::Refresh => {
                self.load_page(&sender, false);
                self.load_labels(&sender);
            }
            WindowInput::LoadMore => self.load_more(&sender),

            // ---- async results ----
            WindowInput::LabelsLoaded(snapshot) => {
                self.labels = snapshot.user.clone();
                self.inbox.emit(InboxInput::SetLabels(self.labels.clone()));
                self.conversation
                    .emit(ConversationInput::SetLabels(self.labels.clone()));
                self.settings.set_labels(self.labels.clone());
                self.sidebar.emit(SidebarInput::SetLabels(snapshot));
            }
            WindowInput::LabelsFailed(message) => {
                tracing::warn!(%message, "could not load labels");
                self.toast("Couldn't load your labels");
            }
            WindowInput::PageLoaded {
                generation,
                mut page,
                refresh,
            } => {
                if generation == self.generation {
                    self.learn(&std::mem::take(&mut page.seen));
                    if refresh {
                        // A refresh only re-reads the newest rows; how far the person has
                        // scrolled, and where older mail continues, is unchanged.
                        self.inbox.emit(InboxInput::RefreshPage(page));
                    } else {
                        self.more = sync::MoreState::from_page(&page);
                        self.inbox.emit(InboxInput::ShowPage(page));
                    }
                }
            }
            WindowInput::MoreLoaded {
                view_id,
                threads,
                mut seen,
                state,
            } => {
                if view_id == self.view_id {
                    self.more_task = None;
                    self.learn(&std::mem::take(&mut seen));
                    self.more = state;
                    self.inbox.emit(InboxInput::AppendThreads {
                        threads,
                        has_more: self.more.has_more(),
                        estimate: self.more.estimate.unwrap_or(0),
                    });
                }
            }
            WindowInput::MoreFailed { view_id, message } => {
                if view_id == self.view_id {
                    tracing::debug!(%message, "loading older conversations failed");
                    self.more_task = None;
                    self.more_blocked_until = Some(Instant::now() + Duration::from_secs(5));
                    self.inbox.emit(InboxInput::SetLoadingMore(false));
                    self.toast("Couldn't load older conversations. Scroll again to retry.");
                }
            }
            WindowInput::PageFailed {
                generation,
                message,
            } => {
                if generation == self.generation {
                    self.inbox.emit(InboxInput::SetError(message));
                }
            }
            WindowInput::SyncFailedQuiet(message) => {
                tracing::debug!(%message, "mailbox refresh failed after some messages were shown");
                self.toast("Couldn't finish refreshing. Showing the available messages.");
            }

            // ---- conversation ----
            WindowInput::OpenThread(id) => {
                if self.mailbox == Mailbox::System(SystemLabel::Drafts) && self.query.is_none() {
                    self.open_draft_thread(id, &sender);
                } else {
                    self.open_conversation(id, &sender);
                }
            }
            WindowInput::ConversationCached(conversation) => {
                if self.open_thread.as_ref() == Some(&conversation.id) {
                    let me = self
                        .session
                        .as_ref()
                        .map(|session| session.account.email_address.clone())
                        .unwrap_or_default();
                    // Cached headers are an instant placeholder only. Do not mark the
                    // conversation read or launch body fetches until Gmail confirms it.
                    self.shown = Some(conversation.clone());
                    self.conversation
                        .emit(ConversationInput::Show { conversation, me });
                }
            }
            WindowInput::ConversationLoaded(mut conversation) => {
                if self.open_thread.as_ref() == Some(&conversation.id) {
                    // Preserve bodies already displayed from cache / an earlier response
                    // while replacing stale headers with Gmail's current metadata.
                    if let Some(previous) =
                        self.shown.as_ref().filter(|old| old.id == conversation.id)
                    {
                        for message in &mut conversation.messages {
                            if message.body.is_none() {
                                if let Some(cached) = previous
                                    .messages
                                    .iter()
                                    .find(|old| old.id == message.id)
                                    .and_then(|old| old.body.as_ref())
                                {
                                    message.body = Some(cached.clone());
                                }
                            }
                        }
                    }

                    // Like gmail.com, opening a confirmed conversation marks it as read.
                    if conversation.messages.iter().any(|m| m.unread) {
                        self.perform(
                            vec![conversation.id.clone()],
                            ThreadAction::MarkRead,
                            Mode::Silent,
                            &sender,
                        );
                    }
                    let me = self
                        .session
                        .as_ref()
                        .map(|session| session.account.email_address.clone())
                        .unwrap_or_default();

                    // Bodies arrive cache-first, then from Gmail where the cache is missing
                    // or the cached HTML references non-persisted inline images.
                    let wanted: Vec<String> = conversation
                        .messages
                        .iter()
                        .rev()
                        .take(40)
                        .filter(|message| message.size_estimate <= MAX_PREVIEW_BYTES)
                        .map(|message| message.id.clone())
                        .collect();
                    if let Some(session) = self.session.clone() {
                        let (thread, input) =
                            (conversation.id.as_str().to_owned(), Self::input(&sender));
                        crate::platform::spawn(async move {
                            sync::load_bodies(&session.db, &session.client, wanted, |bodies| {
                                input.emit(WindowInput::BodiesLoaded {
                                    thread: thread.clone(),
                                    bodies,
                                });
                                std::future::ready(())
                            })
                            .await;
                        });
                    }
                    let people: Vec<Address> = conversation
                        .messages
                        .iter()
                        .flat_map(|message| {
                            message
                                .from
                                .iter()
                                .chain(&message.to)
                                .chain(&message.cc)
                                .cloned()
                        })
                        .collect();
                    self.learn(&people);

                    self.open_labels = conversation.label_ids.clone();

                    self.shown = Some(conversation.clone());
                    self.conversation
                        .emit(ConversationInput::Show { conversation, me });
                }
            }
            WindowInput::ConversationFailed { id, message } => {
                if self.open_thread.as_ref() == Some(&id) {
                    self.conversation.emit(ConversationInput::SetError(message));
                }
            }
            WindowInput::BackToList => self.close_thread(),

            // ---- compose ----
            WindowInput::ComposeRequested => self.compose_new(&sender),
            WindowInput::IdentitiesLoaded(list) => self.identities = list,
            WindowInput::BodiesLoaded { thread, bodies } => {
                if let Some(shown) = self.shown.as_mut().filter(|c| c.id.as_str() == thread) {
                    for (id, body) in &bodies {
                        if let Some(message) = shown.messages.iter_mut().find(|m| &m.id == id) {
                            message.body = Some(body.clone());
                        }
                    }
                    self.conversation
                        .emit(ConversationInput::SetBodies { thread, bodies });
                }
            }
            WindowInput::ComposeFromMessage { message_id, action } => {
                self.compose_from_message(&message_id, action, &sender);
            }
            WindowInput::DownloadAttachment {
                message_id,
                index,
                filename,
            } => self.save_attachment(message_id, index, &filename, &sender),
            WindowInput::AttachmentSaved(result) => match result {
                Ok(name) => self.toast(&format!("Saved {name}")),
                Err(message) => self.toast(&message),
            },
            WindowInput::ComposeBodyReady {
                message_id,
                action,
                body,
            } => {
                if body.is_none() {
                    self.toast("Couldn't load the original message; its text is not quoted.");
                }
                if let Some(shown) = self.shown.as_mut() {
                    if let Some(message) = shown.messages.iter_mut().find(|m| m.id == message_id) {
                        if body.is_some() {
                            message.body = body;
                        }
                        let (message, thread, subject) =
                            (message.clone(), shown.id.clone(), shown.subject.clone());
                        self.start_compose_from(&message, &thread, &subject, action, &sender);
                    }
                }
            }
            WindowInput::DraftOpened(result) => match *result {
                Ok(Some(seed)) => {
                    let already = seed
                        .ids
                        .as_ref()
                        .is_some_and(|ids| self.present_composer_of(&ids.draft_id));
                    if !already {
                        self.open_compose(seed, &sender);
                    }
                }
                Ok(None) => {
                    self.toast("That draft no longer exists.");
                    self.load_page(&sender, true);
                }
                Err(message) => self.toast(&format!("Couldn't open the draft: {message}")),
            },
            WindowInput::Composer(output) => match output {
                ComposeOutput::DraftCreated {
                    compose_id,
                    draft_id,
                } => {
                    if let Some(composer) = self.composers.iter_mut().find(|c| c.id == compose_id) {
                        composer.draft_id = Some(draft_id);
                    }
                }
                ComposeOutput::ReadyToSend(job) => self.schedule_send(*job, &sender),
                ComposeOutput::Closed(id) => {
                    self.composers.retain(|c| c.id != id);
                    self.refresh_after_compose(&sender);
                }
            },
            WindowInput::UndoSend(id) => match self.pending_sends.get(&id) {
                Some(pending) if !pending.started => {
                    if let Some(pending) = self.pending_sends.remove(&id) {
                        if let Some(timer) = pending.timer {
                            timer.abort();
                        }
                        self.toast("Sending cancelled");
                        self.open_compose(pending.job.restore, &sender);
                    }
                }
                _ => self.toast("Too late to undo"),
            },
            WindowInput::SendNow(id) => {
                let (Some(session), Some(pending)) =
                    (self.session.clone(), self.pending_sends.get_mut(&id))
                else {
                    return;
                };
                if pending.started {
                    return;
                }
                pending.started = true;
                let (draft_id, input) = (pending.job.ids.draft_id.clone(), Self::input(&sender));
                crate::platform::spawn(async move {
                    let result = session.client.send_draft(&draft_id).await;
                    input.emit(WindowInput::SendFinished { job_id: id, result });
                });
            }
            WindowInput::SendFinished { job_id, result } => match result {
                SendResult::Sent => self.send_succeeded(job_id, &sender),
                SendResult::NotSent(error) if error.is_signed_out() => {
                    self.clear_session(SignInState::Failed(error.user_message()), true, true);
                }
                SendResult::NotSent(error) => {
                    self.send_failed(job_id, &error.user_message(), &sender)
                }
                SendResult::Unknown(error) => {
                    tracing::warn!(%error, "send outcome is ambiguous; checking Gmail before offering retry");
                    // Never retry blindly: ask Gmail what happened first.
                    let Some(session) = self.session.clone() else {
                        return;
                    };
                    let Some((draft_id, rfc822_id)) = self
                        .pending_sends
                        .get(&job_id)
                        .map(|p| (p.job.ids.draft_id.clone(), p.job.rfc822_id.clone()))
                    else {
                        return;
                    };
                    self.toast("Checking whether your message was sent…");
                    let input = Self::input(&sender);
                    crate::platform::spawn(async move {
                        let outcome = session.client.confirm_sent(&draft_id, &rfc822_id).await;
                        input.emit(WindowInput::SendConfirmed { job_id, outcome });
                    });
                }
            },
            WindowInput::SendConfirmed { job_id, outcome } => match outcome {
                Confirmation::Sent => self.send_succeeded(job_id, &sender),
                Confirmation::NotSent => {
                    // Confirmed unsent (the draft still exists): reopen it untouched.
                    if let Some(pending) = self.pending_sends.remove(&job_id) {
                        self.open_compose(pending.job.restore, &sender);
                    }
                }
                Confirmation::Unsure => self.ask_unsure(job_id, &sender),
            },
            WindowInput::SendAgain(job_id) => {
                // The user accepted a possible duplicate: reopen as a fresh, unsent message.
                if let Some(pending) = self.pending_sends.remove(&job_id) {
                    let restore = pending.job.restore;
                    let from = restore.draft.from.as_ref().map(|a| a.email.clone());
                    let seed = ComposeSeed::unsent(restore.draft, new_message_id(from.as_deref()));
                    self.open_compose(seed, &sender);
                }
            }
            WindowInput::UndoDelayChanged(seconds) => {
                self.config.compose.undo_send_seconds = seconds;
                self.persist();
            }

            // ---- actions ----
            WindowInput::Action { ids, action } => self.perform(ids, action, Mode::Normal, &sender),
            WindowInput::ConversationAction(action) => self.conversation_action(action, &sender),
            WindowInput::Undo { ids, action } => self.perform(ids, action, Mode::Undo, &sender),
            WindowInput::ActionFinished { result, reload } => match result {
                Ok(()) => {
                    self.load_labels(&sender); // unread counts changed
                    if reload {
                        self.load_page(&sender, true);
                    }
                }
                Err(message) => {
                    self.toast(&message);
                    self.load_page(&sender, true); // show the server's truth again
                }
            },

            // ---- change detection ----
            WindowInput::Poll => {
                let Some(session) = self.session.clone() else {
                    return;
                };
                // The view is still filling in: a refresh now would only cancel that work.
                if self.is_loading_first_page() {
                    return;
                }
                // A slow request may legitimately span several poll intervals while it
                // backs off. Never abort it just because the timer fired again.
                if self
                    .sync_task
                    .as_ref()
                    .is_some_and(|task| !task.is_finished())
                {
                    return;
                }
                self.sync_task = None;
                let input = Self::input(&sender);
                if !self.is_snoozed_view() {
                    let category = self.is_inbox_view().then_some(self.category);
                    let query =
                        ThreadQuery::for_view(&self.mailbox, category, self.query.as_deref());
                    if sync::is_cacheable(&query) {
                        let generation = self.generation;
                        let key = self.view_key();
                        let me = session.account.email_address.clone();
                        let keep_n = self.config.sync.clamped_max_cached_messages();
                        self.sync_task = Some(crate::platform::spawn(async move {
                            let Some(view_history_id) =
                                sync::stored_view_history_id(&session.db, &key).await
                            else {
                                // Existing cache databases may predate per-view cursors. A
                                // full snapshot establishes a safe baseline for this view.
                                input.emit(WindowInput::ViewNeedsResync { generation });
                                return;
                            };
                            match sync::apply_incremental_sync(
                                &session.db,
                                &session.client,
                                &key,
                                &query,
                                &me,
                                keep_n,
                                &view_history_id,
                            )
                            .await
                            {
                                Ok(IncrementalOutcome::NeedsFullResync) => {
                                    input.emit(WindowInput::ViewNeedsResync { generation });
                                }
                                Ok(outcome) => input.emit(WindowInput::IncrementalSynced {
                                    generation,
                                    outcome,
                                }),
                                Err(error) if error.is_signed_out() => {
                                    input.emit(WindowInput::SessionExpired(error.user_message()))
                                }
                                Err(error) => tracing::debug!(
                                    error = %error.user_message(),
                                    "incremental history sync failed"
                                ),
                            }
                        }));
                        return;
                    }
                }

                // Search, Snoozed and later pages retain the inexpensive account-wide
                // change detector because those views are not part of the local cache.
                let Some(history_id) = self.history_id.clone() else {
                    return;
                };
                self.sync_task = Some(crate::platform::spawn(async move {
                    match session.client.history_changed(&history_id).await {
                        Ok(check) => input.emit(WindowInput::HistoryChecked {
                            changed: check.changed,
                            history_id: check.history_id,
                        }),
                        Err(error) if error.is_signed_out() => {
                            input.emit(WindowInput::SessionExpired(error.user_message()))
                        }
                        Err(error) => {
                            tracing::debug!(error = %error.user_message(), "history poll failed")
                        }
                    }
                }));
            }
            WindowInput::ViewNeedsResync { generation } => {
                if generation == self.generation {
                    self.load_page(&sender, true);
                }
            }
            WindowInput::IncrementalSynced {
                generation,
                outcome,
            } => match outcome {
                IncrementalOutcome::Unchanged { new_history_id } => {
                    if let Some(id) = new_history_id {
                        self.history_id = Some(id);
                    }
                }
                IncrementalOutcome::Updated {
                    mut page,
                    new_history_id,
                } => {
                    if let Some(id) = new_history_id {
                        self.history_id = Some(id);
                    }
                    self.load_labels(&sender);
                    self.check_notifications(&sender);
                    // A poll must not yank the list away from a different view or an
                    // open conversation. The cache itself has already been updated.
                    if generation == self.generation && self.open_thread.is_none() {
                        self.learn(&std::mem::take(&mut page.seen));
                        self.inbox.emit(InboxInput::RefreshPage(page));
                    }
                }
                IncrementalOutcome::NeedsFullResync => {
                    // The task normally handles this by obtaining and persisting a fresh
                    // profile cursor. Retain a safe visible fallback if the outcome is
                    // ever sent here by a future caller.
                    self.load_page(&sender, true);
                }
            },
            WindowInput::HistoryChecked {
                changed,
                history_id,
            } => {
                if history_id.is_some() {
                    self.history_id = history_id;
                }
                if changed {
                    self.load_labels(&sender);
                    self.check_notifications(&sender);
                    // Never yank the list away from someone reading a conversation.
                    if self.open_thread.is_none() {
                        self.load_page(&sender, true);
                    }
                }
            }

            // ---- navigation, keys, settings ----
            WindowInput::GoTo(mailbox) => self.go_to(mailbox, &sender),
            WindowInput::Shortcut(command) => self.run_shortcut(command, &sender),
            WindowInput::OpenSettings => self.settings.show_window(),
            WindowInput::OpenShortcuts => self.show_shortcuts = true,
            WindowInput::Quit => {
                self.quitting = true;
                self.tx
                    .ctx()
                    .send_viewport_cmd(egui::ViewportCommand::Close);
            }
            WindowInput::Present => self.present_window(),
            WindowInput::Settings(output) => match output {
                SettingsOutput::ReadingPane(pane) => {
                    self.config.reading_pane = pane;
                    self.persist();
                    self.conversation
                        .emit(ConversationInput::SetBackVisible(!pane.is_split()));
                    if pane.is_split() && self.open_thread.is_none() {
                        self.conversation.emit(ConversationInput::Clear);
                    }
                }
                SettingsOutput::Tab { category, enabled } => {
                    self.config.inbox.set_tab(category, enabled);
                    self.persist();
                    self.inbox
                        .emit(InboxInput::SetCategories(self.config.inbox.tabs()));
                }
                SettingsOutput::PollInterval(seconds) => {
                    // Read when the poller starts, so this applies after a restart.
                    self.config.sync.poll_interval_seconds =
                        seconds.clamp(crate::config::MIN_POLL_SECONDS, 3600);
                    self.persist();
                }
                SettingsOutput::BackgroundPollInterval(seconds) => {
                    // Re-read by the background notifier on every check.
                    self.config.sync.background_poll_interval_seconds =
                        seconds.clamp(crate::config::MIN_POLL_SECONDS, 3600);
                    self.persist();
                }
                SettingsOutput::CacheSize(count) => {
                    self.config.sync.max_cached_messages = count.clamp(5, 500);
                    self.persist();
                    self.reload(&sender);
                }
                SettingsOutput::DbLimit(megabytes) => {
                    self.config.sync.max_db_mb = megabytes.min(crate::config::MAX_DB_MB_LIMIT);
                    self.persist();
                    // Applied at once: if the database is already over the new cap, random
                    // older conversations are dropped now.
                    if let Some(session) = self.session.clone() {
                        let limit_mb = self.config.sync.clamped_max_db_mb();
                        crate::platform::spawn(
                            async move { session.db.apply_limit_mb(limit_mb).await },
                        );
                    }
                }
                SettingsOutput::ProfilePhotos(on) => {
                    self.config.profile_photos = on;
                    self.persist();
                    if on {
                        self.refresh_avatar(&sender);
                    }
                }
                SettingsOutput::SenderPhotos(on) => {
                    self.config.sender_photos = on;
                    crate::services::avatar::set_online_lookup(on);
                    self.persist();
                }
                SettingsOutput::RemoteImages(on) => {
                    self.config.auto_load_remote_images = on;
                    self.images.auto_load = on;
                    self.persist();
                }
                SettingsOutput::Notifications(settings) => {
                    self.config.notifications = settings;
                    self.persist();
                    self.notify_known = None; // a changed scope starts from a fresh baseline
                    self.check_notifications(&sender);
                }
                SettingsOutput::Background(on) => {
                    self.config.background = on;
                    self.persist();
                }
                SettingsOutput::CreateLabel(name) => self.create_label(name, Vec::new(), &sender),
                SettingsOutput::RenameLabel { id, name } => self.rename_label(id, name, &sender),
                SettingsOutput::DeleteLabel(id) => self.delete_label(id, &sender),
                // These three have their own inputs; forward them (they used to be dropped
                // here, which is why changing the theme did nothing).
                SettingsOutput::ColorScheme(pref) => {
                    sender.emit(WindowInput::ColorSchemeChanged(pref));
                }
                SettingsOutput::Density(density) => {
                    sender.emit(WindowInput::DensityChanged(density));
                }
                SettingsOutput::UndoDelay(seconds) => {
                    sender.emit(WindowInput::UndoDelayChanged(seconds));
                }
            },

            // ---- labels ----
            WindowInput::EditLabels { ids, edit } => self.edit_labels(ids, edit, &sender),
            WindowInput::ConversationEditLabels(edit) => {
                if let Some(id) = self.open_thread.clone() {
                    self.edit_labels(vec![id], edit, &sender);
                }
            }
            WindowInput::CreateLabel { name, ids } => self.create_label(name, ids, &sender),
            WindowInput::ConversationCreateLabel(name) => {
                let ids: Vec<ThreadId> = self.open_thread.iter().cloned().collect();
                self.create_label(name, ids, &sender);
            }
            WindowInput::LabelRemoved(id) => {
                self.load_labels(&sender);
                if self.mailbox == Mailbox::User(id) {
                    self.go_to(Mailbox::System(SystemLabel::Inbox), &sender);
                } else {
                    self.load_page(&sender, true);
                }
            }

            // ---- snooze ----
            WindowInput::Snooze { ids, until } => self.snooze_threads(ids, until, &sender),
            WindowInput::ConversationSnooze(until) => {
                if let Some(id) = self.open_thread.clone() {
                    self.snooze_threads(vec![id], until, &sender);
                    self.close_thread();
                }
            }
            WindowInput::UndoSnooze { ids } => self.undo_snooze(ids, &sender),
            WindowInput::SnoozeFinished { ids, result } => match result {
                Ok(()) => {
                    self.load_labels(&sender);
                    if self.is_snoozed_view() {
                        self.load_page(&sender, true);
                    }
                }
                Err(message) => {
                    // The archive failed, so these were never really snoozed.
                    for id in &ids {
                        self.snoozes.remove(id.as_str());
                    }
                    self.save_snoozes();
                    self.toast(&message);
                    self.load_page(&sender, true);
                }
            },
            WindowInput::SnoozeTick => {
                if self.waking {
                    return;
                }
                let Some(session) = self.session.clone() else {
                    return;
                };
                let due = self.snoozes.due(Timestamp::now().as_second());
                if due.is_empty() {
                    return;
                }
                self.waking = true;
                let input = Self::input(&sender);
                crate::platform::spawn(async move {
                    let report = services::snooze::wake_all(&session.client, due).await;
                    let signed_out = report.error.as_ref().is_some_and(|e| e.is_signed_out());
                    let failure = report.error.as_ref().map(|e| e.user_message());
                    input.emit(WindowInput::SnoozeWoken {
                        woken: report.woken,
                        gone: report.gone,
                        failure,
                        signed_out,
                    });
                });
            }
            WindowInput::SnoozeWoken {
                woken,
                gone,
                failure,
                signed_out,
            } => {
                self.waking = false;
                if signed_out {
                    self.clear_session(
                        SignInState::Failed(failure.unwrap_or_default()),
                        true,
                        true,
                    );
                    return;
                }
                if let Some(message) = &failure {
                    // Failed ones stay scheduled and are retried at the next tick.
                    tracing::warn!(%message, "some snoozed conversations could not be woken yet");
                }
                let finished: Vec<&str> = woken.iter().chain(&gone).map(String::as_str).collect();
                if !finished.is_empty() {
                    self.snoozes.remove_all(finished.iter().copied());
                    self.save_snoozes();
                }
                if !woken.is_empty() {
                    self.load_labels(&sender);
                    if self.open_thread.is_none() {
                        self.load_page(&sender, true);
                    }
                    if self.window_active {
                        let text = if woken.len() == 1 {
                            "A snoozed conversation is back in your inbox".to_owned()
                        } else {
                            format!(
                                "{} snoozed conversations are back in your inbox",
                                woken.len()
                            )
                        };
                        self.toast(&text);
                    } else if self.config.notifications.enabled {
                        self.send_notice(notify::wake_notice(woken.len()));
                    }
                }
            }

            // ---- notifications ----
            WindowInput::NotifyChecked(threads) => {
                let settings = self.config.notifications.clone();
                match self.notify_known.as_mut() {
                    // First look: remember what is already unread, announce nothing.
                    None => {
                        let mut known = HashSet::new();
                        notify::remember(&mut known, &threads);
                        self.notify_known = Some(known);
                    }
                    Some(known) => {
                        let notices = notify::notices(
                            &notify::new_arrivals(known, &threads, &settings.blacklist),
                            settings.content,
                            3,
                        );
                        notify::remember(known, &threads);
                        // While the window has focus the list refresh is notification enough.
                        if settings.enabled && !self.window_active {
                            for notice in &notices {
                                self.send_notice(notice.clone());
                            }
                        }
                    }
                }
            }
            WindowInput::NotificationClicked(thread) => {
                self.present_window();
                if !thread.is_empty() {
                    if self.session.is_some() {
                        self.open_conversation(ThreadId::new(thread), &sender);
                    } else {
                        // Sign-in/session restore is still running (this is a fresh
                        // launch): replayed once `WindowInput::SessionReady` sets
                        // `self.session` (see below).
                        self.pending_notification_thread = Some(thread);
                    }
                }
            }

            WindowInput::OpenSnooze(target) => {
                if self.session.is_some() {
                    self.overlay = Overlay::Snooze(SnoozeDialog::new(target));
                }
            }
            WindowInput::OpenLabels(target) => {
                let ids: Vec<ThreadId> = match &target {
                    OverlayTarget::Threads(ids) => ids.clone(),
                    OverlayTarget::Conversation => self.open_thread.iter().cloned().collect(),
                };
                if ids.is_empty() {
                    return;
                }
                let sets: Vec<Vec<LabelId>> = match &target {
                    OverlayTarget::Threads(_) => self.inbox.labels_of(&ids),
                    OverlayTarget::Conversation => vec![self.open_labels.clone()],
                };
                let choices: Vec<(Label, CheckState)> = self
                    .labels
                    .iter()
                    .map(|label| {
                        let state = check_state(sets.iter().map(|v| v.as_slice()), &label.id);
                        (label.clone(), state)
                    })
                    .collect();
                self.overlay = Overlay::Labels(LabelDialog::new(target, ids, choices));
            }
            WindowInput::NeedSenderPhoto(email) => {
                let input = Self::input(&sender);
                crate::platform::spawn(async move {
                    let png = services::avatar::sender_thumbnail(&email).await;
                    input.emit(WindowInput::SenderPhoto { email, png });
                });
            }
            WindowInput::SenderPhoto { email, png } => {
                if let Some(png) = png {
                    self.avatars.set_png(self.tx.ctx(), &email, &png);
                }
            }
            WindowInput::StoredPhotos(photos) => {
                for (email, png) in photos {
                    self.avatars.set_png(self.tx.ctx(), &email, &png);
                }
            }
            WindowInput::ComposerInput { id, input } => {
                if let Some(slot) = self.composers.iter_mut().find(|c| c.id == id) {
                    slot.composer.emit(input);
                }
            }
            WindowInput::Toast(text) => self.toast(&text),
        }
    }
}

fn save_contacts(snapshot: Contacts) {
    crate::platform::spawn(async move {
        let result = tokio::task::spawn_blocking(move || {
            store::save(&Config::contacts_path_for(&snapshot.account), &snapshot)
        })
        .await;
        if !matches!(result, Ok(Ok(()))) {
            tracing::debug!("could not save the contacts file");
        }
    });
}

impl Window {
    pub fn new(ctx: &egui::Context, config: Config) -> Self {
        let (tx, rx) = Tx::new(ctx.clone());
        let mailbox = Mailbox::System(SystemLabel::Inbox);

        // The OAuth client lives in the credential store, which can prompt for an unlock, so
        // it is looked up off the UI thread; the sign-in page shows a short wait meanwhile.
        let signin_state = SignInState::Busy("Unlocking secure storage…".to_owned());
        {
            let input = tx.clone();
            let (env, file) = (Config::env_oauth_client(), config.file_oauth_client());
            // The signed-in account's own client wins over the shared default.
            let account = config.account.clone();
            crate::platform::spawn(async move {
                input.emit(WindowInput::OAuthResolved(
                    credential_store::resolve_for(account.as_deref(), env, file).await,
                ));
            });
        }

        let mut conversation = ConversationView::new(tx.clone());
        conversation.emit(ConversationInput::Clear);
        conversation.emit(ConversationInput::SetBackVisible(
            !config.reading_pane.is_split(),
        ));
        crate::services::avatar::set_online_lookup(config.sender_photos);
        theme::apply_color_scheme(ctx, config.color_scheme);

        let gui_lock = crate::ipc::hold_gui_lock();
        let pending_notification_thread =
            crate::ipc::take_pending_open().filter(|thread| !thread.is_empty());

        let mut images = ImageCache::default();
        images.auto_load = config.auto_load_remote_images;

        Window {
            avatars: Avatars::default(),
            images,
            toasts: Vec::new(),
            overlay: Overlay::None,
            show_shortcuts: false,
            shortcut_pending: None,
            quitting: false,
            window_active: true,
            _gui_lock: gui_lock,
            requested_photos: HashSet::new(),
            stored_photos_loaded: false,
            identities: Vec::new(),
            shown: None,
            contacts: Rc::new(RefCell::new(Contacts::default())),
            composers: Vec::new(),
            next_compose_id: 1,
            pending_sends: HashMap::new(),
            oauth: None,
            session: None,
            preview_email: None,
            keep_preview: false,
            mailbox: mailbox.clone(),
            category: Category::Primary,
            query: None,
            generation: 0,
            view_id: 0,
            load_task: None,
            sync_task: None,
            more_task: None,
            more: sync::MoreState::default(),
            more_blocked_until: None,
            history_id: None,
            poller: None,
            open_thread: None,
            signin: SignIn::new(tx.clone(), signin_state),
            header: Header::new(tx.clone()),
            sidebar: Sidebar::new(tx.clone(), mailbox),
            inbox: Inbox::new(tx.clone(), config.inbox.tabs()),
            conversation,
            settings: SettingsWindow::new(tx.clone(), &config),
            labels: Vec::new(),
            open_labels: Vec::new(),
            snoozes: SnoozeStore::default(),
            waking: false,
            snooze_timer: None,
            last_undo: None,
            notify_known: None,
            pending_notification_thread,
            config,
            tx,
            rx,
        }
    }

    fn present_window(&mut self) {
        let ctx = self.tx.ctx();
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn send_notice(&self, notice: notify::Notice) {
        let tx = self.tx.clone();
        services::notifications::send(notice, move |thread| {
            tx.emit(WindowInput::NotificationClicked(thread));
        });
    }

    /// Whether the app should hand over to the background notifier when the window closes.
    pub fn wants_background(&self) -> bool {
        self.config.background && !self.quitting
    }

    /// Drains pending messages, then draws one frame.
    pub fn frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        theme::begin_frame(&ctx, ui.visuals().dark_mode);
        while let Ok(message) = self.rx.try_recv() {
            self.update(message);
        }
        self.window_active = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        self.images.begin_frame(&ctx);
        self.toasts.retain(|t| t.until > Instant::now());

        let signed_in = self.session.is_some() || self.preview_email.is_some();
        self.handle_keys(&ctx, signed_in);

        if signed_in {
            self.mail_ui(ui);
        } else {
            let frame = theme::panel_frame(ui.style(), egui::Margin::same(theme::PANEL_MARGIN));
            egui::CentralPanel::default_margins()
                .frame(frame)
                .show(ui, |ui| {
                    self.signin.ui(ui);
                });
        }
        for slot in &mut self.composers {
            slot.composer.ui(&ctx);
        }
        self.settings.ui(&ctx, &self.config);
        if self.show_shortcuts {
            let mut open = true;
            widgets::shortcuts_help(&ctx, &mut open);
            self.show_shortcuts = open;
        }
        self.overlays(&ctx);
        self.toast_ui(&ctx);
    }

    fn mail_ui(&mut self, ui: &mut egui::Ui) {
        let sidebar_visible = self.config.sidebar_visible;
        let style = ui.style().clone();
        let header_frame =
            theme::panel_frame(&style, egui::Margin::symmetric(theme::PANEL_MARGIN, 10)).stroke(
                egui::Stroke::new(1.0, style.visuals.widgets.noninteractive.bg_stroke.color),
            );
        egui::Panel::top("header")
            .frame(header_frame)
            .show(ui, |ui| {
                self.header.ui(ui, sidebar_visible, &self.avatars);
            });
        if sidebar_visible {
            let sidebar_frame = theme::panel_frame(
                &style,
                egui::Margin {
                    left: theme::PANEL_MARGIN,
                    right: 12,
                    top: 14,
                    bottom: 14,
                },
            );
            egui::Panel::left("sidebar")
                .resizable(false)
                .exact_size(248.0)
                .frame(sidebar_frame)
                .show(ui, |ui| {
                    self.sidebar.ui(ui);
                });
        }
        let pane = self.config.reading_pane;
        let density = self.config.density;
        let thread_open = self.open_thread.is_some();
        let content_frame = theme::panel_frame(&style, egui::Margin::same(theme::PANEL_MARGIN));
        match pane {
            ReadingPane::Off => {
                egui::CentralPanel::default_margins()
                    .frame(content_frame)
                    .show(ui, |ui| {
                        if thread_open {
                            self.conversation.ui(ui, &self.avatars, &mut self.images);
                        } else {
                            self.inbox.ui(ui, &self.avatars, density);
                        }
                    });
            }
            ReadingPane::Right => {
                let reading_frame =
                    theme::panel_frame(&style, egui::Margin::same(theme::PANEL_MARGIN));
                egui::Panel::right("reading")
                    .resizable(true)
                    .default_size(ui.available_width() * 0.5)
                    .size_range(280.0..=ui.available_width() * 0.8)
                    .frame(reading_frame)
                    .show(ui, |ui| {
                        self.conversation.ui(ui, &self.avatars, &mut self.images);
                    });
                egui::CentralPanel::default_margins()
                    .frame(content_frame)
                    .show(ui, |ui| {
                        self.inbox.ui(ui, &self.avatars, density);
                    });
            }
            ReadingPane::Below => {
                let reading_frame =
                    theme::panel_frame(&style, egui::Margin::same(theme::PANEL_MARGIN));
                egui::Panel::bottom("reading")
                    .resizable(true)
                    .default_size(ui.available_height() * 0.5)
                    .size_range(160.0..=ui.available_height() * 0.8)
                    .frame(reading_frame)
                    .show(ui, |ui| {
                        self.conversation.ui(ui, &self.avatars, &mut self.images);
                    });
                egui::CentralPanel::default_margins()
                    .frame(content_frame)
                    .show(ui, |ui| {
                        self.inbox.ui(ui, &self.avatars, density);
                    });
            }
        }
    }

    /// Single-key shortcuts (j/k/e/#...) only fire when no text field has the keyboard.
    fn handle_keys(&mut self, ctx: &egui::Context, signed_in: bool) {
        if !signed_in || ctx.egui_wants_keyboard_input() {
            // Escape still backs out of a conversation.
            return;
        }
        if !matches!(self.overlay, Overlay::None) || self.show_shortcuts {
            return;
        }
        let events: Vec<egui::Event> = ctx.input(|i| i.events.clone());
        for event in events {
            match event {
                egui::Event::Key {
                    key: egui::Key::Escape,
                    pressed: true,
                    ..
                } => self.tx.emit(WindowInput::Shortcut(Command::Back)),
                egui::Event::Text(text) => {
                    for typed in text.chars().filter(|c| !c.is_control()) {
                        let first = self
                            .shortcut_pending
                            .take()
                            .filter(|(_, at)| at.elapsed() < Duration::from_millis(1500))
                            .map(|(c, _)| c);
                        match shortcuts::resolve(first, typed) {
                            Resolution::Command(command) => {
                                self.tx.emit(WindowInput::Shortcut(command))
                            }
                            Resolution::Pending => {
                                self.shortcut_pending = Some((typed, Instant::now()))
                            }
                            Resolution::None => {}
                        }
                    }
                }
                _ => {}
            }
        }
        // Ctrl+Q quits for good (skipping the background helper).
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Q)) {
            self.tx.emit(WindowInput::Quit);
        }
    }

    fn overlays(&mut self, ctx: &egui::Context) {
        let overlay = std::mem::replace(&mut self.overlay, Overlay::None);
        self.overlay = match overlay {
            Overlay::None => Overlay::None,
            Overlay::Snooze(mut dialog) => match dialog.show(ctx) {
                SnoozeResult::Open => Overlay::Snooze(dialog),
                SnoozeResult::Cancelled => Overlay::None,
                SnoozeResult::Chosen(until) => {
                    self.tx.emit(match &dialog.target {
                        OverlayTarget::Threads(ids) => WindowInput::Snooze {
                            ids: ids.clone(),
                            until,
                        },
                        OverlayTarget::Conversation => WindowInput::ConversationSnooze(until),
                    });
                    Overlay::None
                }
            },
            Overlay::Labels(mut dialog) => match dialog.show(ctx) {
                LabelResult::Open => Overlay::Labels(dialog),
                LabelResult::Cancelled => Overlay::None,
                LabelResult::Apply(edit) => {
                    if !edit.is_empty() {
                        self.tx.emit(match &dialog.target {
                            OverlayTarget::Threads(ids) => WindowInput::EditLabels {
                                ids: ids.clone(),
                                edit,
                            },
                            OverlayTarget::Conversation => {
                                WindowInput::ConversationEditLabels(edit)
                            }
                        });
                    }
                    Overlay::None
                }
                LabelResult::Create(name) => {
                    self.tx.emit(match &dialog.target {
                        OverlayTarget::Threads(ids) => WindowInput::CreateLabel {
                            name,
                            ids: ids.clone(),
                        },
                        OverlayTarget::Conversation => WindowInput::ConversationCreateLabel(name),
                    });
                    Overlay::None
                }
            },
            Overlay::Unsure(job_id) => {
                let mut choice = None;
                egui::Modal::new(egui::Id::unique("unsure-send")).show(ctx, |ui| {
                    ui.set_width(340.0);
                    ui.label(
                        egui::RichText::new("Not sure whether your message was sent")
                            .strong()
                            .size(16.0),
                    );
                    ui.label(
                        "The connection dropped while sending. Check your Sent folder before \
                         sending again, or the message may be delivered twice.",
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Close").clicked() {
                            choice = Some(0);
                        }
                        if ui.button("Open Sent").clicked() {
                            choice = Some(1);
                        }
                        if ui.button("Send again…").clicked() {
                            choice = Some(2);
                        }
                    });
                });
                match choice {
                    Some(1) => {
                        self.tx
                            .emit(WindowInput::GoTo(Mailbox::System(SystemLabel::Sent)));
                        Overlay::None
                    }
                    Some(2) => {
                        self.tx.emit(WindowInput::SendAgain(job_id));
                        Overlay::None
                    }
                    Some(_) => Overlay::None,
                    None => Overlay::Unsure(job_id),
                }
            }
        };
    }

    fn toast_ui(&mut self, ctx: &egui::Context) {
        if self.toasts.is_empty() {
            return;
        }
        let mut clicked = None;
        egui::Area::new(egui::Id::unique("toasts"))
            .order(egui::Order::Tooltip)
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -18.0])
            .show(ctx, |ui| {
                for (index, toast) in self.toasts.iter().enumerate() {
                    egui::Frame::popup(ui.style())
                        .corner_radius(18.0)
                        .inner_margin(egui::Margin::symmetric(14, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(&toast.text);
                                if let Some((label, _)) = &toast.action {
                                    if ui.button(label).clicked() {
                                        clicked = Some(index);
                                    }
                                }
                            });
                        });
                }
            });
        if let Some(index) = clicked {
            let toast = self.toasts.remove(index);
            if let Some((_, message)) = toast.action {
                self.tx.emit(message);
            }
        }
    }
}

#[cfg(feature = "demo")]
impl Window {
    /// Sample data so the whole UI can be exercised without a Google account.
    pub fn load_demo(&mut self) {
        use crate::models::label::{Label, LabelKind};
        let now = Timestamp::now();
        let ago =
            |minutes: i64| Timestamp::from_second(now.as_second() - minutes * 60).unwrap_or(now);
        let threads: Vec<ThreadSummary> = [
            ("Ada Lovelace", "ada@example.org", "Notes on the Analytical Engine", "Thank you for sending the diagrams. I have a few questions about the loop on page three…", 6, true, true, false),
            ("GitHub", "noreply@github.com", "[gmail-native] Pull request #42 merged", "Your pull request was merged into main. Nice work!", 95, true, false, false),
            ("Grace Hopper", "grace@example.org", "Re: Compiler lunch on Friday?", "Friday works for me. Same place as last time, around noon? I'll bring the nanosecond wires.", 400, false, true, true),
            ("Linus T.", "linus@example.org", "Kernel summit travel", "Flights are booked. Hotel details attached; let me know if the dates clash.", 1500, false, false, true),
            ("Newsletter", "news@example.com", "Your weekly digest", "Ten stories you might have missed this week, including a deep dive into immediate-mode GUIs.", 3000, false, false, false),
        ]
        .iter()
        .enumerate()
        .map(|(i, (name, email, subject, snippet, minutes, unread, starred, attach))| ThreadSummary {
            id: ThreadId::new(format!("demo{i}")),
            participants: vec![(*name).to_owned()],
            sender_emails: vec![(*email).to_owned()],
            subject: (*subject).to_owned(),
            snippet: (*snippet).to_owned(),
            last_message_at: ago(*minutes),
            message_count: 1 + i as u32 % 3,
            unread: *unread,
            starred: *starred,
            has_attachment: *attach,
            label_ids: vec![LabelId::new("INBOX".to_owned())],
            snoozed_until: None,
        })
        .collect();
        self.preview_email = Some("demo@example.com".to_owned());
        let page = ThreadPage {
            threads: threads.clone(),
            start: 0,
            total_estimate: 128,
            next_page_token: Some("more".into()),
            seen: Vec::new(),
            from_cache: false,
        };
        self.header.emit(HeaderInput::SetAccount(None));
        self.inbox.emit(InboxInput::ShowPage(page));
        self.sidebar.emit(SidebarInput::SetLabels(LabelsSnapshot {
            counts: vec![(SystemLabel::Inbox, 2), (SystemLabel::Drafts, 1)],
            user: vec![Label {
                id: LabelId::new("Label_1".to_owned()),
                name: "Receipts".to_owned(),
                kind: LabelKind::User,
                threads_unread: 3,
            }],
        }));
        let html = r#"<div style="font-family:Arial"><h2>Hello from <span style="color:#c5221f">Gmail Native</span></h2>
<p>This is a <b>HTML</b> message with <i>italic</i>, <a href="https://example.org">a link</a> and a table:</p>
<table width="100%" cellpadding="6"><tr><td style="background:#f1f3f4" width="30%">Name</td><td style="background:#f1f3f4">Value</td></tr>
<tr><td>Engine</td><td>egui + glow</td></tr><tr><td>Platforms</td><td>Linux, Windows, macOS</td></tr></table>
<ul><li>First point</li><li>Second point</li></ul>
<blockquote>Quoted reply text goes here.</blockquote>
<p><a href="https://example.org/go" style="background:#c5221f;color:#fff;padding:8px 14px">Open the app</a></p></div>"#;
        let message =
            |id: &str, from: &str, email: &str, minutes: i64, html: Option<&str>, text: &str| {
                MessageMeta {
                    id: id.to_owned(),
                    from: Some(Address {
                        name: Some(from.to_owned()),
                        email: email.to_owned(),
                    }),
                    to: vec![Address {
                        name: None,
                        email: "demo@example.com".to_owned(),
                    }],
                    cc: Vec::new(),
                    reply_to: Vec::new(),
                    subject: "Notes on the Analytical Engine".to_owned(),
                    message_id: None,
                    references: Vec::new(),
                    sent_at: ago(minutes),
                    snippet: text.chars().take(80).collect(),
                    unread: false,
                    starred: false,
                    is_draft: false,
                    size_estimate: 1000,
                    body: Some(MessageBody {
                        text: text.to_owned(),
                        html: html.map(str::to_owned),
                        inline_images: Vec::new(),
                        attachments: Vec::new(),
                        truncated: false,
                    }),
                }
            };
        let conversation = Conversation {
            id: ThreadId::new("demo0".to_owned()),
            subject: "Notes on the Analytical Engine".to_owned(),
            messages: vec![
                message("m1", "Ada Lovelace", "ada@example.org", 300, None, "Hello,\n\nThank you for sending the diagrams. I have a few questions about the loop on page three.\n\nBest,\nAda"),
                message("m2", "Charles Babbage", "charles@example.org", 6, Some(html), "plain"),
            ],
            label_ids: vec![LabelId::new("INBOX".to_owned())],
        };
        if std::env::var("GMAIL_DEMO_VIEW").as_deref() == Ok("list") {
            return;
        }
        if std::env::var("GMAIL_DEMO_PANE").as_deref() == Ok("right") {
            self.config.reading_pane = ReadingPane::Right;
            self.conversation
                .emit(ConversationInput::SetBackVisible(false));
        }
        self.open_thread = Some(ThreadId::new("demo0".to_owned()));
        self.shown = Some(conversation.clone());
        self.conversation.emit(ConversationInput::Show {
            conversation,
            me: "demo@example.com".to_owned(),
        });
    }
}
