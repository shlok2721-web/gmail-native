//! Reads and writes against the schema in `db::schema`. Every function here is plain,
//! synchronous `rusqlite` code meant to run inside [`super::CacheDb::run`]; nothing in
//! this module is async or touches the network.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;

use crate::errors::Result;
use crate::models::body::AttachmentInfo;
use crate::models::label::LabelId;
use crate::models::message::{Address, Conversation, MessageMeta};
use crate::models::thread::{ThreadId, ThreadPage, ThreadSummary};

/// Identifies one cached list view: a mailbox + category combination (`"INBOX:primary"`,
/// `"STARRED"`) or a search (`"q:<the query text>"`). Membership and the "keep newest
/// N" cap are both scoped to this key, so two views can cap independently and a search
/// never evicts anything from the inbox.
pub fn view_key_for_mailbox(mailbox_label: &str, category: Option<&str>) -> String {
    match category {
        Some(category) => format!("{mailbox_label}:{category}"),
        None => mailbox_label.to_owned(),
    }
}

pub fn view_key_for_search(query: &str) -> String {
    format!("q:{query}")
}

fn now_secs() -> i64 {
    Utc::now().timestamp()
}

fn to_secs(at: DateTime<Utc>) -> i64 {
    at.timestamp()
}

fn from_secs(secs: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp(secs, 0).unwrap_or_else(Utc::now)
}

/// Upserts every thread in `page` and replaces this view's membership/ordering with the
/// page's order, then caps the view at `keep_n` (see `schema`'s doc comment on
/// `cached_threads`) and garbage-collects any thread that fell out of every view.
///
/// Called after both a full fetch and an incremental (history-based) sync, so a thread
/// that drops out of a view (archived, moved) stops being a member here exactly when
/// Gmail says so, rather than lingering until it ages out on rank alone.
pub fn replace_view(
    conn: &Connection,
    view_key: &str,
    page: &ThreadPage,
    keep_n: u32,
) -> Result<()> {
    let now = now_secs();
    conn.execute("BEGIN IMMEDIATE", [])?;
    let result = (|| -> rusqlite::Result<()> {
        for (rank, thread) in page.threads.iter().enumerate() {
            upsert_thread(conn, thread, now)?;
            conn.execute(
                "INSERT INTO cached_threads (view_key, thread_id, rank) VALUES (?1, ?2, ?3)
                 ON CONFLICT(view_key, thread_id) DO UPDATE SET rank = excluded.rank",
                params![view_key, thread.id.as_str(), rank as i64],
            )?;
        }
        // Anything in this view ranked beyond the page we just wrote, or not
        // refreshed by it at all, no longer belongs here.
        let kept_ids: Vec<&str> = page.threads.iter().map(|t| t.id.as_str()).collect();
        if kept_ids.is_empty() {
            conn.execute(
                "DELETE FROM cached_threads WHERE view_key = ?1",
                params![view_key],
            )?;
        } else {
            let placeholders = kept_ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            let sql = format!(
                "DELETE FROM cached_threads WHERE view_key = ? AND thread_id NOT IN ({placeholders})"
            );
            let mut stmt_params: Vec<&dyn rusqlite::ToSql> = vec![&view_key];
            stmt_params.extend(kept_ids.iter().map(|id| id as &dyn rusqlite::ToSql));
            conn.execute(&sql, stmt_params.as_slice())?;
        }
        conn.execute(
            "DELETE FROM cached_threads WHERE view_key = ?1 AND rank >= ?2",
            params![view_key, keep_n as i64],
        )?;
        collect_garbage(conn)?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            conn.execute("COMMIT", [])?;
            Ok(())
        }
        Err(error) => {
            let _ = conn.execute("ROLLBACK", []);
            Err(error.into())
        }
    }
}

