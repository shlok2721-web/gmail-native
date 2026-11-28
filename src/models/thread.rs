//! Conversation (Gmail thread) summaries shown in the message list.

use std::fmt;

use chrono::{DateTime, Datelike, Local, Utc};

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
    pub subject: String,
    pub snippet: String,
    pub last_message_at: DateTime<Utc>,
    pub message_count: u32,
    pub unread: bool,
    pub starred: bool,
    pub has_attachment: bool,
    pub label_ids: Vec<LabelId>,
    /// When a locally snoozed conversation returns to the inbox (shown in the Snoozed view).
    pub snoozed_until: Option<DateTime<Utc>>,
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
    pub fn date_display(&self, now: DateTime<Local>) -> String {
        match self.snoozed_until {
            Some(until) => super::snooze::describe_wake(until.with_timezone(&Local), now),
            None => format_list_date(self.last_message_at.with_timezone(&Local), now),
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

/// Gmail-style list timestamp: time today, "Yesterday", weekday this week,
/// then "Nov 18", then "Nov 18, 2025" for previous years.
pub fn format_list_date(date: DateTime<Local>, now: DateTime<Local>) -> String {
    let days = now
        .date_naive()
        .signed_duration_since(date.date_naive())
        .num_days();
    match days {
        0 => date.format("%-I:%M %p").to_string(),
        1 => "Yesterday".to_owned(),
        2..=6 => date.format("%a").to_string(),
        _ if date.year() == now.year() => date.format("%b %-d").to_string(),
        _ => date.format("%b %-d, %Y").to_string(),
    }
}

fn group_thousands(n: u32) -> String {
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
    use chrono::TimeZone;

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, m, d, h, min, 0).single().unwrap()
    }

    #[test]
    fn list_dates_follow_gmail_rules() {
        let now = at(2026, 11, 25, 12, 0); // a Wednesday
        assert_eq!(format_list_date(at(2026, 11, 25, 10, 42), now), "10:42 AM");
        assert_eq!(format_list_date(at(2026, 11, 25, 16, 5), now), "4:05 PM");
        assert_eq!(format_list_date(at(2026, 11, 24, 23, 0), now), "Yesterday");
        assert_eq!(format_list_date(at(2026, 11, 22, 9, 0), now), "Sun");
        assert_eq!(format_list_date(at(2026, 11, 10, 9, 0), now), "Nov 10");
        assert_eq!(
            format_list_date(at(2025, 12, 31, 9, 0), now),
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
