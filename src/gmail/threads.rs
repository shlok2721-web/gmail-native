//! Conversations: listing (`threads.list`) and header-level detail (`threads.get`).
//!
//! `threads.list` returns bare ids, so each page costs one `threads.get?format=metadata`
//! per row. Those run concurrently (bounded) and request only the fields the UI shows
//! via `fields=`, which keeps payloads small. Gmail's own batch endpoint is a possible
//! later optimisation.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use jiff::Timestamp;

use super::client::{gather_bounded, require_valid_id, BoxFuture, GmailClient};
use super::models::{decode_entities, MessageResource, ThreadList, ThreadResource};
use crate::errors::{AppError, Result};
use crate::models::label::{Category, LabelId, Mailbox, SystemLabel};
use crate::models::message::{parse_message_ids, Address, Conversation, MessageMeta};
use crate::models::notify::NotifyScope;
use crate::models::thread::{ThreadId, ThreadPage, ThreadSummary};

pub const PAGE_SIZE: u32 = 50;
const DETAIL_CONCURRENCY: usize = 8;

/// Only what the list and conversation header need.
const THREAD_FIELDS: &str =
    "id,messages(id,labelIds,snippet,internalDate,sizeEstimate,payload(mimeType,headers,parts(filename)))";

/// One `threads.list` answer: ids only, plus where the next page starts.
#[derive(Debug, Clone, Default)]
pub struct IdPage {
    pub ids: Vec<String>,
    /// Thread id -> Gmail's `historyId` for it (its version). Lets the caller skip
    /// conversations it already holds in exactly this state.
    pub versions: HashMap<String, String>,
    pub next_page_token: Option<String>,
    pub estimate: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct ThreadQuery {
    pub label_ids: Vec<String>,
    pub q: Option<String>,
    pub include_spam_trash: bool,
    pub page_token: Option<String>,
    pub max_results: u32,
}

impl ThreadQuery {
    /// What to ask Gmail for the current view. A search spans all mail (like gmail.com);
    /// otherwise the mailbox (plus the category tab in the inbox) selects labels.
    pub fn for_view(mailbox: &Mailbox, category: Option<Category>, search: Option<&str>) -> Self {
        let mut query = ThreadQuery {
            label_ids: Vec::new(),
            q: None,
            include_spam_trash: false,
            page_token: None,
            max_results: PAGE_SIZE,
        };

        if let Some(text) = search {
            query.q = Some(text.to_owned());
            return query;
        }

        match mailbox {
            Mailbox::System(SystemLabel::AllMail) => {}
            // Gmail has no snoozed label id; its search operator still finds them.
            Mailbox::System(SystemLabel::Snoozed) => query.q = Some("in:snoozed".to_owned()),
            Mailbox::System(label) => {
                if let Some(id) = label.gmail_id() {
                    query.label_ids.push(id.to_owned());
                }
                if matches!(label, SystemLabel::Spam | SystemLabel::Trash) {
                    query.include_spam_trash = true;
                }
                if *label == SystemLabel::Inbox {
                    if let Some(category) = category {
                        query.label_ids.push(category.gmail_id().to_owned());
                    }
                }
            }
            Mailbox::User(id) => query.label_ids.push(id.as_str().to_owned()),
        }
        query
    }
}

impl ThreadQuery {
    /// Unread inbox mail, newest first, for new-mail notifications.
    pub fn unread_inbox(scope: NotifyScope) -> Self {
        let mut label_ids = vec!["INBOX".to_owned(), "UNREAD".to_owned()];
        if scope == NotifyScope::Primary {
            label_ids.push(Category::Primary.gmail_id().to_owned());
        }
        ThreadQuery {
            label_ids,
            q: None,
            include_spam_trash: false,
            page_token: None,
            // Each conversation costs one `threads.get`, the priciest call in the app.
            max_results: 5,
        }
    }
}

impl GmailClient {
    /// Just the ids (`threads.list`, 10 units, one call) — no detail fetches — plus the token
    /// for the page after this one and Gmail's size estimate, which infinite scrolling needs
    /// to keep going. `crate::sync` controls its own batching/caching of the `threads.get`
    /// calls instead of the bounded-concurrency-8 fan-out `list_thread_page` does below.
    pub async fn list_thread_id_page(&self, query: &ThreadQuery) -> Result<IdPage> {
        let max = query.max_results.to_string();
        let mut params: Vec<(&str, &str)> = vec![
            ("maxResults", max.as_str()),
            (
                "fields",
                "threads(id,historyId),nextPageToken,resultSizeEstimate",
            ),
        ];
        for id in &query.label_ids {
            params.push(("labelIds", id.as_str()));
        }
        if let Some(q) = &query.q {
            params.push(("q", q.as_str()));
        }
        if query.include_spam_trash {
            params.push(("includeSpamTrash", "true"));
        }
        if let Some(token) = &query.page_token {
            params.push(("pageToken", token.as_str()));
        }
        let list: ThreadList = self.get("/users/me/threads", &params).await?;
        let mut ids = Vec::with_capacity(list.threads.len());
        let mut versions = HashMap::with_capacity(list.threads.len());
        for thread in list.threads {
            if let Some(version) = thread.history_id {
                versions.insert(thread.id.clone(), version);
            }
            ids.push(thread.id);
        }
        Ok(IdPage {
            ids,
            versions,
            next_page_token: list.next_page_token,
            estimate: list.result_size_estimate,
        })
    }

