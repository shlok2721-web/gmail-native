//! Glues the Gmail client, the local cache and the "keep only the newest N" setting
//! together. Neither `gmail::*` nor `db::*` know about each other (the first has no
//! GTK or SQL in it, the second has no network in it); this module is where a view gets
//! its data, in the order that makes the app feel instant:
//!
//! 1. **Cache first.** Whatever is already in SQLite for this view is shown immediately
//!    — before any network call — because it is already on disk and decrypting +
//!    reading ~30 rows takes low single-digit milliseconds.
//! 2. **Incremental batches.** Conversation details are then fetched from Gmail three
//!    at a time (concurrently within a batch, one batch after another — see
//!    [`BATCH_SIZE`]), each batch written to the cache and handed to the caller as soon
//!    as it is ready, so the list fills in progressively rather than blocking on the
//!    whole page.
//! 3. **A hard cap, not a page.** Loading for one view stops at
//!    `SyncSettings::max_cached_messages` (default 30): once that many conversations are
//!    cached, scrolling further does not fetch more. This is the fix for the reported
//!    hang — the old code could fan out up to 50 concurrent `threads.get` calls (a
//!    `threads.list` page's worth) on every view switch, with nothing cached to show in
//!    the meantime. Needing older mail is still one Gmail search away; it just is not
//!    kept hot locally.
//!
//! **The cache is best-effort everywhere in this module.** A failed cache read or write
//! is logged and skipped; the network path carries on exactly as the pre-cache code did.
//! That is deliberate: a corrupt or locked database must make the app a little slower,
//! never make a mailbox fail to open. (It is also why opening a *search result* works —
//! search results are not cached views, so their thread rows do not exist and caching
//! their messages would violate a foreign key; that error is simply swallowed.)

use std::collections::{HashMap, VecDeque};
use std::future::Future;

use crate::db::cache::{self, CachedBody};
use crate::db::CacheDb;
use crate::errors::Result;
use crate::gmail::client::GmailClient;
use crate::gmail::threads::{ThreadQuery, PAGE_SIZE};
use crate::models::body::{AttachmentInfo, MessageBody, MAX_BODY_CHARS};
use crate::models::message::{Address, Conversation};
use crate::models::thread::{ThreadId, ThreadPage, ThreadSummary};

/// Requests in flight together before a batch is considered done and handed back. Kept
/// small on purpose (see the module doc): it bounds first-screen latency without
/// bounding quota, which the token bucket in `gmail::quota` already paces independently.
pub const BATCH_SIZE: usize = 3;
const VIEW_HISTORY_PREFIX: &str = "view_history:";

fn view_history_key(view_key: &str) -> String {
    format!("{VIEW_HISTORY_PREFIX}{view_key}")
}

/// Whether `query` describes a view that lives in the cache: a plain label/mailbox view,
/// first page. Searches (`q`) and the Snoozed view (which is a search plus a local
/// schedule) go straight to Gmail, as does any follow-up page (`page_token`).
pub fn is_cacheable(query: &ThreadQuery) -> bool {
    query.q.is_none() && query.page_token.is_none()
}

/// Whether `thread` belongs in the view `query` describes: it carries every label the
/// query asks for, and is not in Spam/Trash unless the view is Spam or Trash itself.
/// Only meaningful for [`is_cacheable`] queries.
pub fn belongs_to_view(query: &ThreadQuery, thread: &ThreadSummary) -> bool {
    if !query
        .label_ids
        .iter()
        .all(|wanted| thread.has_label(wanted))
    {
        return false;
    }
    query.include_spam_trash || !(thread.has_label("SPAM") || thread.has_label("TRASH"))
}

/// Logs and discards a cache failure (see the module doc).
fn best_effort<T>(what: &str, result: Result<T>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            tracing::warn!(%error, "local cache: {what} failed; continuing without it");
            None
        }
    }
}

