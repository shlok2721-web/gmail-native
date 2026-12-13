//! Schema and migrations for the per-account SQLCipher cache.
//!
//! One connection, `PRAGMA user_version` tracks the schema version; `MIGRATIONS[i]` is
//! the SQL that moves the database from version `i` to `i + 1`. New migrations are only
//! ever appended; nothing here rewrites or drops a previous migration.
//!
//! Layout:
//! * `threads` / `messages` — the cached conversation and message data (upserted,
//!   keyed by Gmail's own ids, so re-syncing the same thread is never a duplicate row).
//! * `labels` — the user's label list (small; refetched whole on every sync).
//! * `cached_threads` — which *view* (a mailbox + optional category, or a search) a
//!   thread currently belongs to, and the rank it was last seen at. This is what the
//!   "keep only the newest N" cap in Settings prunes: a thread can be the newest item in
//!   one view and long gone from another, so membership — not the thread row itself —
//!   is what gets capped and pruned per view.
//! * `messages_fts` — an FTS5 index (`content=` external-content, so the indexed text is
//!   not duplicated on disk) kept in sync with `messages` by triggers, for offline search.
//! * `sync_state` — a small key/value table; today just the Gmail `historyId` that
//!   incremental sync resumes from.
//! * `threads.history_id` (v2) — per-conversation Gmail version number, so an unchanged
//!   conversation that is already stored is never downloaded again.
//! * Message bodies (v3) — invalidated once so cached HTML is re-fetched and sanitized
//!   with the current email-renderer rules.
//! * `threads.sender_emails` (v4) — the senders' addresses, so the list can show each
//!   sender's avatar for rows that come straight from the cache.

use rusqlite::Connection;

pub const CURRENT_VERSION: i32 = 4;

/// `MIGRATIONS[0]` takes a fresh (version 0) database to version 1, and so on.
/// Each entry runs inside one transaction (see `db::migrate`).
pub const MIGRATIONS: &[&str] = &[
    // v0 -> v1
    r#"
    CREATE TABLE threads (
        id              TEXT PRIMARY KEY,
        subject         TEXT NOT NULL DEFAULT '',
        snippet         TEXT NOT NULL DEFAULT '',
        participants    TEXT NOT NULL DEFAULT '[]', -- JSON array of display strings
        last_message_at INTEGER NOT NULL,            -- unix seconds, UTC
        message_count   INTEGER NOT NULL DEFAULT 1,
        unread          INTEGER NOT NULL DEFAULT 0,  -- 0/1
        starred         INTEGER NOT NULL DEFAULT 0,  -- 0/1
        label_ids       TEXT NOT NULL DEFAULT '[]',  -- JSON array of Gmail label ids
        snoozed_until   INTEGER,                     -- unix seconds, UTC; NULL if not snoozed
        cached_at       INTEGER NOT NULL              -- when this row was last refreshed
    );

    CREATE TABLE messages (
        id              TEXT PRIMARY KEY,
        thread_id       TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
        from_name       TEXT NOT NULL DEFAULT '',
        from_email      TEXT NOT NULL DEFAULT '',
        to_json         TEXT NOT NULL DEFAULT '[]',
        cc_json         TEXT NOT NULL DEFAULT '[]',
        subject         TEXT NOT NULL DEFAULT '',
        snippet         TEXT NOT NULL DEFAULT '',
        body_text       TEXT,                        -- NULL until the body has been fetched
        body_html       TEXT,                         -- NULL until fetched / if plain-text only
        sent_at         INTEGER NOT NULL,
        label_ids       TEXT NOT NULL DEFAULT '[]',
        is_draft        INTEGER NOT NULL DEFAULT 0,
        attachments_json TEXT NOT NULL DEFAULT '[]',
        cached_at       INTEGER NOT NULL
    );
    CREATE INDEX messages_thread_id_idx ON messages(thread_id);

    CREATE TABLE labels (
        id   TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        data TEXT NOT NULL DEFAULT '{}' -- JSON: type, colour, nesting, etc.
    );

    -- Per-view (mailbox/category/search) membership and ordering. Capped and pruned by
    -- `cache::prune_view`; a thread with no remaining membership row anywhere is garbage
    -- (see `cache::collect_garbage`), not before.
    CREATE TABLE cached_threads (
        view_key  TEXT NOT NULL,
        thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
        rank      INTEGER NOT NULL, -- 0 = newest in this view
        PRIMARY KEY (view_key, thread_id)
    );
    CREATE INDEX cached_threads_view_rank_idx ON cached_threads(view_key, rank);

    CREATE TABLE sync_state (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );

    -- External-content FTS5 table: the indexed text lives only in `messages`, this just
    -- holds the inverted index, kept current by the triggers below.
    CREATE VIRTUAL TABLE messages_fts USING fts5(
        subject, body_text, from_name, from_email,
        content='messages', content_rowid='rowid', tokenize='porter unicode61'
    );

    CREATE TRIGGER messages_fts_insert AFTER INSERT ON messages BEGIN
        INSERT INTO messages_fts(rowid, subject, body_text, from_name, from_email)
        VALUES (new.rowid, new.subject, coalesce(new.body_text, ''), new.from_name, new.from_email);
    END;

    CREATE TRIGGER messages_fts_delete AFTER DELETE ON messages BEGIN
        INSERT INTO messages_fts(messages_fts, rowid, subject, body_text, from_name, from_email)
        VALUES ('delete', old.rowid, old.subject, coalesce(old.body_text, ''), old.from_name, old.from_email);
    END;

    CREATE TRIGGER messages_fts_update AFTER UPDATE ON messages BEGIN
        INSERT INTO messages_fts(messages_fts, rowid, subject, body_text, from_name, from_email)
        VALUES ('delete', old.rowid, old.subject, coalesce(old.body_text, ''), old.from_name, old.from_email);
        INSERT INTO messages_fts(rowid, subject, body_text, from_name, from_email)
        VALUES (new.rowid, new.subject, coalesce(new.body_text, ''), new.from_name, new.from_email);
    END;
    "#,
    // v1 -> v2
    //
    // `history_id` is the `historyId` Gmail's `threads.list` reported for the thread the last
    // time it was stored. It is Gmail's own "version number" of a conversation: if the
    // list still reports the same number, nothing about the thread changed and it does not
    // have to be fetched again (see `sync::load_view`). NULL (every row from before this
    // migration) simply means "unknown, fetch it once".
    //
    // `has_attachment` is stored now because skipping the refetch means the cached row is
    // all the list ever sees of that thread, so it must be complete.
    r#"
    ALTER TABLE threads ADD COLUMN history_id TEXT;
    ALTER TABLE threads ADD COLUMN has_attachment INTEGER NOT NULL DEFAULT 0;
    "#,
    // v2 -> v3
    //
    // The HTML sanitizer and native renderer now preserve and render a larger, still
    // tightly allow-listed set of email styles. Previously cached HTML has already had
    // those declarations removed, so it cannot be repaired locally. Clear only cached
    // message bodies; thread/message metadata, labels, attachments and sync cursors stay
    // intact. Bodies are lazily fetched again when their messages are opened.
    r#"
    UPDATE messages SET body_text = NULL, body_html = NULL;
    "#,
    // v3 -> v4
    //
    // The sender addresses behind `participants` (which holds display names only), as a JSON
    // array of lowercased addresses. Rows from before this migration hold `[]` until the
    // conversation is fetched again; the list then shows an initial instead of a photo.
    //
    // Clearing `history_id` ("unknown, fetch it once", as in v1 -> v2) is what makes that
    // happen: a conversation whose history id is unchanged is never downloaded again, so
    // old threads in Spam, All Mail, Sent, Drafts and so on would otherwise keep no sender
    // addresses (and no avatars) forever. Only list metadata is refetched, once.
    r#"
    ALTER TABLE threads ADD COLUMN sender_emails TEXT NOT NULL DEFAULT '[]';
    UPDATE threads SET history_id = NULL;
    "#,
];