    /// `threads.list` followed by bounded-concurrency `threads.get` for each row.
    pub async fn list_thread_page(&self, query: &ThreadQuery, me: &str) -> Result<ThreadPage> {
        let max = query.max_results.to_string();
        let mut params: Vec<(&str, &str)> = vec![
            ("maxResults", max.as_str()),
            ("fields", "threads(id),nextPageToken,resultSizeEstimate"),
        ];
        for id in &query.label_ids {
            params.push(("labelIds", id.as_str()));
        }
        if let Some(q) = &query.q {
            params.push(("q", q.as_str()));
        }
        if query.include_spam_trash {
            params.push(("includeSpamTrash", "true"));
        }
        if let Some(token) = &query.page_token {
            params.push(("pageToken", token.as_str()));
        }

        let list: ThreadList = self.get("/users/me/threads", &params).await?;
        let ids: Vec<String> = list.threads.into_iter().map(|thread| thread.id).collect();
        let (threads, seen) = self.fetch_summaries(ids, me).await?;

        let total = list
            .result_size_estimate
            .unwrap_or(0)
            .max(threads.len() as u32);
        Ok(ThreadPage {
            threads,
            start: 0,
            total_estimate: total,
            next_page_token: list.next_page_token,
            seen,
            from_cache: false,
        })
    }

    /// Loads the given conversations (bounded concurrency) and summarises them, in order.
    /// Conversations that no longer exist are skipped. Any other failed or panicked fetch
    /// fails the batch, so callers never replace a complete cached view with partial data.
    pub async fn fetch_summaries(
        &self,
        ids: Vec<String>,
        me: &str,
    ) -> Result<(Vec<ThreadSummary>, Vec<Address>)> {
        let tasks: Vec<BoxFuture<Result<ThreadResource>>> = ids
            .into_iter()
            .map(|id| {
                let client = self.clone();
                Box::pin(async move { client.get_thread(&id).await })
                    as Pin<Box<dyn Future<Output = Result<ThreadResource>> + Send>>
            })
            .collect();

        collect_summaries(gather_bounded(DETAIL_CONCURRENCY, tasks).await, me)
    }

    /// The Snoozed view: conversations snoozed by this app (`local`: thread id and wake
    /// time) plus those snoozed in Gmail's own web UI (found with `in:snoozed`), soonest
    /// first. Gmail-side snoozes are managed by Google; only the local ones can be woken here.
    pub async fn list_snoozed_page(&self, local: &[(String, i64)], me: &str) -> Result<ThreadPage> {
        let local_ids: Vec<String> = local.iter().map(|(id, _)| id.clone()).collect();
        let local_result = if local_ids.is_empty() {
            Ok((Vec::new(), Vec::new()))
        } else {
            self.fetch_summaries(local_ids, me).await
        };
        let remote_query = ThreadQuery {
            label_ids: Vec::new(),
            q: Some("in:snoozed".to_owned()),
            include_spam_trash: false,
            page_token: None,
            max_results: PAGE_SIZE,
        };
        let remote_result = self.list_thread_page(&remote_query, me).await;

        let (mut threads, mut seen) = match local_result {
            Ok(pair) => pair,
            Err(error) => return Err(error),
        };
        for thread in &mut threads {
            let wake = local
                .iter()
                .find(|(id, _)| id == thread.id.as_str())
                .map(|(_, at)| *at);
            thread.snoozed_until = wake.and_then(|at| Timestamp::from_second(at).ok());
        }
        match remote_result {
            Ok(page) => {
                seen.extend(page.seen);
                for thread in page.threads {
                    if !threads.iter().any(|t| t.id == thread.id) {
                        threads.push(thread);
                    }
                }
            }
            // Not being able to list Google's own snoozes must not hide ours, unless the
            // problem is the session itself.
            Err(error) if error.is_signed_out() => return Err(error),
            Err(_) => {}
        }
        threads.sort_by_key(|t| {
            (
                t.snoozed_until.is_none(),
                t.snoozed_until,
                std::cmp::Reverse(t.last_message_at),
            )
        });

        let total = threads.len() as u32;
        Ok(ThreadPage {
            threads,
            start: 0,
            total_estimate: total,
            next_page_token: None,
            seen,
            from_cache: false,
        })
    }