/// Upserts thread rows *without* touching any view's membership, ranking or cap.
///
/// Used for the intermediate batches of a sync: writing each batch as it arrives means an
/// app killed half-way still keeps what it fetched, while the membership change (and the
/// garbage collection that goes with it) only happens once, in [`replace_view`], after the
/// whole page is known. Doing the latter per batch would shrink the cached view to three
/// rows after the first batch and delete the cached bodies of everything it dropped.
pub fn upsert_threads(conn: &Connection, threads: &[ThreadSummary]) -> Result<()> {
    let now = now_secs();
    conn.execute("BEGIN IMMEDIATE", [])?;
    let result = (|| -> rusqlite::Result<()> {
        for thread in threads {
            upsert_thread(conn, thread, now)?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            conn.execute("COMMIT", [])?;
            Ok(())
        }
        Err(error) => {
            let _ = conn.execute("ROLLBACK", []);
            Err(error.into())
        }
    }
}

/// Removes thread (and, by `ON DELETE CASCADE`, message) rows that no longer belong to
/// any view. A thread the person has open in the reading pane is not protected by this —
/// callers refetch on open, so a GC'd-then-reopened thread just costs one more
/// `threads.get`, never a wrong or missing display.
fn collect_garbage(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM threads WHERE id NOT IN (SELECT DISTINCT thread_id FROM cached_threads)",
        [],
    )?;
    Ok(())
}

fn upsert_thread(conn: &Connection, thread: &ThreadSummary, now: i64) -> rusqlite::Result<()> {
    let participants = serde_json::to_string(&thread.participants).unwrap_or_else(|_| "[]".into());
    let label_ids: Vec<&str> = thread.label_ids.iter().map(LabelId::as_str).collect();
    let label_ids = serde_json::to_string(&label_ids).unwrap_or_else(|_| "[]".into());
    conn.execute(
        "INSERT INTO threads
            (id, subject, snippet, participants, last_message_at, message_count,
             unread, starred, label_ids, snoozed_until, cached_at, has_attachment)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(id) DO UPDATE SET
            subject = excluded.subject,
            snippet = excluded.snippet,
            participants = excluded.participants,
            last_message_at = excluded.last_message_at,
            message_count = excluded.message_count,
            unread = excluded.unread,
            starred = excluded.starred,
            label_ids = excluded.label_ids,
            snoozed_until = excluded.snoozed_until,
            cached_at = excluded.cached_at,
            has_attachment = excluded.has_attachment",
        params![
            thread.id.as_str(),
            thread.subject,
            thread.snippet,
            participants,
            to_secs(thread.last_message_at),
            thread.message_count,
            thread.unread as i64,
            thread.starred as i64,
            label_ids,
            thread.snoozed_until.map(to_secs),
            now,
            thread.has_attachment as i64,
        ],
    )?;
    Ok(())
}

// ---- versions: "do I already have this conversation exactly as Gmail has it?" -----------

/// The Gmail `historyId` stored for each of `ids` that has one. An id that is missing from
/// the result is either not cached at all or was cached before versions existed; both mean
/// "fetch it".
pub fn thread_versions(conn: &Connection, ids: &[String]) -> Result<HashMap<String, String>> {
    let mut found = HashMap::with_capacity(ids.len());
    let mut stmt = conn.prepare("SELECT history_id FROM threads WHERE id = ?1")?;
    for id in ids {
        let version: Option<Option<String>> = stmt
            .query_row(params![id], |row| row.get::<_, Option<String>>(0))
            .optional()?;
        if let Some(Some(version)) = version {
            found.insert(id.clone(), version);
        }
    }
    Ok(found)
}

/// Remembers the version Gmail reported for conversations that were just stored.
pub fn store_versions(conn: &Connection, versions: &[(String, String)]) -> Result<()> {
    if versions.is_empty() {
        return Ok(());
    }
    let mut stmt = conn.prepare("UPDATE threads SET history_id = ?2 WHERE id = ?1")?;
    for (id, version) in versions {
        stmt.execute(params![id, version])?;
    }
    Ok(())
}

// ---- size cap --------------------------------------------------------------------------

/// Rows written within this many seconds are never evicted, so a write that pushes the
/// database over its cap cannot immediately delete what it just stored.
const RECENT_SECS: i64 = 10;
/// How many random conversations one eviction round removes.
const EVICT_BATCH: i64 = 25;
/// Upper bound on rounds per call, so a tiny cap can never turn into a long loop.
const EVICT_ROUNDS: usize = 40;

/// Size of the database in bytes: page count times page size. With `auto_vacuum` on (see
/// `CacheDb::open`) freed pages are given back to the file, so this is the real file size.
pub fn size_bytes(conn: &Connection) -> Result<u64> {
    let pages: i64 = conn.pragma_query_value(None, "page_count", |row| row.get(0))?;
    let page_size: i64 = conn.pragma_query_value(None, "page_size", |row| row.get(0))?;
    Ok((pages.max(0) as u64).saturating_mul(page_size.max(0) as u64))
}

