//! Wire types for the Gmail REST API (only the fields this app reads).
//! Unknown fields are ignored, so API additions never break deserialisation.

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub email_address: String,
    /// Cursor for `history.list`; a snapshot of "now" in the mailbox.
    pub history_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryList {
    #[serde(default)]
    pub history: Vec<HistoryRef>,
    pub history_id: Option<String>,
    pub next_page_token: Option<String>,
}

/// One Gmail history entry. The cheap "did anything change?" poll in
/// `actions::history_changed` only tests whether the history array is empty and ignores
/// every field; `gmail::history`'s real incremental sync reads the thread ids out of
/// each change kind (message added/removed/relabelled) to know which cached threads to
/// refresh, without caring exactly what changed about them — a refetch (`threads.get`)
/// is simpler and more robust than trying to replay the diff.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryRef {
    #[serde(default, rename = "messagesAdded")]
    pub messages_added: Vec<HistoryMessageRef>,
    #[serde(default, rename = "messagesDeleted")]
    pub messages_deleted: Vec<HistoryMessageRef>,
    #[serde(default, rename = "labelsAdded")]
    pub labels_added: Vec<HistoryMessageRef>,
    #[serde(default, rename = "labelsRemoved")]
    pub labels_removed: Vec<HistoryMessageRef>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryMessageRef {
    pub message: HistoryMessageId,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryMessageId {
    pub thread_id: String,
}

#[derive(Debug, Deserialize)]
pub struct LabelList {
    #[serde(default)]
    pub labels: Vec<LabelResource>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelResource {
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// `"system"` or `"user"`.
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub threads_unread: Option<u32>,
    pub threads_total: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadList {
    #[serde(default)]
    pub threads: Vec<ThreadRef>,
    pub next_page_token: Option<String>,
    pub result_size_estimate: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub struct ThreadRef {
    pub id: String,
    /// Gmail's version number of the thread (`threads.list` reports it per row). Two lists
    /// that show the same value for the same id describe an unchanged conversation.
    #[serde(default, rename = "historyId")]
    pub history_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MessageList {
    #[serde(default)]
    pub messages: Vec<ThreadRef>,
}

/// `users.drafts` resource (only the ids; the message itself is fetched as `raw`).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftResource {
    pub id: String,
    pub message: Option<DraftMessage>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftMessage {
    pub id: Option<String>,
    pub thread_id: Option<String>,
    pub raw: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftList {
    #[serde(default)]
    pub drafts: Vec<DraftResource>,
    pub next_page_token: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendAsList {
    #[serde(default)]
    pub send_as: Vec<SendAsResource>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendAsResource {
    pub send_as_email: String,
    pub display_name: Option<String>,
    /// HTML.
    pub signature: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub is_primary: bool,
    /// Absent for the primary address; `accepted` for verified aliases.
    pub verification_status: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ThreadResource {
    pub id: String,
    #[serde(default)]
    pub messages: Vec<MessageResource>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageResource {
    pub id: String,
    #[serde(default)]
    pub label_ids: Vec<String>,
    pub snippet: Option<String>,
    /// Milliseconds since the epoch, as a string.
    pub internal_date: Option<String>,
    /// Approximate size of the whole message in bytes.
    pub size_estimate: Option<u64>,
    pub payload: Option<MessagePart>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessagePart {
    pub mime_type: Option<String>,
    pub filename: Option<String>,
    #[serde(default)]
    pub headers: Vec<Header>,
    #[serde(default)]
    pub parts: Vec<MessagePart>,
}

#[derive(Debug, Deserialize)]
pub struct Header {
    pub name: String,
    pub value: String,
}

impl MessageResource {
    /// Case-insensitive header lookup.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.payload
            .as_ref()?
            .headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .map(|h| h.value.as_str())
    }

    /// `format=metadata` omits the part tree, so `multipart/mixed` (the container
    /// mail clients use when something is attached) is used as the signal as well.
    pub fn has_attachment(&self) -> bool {
        self.payload.as_ref().is_some_and(|payload| {
            payload
                .mime_type
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case("multipart/mixed"))
                || payload.has_named_part()
        })
    }
}

impl MessagePart {
    fn has_named_part(&self) -> bool {
        self.parts.iter().any(|part| {
            part.filename.as_deref().is_some_and(|f| !f.is_empty()) || part.has_named_part()
        })
    }
}

/// Gmail snippets are HTML-escaped (`&#39;`, `&amp;`, ...); labels must show plain text.
pub fn decode_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let decoded = tail
            .find(';')
            .filter(|end| *end <= 10)
            .and_then(|end| decode_entity(&tail[1..end]).map(|ch| (ch, end)));
        match decoded {
            Some((ch, end)) => {
                out.push(ch);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn decode_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{a0}'),
        _ => {
            let number = entity.strip_prefix('#')?;
            let code = match number.strip_prefix(|c: char| c == 'x' || c == 'X') {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_snippet_entities() {
        assert_eq!(
            decode_entities("Don&#39;t &amp; won&#x27;t &lt;b&gt;"),
            "Don't & won't <b>"
        );
        assert_eq!(decode_entities("fish & chips"), "fish & chips");
        assert_eq!(
            decode_entities("&unknown; &#xZZ; end&"),
            "&unknown; &#xZZ; end&"
        );
    }
}