    /// `threads.get` with `format=metadata` (headers and snippets, no bodies).
    pub async fn get_thread(&self, id: &str) -> Result<ThreadResource> {
        require_valid_id(id)?;
        self.get(
            &format!("/users/me/threads/{id}"),
            &[
                ("format", "metadata"),
                ("metadataHeaders", "From"),
                ("metadataHeaders", "To"),
                ("metadataHeaders", "Cc"),
                ("metadataHeaders", "Subject"),
                // Threading headers for replies; cheap, and they spare a raw fetch.
                ("metadataHeaders", "Message-ID"),
                ("metadataHeaders", "References"),
                ("metadataHeaders", "In-Reply-To"),
                ("metadataHeaders", "Reply-To"),
                ("fields", THREAD_FIELDS),
            ],
        )
        .await
    }

    pub async fn get_conversation(&self, id: &ThreadId, me: &str) -> Result<Conversation> {
        let resource = self.get_thread(id.as_str()).await?;
        Ok(conversation_from(&resource, me))
    }
}

fn collect_summaries(
    outcomes: Vec<Option<Result<ThreadResource>>>,
    me: &str,
) -> Result<(Vec<ThreadSummary>, Vec<Address>)> {
    let mut threads = Vec::new();
    let mut seen: Vec<Address> = Vec::new();
    let mut first_error: Option<AppError> = None;
    for outcome in outcomes {
        let Some(outcome) = outcome else {
            first_error.get_or_insert(AppError::Decode);
            continue;
        };
        match outcome {
            Ok(resource) => {
                seen.extend(addresses_in(&resource));
                if let Some(summary) = summarize(&resource, me) {
                    threads.push(summary);
                } else {
                    // A successful HTTP response with no messages is not a valid thread
                    // summary. Treat it as a failed batch rather than hiding the row.
                    first_error.get_or_insert(AppError::Decode);
                }
            }
            // Deleted between the list and the get: just skip it.
            Err(AppError::Api { status: 404, .. }) => {}
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    Ok((threads, seen))
}

fn sent_at(message: &MessageResource) -> Timestamp {
    message
        .internal_date
        .as_deref()
        .and_then(|ms| ms.parse::<i64>().ok())
        .and_then(|ms| Timestamp::from_millisecond(ms).ok())
        .unwrap_or(Timestamp::UNIX_EPOCH)
}

fn clean_snippet(message: &MessageResource) -> String {
    decode_entities(message.snippet.as_deref().unwrap_or_default())
}

fn subject_of(thread: &ThreadResource) -> String {
    thread
        .messages
        .iter()
        .find_map(|m| m.header("Subject").map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("(no subject)")
        .to_owned()
}

/// Builds the inbox row for a thread. `None` for a thread without messages.
pub fn summarize(thread: &ThreadResource, me: &str) -> Option<ThreadSummary> {
    // Gmail normally returns messages chronologically, but do not rely on array order:
    // the newest message controls both the inbox snippet and its ordering timestamp.
    let last = thread
        .messages
        .iter()
        .max_by_key(|message| sent_at(message))?;
    let last_message_at = sent_at(last);

    let mut seen: Vec<String> = Vec::new();
    let mut participants: Vec<String> = Vec::new();
    for message in &thread.messages {
        if let Some(from) = message.header("From").and_then(Address::parse) {
            let key = from.email.to_ascii_lowercase();
            if !seen.contains(&key) {
                seen.push(key);
                participants.push(from.display_name(me));
            }
        }
    }
    if participants.is_empty() {
        participants.push("(unknown sender)".to_owned());
    }

    let mut label_ids: Vec<LabelId> = Vec::new();
    for message in &thread.messages {
        for label in &message.label_ids {
            let id = LabelId::new(label.as_str());
            if !label_ids.contains(&id) {
                label_ids.push(id);
            }
        }
    }
    let has = |name: &str| {
        thread
            .messages
            .iter()
            .any(|m| m.label_ids.iter().any(|l| l == name))
    };

    Some(ThreadSummary {
        id: ThreadId::new(thread.id.as_str()),
        participants,
        // `seen` already holds each unique sender's lowercased address, built above
        // purely to de-duplicate `participants` — reused here for blacklist matching.
        sender_emails: seen,
        subject: subject_of(thread),
        snippet: clean_snippet(last),
        last_message_at,
        message_count: thread.messages.len() as u32,
        unread: has("UNREAD"),
        starred: has("STARRED"),
        has_attachment: thread.messages.iter().any(MessageResource::has_attachment),
        label_ids,
        snoozed_until: None,
    })
}

/// Every sender and recipient mentioned in a thread (for recipient completion).
fn addresses_in(thread: &ThreadResource) -> Vec<Address> {
    let mut out = Vec::new();
    for message in &thread.messages {
        out.extend(message.header("From").and_then(Address::parse));
        for name in ["To", "Cc"] {
            if let Some(value) = message.header(name) {
                out.extend(Address::parse_list(value));
            }
        }
    }
    out
}

pub fn conversation_from(thread: &ThreadResource, _me: &str) -> Conversation {
    let messages = thread
        .messages
        .iter()
        .map(|m| MessageMeta {
            id: m.id.clone(),
            from: m.header("From").and_then(Address::parse),
            to: m.header("To").map(Address::parse_list).unwrap_or_default(),
            cc: m.header("Cc").map(Address::parse_list).unwrap_or_default(),
            reply_to: m
                .header("Reply-To")
                .map(Address::parse_list)
                .unwrap_or_default(),
            subject: m
                .header("Subject")
                .map(|s| s.trim().to_owned())
                .unwrap_or_default(),
            message_id: m
                .header("Message-ID")
                .and_then(|v| parse_message_ids(v).into_iter().next()),
            references: m
                .header("References")
                .map(parse_message_ids)
                .unwrap_or_default(),
            sent_at: sent_at(m),
            snippet: clean_snippet(m),
            unread: m.label_ids.iter().any(|l| l == "UNREAD"),
            starred: m.label_ids.iter().any(|l| l == "STARRED"),
            is_draft: m.label_ids.iter().any(|l| l == "DRAFT"),
            size_estimate: m.size_estimate.unwrap_or(0),
            body: None,
        })
        .collect();
    let mut label_ids: Vec<LabelId> = Vec::new();
    for message in &thread.messages {
        for label in &message.label_ids {
            let id = LabelId::new(label.as_str());
            if !label_ids.contains(&id) {
                label_ids.push(id);
            }
        }
    }
    Conversation {
        id: ThreadId::new(thread.id.as_str()),
        subject: subject_of(thread),
        messages,
        label_ids,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"id":"t1","messages":[
      {"id":"m1","labelIds":["INBOX","UNREAD","CATEGORY_PERSONAL"],"snippet":"Hi &#39;there&#39;",
       "internalDate":"1764000000000",
       "payload":{"mimeType":"multipart/mixed","headers":[
         {"name":"From","value":"\"Alice Example\" <alice@example.com>"},
         {"name":"Subject","value":"Hello"}]}},
      {"id":"m2","labelIds":["INBOX","STARRED"],"snippet":"Reply",
       "internalDate":"1764000600000",
       "payload":{"mimeType":"text/plain","headers":[{"name":"From","value":"me@example.com"}]}}]}"#;

    #[test]
    fn a_single_failed_thread_fails_the_whole_batch_instead_of_returning_partial_rows() {
        let thread: ThreadResource = serde_json::from_str(SAMPLE).unwrap();
        let outcomes = vec![
            Some(Ok(thread)),
            Some(Err(AppError::Api {
                status: 503,
                message: "backend error".to_owned(),
            })),
        ];
        assert!(matches!(
            collect_summaries(outcomes, "me@example.com"),
            Err(AppError::Api { status: 503, .. })
        ));
    }

    #[test]
    fn deleted_threads_are_skipped_without_failing_the_batch() {
        let thread: ThreadResource = serde_json::from_str(SAMPLE).unwrap();
        let outcomes = vec![
            Some(Ok(thread)),
            Some(Err(AppError::Api {
                status: 404,
                message: "not found".to_owned(),
            })),
        ];
        let (threads, _) = collect_summaries(outcomes, "me@example.com").unwrap();
        assert_eq!(threads.len(), 1);
    }

    #[test]
    fn a_panicked_fetch_is_not_silently_dropped() {
        let outcomes: Vec<Option<Result<ThreadResource>>> = vec![None];
        assert!(matches!(
            collect_summaries(outcomes, "me@example.com"),
            Err(AppError::Decode)
        ));
    }

    #[test]
    fn an_empty_thread_response_fails_instead_of_silently_hiding_a_row() {
        let empty: ThreadResource =
            serde_json::from_str(r#"{"id":"empty","messages":[]}"#).unwrap();
        assert!(matches!(
            collect_summaries(vec![Some(Ok(empty))], "me@example.com"),
            Err(AppError::Decode)
        ));
    }

    #[test]
    fn summarises_a_thread() {
        let thread: ThreadResource = serde_json::from_str(SAMPLE).unwrap();
        let summary = summarize(&thread, "me@example.com").unwrap();
        assert_eq!(summary.participants, vec!["Alice Example", "me"]);
        assert_eq!(summary.subject, "Hello");
        assert_eq!(summary.snippet, "Reply");
        assert_eq!(summary.message_count, 2);
        assert!(summary.unread && summary.starred && summary.has_attachment);
    }

    #[test]
    fn summary_uses_the_newest_message_even_when_api_order_is_unexpected() {
        let json = r#"{"id":"t2","messages":[
          {"id":"new","snippet":"newest","internalDate":"1764000600000","payload":{"headers":[{"name":"Subject","value":"Topic"}]}},
          {"id":"old","snippet":"older","internalDate":"1764000000000","payload":{"headers":[{"name":"Subject","value":"Topic"}]}}
        ]}"#;
        let thread: ThreadResource = serde_json::from_str(json).unwrap();
        let summary = summarize(&thread, "me@example.com").unwrap();
        assert_eq!(summary.snippet, "newest");
        assert_eq!(
            summary.last_message_at,
            Timestamp::from_millisecond(1_764_000_600_000).unwrap()
        );
    }

    #[test]
    fn builds_conversation_with_decoded_snippets() {
        let thread: ThreadResource = serde_json::from_str(SAMPLE).unwrap();
        let conversation = conversation_from(&thread, "me@example.com");
        assert_eq!(conversation.messages[0].snippet, "Hi 'there'");
        assert!(conversation.messages[0].unread);
    }

    #[test]
    fn conversation_keeps_threading_headers() {
        let json = r#"{"id":"t","messages":[{"id":"m","labelIds":["DRAFT"],"sizeEstimate":1234,
          "payload":{"headers":[
            {"name":"From","value":"a@example.com"},
            {"name":"Message-ID","value":"<abc@mail.example.com>"},
            {"name":"References","value":"<r1@x.org> <abc@mail.example.com>"},
            {"name":"Reply-To","value":"List <list@example.com>"},
            {"name":"Subject","value":" Re: hi "}]}}]}"#;
        let thread: ThreadResource = serde_json::from_str(json).unwrap();
        let m = &conversation_from(&thread, "me@example.com").messages[0];
        assert_eq!(m.message_id.as_deref(), Some("abc@mail.example.com"));
        assert_eq!(m.references, ["r1@x.org", "abc@mail.example.com"]);
        assert_eq!(m.reply_to[0].email, "list@example.com");
        assert_eq!(m.subject, "Re: hi");
        assert!(m.is_draft);
        assert_eq!(m.size_estimate, 1234);
        assert_eq!(addresses_in(&thread).len(), 1);
    }