/// `ids` in Gmail's order, each taken from `fresh` if it has been fetched in this sync,
/// otherwise from `cached` if there is an older copy, otherwise left out. Putting fresh
/// rows *in place* of their cached copies — instead of showing the fresh ones alone —
/// keeps the list from shrinking to three rows after the first batch and growing again.
fn assemble(
    ids: &[String],
    fresh: &HashMap<String, ThreadSummary>,
    cached: &HashMap<String, ThreadSummary>,
) -> Vec<ThreadSummary> {
    ids.iter()
        .filter_map(|id| fresh.get(id).or_else(|| cached.get(id)))
        .cloned()
        .collect()
}

/// A page of `threads`. `next_page_token` is where infinite scrolling continues; `estimate`
/// is Gmail's rough size of the whole result set.
fn page_of(
    threads: Vec<ThreadSummary>,
    seen: Vec<Address>,
    next_page_token: Option<String>,
    estimate: Option<u32>,
) -> ThreadPage {
    ThreadPage {
        total_estimate: estimate.unwrap_or(0).max(threads.len() as u32),
        threads,
        start: 0,
        next_page_token,
        seen,
        from_cache: false,
    }
}

/// Shows cached rows immediately, then syncs. Each call of `on_page` receives the
/// `ThreadPage` so far (newest first, already capped at `keep_n`); the last call carries
/// the final state. `ThreadPage::seen` holds only the senders found in the batch that
/// produced that page. A caller renders every page it receives in order and may ignore
/// later ones if the view changed meanwhile, without cancelling anything server-side.
///
/// Returns an error only if *Gmail* could not be reached; cache problems never surface.
pub async fn load_view<F, Fut>(
    db: &CacheDb,
    client: &GmailClient,
    view_key: &str,
    query: &ThreadQuery,
    me: &str,
    keep_n: u32,
    mut on_page: F,
) -> Result<()>
where
    F: FnMut(ThreadPage) -> Fut,
    Fut: Future<Output = ()>,
{
    // Step 1: cache first, zero network calls.
    let cached = {
        let view_key = view_key.to_owned();
        best_effort(
            "reading the cached view",
            db.run(move |conn| cache::cached_page(conn, &view_key, keep_n))
                .await,
        )
        .unwrap_or_default()
    };
    let cached_by_id: HashMap<String, ThreadSummary> = cached
        .threads
        .iter()
        .map(|t| (t.id.as_str().to_owned(), t.clone()))
        .collect();
    // The ids on screen after the latest `on_page`, so the very last step only sends a page
    // when what Gmail confirmed differs from what is already being shown.
    let mut last_shown: Vec<String> = cached
        .threads
        .iter()
        .map(|t| t.id.as_str().to_owned())
        .collect();
    if !cached.threads.is_empty() {
        on_page(cached).await;
    }

    // Take the view's history baseline before listing it. Changes made while the list and
    // its thread details are being fetched will then be replayed by the next incremental
    // sync. The cursor is persisted only after the complete view has been stored.
    let baseline_history_id = client.get_profile().await?.history_id;

    // Step 2: `threads.list` for just the ids (cheap: one call), then details in batches
    // of `BATCH_SIZE`, each batch cached and surfaced as it completes.
    let mut query = query.clone();
    query.max_results = keep_n;
    query.page_token = None;
    let id_page = client.list_thread_id_page(&query).await?;
    let (next_token, estimate) = (id_page.next_page_token.clone(), id_page.estimate);
    let id_versions = id_page.versions;
    let ids: Vec<String> = id_page.ids.into_iter().take(keep_n as usize).collect();

    // An empty mailbox is a real answer: clear the cached rows and tell the caller,
    // otherwise stale cached rows would stay on screen forever.
    if ids.is_empty() {
        let key = view_key.to_owned();
        let stored = best_effort(
            "clearing an emptied view",
            db.run(move |conn| cache::replace_view(conn, &key, &ThreadPage::default(), keep_n))
                .await,
        );
        if stored.is_some() {
            persist_view_history_id(db, view_key, baseline_history_id.as_deref()).await;
        }
        on_page(ThreadPage::default()).await;
        return Ok(());
    }

    // Which of these conversations does the cache already hold in exactly the state Gmail
    // reports? `threads.list` gives every conversation a `historyId` (its version number),
    // and the version stored with the cached copy is compared with it. Equal means nothing
    // changed, so the stored copy *is* the answer and nothing is downloaded for it; once
    // every listed conversation is like that the view has reached its equilibrium and this
    // sync costs just the two list calls. Only new or changed conversations are fetched.
    let stored_versions = {
        let candidates: Vec<String> = ids
            .iter()
            .filter(|id| cached_by_id.contains_key(*id))
            .cloned()
            .collect();
        best_effort(
            "reading cached versions",
            db.run(move |conn| cache::thread_versions(conn, &candidates))
                .await,
        )
        .unwrap_or_default()
    };
    let mut fresh: HashMap<String, ThreadSummary> = HashMap::with_capacity(ids.len());
    let mut to_fetch: Vec<String> = Vec::new();
    for id in &ids {
        let unchanged = match (id_versions.get(id), stored_versions.get(id)) {
            (Some(listed), Some(stored)) => listed == stored,
            _ => false,
        };
        match cached_by_id.get(id) {
            Some(row) if unchanged => {
                fresh.insert(id.clone(), row.clone());
            }
            _ => to_fetch.push(id.clone()),
        }
    }

    for batch in to_fetch.chunks(BATCH_SIZE) {
        let (summaries, seen) = client.fetch_summaries(batch.to_vec(), me).await?;
        {
            let rows = summaries.clone();
            let versions: Vec<(String, String)> = summaries
                .iter()
                .filter_map(|s| {
                    id_versions
                        .get(s.id.as_str())
                        .map(|version| (s.id.as_str().to_owned(), version.clone()))
                })
                .collect();
            best_effort(
                "caching a batch",
                db.run(move |conn| {
                    cache::upsert_threads(conn, &rows)?;
                    cache::store_versions(conn, &versions)
                })
                .await,
            );
        }
        for summary in summaries {
            fresh.insert(summary.id.as_str().to_owned(), summary);
        }
        let shown = assemble(&ids, &fresh, &cached_by_id);
        last_shown = shown.iter().map(|t| t.id.as_str().to_owned()).collect();
        on_page(page_of(shown, seen, next_token.clone(), estimate)).await;
    }

    // Final state: only what Gmail confirmed. A thread that was deleted between the list
    // and the get (or that was only ever in the old cache) disappears here, from the
    // cache and — if it was still being shown — from the screen.
    let confirmed = assemble(&ids, &fresh, &HashMap::new());
    let page = page_of(confirmed, Vec::new(), next_token, estimate);
    {
        let (key, for_db) = (view_key.to_owned(), page.clone());
        let stored = best_effort(
            "storing the view",
            db.run(move |conn| cache::replace_view(conn, &key, &for_db, keep_n))
                .await,
        );
        if stored.is_some() {
            persist_view_history_id(db, view_key, baseline_history_id.as_deref()).await;
        }
    }
    let confirmed_ids: Vec<&str> = page.threads.iter().map(|t| t.id.as_str()).collect();
    if confirmed_ids
        .iter()
        .copied()
        .ne(last_shown.iter().map(String::as_str))
    {
        // What Gmail confirmed is not what is on screen: a conversation was deleted since
        // the list (so a cached-only row must go), or the cached order was out of date.
        on_page(page).await;
    }
    Ok(())
}

