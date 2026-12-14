//! What to announce when new mail arrives, and how much the notification reveals.
//!
//! Pure logic only: detecting new conversations and building the text. Showing the
//! notification is `services::notifications`.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::thread::{ThreadId, ThreadSummary};

/// How much of a message a notification shows (lock screens and screen sharing can expose it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotifyContent {
    /// Sender and subject.
    #[default]
    Full,
    /// Sender only.
    SenderOnly,
    /// Just "New message".
    Hidden,
}

impl NotifyContent {
    pub const ALL: [NotifyContent; 3] = [
        NotifyContent::Full,
        NotifyContent::SenderOnly,
        NotifyContent::Hidden,
    ];

    pub fn label(self) -> &'static str {
        match self {
            NotifyContent::Full => "Sender and subject",
            NotifyContent::SenderOnly => "Sender only",
            NotifyContent::Hidden => "Nothing (just “New message”)",
        }
    }
}

/// Which new mail is announced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotifyScope {
    /// Unread mail in the Primary tab (Gmail's default).
    #[default]
    Primary,
    /// Any unread mail that reaches the inbox.
    Inbox,
}

impl NotifyScope {
    pub const ALL: [NotifyScope; 2] = [NotifyScope::Primary, NotifyScope::Inbox];

    pub fn label(self) -> &'static str {
        match self {
            NotifyScope::Primary => "Primary tab only",
            NotifyScope::Inbox => "Whole inbox",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotifySettings {
    pub enabled: bool,
    pub content: NotifyContent,
    pub scope: NotifyScope,
    /// Senders to never notify about: each entry is either a full address
    /// ("newsletter@example.com") or, prefixed with `@`, a whole domain ("@example.com").
    /// Matching is case-insensitive. Applied by both the GUI's own notification check and
    /// the background notifier (`gmail-native --background`), so it behaves the same either way.
    pub blacklist: Vec<String>,
}

impl Default for NotifySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            content: NotifyContent::default(),
            scope: NotifyScope::default(),
            blacklist: Vec::new(),
        }
    }
}

/// Normalizes one blacklist entry as typed in Settings: trims whitespace and lower-cases
/// it, so `is_blacklisted` can compare case-insensitively without redoing this per check.
pub fn normalize_blacklist_entry(entry: &str) -> String {
    entry.trim().to_ascii_lowercase()
}

/// Parses the Settings blacklist text box (comma- or newline-separated) into entries,
/// dropping blanks and duplicates.
pub fn parse_blacklist(text: &str) -> Vec<String> {
    let mut entries: Vec<String> = Vec::new();
    for raw in text.split([',', '\n']) {
        let entry = normalize_blacklist_entry(raw);
        if !entry.is_empty() && !entries.contains(&entry) {
            entries.push(entry);
        }
    }
    entries
}

/// Whether any of a conversation's sender addresses matches the blacklist (exact address,
/// or a `@domain` entry matching any address at that domain).
pub fn is_blacklisted(sender_emails: &[String], blacklist: &[String]) -> bool {
    if blacklist.is_empty() || sender_emails.is_empty() {
        return false;
    }
    sender_emails.iter().any(|email| {
        let email = email.to_ascii_lowercase();
        blacklist.iter().any(|raw_entry| {
            let entry = normalize_blacklist_entry(raw_entry);
            match entry.strip_prefix('@') {
                Some(domain) => !domain.is_empty() && email.ends_with(&format!("@{domain}")),
                None => !entry.is_empty() && email == entry,
            }
        })
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Notification id: a repeat with the same key replaces the earlier one.
    pub key: String,
    pub title: String,
    pub body: String,
    /// The conversation to open when the notification is clicked.
    pub thread: Option<ThreadId>,
}

/// Unread inbox conversations that were not seen before and whose sender is not
/// blacklisted (see [`is_blacklisted`]).
pub fn new_arrivals<'a>(
    known: &HashSet<String>,
    threads: &'a [ThreadSummary],
    blacklist: &[String],
) -> Vec<&'a ThreadSummary> {
    threads
        .iter()
        .filter(|t| {
            t.unread
                && t.has_label("INBOX")
                && !known.contains(t.id.as_str())
                && !is_blacklisted(&t.sender_emails, blacklist)
        })
        .collect()
}

/// Remembers conversations so they are announced once. Bounded, so a long session cannot grow it.
pub fn remember(known: &mut HashSet<String>, threads: &[ThreadSummary]) {
    if known.len() > 2000 {
        known.clear();
    }
    known.extend(threads.iter().map(|t| t.id.as_str().to_owned()));
}

fn sender_of(thread: &ThreadSummary) -> String {
    thread
        .participants
        .first()
        .cloned()
        .unwrap_or_else(|| "Someone".to_owned())
}

