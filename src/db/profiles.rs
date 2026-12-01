//! A small database shared by *all* signed-in accounts: profile-photo thumbnails.
//!
//! The mail cache (`db::CacheDb`) is one encrypted file per account, opened with a key from
//! the keyring. That is right for mail, but the account switcher has to show the photo of
//! every account at once, including the ones that are not signed in right now, without
//! opening each account's mail database. So thumbnails live here, in one plain SQLite
//! file next to the caches.
//!
//! A thumbnail is at most 64x64 pixels (see `services::avatar`), a few kilobytes, and is
//! keyed by the e-mail address it belongs to. The key is the table's primary key, so a
//! person or account can never have two rows: saving again replaces the old picture.
//! Addresses are lower-cased before they are used as keys, so `Ann@x.org` and `ann@x.org`
//! share one thumbnail.
//!
//! Every function opens the (tiny) file on its own and is synchronous; call them from
//! `spawn_blocking`, never from the UI thread.

use std::path::Path;

use jiff::Timestamp;
use rusqlite::{params, Connection, OptionalExtension};

use crate::config::Config;
use crate::errors::Result;

/// A stored thumbnail and when it was saved (unix seconds).
#[derive(Debug, Clone)]
pub struct StoredAvatar {
    pub png: Vec<u8>,
    pub saved_at: i64,
}

fn key_of(email: &str) -> String {
    email.trim().to_ascii_lowercase()
}

fn open_at(path: &Path) -> Result<Connection> {
    // This file is *not* encrypted and its keys are e-mail addresses (yours and, with sender
    // photos on, your correspondents'), so it must not be readable by other local users.
    if let Some(dir) = path.parent() {
        crate::store::ensure_private_dir(dir);
    }
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA secure_delete = ON;
         CREATE TABLE IF NOT EXISTS avatars (
             email    TEXT PRIMARY KEY,
             png      BLOB NOT NULL,
             saved_at INTEGER NOT NULL
         );",
    )?;
    // SQLite creates the file on first write, so tighten it afterwards.
    for suffix in ["", "-wal", "-shm", "-journal"] {
        crate::store::restrict_file(Path::new(&format!("{}{suffix}", path.display())));
    }
    Ok(conn)
}

fn open() -> Result<Connection> {
    open_at(&Config::profiles_db_path())
}

fn get_on(conn: &Connection, email: &str) -> Result<Option<StoredAvatar>> {
    Ok(conn
        .query_row(
            "SELECT png, saved_at FROM avatars WHERE email = ?1",
            params![key_of(email)],
            |row| {
                Ok(StoredAvatar {
                    png: row.get(0)?,
                    saved_at: row.get(1)?,
                })
            },
        )
        .optional()?)
}

fn put_on(conn: &Connection, email: &str, png: &[u8]) -> Result<()> {
    conn.execute(
        "INSERT INTO avatars (email, png, saved_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(email) DO UPDATE SET png = excluded.png, saved_at = excluded.saved_at",
        params![key_of(email), png, Timestamp::now().as_second()],
    )?;
    Ok(())
}

/// The stored thumbnail for `email`, if any.
pub fn avatar(email: &str) -> Option<StoredAvatar> {
    open().and_then(|conn| get_on(&conn, email)).ok().flatten()
}

/// Stores (or replaces) the thumbnail for `email`.
pub fn save_avatar(email: &str, png: &[u8]) -> Result<()> {
    put_on(&open()?, email, png)
}

/// Removes every thumbnail whose address is not one of `keep` (the accounts still signed in).
/// Called at sign-out so the photos looked up for correspondents of a signed-out account, and
/// the addresses they are filed under, do not stay on disk.
pub fn retain_only(keep: &[String]) {
    let Ok(conn) = open() else { return };
    let keep: Vec<String> = keep.iter().map(|email| key_of(email)).collect();
    let Ok(mut stmt) = conn.prepare("SELECT email FROM avatars") else {
        return;
    };
    let stored: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map(|rows| rows.filter_map(|r| r.ok()).collect())
        .unwrap_or_default();
    drop(stmt);
    for email in stored.into_iter().filter(|email| !keep.contains(email)) {
        let _ = conn.execute("DELETE FROM avatars WHERE email = ?1", params![email]);
    }
}

/// Removes the thumbnail of `email` (sign-out of that account).
pub fn delete_avatar(email: &str) {
    if let Ok(conn) = open() {
        let _ = conn.execute(
            "DELETE FROM avatars WHERE email = ?1",
            params![key_of(email)],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gmail-native-profiles-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("profiles.sqlite3")
    }

    #[test]
    fn one_row_per_address_whatever_the_case_and_saving_replaces() {
        let path = temp_db("dedupe");
        let conn = open_at(&path).unwrap();
        put_on(&conn, "Ann@Example.org", b"first").unwrap();
        put_on(&conn, "ann@example.org", b"second").unwrap();
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM avatars", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 1);
        assert_eq!(
            get_on(&conn, "ANN@example.org").unwrap().unwrap().png,
            b"second"
        );
        assert!(get_on(&conn, "bob@example.org").unwrap().is_none());
        drop(conn);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