/// Loads the first page of a view that is not kept in the cache (a search), streaming it
/// in batches of [`BATCH_SIZE`] exactly like [`load_view`] does, so results appear as soon as
/// the first three conversations arrive instead of after all fifty. Searching is always done
/// by Gmail across *all* mail, never over what happens to be loaded in the list.
pub async fn load_stream<F, Fut>(
    client: &GmailClient,
    query: &ThreadQuery,
    me: &str,
    mut on_page: F,
) -> Result<()>
where
    F: FnMut(ThreadPage) -> Fut,
    Fut: Future<Output = ()>,
{
    let mut query = query.clone();
    query.page_token = None;
    query.max_results = PAGE_SIZE;
    let id_page = client.list_thread_id_page(&query).await?;
    if id_page.ids.is_empty() {
        on_page(ThreadPage::default()).await;
        return Ok(());
    }
    let mut shown: Vec<ThreadSummary> = Vec::with_capacity(id_page.ids.len());
    for batch in id_page.ids.chunks(BATCH_SIZE) {
        let (summaries, seen) = client.fetch_summaries(batch.to_vec(), me).await?;
        shown.extend(summaries);
        on_page(page_of(
            shown.clone(),
            seen,
            id_page.next_page_token.clone(),
            id_page.estimate,
        ))
        .await;
    }
    Ok(())
}