/// One notice per conversation, or a single summary when many arrive at once.
pub fn notices(
    arrivals: &[&ThreadSummary],
    content: NotifyContent,
    max_individual: usize,
) -> Vec<Notice> {
    if arrivals.is_empty() {
        return Vec::new();
    }
    if arrivals.len() <= max_individual {
        return arrivals
            .iter()
            .map(|thread| {
                let (title, body) = match content {
                    NotifyContent::Full => (sender_of(thread), thread.subject.clone()),
                    NotifyContent::SenderOnly => (sender_of(thread), "New message".to_owned()),
                    NotifyContent::Hidden => ("New message".to_owned(), String::new()),
                };
                Notice {
                    key: format!("thread-{}", thread.id),
                    title,
                    body,
                    thread: Some(thread.id.clone()),
                }
            })
            .collect();
    }

    let body = match content {
        NotifyContent::Hidden => String::new(),
        _ => {
            let mut senders: Vec<String> = Vec::new();
            for thread in arrivals {
                let sender = sender_of(thread);
                if !senders.contains(&sender) {
                    senders.push(sender);
                }
            }
            let more = senders.len() > 3;
            senders.truncate(3);
            let mut text = senders.join(", ");
            if more {
                text.push_str(" and others");
            }
            text
        }
    };
    vec![Notice {
        key: "new-mail".to_owned(),
        title: format!("{} new messages", arrivals.len()),
        body,
        thread: None,
    }]
}

/// Announcement for snoozed conversations that came back.
pub fn wake_notice(count: usize) -> Notice {
    Notice {
        key: "snooze-wake".to_owned(),
        title: if count == 1 {
            "A snoozed conversation is back in your inbox".to_owned()
        } else {
            format!("{count} snoozed conversations are back in your inbox")
        },
        body: String::new(),
        thread: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::label::LabelId;
    use jiff::Timestamp;

    fn thread(id: &str, from: &str, subject: &str, unread: bool, inbox: bool) -> ThreadSummary {
        ThreadSummary {
            id: ThreadId::new(id),
            participants: vec![from.to_owned()],
            sender_emails: vec![format!("{}@example.com", from.to_ascii_lowercase())],
            subject: subject.to_owned(),
            snippet: String::new(),
            last_message_at: Timestamp::now(),
            message_count: 1,
            unread,
            starred: false,
            has_attachment: false,
            label_ids: if inbox {
                vec![LabelId::new("INBOX")]
            } else {
                Vec::new()
            },
            snoozed_until: None,
        }
    }

    #[test]
    fn only_new_unread_inbox_mail_counts() {
        let threads = [
            thread("a", "Ann", "Hi", true, true),
            thread("b", "Bob", "Seen", true, true),
            thread("c", "Cy", "Read", false, true),
            thread("d", "Di", "Archived", true, false),
        ];
        let mut known = HashSet::new();
        known.insert("b".to_owned());
        let ids: Vec<_> = new_arrivals(&known, &threads, &[])
            .iter()
            .map(|t| t.id.as_str())
            .collect();
        assert_eq!(ids, ["a"]);
        remember(&mut known, &threads);
        assert!(new_arrivals(&known, &threads, &[]).is_empty());
    }

    #[test]
    fn a_blacklisted_sender_is_never_a_new_arrival() {
        let threads = [thread("a", "Ann", "Hi", true, true)];
        let known = HashSet::new();
        assert!(!new_arrivals(&known, &threads, &[]).is_empty());
        assert!(new_arrivals(&known, &threads, &["ann@example.com".to_owned()]).is_empty());
        // A whole-domain entry blocks it too, case-insensitively.
        assert!(new_arrivals(&known, &threads, &["@EXAMPLE.com".to_owned()]).is_empty());
        // An unrelated entry does not.
        assert!(
            !new_arrivals(&known, &threads, &["someoneelse@example.com".to_owned()]).is_empty()
        );
    }

    #[test]
    fn content_setting_controls_what_is_revealed() {
        let t = thread("a", "Ann", "Secret plans", true, true);
        let one = [&t];
        let full = &notices(&one, NotifyContent::Full, 3)[0];
        assert_eq!(
            (full.title.as_str(), full.body.as_str()),
            ("Ann", "Secret plans")
        );
        let sender = &notices(&one, NotifyContent::SenderOnly, 3)[0];
        assert_eq!(
            (sender.title.as_str(), sender.body.as_str()),
            ("Ann", "New message")
        );
        let hidden = &notices(&one, NotifyContent::Hidden, 3)[0];
        assert_eq!(
            (hidden.title.as_str(), hidden.body.as_str()),
            ("New message", "")
        );
        assert!(![
            &full.title,
            &full.body,
            &sender.body,
            &hidden.title,
            &hidden.body
        ]
        .iter()
        .any(|s| s.contains("@")));
        assert_eq!(full.thread.as_ref().unwrap().as_str(), "a");
    }

    #[test]
    fn a_flood_becomes_one_summary() {
        let threads: Vec<_> = ["Ann", "Bob", "Cy", "Di", "Ed"]
            .iter()
            .enumerate()
            .map(|(i, name)| thread(&format!("t{i}"), name, "Subject", true, true))
            .collect();
        let refs: Vec<&ThreadSummary> = threads.iter().collect();
        let list = notices(&refs, NotifyContent::Full, 3);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "5 new messages");
        assert_eq!(list[0].body, "Ann, Bob, Cy and others");
        assert!(list[0].thread.is_none());
        assert_eq!(notices(&refs, NotifyContent::Hidden, 3)[0].body, "");
        assert!(notices(&[], NotifyContent::Full, 3).is_empty());
    }

    #[test]
    fn wake_notice_pluralises_and_never_reveals_content() {
        assert!(wake_notice(1).title.starts_with("A snoozed conversation"));
        assert_eq!(
            wake_notice(3).title,
            "3 snoozed conversations are back in your inbox"
        );
        assert!(wake_notice(2).body.is_empty());
    }
}