/// Keeps the database at or below `max_bytes` (`0` = no limit).
///
/// Deliberately crude: while the file is too big, delete a handful of *random*
/// conversations that were not written in the last few seconds (their messages, bodies and
/// list memberships go with them through the foreign keys), hand the freed pages back, and
/// look again. There is no ranking and no arithmetic about how much to remove; the next
/// time the person opens a view, whatever was dropped is simply fetched again.
pub fn enforce_size_limit(conn: &Connection, max_bytes: u64) -> Result<()> {
    if max_bytes == 0 {
        return Ok(());
    }
    let protect_from = now_secs() - RECENT_SECS;
    for _ in 0..EVICT_ROUNDS {
        if size_bytes(conn)? <= max_bytes {
            break;
        }
        let removed = conn.execute(
            "DELETE FROM threads WHERE id IN (
                 SELECT id FROM threads WHERE cached_at < ?1 ORDER BY RANDOM() LIMIT ?2)",
            params![protect_from, EVICT_BATCH],
        )?;
        if removed == 0 {
            break; // nothing old enough left to drop
        }
        // `incremental_vacuum` frees one page per step, so it has to be stepped to the end.
        let mut vacuum = conn.prepare("PRAGMA incremental_vacuum")?;
        let mut rows = vacuum.query([])?;
        while rows.next()?.is_some() {}
    }
    Ok(())
}

/// The cached rows of `view_key`, newest-rank-first, immediately available at startup
/// before the network sync that follows has to finish.
pub fn cached_page(conn: &Connection, view_key: &str, limit: u32) -> Result<ThreadPage> {
    let mut stmt = conn.prepare(
        "SELECT t.id, t.subject, t.snippet, t.participants, t.last_message_at, t.message_count,
                t.unread, t.starred, t.label_ids, t.snoozed_until, t.has_attachment
         FROM cached_threads c JOIN threads t ON t.id = c.thread_id
         WHERE c.view_key = ?1
         ORDER BY c.rank ASC
         LIMIT ?2",
    )?;
    let threads = stmt
        .query_map(params![view_key, limit as i64], row_to_summary)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let total = threads.len() as u32;
    Ok(ThreadPage {
        threads,
        start: 0,
        total_estimate: total,
        next_page_token: None,
        seen: Vec::new(),
        from_cache: true,
    })
}

fn row_to_summary(row: &rusqlite::Row) -> rusqlite::Result<ThreadSummary> {
    let participants: String = row.get(3)?;
    let label_ids: String = row.get(8)?;
    let snoozed_until: Option<i64> = row.get(9)?;
    Ok(ThreadSummary {
        id: ThreadId::new(row.get::<_, String>(0)?),
        subject: row.get(1)?,
        snippet: row.get(2)?,
        participants: serde_json::from_str(&participants).unwrap_or_default(),
        last_message_at: from_secs(row.get(4)?),
        message_count: row.get(5)?,
        unread: row.get::<_, i64>(6)? != 0,
        starred: row.get::<_, i64>(7)? != 0,
        has_attachment: row.get::<_, i64>(10)? != 0,
        label_ids: serde_json::from_str::<Vec<String>>(&label_ids)
            .unwrap_or_default()
            .into_iter()
            .map(LabelId::new)
            .collect(),
        snoozed_until: snoozed_until.map(from_secs),
    })
}

// ---- messages (per-message metadata, cached when a conversation is opened) -----------

fn addresses_json(list: &[Address]) -> String {
    let values: Vec<_> = list
        .iter()
        .map(|a| json!({"name": a.name, "email": a.email}))
        .collect();
    serde_json::to_string(&values).unwrap_or_else(|_| "[]".into())
}

fn addresses_from_json(text: &str) -> Vec<Address> {
    serde_json::from_str::<Vec<serde_json::Value>>(text)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| {
            let email = v.get("email")?.as_str()?.to_owned();
            let name = v.get("name").and_then(|n| n.as_str()).map(str::to_owned);
            Some(Address { name, email })
        })
        .collect()
}