/// Where infinite scrolling stands for the view on screen: conversation ids already listed
/// by Gmail but not yet fetched, and the token for the listing page after them. It is cheap
/// to clone, so a task works on a copy and only a *completed* batch replaces the original;
/// a task that is aborted (the person went somewhere else) loses nothing.
#[derive(Debug, Clone, Default)]
pub struct MoreState {
    pub pending: VecDeque<String>,
    pub token: Option<String>,
    pub estimate: Option<u32>,
    /// Gmail's version number (`historyId`) of the ids in `pending`, stored with each
    /// conversation once it is fetched (see [`load_view`]).
    pub versions: HashMap<String, String>,
}

impl MoreState {
    pub fn from_page(page: &ThreadPage) -> Self {
        Self {
            pending: VecDeque::new(),
            token: page.next_page_token.clone(),
            estimate: Some(page.total_estimate),
            versions: HashMap::new(),
        }
    }

    pub fn has_more(&self) -> bool {
        !self.pending.is_empty() || self.token.is_some()
    }
}

/// Removes and returns up to `n` ids from the front.
fn take_batch(pending: &mut VecDeque<String>, n: usize) -> Vec<String> {
    let n = n.min(pending.len());
    pending.drain(..n).collect()
}

/// One step of infinite scrolling: [`BATCH_SIZE`] more conversations (three concurrent
/// `threads.get`), preceded by one `threads.list` only when the queue of known ids has run
/// low. Returns the rows, the senders seen, and the state to continue from. The caller keeps
/// asking while the person is still scrolling and simply aborts the task to stop.
pub async fn load_more_batch(
    db: &CacheDb,
    client: &GmailClient,
    query: &ThreadQuery,
    me: &str,
    mut state: MoreState,
) -> Result<(Vec<ThreadSummary>, Vec<Address>, MoreState)> {
    // An empty listing page that still has a token is legal; bound the retries anyway.
    for _ in 0..3 {
        if state.pending.len() >= BATCH_SIZE {
            break;
        }
        let Some(token) = state.token.take() else {
            break;
        };
        let mut next = query.clone();
        next.page_token = Some(token);
        next.max_results = PAGE_SIZE;
        let page = client.list_thread_id_page(&next).await?;
        state.pending.extend(page.ids);
        state.versions.extend(page.versions);
        state.token = page.next_page_token;
        state.estimate = page.estimate.or(state.estimate);
    }
    let ids = take_batch(&mut state.pending, BATCH_SIZE);
    if ids.is_empty() {
        return Ok((Vec::new(), Vec::new(), state));
    }
    let (summaries, seen) = client.fetch_summaries(ids, me).await?;
    {
        let rows = summaries.clone();
        let versions: Vec<(String, String)> = summaries
            .iter()
            .filter_map(|s| {
                state
                    .versions
                    .remove(s.id.as_str())
                    .map(|version| (s.id.as_str().to_owned(), version))
            })
            .collect();
        best_effort(
            "caching an older batch",
            db.run(move |conn| {
                cache::upsert_threads(conn, &rows)?;
                cache::store_versions(conn, &versions)
            })
            .await,
        );
    }
    Ok((summaries, seen, state))
}

