//! Conversation (Gmail thread) summaries shown in the message list.

use std::fmt;

use jiff::{Timestamp, ZonedDateTime};

use super::label::LabelId;
use super::message::Address;

/// Server-owned thread identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ThreadId(String);

impl ThreadId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ThreadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One row of the inbox. Built from message metadata; bodies are fetched lazily.
#[derive(Debug, Clone)]
pub struct ThreadSummary {
    pub id: ThreadId,
    pub participants: Vec<String>,
    /// Lowercased, unique sender addresses of this thread's messages (unlike
    /// `participants`, which holds display names) — used only for notification
    /// blacklist matching (`models::notify::is_blacklisted`). Not persisted in the
    /// local cache (`db::cache`), so a row read back from a stale cache entry has this
    /// empty; that is fine, since blacklist checks only ever run on freshly fetched
    /// summaries (see `crate::sync` / the notifier's own poll, neither of which reads
    /// this field from the cache).
    pub sender_emails: Vec<String>,
    pub subject: String,
    pub snippet: String,
    pub last_message_at: Timestamp,
    pub message_count: u32,
    pub unread: bool,
    pub starred: bool,
    pub has_attachment: bool,
    pub label_ids: Vec<LabelId>,
    /// When a locally snoozed conversation returns to the inbox (shown in the Snoozed view).
    pub snoozed_until: Option<Timestamp>,
}

impl ThreadSummary {
    pub fn has_label(&self, gmail_id: &str) -> bool {
        self.label_ids.iter().any(|l| l.as_str() == gmail_id)
    }

    /// "Alice, Bob (3)" — Gmail appends the message count for multi-message threads.
    pub fn participants_display(&self) -> String {
        let names = self.participants.join(", ");
        if self.message_count > 1 {
            format!("{names} ({})", self.message_count)
        } else {
            names
        }
    }

    /// The right-hand column of a row: the last message's date, or, for a snoozed
    /// conversation, when it comes back.
    pub fn date_display(&self, now: &ZonedDateTime) -> String {
        let tz = now.time_zone().clone();
        match self.snoozed_until {
            Some(until) => super::snooze::describe_wake(&until.to_zoned_datetime(tz), now),
            None => format_list_date(&self.last_message_at.to_zoned_datetime(tz), now),
        }
    }
}

/// A page of results (`users.threads.list` is paginated with page tokens).
#[derive(Debug, Clone, Default)]
pub struct ThreadPage {
    pub threads: Vec<ThreadSummary>,
    /// Zero-based index of the first thread of this page within the result set.
    pub start: u32,
    /// Gmail's `resultSizeEstimate` — an estimate, so presented as such.
    pub total_estimate: u32,
    /// Token for the next page of `users.threads.list` (pagination UI arrives in M3).
    pub next_page_token: Option<String>,
    /// Senders seen while building this page; feeds recipient completion.
    pub seen: Vec<Address>,
    /// The rows came straight from the local database. The list shows such a page at once
    /// (it is already on disk, so there is nothing to wait for) instead of revealing the
    /// rows one by one like it does for rows that were just downloaded.
    pub from_cache: bool,
}

impl ThreadPage {
    pub fn empty() -> Self {
        Self::default()
    }

    /// "1–50 of 2,481"; empty when there is nothing to show.
    pub fn range_label(&self) -> String {
        if self.threads.is_empty() {
            return String::new();
        }
        let first = self.start + 1;
        let last = self.start + self.threads.len() as u32;
        format!(
            "{}–{} of {}",
            group_thousands(first),
            group_thousands(last),
            group_thousands(self.total_estimate.max(last))
        )
    }
}

/// Toolbar text for an infinitely scrolled list: `"63 of ~2,481"`, or just `"63"` once the
/// estimate (which Gmail only approximates) is no larger than what is already loaded.
pub fn loaded_label(loaded: u32, estimate: u32) -> String {
    match (loaded, estimate) {
        (0, _) => String::new(),
        (n, e) if e > n => format!("{} of ~{}", group_thousands(n), group_thousands(e)),
        (n, _) => group_thousands(n),
    }
}

/// Whether two rows would look the same on screen. `ThreadSummary` is deliberately not
/// `PartialEq` (it holds a timestamp that changes on every parse), so refreshes compare
/// exactly the fields a row displays.
pub fn same_row(a: &ThreadSummary, b: &ThreadSummary) -> bool {
    a.id == b.id
        && a.unread == b.unread
        && a.starred == b.starred
        && a.has_attachment == b.has_attachment
        && a.message_count == b.message_count
        && a.last_message_at == b.last_message_at
        && a.snoozed_until == b.snoozed_until
        && a.subject == b.subject
        && a.snippet == b.snippet
        && a.participants == b.participants
        && a.label_ids == b.label_ids
}

