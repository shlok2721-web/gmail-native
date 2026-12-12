//! On-disk persistence for the local recipient-completion data.
//!
//! One small JSON file in the user's data directory, written atomically (temp file +
//! rename) with owner-only permissions, and removed at sign-out. The path is passed in
//! so this module can be tested with a temporary directory.

use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use crate::models::contacts::Contacts;
use crate::models::snooze::SnoozeStore;

/// Loads the contacts for `account`. A missing, unreadable or foreign (other account)
/// file yields an empty set: completion data is a convenience, never a hard failure.
pub fn load(path: &Path, account: &str) -> Contacts {
    let loaded = fs::read_to_string(path)
        .ok()
        .and_then(|text| Contacts::from_json(&text).ok())
        .filter(|contacts| contacts.account.eq_ignore_ascii_case(account));
    loaded.unwrap_or_else(|| Contacts::new(account))
}

pub fn save(path: &Path, contacts: &Contacts) -> std::io::Result<()> {
    let json = contacts
        .to_json()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_private(path, &json)
}

/// Loads the snooze schedule of `account`; anything unreadable or foreign yields an empty one.
pub fn load_snoozes(path: &Path, account: &str) -> SnoozeStore {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| SnoozeStore::from_json(&text).ok())
        .filter(|store| store.account.eq_ignore_ascii_case(account))
        .unwrap_or_else(|| SnoozeStore::new(account))
}

pub fn save_snoozes(path: &Path, store: &SnoozeStore) -> std::io::Result<()> {
    let json = store
        .to_json()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_private(path, &json)
}

/// Creates `dir` (and parents) and makes it owner-only. Best effort: a file system without
/// Unix permissions simply keeps what it has.
pub fn ensure_private_dir(dir: &Path) {
    let _ = fs::create_dir_all(dir);
    set_mode(dir, 0o700);
}

/// Owner-only permissions where the platform has Unix modes. On Windows the per-user profile
/// directories these files live in are already private to the account, so this is a no-op.
#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) {}

/// Opens `path` for writing (create + truncate), owner-only where the platform supports it.
fn open_private(path: &Path) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    options.open(path)
}

/// Makes an existing file owner-read/write only.
pub fn restrict_file(path: &Path) {
    set_mode(path, 0o600);
}

/// Atomic (temp file + rename) write with owner-only permissions.
pub fn write_private(path: &Path, json: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
        set_mode(dir, 0o700);
    }
    let tmp = path.with_extension("json.tmp");
    {
        let mut file = open_private(&tmp)?;
        file.write_all(json.as_bytes())?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)
}

/// Writes a downloaded attachment where the user chose (owner-only, like every file here).
pub fn write_download(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut file = open_private(path)?;
    file.write_all(data)?;
    file.sync_all()
}

/// Removes the file (sign-out). A missing file is fine.
pub fn delete(path: &Path) {
    let _ = fs::remove_file(path);
    let _ = fs::remove_file(path.with_extension("json.tmp"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::message::Address;

    fn temp_path(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gmail-native-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("contacts.json")
    }

    #[test]
    fn round_trip_with_private_permissions_and_delete() {
        let path = temp_path("rt");
        let mut c = Contacts::new("me@example.com");
        c.observe(&Address::parse("Ann <ann@example.org>").unwrap(), &[], 1);
        save(&path, &c).unwrap();
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(load(&path, "ME@example.com"), c);
        delete(&path);
        assert!(!path.exists());
        assert!(load(&path, "me@example.com").is_empty());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn snoozes_round_trip_and_belong_to_one_account() {
        let path = temp_path("snooze");
        let mut store = SnoozeStore::new("me@example.com");
        store.snooze("abc123", 1_800_000_000);
        save_snoozes(&path, &store).unwrap();
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(load_snoozes(&path, "ME@example.com"), store);
        assert!(load_snoozes(&path, "other@example.com").is_empty());
        fs::write(&path, "garbage").unwrap();
        assert!(load_snoozes(&path, "me@example.com").is_empty());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn downloads_are_written_owner_only() {
        let path = temp_path("download");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let target = path.with_file_name("a.bin");
        write_download(&target, b"abc").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"abc");
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn another_account_or_garbage_starts_empty() {
        let path = temp_path("other");
        let mut c = Contacts::new("someone@example.com");
        c.observe(&Address::parse("ann@example.org").unwrap(), &[], 1);
        save(&path, &c).unwrap();
        assert!(load(&path, "me@example.com").is_empty());
        fs::write(&path, "not json").unwrap();
        assert!(load(&path, "me@example.com").is_empty());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