/// What an incremental sync found.
#[derive(Debug, Clone)]
pub enum IncrementalOutcome {
    /// Nothing changed; `new_history_id` may still be newer than the stored cursor.
    Unchanged { new_history_id: Option<String> },
    Updated {
        page: ThreadPage,
        new_history_id: Option<String>,
    },
    /// The cursor had expired, too much had changed, or this view has nothing cached to
    /// patch: the caller falls back to [`load_view`] and takes a fresh `historyId` from
    /// `get_profile`.
    NeedsFullResync,
}

/// Applies an incremental sync to one cached view: refetches only the threads
/// `history.list` says changed (see `gmail::history`), keeps those that still belong in
/// the view ([`belongs_to_view`]), drops those that no longer do or that now 404
/// (archived, moved, deleted), re-sorts and re-caps at `keep_n`, writes the result back
/// and persists the new cursor (`db::cache::HISTORY_ID_KEY`).
pub async fn apply_incremental_sync(
    db: &CacheDb,
    client: &GmailClient,
    view_key: &str,
    query: &ThreadQuery,
    me: &str,
    keep_n: u32,
    start_history_id: &str,
) -> Result<IncrementalOutcome> {
    let sync = client.sync_since(start_history_id).await?;
    if sync.need_full_resync {
        return Ok(IncrementalOutcome::NeedsFullResync);
    }
    if sync.touched_thread_ids.is_empty() {
        persist_view_history_id(db, view_key, sync.new_history_id.as_deref()).await;
        return Ok(IncrementalOutcome::Unchanged {
            new_history_id: sync.new_history_id,
        });
    }

    let mut page = {
        let key = view_key.to_owned();
        match best_effort(
            "reading the cached view",
            db.run(move |conn| cache::cached_page(conn, &key, keep_n))
                .await,
        ) {
            Some(page) => page,
            None => return Ok(IncrementalOutcome::NeedsFullResync),
        }
    };
    // Nothing cached for this view means there is nothing to patch: a handful of touched
    // threads would be stored as if they were the whole view.
    if page.threads.is_empty() {
        return Ok(IncrementalOutcome::NeedsFullResync);
    }

    let mut seen = Vec::new();
    for chunk in sync.touched_thread_ids.chunks(BATCH_SIZE) {
        let (refreshed, learned) = client.fetch_summaries(chunk.to_vec(), me).await?;
        seen.extend(learned);
        page.threads
            .retain(|t| !chunk.iter().any(|id| id.as_str() == t.id.as_str()));
        page.threads
            .extend(refreshed.into_iter().filter(|t| belongs_to_view(query, t)));
    }
    page.threads
        .sort_by_key(|t| std::cmp::Reverse(t.last_message_at));
    page.threads.truncate(keep_n as usize);
    page.total_estimate = page.threads.len() as u32;
    page.seen = seen;

    {
        let (key, for_db) = (view_key.to_owned(), page.clone());
        let stored = best_effort(
            "storing the patched view",
            db.run(move |conn| cache::replace_view(conn, &key, &for_db, keep_n))
                .await,
        );
        // Advancing the cursor after a failed cache commit would permanently skip these
        // changes on the next poll. Keep the old cursor so Gmail replays them instead.
        if stored.is_some() {
            persist_view_history_id(db, view_key, sync.new_history_id.as_deref()).await;
        }
    }
    Ok(IncrementalOutcome::Updated {
        page,
        new_history_id: sync.new_history_id,
    })
}

/// Writes the sync cursor so the next start resumes incrementally.
pub async fn persist_history_id(db: &CacheDb, history_id: Option<&str>) {
    let Some(id) = history_id.map(str::to_owned) else {
        return;
    };
    best_effort(
        "saving the history id",
        db.run(move |conn| cache::set_sync_value(conn, cache::HISTORY_ID_KEY, &id))
            .await,
    );
}

