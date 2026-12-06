//! Reads and writes against the schema in `db::schema`. Every function here is plain,
//! synchronous `rusqlite` code meant to run inside [`super::CacheDb::run`]; nothing in
//! this module is async or touches the network.

use std::collections::HashMap;

use jiff::Timestamp;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;

use super::budget::{self, Budget};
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
    Timestamp::now().as_second()
}

fn to_secs(at: Timestamp) -> i64 {
    at.as_second()
}

fn from_secs(secs: i64) -> Timestamp {
    Timestamp::from_second(secs).unwrap_or_else(|_| Timestamp::now())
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
//
// The policy (when to evict, how much, in what order) is explained and unit-tested in
// `db::budget`; this section is the SQL that carries it out.
//
// Eviction is staged from cheapest-to-restore to dearest, and a later stage only runs if the
// earlier ones could not reach the target:
//
//   0. orphans   threads that belong to no cached list (leftovers of searches / aborted syncs)
//   1. bodies    message bodies and attachment lists. By far the biggest rows. The list still
//                shows instantly; opening the conversation fetches the body again.
//   2. messages  per-message headers of old conversations (the list rows stay).
//   3. views     the deepest list positions, and the history cursors of the lists they were in,
//                so the next sync takes the full-resync path instead of patching a shrunken list.
//
// Rows that were written or opened in the last `RECENT_SECS` are never touched, and the
// first `HOT_RANKS` positions of every list are taken only after everything else.

/// Rows written or opened within this many seconds are never evicted, so a write that pushes the
/// database over its cap cannot immediately delete what it just stored.
const RECENT_SECS: i64 = 120;
/// Orphan threads are normally the first half of a sync that has not yet recorded its list, so
/// they get a much longer grace period before they count as garbage.
const ORPHAN_GRACE_SECS: i64 = 600;
/// List positions (0 = newest) that make up the "first screen": evicted only as a last resort.
const HOT_RANKS: i64 = 10;
/// Candidate rows examined per round; bounds memory however large the cache is.
const CANDIDATE_LIMIT: i64 = 4000;
/// Rounds per stage. Each round re-measures the file, so the second is rarely needed.
const MAX_ROUNDS: usize = 3;
/// Rank given to a row that is in no list at all.
const NO_RANK: i64 = 1_000_000;
/// Rough payload of one list-membership row, for the last-resort stage.
const MEMBERSHIP_ROW_BYTES: u64 = 600;

/// Size of the database in bytes: page count times page size. With `auto_vacuum` on (see
/// `CacheDb::open`) freed pages are given back to the file, so this is the real file size.
pub fn size_bytes(conn: &Connection) -> Result<u64> {
    let pages: i64 = conn.pragma_query_value(None, "page_count", |row| row.get(0))?;
    let page_size: i64 = conn.pragma_query_value(None, "page_size", |row| row.get(0))?;
    Ok((pages.max(0) as u64).saturating_mul(page_size.max(0) as u64))
}

/// Folds the write-ahead log into the file and hands every free page back to the file system.
fn reclaim(conn: &Connection) -> Result<()> {
    // `wal_checkpoint` answers with a row; in a non-WAL database it is a harmless no-op.
    let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    // `incremental_vacuum` frees one page per step, so it has to be stepped to the end.
    let mut vacuum = conn.prepare("PRAGMA incremental_vacuum")?;
    let mut rows = vacuum.query([])?;
    while rows.next()?.is_some() {}
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Bodies,
    Messages,
    Views,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    key: String,
    bytes: u64,
    cached_at: i64,
    rank: i64,
}

/// The candidates to delete, cheapest-to-lose first, until their payload covers `need`.
/// Rows in the hot set are only reached after every other candidate.
fn pick(mut candidates: Vec<Candidate>, now: i64, need: u64) -> Vec<Candidate> {
    let density = |c: &Candidate| budget::keep_density((now - c.cached_at) as f64, c.rank, c.bytes);
    candidates.sort_by(|a, b| {
        (a.rank < HOT_RANKS)
            .cmp(&(b.rank < HOT_RANKS))
            .then(density(a).total_cmp(&density(b)))
    });
    let mut total = 0u64;
    let mut chosen = Vec::new();
    for candidate in candidates {
        if total >= need {
            break;
        }
        total = total.saturating_add(candidate.bytes);
        chosen.push(candidate);
    }
    chosen
}

/// Runs one eviction round of `stage`, aiming to remove about `need` bytes of payload. Returns
/// the payload actually removed (0 = nothing eligible was left).
fn evict(conn: &Connection, stage: Stage, need: u64, now: i64) -> Result<u64> {
    let protect_from = now - RECENT_SECS;
    match stage {
        Stage::Bodies => {
            let mut stmt = conn.prepare(
                "SELECT m.id,
                        COALESCE(length(CAST(m.body_text AS BLOB)), 0)
                          + COALESCE(length(CAST(m.body_html AS BLOB)), 0)
                          + length(CAST(m.attachments_json AS BLOB)),
                        m.cached_at,
                        COALESCE((SELECT MIN(c.rank) FROM cached_threads c
                                  WHERE c.thread_id = m.thread_id), ?2)
                 FROM messages m
                 WHERE (m.body_text IS NOT NULL OR m.body_html IS NOT NULL)
                   AND m.cached_at < ?1
                 ORDER BY m.cached_at ASC
                 LIMIT ?3",
            )?;
            let found =
                read_candidates(&mut stmt, params![protect_from, NO_RANK, CANDIDATE_LIMIT])?;
            drop(stmt);
            apply(conn, pick(found, now, need), |conn, c| {
                conn.execute(
                    "UPDATE messages
                     SET body_text = NULL, body_html = NULL, attachments_json = '[]'
                     WHERE id = ?1",
                    params![c.key],
                )
            })
        }
        Stage::Messages => {
            let mut stmt = conn.prepare(
                "SELECT m.thread_id,
                        SUM(200 + length(CAST(m.subject AS BLOB)) + length(CAST(m.snippet AS BLOB))
                            + length(m.to_json) + length(m.cc_json)),
                        MAX(m.cached_at),
                        COALESCE((SELECT MIN(c.rank) FROM cached_threads c
                                  WHERE c.thread_id = m.thread_id), ?2)
                 FROM messages m
                 GROUP BY m.thread_id
                 HAVING MAX(m.cached_at) < ?1
                 ORDER BY MAX(m.cached_at) ASC
                 LIMIT ?3",
            )?;
            let found =
                read_candidates(&mut stmt, params![protect_from, NO_RANK, CANDIDATE_LIMIT])?;
            drop(stmt);
            apply(conn, pick(found, now, need), |conn, c| {
                conn.execute("DELETE FROM messages WHERE thread_id = ?1", params![c.key])
            })
        }
        Stage::Views => {
            // Last resort, for a cap far smaller than a cache this size needs. Trim the deepest
            // list positions and forget the cursors of the lists, so the next sync is a full one.
            let rows = (need / MEMBERSHIP_ROW_BYTES).clamp(1, 200) as i64;
            conn.execute("BEGIN IMMEDIATE", [])?;
            let outcome = (|| -> rusqlite::Result<usize> {
                let removed = conn.execute(
                    "DELETE FROM cached_threads WHERE rowid IN (
                         SELECT rowid FROM cached_threads WHERE rank >= ?1
                         ORDER BY rank DESC LIMIT ?2)",
                    params![HOT_RANKS, rows],
                )?;
                if removed > 0 {
                    conn.execute("DELETE FROM sync_state WHERE key LIKE 'view_history:%'", [])?;
                    conn.execute(
                        "DELETE FROM threads
                         WHERE id NOT IN (SELECT thread_id FROM cached_threads)
                           AND cached_at < ?1",
                        params![protect_from],
                    )?;
                }
                Ok(removed)
            })();
            match outcome {
                Ok(removed) => {
                    conn.execute("COMMIT", [])?;
                    Ok(removed as u64 * MEMBERSHIP_ROW_BYTES)
                }
                Err(error) => {
                    let _ = conn.execute("ROLLBACK", []);
                    Err(error.into())
                }
            }
        }
    }
}