    #[test]
    fn notification_query_matches_the_scope() {
        let primary = ThreadQuery::unread_inbox(NotifyScope::Primary);
        assert_eq!(
            primary.label_ids,
            vec!["INBOX", "UNREAD", "CATEGORY_PERSONAL"]
        );
        let all = ThreadQuery::unread_inbox(NotifyScope::Inbox);
        assert_eq!(all.label_ids, vec!["INBOX", "UNREAD"]);
        assert!(all.max_results <= 5);
    }

    #[test]
    fn query_follows_the_view() {
        let inbox = Mailbox::System(SystemLabel::Inbox);
        let q = ThreadQuery::for_view(&inbox, Some(Category::Social), None);
        assert_eq!(q.label_ids, vec!["INBOX", "CATEGORY_SOCIAL"]);

        let q = ThreadQuery::for_view(&inbox, Some(Category::Primary), Some("from:bob"));
        assert!(q.label_ids.is_empty());
        assert_eq!(q.q.as_deref(), Some("from:bob"));

        let trash = Mailbox::System(SystemLabel::Trash);
        assert!(ThreadQuery::for_view(&trash, None, None).include_spam_trash);

        let snoozed = Mailbox::System(SystemLabel::Snoozed);
        assert_eq!(
            ThreadQuery::for_view(&snoozed, None, None).q.as_deref(),
            Some("in:snoozed")
        );
    }
}