/// Persists the history cursor for one cached view. Cursors must be view-scoped: advancing
/// a single account-wide cursor after syncing Inbox would otherwise cause another cached
/// mailbox to miss changes that happened before Inbox's newer cursor.
pub async fn persist_view_history_id(db: &CacheDb, view_key: &str, history_id: Option<&str>) {
    let Some(id) = history_id.map(str::to_owned) else {
        return;
    };
    let key = view_history_key(view_key);
    best_effort(
        "saving a view history id",
        db.run(move |conn| cache::set_sync_value(conn, &key, &id))
            .await,
    );
}

/// The cursor stored for this mailbox/category view, if a complete cache snapshot exists.
pub async fn stored_view_history_id(db: &CacheDb, view_key: &str) -> Option<String> {
    let key = view_history_key(view_key);
    best_effort(
        "reading a view history id",
        db.run(move |conn| cache::get_sync_value(conn, &key)).await,
    )
    .flatten()
}

/// The account-wide cursor used by the lightweight change detector for uncached views.
pub async fn stored_history_id(db: &CacheDb) -> Option<String> {
    best_effort(
        "reading the history id",
        db.run(|conn| cache::get_sync_value(conn, cache::HISTORY_ID_KEY))
            .await,
    )
    .flatten()
}

/// Which stage of [`load_conversation`] a callback is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// From the local cache: headers and snippets only, possibly stale.
    Cached,
    /// From Gmail just now.
    Fresh,
}

/// Cache-first conversation open: hands the cached copy to `on_conversation` immediately
/// (if there is one), then the freshly fetched one, which is also written back so the
/// cache never serves stale headers for long.
pub async fn load_conversation<F, Fut>(
    db: &CacheDb,
    client: &GmailClient,
    id: &ThreadId,
    me: &str,
    mut on_conversation: F,
) -> Result<()>
where
    F: FnMut(Conversation, Stage) -> Fut,
    Fut: Future<Output = ()>,
{
    {
        let id = id.clone();
        let cached = best_effort(
            "reading a cached conversation",
            db.run(move |conn| cache::cached_conversation(conn, &id))
                .await,
        )
        .flatten();
        if let Some(cached) = cached {
            on_conversation(cached, Stage::Cached).await;
        }
    }
    let fresh = client.get_conversation(id, me).await?;
    {
        let copy = fresh.clone();
        best_effort(
            "caching a conversation",
            db.run(move |conn| cache::upsert_conversation(conn, &copy))
                .await,
        );
    }
    on_conversation(fresh, Stage::Fresh).await;
    Ok(())
}

/// A cached body only helps if it is complete. Inline (`cid:`) images are not cached
/// (they would need a blob table and a migration), so a body that refers to any is
/// refetched, once per open, to get the image bytes; everything else is served from the
/// cache without touching the network at all — a message's content never changes in
/// Gmail, so there is nothing to revalidate.
fn needs_images(html: &Option<String>) -> bool {
    html.as_deref()
        .is_some_and(crate::gmail::bodies::has_cid_image)
}

fn cached_to_body(
    text: Option<String>,
    html: Option<String>,
    attachments: Vec<AttachmentInfo>,
) -> MessageBody {
    let text = text.unwrap_or_default();
    MessageBody {
        truncated: text.chars().count() >= MAX_BODY_CHARS,
        text,
        html,
        inline_images: Vec::new(),
        attachments,
    }
}

fn to_cached(message_id: &str, body: &MessageBody) -> CachedBody {
    CachedBody {
        message_id: message_id.to_owned(),
        text: Some(body.text.clone()),
        html: body.html.clone(),
        attachments: body.attachments.clone(),
    }
}

