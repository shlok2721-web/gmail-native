//! Sending, without ever sending twice.
//!
//! The generic client retries POSTs, which is right for label changes and wrong for mail:
//! a timeout or a 5xx can arrive *after* Gmail accepted the message, and a blind retry
//! would deliver it twice. Sending therefore has its own rules
//! ([`RetryPolicy::NoBlindRetry`], pure and tested in `client.rs`):
//!
//! * retried only when the request provably never went out (connection failed, HTTP 429);
//! * a timeout, a dropped connection or a 5xx is reported as [`SendResult::Unknown`];
//! * for an unknown outcome [`GmailClient::confirm_sent`] asks Gmail what happened
//!   before the UI is allowed to offer "send again".
//!
//! The message is sent with `drafts.send`: the compose window has already saved the final
//! content as a draft (that is also what makes undo-send possible without server support).

use std::time::Duration;

use reqwest::Method;
use serde_json::json;

use super::client::{require_valid_id, Body, GmailClient, RetryPolicy, Spec};
use super::mime::is_safe_message_id;
use super::models::{MessageList, SentResource};
use super::API_BASE;
use crate::errors::{AppError, Result};

/// Gmail finishes a request it already accepted even if the connection broke; give it a
/// moment before asking what happened.
const SETTLE_DELAY: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentMessage {
    pub message_id: Option<String>,
    pub thread_id: Option<String>,
}

#[derive(Debug)]
pub enum SendResult {
    Sent(SentMessage),
    /// Gmail refused, or the request never went out. The draft is untouched.
    NotSent(AppError),
    /// The request may or may not have been processed. Never retry blindly.
    Unknown(AppError),
}

/// What [`GmailClient::confirm_sent`] concluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirmation {
    Sent,
    NotSent,
    /// Could not be established; the user decides (after checking Sent).
    Unsure,
}

impl GmailClient {
    /// `drafts.send` for a draft that already holds the final message.
    pub async fn send_draft(&self, draft_id: &str) -> SendResult {
        if let Err(error) = require_valid_id(draft_id) {
            return SendResult::NotSent(error);
        }
        let body = json!({ "id": draft_id });
        let spec = Spec {
            method: Method::POST,
            base: API_BASE,
            path: "/users/me/drafts/send",
            query: &[("fields", "id,threadId")],
            body: Body::Json(&body),
            policy: RetryPolicy::NoBlindRetry,
            timeout: None,
        };
        match self.call::<SentResource>(&spec).await {
            Ok(sent) => SendResult::Sent(SentMessage {
                message_id: sent.id,
                thread_id: sent.thread_id,
            }),
            Err(failure) if failure.ambiguous => SendResult::Unknown(failure.error),
            Err(failure) => SendResult::NotSent(failure.error),
        }
    }

    /// Finds out what an [`SendResult::Unknown`] send did.
    ///
    /// 1. The draft still exists → Gmail never completed the send ([`Confirmation::NotSent`]);
    ///    `drafts.send` removes the draft as part of sending.
    /// 2. The draft is gone and a message with our `Message-ID` is in Sent → [`Confirmation::Sent`].
    /// 3. Anything else → [`Confirmation::Unsure`].
    pub async fn confirm_sent(&self, draft_id: &str, rfc822_id: &str) -> Confirmation {
        tokio::time::sleep(SETTLE_DELAY).await;
        match self.draft_exists(draft_id).await {
            Ok(true) => Confirmation::NotSent,
            Ok(false) => match self.sent_message_exists(rfc822_id).await {
                Ok(true) => Confirmation::Sent,
                _ => Confirmation::Unsure,
            },
            Err(_) => match self.sent_message_exists(rfc822_id).await {
                Ok(true) => Confirmation::Sent,
                _ => Confirmation::Unsure,
            },
        }
    }

    /// `messages.list?q=rfc822msgid:<id>` restricted to the SENT label.
    pub async fn sent_message_exists(&self, rfc822_id: &str) -> Result<bool> {
        if !is_safe_message_id(rfc822_id) {
            return Ok(false);
        }
        let query = format!("rfc822msgid:{rfc822_id}");
        let list: MessageList = self
            .get(
                "/users/me/messages",
                &[
                    ("q", query.as_str()),
                    ("labelIds", "SENT"),
                    ("maxResults", "1"),
                    ("fields", "messages(id)"),
                ],
            )
            .await?;
        Ok(!list.messages.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sent_resource_tolerates_missing_fields() {
        let full: SentResource = serde_json::from_str(r#"{"id":"m","threadId":"t"}"#).unwrap();
        assert_eq!(full.id.as_deref(), Some("m"));
        let empty: SentResource = serde_json::from_str("{}").unwrap();
        assert!(empty.id.is_none() && empty.thread_id.is_none());
    }
}
