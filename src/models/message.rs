//! Message-level metadata and RFC 5322 address handling.

use chrono::{DateTime, Utc};

use super::body::MessageBody;
use super::label::LabelId;
use super::thread::ThreadId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub name: Option<String>,
    pub email: String,
}

impl Address {
    /// Parses one `Name <addr>`, `"Name" <addr>` or bare `addr` value.
    pub fn parse(raw: &str) -> Option<Address> {
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        if let (Some(start), Some(end)) = (raw.rfind('<'), raw.rfind('>')) {
            if start < end {
                let email = raw[start + 1..end].trim();
                if email.is_empty() {
                    return None;
                }
                let name = raw[..start].trim().trim_matches('"').trim();
                return Some(Address {
                    name: (!name.is_empty()).then(|| name.to_owned()),
                    email: email.to_owned(),
                });
            }
        }
        Some(Address {
            name: None,
            email: raw.to_owned(),
        })
    }

    /// Parses a header such as `To`, splitting on commas outside quotes and `<>`.
    pub fn parse_list(raw: &str) -> Vec<Address> {
        let mut parts = Vec::new();
        let mut current = String::new();
        let (mut in_quotes, mut in_angle) = (false, false);
        for ch in raw.chars() {
            match ch {
                '"' => {
                    in_quotes = !in_quotes;
                    current.push(ch);
                }
                '<' if !in_quotes => {
                    in_angle = true;
                    current.push(ch);
                }
                '>' if !in_quotes => {
                    in_angle = false;
                    current.push(ch);
                }
                ',' if !in_quotes && !in_angle => parts.push(std::mem::take(&mut current)),
                _ => current.push(ch),
            }
        }
        parts.push(current);
        parts.iter().filter_map(|p| Address::parse(p)).collect()
    }

    /// Gmail-style short name: "me" for the account owner, else the name, else the local part.
    pub fn display_name(&self, me: &str) -> String {
        if self.email.eq_ignore_ascii_case(me) {
            return "me".to_owned();
        }
        match &self.name {
            Some(name) if !name.is_empty() => name.clone(),
            _ => self
                .email
                .split('@')
                .next()
                .unwrap_or(&self.email)
                .to_owned(),
        }
    }
}

/// Extracts RFC 5322 message ids (`<a@b>`) from a `Message-ID`, `In-Reply-To` or
/// `References` value, without the angle brackets. Tolerates bare ids separated by spaces.
pub fn parse_message_ids(value: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find('<') {
        let Some(len) = rest[start + 1..].find('>') else {
            break;
        };
        let id = rest[start + 1..start + 1 + len].trim();
        if !id.is_empty() && !id.contains(char::is_whitespace) {
            ids.push(id.to_owned());
        }
        rest = &rest[start + 2 + len..];
    }
    if ids.is_empty() {
        ids.extend(
            value
                .split_whitespace()
                .filter(|part| part.contains('@'))
                .map(str::to_owned),
        );
    }
    ids
}

/// Header-level view of one message, plus its plain-text body once that has been fetched.
#[derive(Debug, Clone)]
pub struct MessageMeta {
    pub id: String,
    pub from: Option<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub subject: String,
    /// `Message-ID` header without angle brackets.
    pub message_id: Option<String>,
    pub references: Vec<String>,
    pub sent_at: DateTime<Utc>,
    pub snippet: String,
    pub unread: bool,
    pub starred: bool,
    pub is_draft: bool,
    /// Gmail's `sizeEstimate` in bytes; very large messages are not downloaded just to preview.
    pub size_estimate: u64,
    pub body: Option<MessageBody>,
}

#[derive(Debug, Clone)]
pub struct Conversation {
    pub id: ThreadId,
    pub subject: String,
    pub messages: Vec<MessageMeta>,
    /// Union of the labels of all messages (what "Label as" starts from).
    pub label_ids: Vec<LabelId>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_single_addresses() {
        let a = Address::parse("\"Doe, John\" <j@x.com>").unwrap();
        assert_eq!(a.name.as_deref(), Some("Doe, John"));
        assert_eq!(a.email, "j@x.com");
        assert_eq!(Address::parse("a@b.com").unwrap().name, None);
        assert!(Address::parse("   ").is_none());
    }

    #[test]
    fn splits_lists_outside_quotes() {
        let list = Address::parse_list("\"Doe, John\" <j@x.com>, Bob <b@y.org>, c@z.net");
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].email, "j@x.com");
        assert_eq!(list[1].name.as_deref(), Some("Bob"));
        assert_eq!(list[2].email, "c@z.net");
    }

    #[test]
    fn message_ids_lose_their_brackets() {
        assert_eq!(parse_message_ids("<a@x.org>"), ["a@x.org"]);
        assert_eq!(
            parse_message_ids(" <a@x.org>\r\n <b.c@y.net> junk <d@z.io>"),
            ["a@x.org", "b.c@y.net", "d@z.io"]
        );
        assert_eq!(parse_message_ids("a@x.org b@y.net"), ["a@x.org", "b@y.net"]);
        assert!(parse_message_ids("").is_empty());
        assert!(parse_message_ids("<unterminated").is_empty());
    }

    #[test]
    fn display_names() {
        let me = "me@example.com";
        assert_eq!(
            Address::parse("ME@example.com").unwrap().display_name(me),
            "me"
        );
        assert_eq!(
            Address::parse("Bob <b@y.org>").unwrap().display_name(me),
            "Bob"
        );
        assert_eq!(
            Address::parse("carol@y.org").unwrap().display_name(me),
            "carol"
        );
    }
}