/// Bodies for many messages of one conversation. `on_bodies` is called with whatever the
/// cache already has (immediately, no network), then with what had to be fetched from
/// Gmail (bounded concurrency, see `GmailClient::get_bodies`), so a conversation that was
/// read before opens fully rendered at once.
pub async fn load_bodies<F, Fut>(
    db: &CacheDb,
    client: &GmailClient,
    ids: Vec<String>,
    mut on_bodies: F,
) where
    F: FnMut(Vec<(String, MessageBody)>) -> Fut,
    Fut: Future<Output = ()>,
{
    let lookup = ids.clone();
    let hits = best_effort(
        "reading cached bodies",
        db.run(move |conn| {
            let mut found = Vec::new();
            for id in &lookup {
                if let Some(body) = cache::cached_body(conn, id)? {
                    if body.text.is_some() || body.html.is_some() {
                        found.push((id.clone(), body));
                    }
                }
            }
            // Opening a conversation counts as use, so the size cap evicts what has gone
            // unread the longest rather than what happened to be downloaded first.
            let used: Vec<String> = found.iter().map(|(id, _)| id.clone()).collect();
            let _ = cache::touch_messages(conn, &used);
            Ok(found)
        })
        .await,
    )
    .unwrap_or_default();

    let mut to_fetch: Vec<String> = Vec::new();
    let mut shown: Vec<(String, MessageBody)> = Vec::new();
    let mut have: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (id, body) in hits {
        have.insert(id.clone());
        if needs_images(&body.html) {
            to_fetch.push(id.clone());
        }
        shown.push((id, cached_to_body(body.text, body.html, body.attachments)));
    }
    to_fetch.extend(ids.into_iter().filter(|id| !have.contains(id)));

    if !shown.is_empty() {
        on_bodies(shown).await;
    }
    if to_fetch.is_empty() {
        return;
    }
    let fetched = client.get_bodies(to_fetch).await;
    if fetched.is_empty() {
        return;
    }
    {
        let rows: Vec<CachedBody> = fetched.iter().map(|(id, b)| to_cached(id, b)).collect();
        best_effort(
            "caching bodies",
            db.run(move |conn| {
                for row in &rows {
                    cache::upsert_body(conn, row)?;
                }
                Ok(())
            })
            .await,
        );
    }
    on_bodies(fetched).await;
}