fn read_candidates(
    stmt: &mut rusqlite::Statement<'_>,
    parameters: impl rusqlite::Params,
) -> Result<Vec<Candidate>> {
    let rows = stmt.query_map(parameters, |row| {
        Ok(Candidate {
            key: row.get(0)?,
            bytes: row.get::<_, i64>(1)?.max(0) as u64,
            cached_at: row.get(2)?,
            rank: row.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Applies `delete` to every chosen candidate inside one transaction; returns the payload removed.
fn apply(
    conn: &Connection,
    chosen: Vec<Candidate>,
    delete: impl Fn(&Connection, &Candidate) -> rusqlite::Result<usize>,
) -> Result<u64> {
    if chosen.is_empty() {
        return Ok(0);
    }
    conn.execute("BEGIN IMMEDIATE", [])?;
    let outcome = (|| -> rusqlite::Result<u64> {
        let mut removed = 0u64;
        for candidate in &chosen {
            if delete(conn, candidate)? > 0 {
                removed = removed.saturating_add(candidate.bytes);
            }
        }
        Ok(removed)
    })();
    match outcome {
        Ok(removed) => {
            conn.execute("COMMIT", [])?;
            Ok(removed)
        }
        Err(error) => {
            let _ = conn.execute("ROLLBACK", []);
            Err(error.into())
        }
    }
}

/// Deletes conversations that are in no cached list and are older than `ORPHAN_GRACE_SECS`.
fn drop_orphans(conn: &Connection, now: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM threads
         WHERE id NOT IN (SELECT thread_id FROM cached_threads) AND cached_at < ?1",
        params![now - ORPHAN_GRACE_SECS],
    )?;
    Ok(())
}

/// Keeps the database at or below `max_bytes` (`0` = no limit), with headroom.
///
/// Nothing happens while the file is within the limit. Once it is over, the file is first
/// compacted (free pages cost nothing to give back), then driven down to
/// `budget.target(max_bytes)` — the limit minus a headroom predicted from the recent write
/// rate (see `db::budget`) — so the following syncs have room and eviction does not fire again
/// on the very next write. Each round re-measures the real file and teaches `budget` how many
/// file bytes a payload byte is worth, so the amount removed converges instead of being guessed.
pub fn enforce_size_limit(
    conn: &Connection,
    budget: &mut Budget,
    max_bytes: u64,
    now: f64,
) -> Result<()> {
    if max_bytes == 0 {
        return Ok(());
    }
    let used = size_bytes(conn)?;
    budget.observe(now, used);
    if used <= max_bytes {
        return Ok(());
    }
    reclaim(conn)?;
    let mut used = size_bytes(conn)?;
    if used <= max_bytes {
        budget.after_eviction(now, used);
        return Ok(());
    }

    let target = budget.target(max_bytes);
    let now_secs = now as i64;
    drop_orphans(conn, now_secs)?;
    reclaim(conn)?;

    'stages: for stage in [Stage::Bodies, Stage::Messages, Stage::Views] {
        for _ in 0..MAX_ROUNDS {
            used = size_bytes(conn)?;
            if used <= target {
                break 'stages;
            }
            let need = budget.payload_needed(used - target);
            let removed = evict(conn, stage, need, now_secs)?;
            if removed == 0 {
                break; // nothing eligible left in this stage
            }
            reclaim(conn)?;
            let after = size_bytes(conn)?;
            budget.learn_overhead(used.saturating_sub(after), removed);
        }
    }
    budget.after_eviction(now, size_bytes(conn)?);
    Ok(())
}

/// Marks messages as just used, so the eviction order is "least recently opened first" and not
/// merely "least recently downloaded".
pub fn touch_messages(conn: &Connection, ids: &[String]) -> Result<()> {
    let now = now_secs();
    let mut stmt = conn.prepare("UPDATE messages SET cached_at = ?2 WHERE id = ?1")?;
    for id in ids {
        stmt.execute(params![id, now])?;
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
        // Not persisted (see the field's doc comment in `models::thread`): blacklist
        // checks never run against a row read back through this path.
        sender_emails: Vec::new(),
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

#[cfg(test)]
mod size_cap_tests {
    use super::*;
    use crate::db::schema;

    const KB: usize = 1024;
    const DAY: i64 = 24 * 3600;

    /// 40 conversations in one list (rank = position), each with one 30 KB body, all opened
    /// `age_days` ago, except the first `fresh` which were just written.
    fn populated(fresh: usize) -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        // Must precede the first table, exactly like `CacheDb::open`.
        conn.pragma_update(None, "auto_vacuum", 2).unwrap();
        schema::migrate(&mut conn).unwrap();
        let now = now_secs();
        let body = "lorem ipsum dolor sit amet ".repeat(30 * KB / 27);
        for i in 0..40usize {
            let age = if i < fresh { 0 } else { (i as i64 + 1) * DAY };
            conn.execute(
                "INSERT INTO threads (id, last_message_at, cached_at, subject) VALUES (?1, 1, ?2, 's')",
                params![format!("t{i}"), now - age],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO cached_threads (view_key, thread_id, rank) VALUES ('INBOX', ?1, ?2)",
                params![format!("t{i}"), i as i64],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO messages (id, thread_id, body_text, body_html, sent_at, cached_at)
                 VALUES (?1, ?2, ?3, ?3, 1, ?4)",
                params![format!("m{i}"), format!("t{i}"), body, now - age],
            )
            .unwrap();
        }
        conn
    }

    fn bodies_left(conn: &Connection) -> Vec<i64> {
        let mut stmt = conn
            .prepare(
                "SELECT CAST(substr(id, 2) AS INTEGER) FROM messages
                 WHERE body_text IS NOT NULL ORDER BY 1",
            )
            .unwrap();
        stmt.query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn threads(conn: &Connection) -> i64 {
        conn.query_row("SELECT count(*) FROM threads", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn under_the_limit_nothing_is_removed() {
        let conn = populated(0);
        let used = size_bytes(&conn).unwrap();
        let mut budget = Budget::new();
        enforce_size_limit(&conn, &mut budget, used + 1, now_secs() as f64).unwrap();
        assert_eq!(bodies_left(&conn).len(), 40);
    }

    #[test]
    fn over_the_limit_it_frees_down_to_the_headroom_target_and_keeps_the_list() {
        let conn = populated(0);
        let used = size_bytes(&conn).unwrap();
        let limit = used * 6 / 10;
        let mut budget = Budget::new();
        enforce_size_limit(&conn, &mut budget, limit, now_secs() as f64).unwrap();

        let after = size_bytes(&conn).unwrap();
        let target = budget.target(limit);
        assert!(
            after <= limit,
            "file {after} must be within the limit {limit}"
        );
        assert!(
            after <= target + target / 10,
            "file {after} should sit near the headroom target {target}, not just under {limit}"
        );
        // Not over-eviction either: no more than a round's overshoot below the target.
        assert!(
            after >= target / 2,
            "evicted far more than needed: {after} vs {target}"
        );
        assert_eq!(
            threads(&conn),
            40,
            "the list itself survives; only bodies go"
        );
        // The first screen was kept; the oldest, deepest rows went.
        let left = bodies_left(&conn);
        assert!(
            left.contains(&0) && left.contains(&9),
            "hot rows survive: {left:?}"
        );
        assert!(!left.contains(&39), "the oldest row goes first: {left:?}");
        assert!(budget.overhead() > 0.5, "ratio was calibrated");
    }

    #[test]
    fn rows_written_just_now_are_never_evicted() {
        let conn = populated(40); // everything is fresh
        let used = size_bytes(&conn).unwrap();
        let mut budget = Budget::new();
        enforce_size_limit(&conn, &mut budget, used / 4, now_secs() as f64).unwrap();
        assert_eq!(
            bodies_left(&conn).len(),
            40,
            "inside the grace period: untouched"
        );
    }

    #[test]
    fn an_evicted_body_reads_back_as_missing_so_it_is_fetched_again() {
        let conn = populated(0);
        let used = size_bytes(&conn).unwrap();
        let mut budget = Budget::new();
        enforce_size_limit(&conn, &mut budget, used / 2, now_secs() as f64).unwrap();
        let body = cached_body(&conn, "m39").unwrap().expect("row still there");
        assert!(body.text.is_none() && body.html.is_none());
        // Search index stays consistent with the table (the FTS triggers ran).
        let fts: i64 = conn
            .query_row(
                "SELECT count(*) FROM messages_fts WHERE messages_fts MATCH 'lorem'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fts as usize, bodies_left(&conn).len());
    }

    #[test]
    fn picking_prefers_old_deep_rows_and_leaves_the_hot_set_for_last() {
        let now = 1_000_000_000;
        let row = |key: &str, age_days: i64, rank: i64| Candidate {
            key: key.to_owned(),
            bytes: 1000,
            cached_at: now - age_days * DAY,
            rank,
        };
        let chosen = pick(
            vec![
                row("hot-old", 90, 0),
                row("deep-old", 30, 300),
                row("deep-new", 1, 300),
                row("mid", 5, 25),
            ],
            now,
            2500,
        );
        let keys: Vec<&str> = chosen.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, ["deep-old", "deep-new", "mid"]);
    }
}