/// Upserts every message of a conversation the person opened (full headers; bodies are
/// filled in separately by [`upsert_body`] once fetched). `thread_id` must already have
/// a row in `threads` — callers upsert the thread summary (e.g. via [`replace_view`])
/// before, or in the same transaction as, this.
pub fn upsert_conversation(conn: &Connection, conversation: &Conversation) -> Result<()> {
    let now = now_secs();
    for message in &conversation.messages {
        upsert_message_meta(conn, conversation.id.as_str(), message, now)?;
    }
    Ok(())
}

fn upsert_message_meta(
    conn: &Connection,
    thread_id: &str,
    message: &MessageMeta,
    now: i64,
) -> rusqlite::Result<()> {
    let (from_name, from_email) = message
        .from
        .as_ref()
        .map(|a| (a.name.clone().unwrap_or_default(), a.email.clone()))
        .unwrap_or_default();
    conn.execute(
        "INSERT INTO messages
            (id, thread_id, from_name, from_email, to_json, cc_json, subject, snippet,
             sent_at, label_ids, is_draft, cached_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(id) DO UPDATE SET
            thread_id = excluded.thread_id,
            from_name = excluded.from_name,
            from_email = excluded.from_email,
            to_json = excluded.to_json,
            cc_json = excluded.cc_json,
            subject = excluded.subject,
            snippet = excluded.snippet,
            sent_at = excluded.sent_at,
            label_ids = excluded.label_ids,
            is_draft = excluded.is_draft,
            cached_at = excluded.cached_at",
        params![
            message.id,
            thread_id,
            from_name,
            from_email,
            addresses_json(&message.to),
            addresses_json(&message.cc),
            message.subject,
            message.snippet,
            to_secs(message.sent_at),
            "[]", // MessageMeta tracks unread/starred/is_draft as booleans, not raw label ids
            message.is_draft as i64,
            now,
        ],
    )?;
    Ok(())
}

/// Reconstructs a [`Conversation`] purely from the cache, for instant display before (or
/// entirely without) a network round trip. Bodies come back as `None` here even if
/// cached — callers pair this with [`cached_body`] per message, since a conversation can
/// be shown before every body has been fetched.
pub fn cached_conversation(
    conn: &Connection,
    thread_id: &ThreadId,
) -> Result<Option<Conversation>> {
    let subject: Option<String> = conn
        .query_row(
            "SELECT subject FROM threads WHERE id = ?1",
            params![thread_id.as_str()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(subject) = subject else {
        return Ok(None);
    };
    let label_ids: String = conn
        .query_row(
            "SELECT label_ids FROM threads WHERE id = ?1",
            params![thread_id.as_str()],
            |row| row.get(0),
        )
        .unwrap_or_else(|_| "[]".to_owned());
    let label_ids = serde_json::from_str::<Vec<String>>(&label_ids)
        .unwrap_or_default()
        .into_iter()
        .map(LabelId::new)
        .collect();

    let mut stmt = conn.prepare(
        "SELECT id, from_name, from_email, to_json, cc_json, subject, snippet, sent_at, is_draft
         FROM messages WHERE thread_id = ?1 ORDER BY sent_at ASC",
    )?;
    let messages = stmt
        .query_map(params![thread_id.as_str()], |row| {
            let from_name: String = row.get(1)?;
            let from_email: String = row.get(2)?;
            let to_json: String = row.get(3)?;
            let cc_json: String = row.get(4)?;
            Ok(MessageMeta {
                id: row.get(0)?,
                from: (!from_email.is_empty()).then(|| Address {
                    name: (!from_name.is_empty()).then_some(from_name),
                    email: from_email,
                }),
                to: addresses_from_json(&to_json),
                cc: addresses_from_json(&cc_json),
                reply_to: Vec::new(),
                subject: row.get(5)?,
                message_id: None,
                references: Vec::new(),
                sent_at: from_secs(row.get(7)?),
                snippet: row.get(6)?,
                // Per-message unread/starred are not cached (only the thread-level
                // flags in `threads` are); a cached conversation shows as read/
                // unstarred per message until the next network fetch corrects it.
                unread: false,
                starred: false,
                is_draft: row.get::<_, i64>(8)? != 0,
                size_estimate: 0,
                body: None,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if messages.is_empty() {
        return Ok(None);
    }
    Ok(Some(Conversation {
        id: thread_id.clone(),
        subject,
        messages,
        label_ids,
    }))
}

// ---- message bodies ------------------------------------------------------------------

/// A message body ready to cache, independent of the UI's `MessageBody` type so this
/// module stays free of GTK and of the HTML-rendering pipeline.
pub struct CachedBody {
    pub message_id: String,
    pub text: Option<String>,
    pub html: Option<String>,
    pub attachments: Vec<AttachmentInfo>,
}

pub fn upsert_body(conn: &Connection, body: &CachedBody) -> Result<()> {
    let attachments: Vec<_> = body
        .attachments
        .iter()
        .map(|a| json!({"index": a.index, "filename": a.filename, "size": a.size}))
        .collect();
    conn.execute(
        "UPDATE messages SET body_text = ?1, body_html = ?2, attachments_json = ?3, cached_at = ?4
         WHERE id = ?5",
        params![
            body.text,
            body.html,
            serde_json::to_string(&attachments).unwrap_or_else(|_| "[]".into()),
            now_secs(),
            body.message_id,
        ],
    )?;
    Ok(())
}

/// Cached body fields for a message row. Both body fields may be `None` when the
/// message metadata is cached but its body has not been fetched yet.
pub struct CachedBodyData {
    pub text: Option<String>,
    pub html: Option<String>,
    pub attachments: Vec<AttachmentInfo>,
}

/// Returns cached body data, or `None` if this message id has no cached row.
pub fn cached_body(conn: &Connection, message_id: &str) -> Result<Option<CachedBodyData>> {
    let row: Option<(Option<String>, Option<String>, String)> = conn
        .query_row(
            "SELECT body_text, body_html, attachments_json FROM messages WHERE id = ?1",
            params![message_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    Ok(row.map(|(text, html, attachments_json)| {
        let attachments = serde_json::from_str::<Vec<serde_json::Value>>(&attachments_json)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|v| {
                Some(AttachmentInfo {
                    index: v.get("index")?.as_u64()? as usize,
                    filename: v.get("filename")?.as_str()?.to_owned(),
                    size: v.get("size")?.as_u64()? as usize,
                })
            })
            .collect();
        CachedBodyData {
            text,
            html,
            attachments,
        }
    }))
}

// ---- sync state (historyId) -----------------------------------------------------------

pub fn get_sync_value(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT value FROM sync_state WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?)
}

pub fn set_sync_value(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO sync_state (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub const HISTORY_ID_KEY: &str = "history_id";

// ---- offline search (FTS5) ------------------------------------------------------------

/// Thread ids whose cached messages match `query` (FTS5 syntax), most recent first.
/// Only searches what is actually cached — i.e. within the capped "most recent N"
/// window per view — never a substitute for Gmail's own `q=` search, which the toolbar
/// search bar still uses for anything not already local.
#[expect(
    dead_code,
    reason = "reserved for the offline-search UI; the current search remains Gmail-backed"
)]
pub fn search_cached(conn: &Connection, query: &str, limit: u32) -> Result<Vec<ThreadId>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT m.thread_id, max(t.last_message_at) AS newest
         FROM messages_fts f
         JOIN messages m ON m.rowid = f.rowid
         JOIN threads t ON t.id = m.thread_id
         WHERE messages_fts MATCH ?1
         GROUP BY m.thread_id
         ORDER BY newest DESC
         LIMIT ?2",
    )?;
    let ids = stmt
        .query_map(params![query, limit as i64], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(ThreadId::new)
        .collect();
    Ok(ids)
}

/// A query a person typed may not be valid FTS5 syntax (bare punctuation, an unmatched
/// quote); treat it as "no local matches" rather than surfacing a syntax error, since
/// Gmail's own search is always the fallback.
#[expect(
    dead_code,
    reason = "reserved for the offline-search UI; the current search remains Gmail-backed"
)]
pub fn safe_search_cached(conn: &Connection, raw_query: &str, limit: u32) -> Vec<ThreadId> {
    let escaped = format!("\"{}\"", raw_query.replace('"', "\"\""));
    search_cached(conn, &escaped, limit).unwrap_or_else(|error| {
        tracing::debug!(%error, "local search query was not usable");
        Vec::new()
    })
}