/// One message body: cache first (see [`needs_images`] for when that is not enough),
/// otherwise fetched and cached.
pub async fn load_body(
    db: &CacheDb,
    client: &GmailClient,
    message_id: &str,
) -> Result<MessageBody> {
    let cached = {
        let id = message_id.to_owned();
        best_effort(
            "reading a cached body",
            db.run(move |conn| cache::cached_body(conn, &id)).await,
        )
        .flatten()
    };
    if let Some(body) = cached {
        if (body.text.is_some() || body.html.is_some()) && !needs_images(&body.html) {
            return Ok(cached_to_body(body.text, body.html, body.attachments));
        }
    }
    let body = client.get_message_body(message_id).await?;
    {
        let row = to_cached(message_id, &body);
        best_effort(
            "caching a body",
            db.run(move |conn| cache::upsert_body(conn, &row)).await,
        );
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    #[test]
    fn batches_come_off_the_front_in_threes_and_the_state_knows_when_it_is_done() {
        let mut pending: VecDeque<String> = (1..=7).map(|n| n.to_string()).collect();
        assert_eq!(take_batch(&mut pending, BATCH_SIZE), ["1", "2", "3"]);
        assert_eq!(take_batch(&mut pending, BATCH_SIZE), ["4", "5", "6"]);
        assert_eq!(take_batch(&mut pending, BATCH_SIZE), ["7"]);
        assert!(take_batch(&mut pending, BATCH_SIZE).is_empty());

        let mut state = MoreState::default();
        assert!(!state.has_more());
        state.token = Some("t".to_owned());
        assert!(state.has_more());
        state.token = None;
        state.pending.push_back("x".to_owned());
        assert!(state.has_more());
    }

    #[test]
    fn view_history_keys_are_independent() {
        assert_ne!(view_history_key("INBOX"), view_history_key("STARRED"));
        assert_eq!(view_history_key("INBOX"), "view_history:INBOX");
    }

    use super::*;
    use crate::models::label::LabelId;

    fn thread(id: &str, labels: &[&str]) -> ThreadSummary {
        ThreadSummary {
            id: ThreadId::new(id.to_owned()),
            participants: Vec::new(),
            sender_emails: Vec::new(),
            subject: id.to_owned(),
            snippet: String::new(),
            last_message_at: Timestamp::now(),
            message_count: 1,
            unread: false,
            starred: false,
            has_attachment: false,
            label_ids: labels
                .iter()
                .map(|l| LabelId::new((*l).to_owned()))
                .collect(),
            snoozed_until: None,
        }
    }

    fn inbox_query() -> ThreadQuery {
        ThreadQuery {
            label_ids: vec!["INBOX".to_owned()],
            q: None,
            include_spam_trash: false,
            page_token: None,
            max_results: 30,
        }
    }

    #[test]
    fn archived_and_spam_threads_leave_the_inbox() {
        let q = inbox_query();
        assert!(belongs_to_view(&q, &thread("a", &["INBOX", "UNREAD"])));
        assert!(!belongs_to_view(&q, &thread("b", &["UNREAD"])), "archived");
        assert!(!belongs_to_view(&q, &thread("c", &["INBOX", "SPAM"])));
    }

    #[test]
    fn all_mail_excludes_spam_and_trash_but_the_trash_view_keeps_them() {
        let all_mail = ThreadQuery {
            label_ids: Vec::new(),
            ..inbox_query()
        };
        assert!(belongs_to_view(&all_mail, &thread("a", &[])));
        assert!(!belongs_to_view(&all_mail, &thread("b", &["TRASH"])));
        let trash = ThreadQuery {
            label_ids: vec!["TRASH".to_owned()],
            include_spam_trash: true,
            ..inbox_query()
        };
        assert!(belongs_to_view(&trash, &thread("b", &["TRASH"])));
    }

    #[test]
    fn only_plain_first_page_views_are_cacheable() {
        assert!(is_cacheable(&inbox_query()));
        let search = ThreadQuery {
            q: Some("from:x".to_owned()),
            ..inbox_query()
        };
        assert!(!is_cacheable(&search));
        let later = ThreadQuery {
            page_token: Some("t".to_owned()),
            ..inbox_query()
        };
        assert!(!is_cacheable(&later));
    }

    #[test]
    fn assembling_replaces_cached_rows_in_place_and_drops_unknown_ids() {
        let ids: Vec<String> = ["a", "b", "c", "d"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let cached: HashMap<_, _> = ["a", "b", "x"]
            .iter()
            .map(|id| ((*id).to_owned(), thread(id, &["INBOX"])))
            .collect();
        let mut fresh = HashMap::new();
        let mut newer = thread("b", &["INBOX"]);
        newer.subject = "fresh b".to_owned();
        fresh.insert("b".to_owned(), newer);
        fresh.insert("c".to_owned(), thread("c", &["INBOX"]));

        let page = assemble(&ids, &fresh, &cached);
        let subjects: Vec<&str> = page.iter().map(|t| t.subject.as_str()).collect();
        // a: cached only; b: fresh wins; c: fresh only; d: unknown, dropped; x: not in ids.
        assert_eq!(subjects, ["a", "fresh b", "c"]);
    }

    #[test]
    fn a_cached_body_with_inline_images_is_refetched() {
        assert!(needs_images(&Some("<img src=\"cid:logo\">".to_owned())));
        assert!(needs_images(&Some("<img src=\"CID:logo\">".to_owned())));
        assert!(!needs_images(&Some(
            "<p>the text says cid:logo</p>".to_owned()
        )));
        assert!(!needs_images(&Some(
            "<a href=\"https://example.org/cid:logo\">link</a>".to_owned()
        )));
        assert!(!needs_images(&Some("<p>hello</p>".to_owned())));
        assert!(!needs_images(&None));
    }
}