/// The list after a background refresh of its first page.
///
/// A refresh only re-reads the newest rows, but the person may have scrolled hundreds of
/// rows down (infinite scroll). Replacing the list with the refreshed head would throw the
/// rest away, so the rows beyond the head are kept, unless they cannot belong there any more:
/// a kept row must not be in the fresh head and must be no newer than the head's oldest row
/// (anything newer that the head does not list was archived, trashed or moved meanwhile).
/// When the old list is no longer than the fresh one there is no tail to keep.
pub fn merge_refreshed(fresh: Vec<ThreadSummary>, old: &[ThreadSummary]) -> Vec<ThreadSummary> {
    let Some(oldest_fresh) = fresh.last().map(|t| t.last_message_at) else {
        return fresh;
    };
    if old.len() <= fresh.len() {
        return fresh;
    }
    let tail: Vec<ThreadSummary> = old
        .iter()
        .filter(|row| {
            row.last_message_at <= oldest_fresh && !fresh.iter().any(|head| head.id == row.id)
        })
        .cloned()
        .collect();
    let mut merged = fresh;
    merged.extend(tail);
    merged
}

/// Gmail-style list timestamp: time today, "Yesterday", weekday this week,
/// then "Nov 18", then "Nov 18, 2025" for previous years.
pub fn format_list_date(date: &ZonedDateTime, now: &ZonedDateTime) -> String {
    let days = (now.date() - date.date()).get_days();
    match days {
        0 => date.strftime("%-I:%M %p").to_string(),
        1 => "Yesterday".to_owned(),
        2..=6 => date.strftime("%a").to_string(),
        _ if date.year() == now.year() => date.strftime("%b %-d").to_string(),
        _ => date.strftime("%b %-d, %Y").to_string(),
    }
}

pub fn group_thousands(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, minutes_ago: i64) -> ThreadSummary {
        ThreadSummary {
            id: ThreadId::new(id.to_owned()),
            participants: Vec::new(),
            sender_emails: Vec::new(),
            subject: id.to_owned(),
            snippet: String::new(),
            last_message_at: Timestamp::from_second(1_700_000_000 - minutes_ago * 60).unwrap(),
            message_count: 1,
            unread: false,
            starred: false,
            has_attachment: false,
            label_ids: Vec::new(),
            snoozed_until: None,
        }
    }

    fn ids(rows: &[ThreadSummary]) -> Vec<&str> {
        rows.iter().map(|t| t.id.as_str()).collect()
    }

    #[test]
    fn a_refresh_keeps_the_scrolled_tail_and_drops_what_left_the_view() {
        // Old list: 6 rows loaded by scrolling. The fresh head is a new row `n`, then `a`, `b`.
        // `c`, `d`, `e` are older than the head's oldest row `b`, so they stay as the tail.
        // `x` is newer than `b` yet missing from the fresh head: it was archived meanwhile.
        let old = vec![
            row("a", 10),
            row("x", 15),
            row("b", 20),
            row("c", 30),
            row("d", 40),
            row("e", 50),
        ];
        let fresh = vec![row("n", 1), row("a", 10), row("b", 20)];
        let merged = merge_refreshed(fresh, &old);
        assert_eq!(ids(&merged), ["n", "a", "b", "c", "d", "e"]);
    }

    #[test]
    fn a_refresh_of_a_list_that_never_scrolled_just_replaces_it() {
        let old = vec![row("a", 10), row("b", 20)];
        let fresh = vec![row("b", 20)];
        assert_eq!(ids(&merge_refreshed(fresh, &old)), ["b"]);
        assert!(merge_refreshed(Vec::new(), &old).is_empty());
    }

    #[test]
    fn rows_are_compared_by_what_they_display() {
        let a = row("a", 10);
        let mut b = a.clone();
        assert!(same_row(&a, &b));
        b.unread = true;
        assert!(!same_row(&a, &b));
    }

    #[test]
    fn loaded_label_shows_progress_against_the_estimate() {
        assert_eq!(loaded_label(0, 100), "");
        assert_eq!(loaded_label(63, 2481), "63 of ~2,481");
        assert_eq!(loaded_label(63, 40), "63");
    }

    fn at(y: i16, m: i8, d: i8, h: i8, min: i8) -> ZonedDateTime {
        jiff::civil::Date::new(y, m, d)
            .unwrap()
            .at(h, min, 0, 0)
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .unwrap()
    }

    #[test]
    fn list_dates_follow_gmail_rules() {
        let now = at(2026, 11, 25, 12, 0); // a Wednesday
        assert_eq!(
            format_list_date(&at(2026, 11, 25, 10, 42), &now),
            "10:42 AM"
        );
        assert_eq!(format_list_date(&at(2026, 11, 25, 16, 5), &now), "4:05 PM");
        assert_eq!(
            format_list_date(&at(2026, 11, 24, 23, 0), &now),
            "Yesterday"
        );
        assert_eq!(format_list_date(&at(2026, 11, 22, 9, 0), &now), "Sun");
        assert_eq!(format_list_date(&at(2026, 11, 10, 9, 0), &now), "Nov 10");
        assert_eq!(
            format_list_date(&at(2025, 12, 31, 9, 0), &now),
            "Dec 31, 2025"
        );
    }

    #[test]
    fn thousands_are_grouped() {
        assert_eq!(group_thousands(7), "7");
        assert_eq!(group_thousands(999), "999");
        assert_eq!(group_thousands(2481), "2,481");
        assert_eq!(group_thousands(1_000_000), "1,000,000");
    }

    #[test]
    fn empty_page_has_no_range() {
        assert_eq!(ThreadPage::empty().range_label(), "");
    }
}