/// Runs every migration between the database's current `user_version` and
/// [`CURRENT_VERSION`], each in its own transaction. A fresh database starts at 0, so
/// this also performs first-run setup.
pub fn migrate(conn: &mut Connection) -> rusqlite::Result<()> {
    let mut version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;

    // Keep the version constant and migration list in lockstep. Refuse to open a
    // database created by a newer app rather than silently treating it as current.
    if MIGRATIONS.len() != CURRENT_VERSION as usize || !(0..=CURRENT_VERSION).contains(&version) {
        return Err(rusqlite::Error::InvalidQuery);
    }

    while version < CURRENT_VERSION {
        let sql = MIGRATIONS
            .get(version as usize)
            .ok_or(rusqlite::Error::InvalidQuery)?;
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        version += 1;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v2_to_v3_invalidates_only_cached_message_bodies() {
        let mut conn = Connection::open_in_memory().expect("in-memory database");
        conn.execute_batch(MIGRATIONS[0]).expect("create v1 schema");
        conn.execute_batch(MIGRATIONS[1]).expect("upgrade to v2");
        conn.pragma_update(None, "user_version", 2).expect("set v2");
        conn.execute(
            "INSERT INTO threads (id, last_message_at, cached_at) VALUES (?1, 1, 1)",
            ["thread-1"],
        )
        .expect("insert thread");
        conn.execute(
            "INSERT INTO messages (id, thread_id, body_text, body_html, sent_at, cached_at)
             VALUES (?1, ?2, ?3, ?4, 1, 1)",
            rusqlite::params![
                "message-1",
                "thread-1",
                "plain body",
                "<p>old sanitized</p>"
            ],
        )
        .expect("insert cached message");

        migrate(&mut conn).expect("migrate to v3");

        let version: i32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("read schema version");
        let (body_text, body_html): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT body_text, body_html FROM messages WHERE id = 'message-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("message remains");
        let thread_count: i64 = conn
            .query_row("SELECT count(*) FROM threads", [], |row| row.get(0))
            .expect("thread remains");

        assert_eq!(version, CURRENT_VERSION);
        assert_eq!(body_text, None);
        assert_eq!(body_html, None);
        assert_eq!(thread_count, 1);
    }
}
