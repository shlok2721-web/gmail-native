//! `users.drafts`: create, update, read, delete, and locate the draft behind a thread.
//!
//! Message bodies are uploaded as `message/rfc822` (see [`super::upload`]).
//!
//! * `create` is **not** idempotent (a repeat makes a second draft), so it uses
//!   [`RetryPolicy::NoBlindRetry`].
//! * `update`, `get`, `delete` are idempotent and use the normal retrying policy.
//!
//! Sending lives in [`super::send`].

use reqwest::Method;

use super::bodies::decode_raw;
use super::client::{require_valid_id, upload_timeout, Body, GmailClient, RetryPolicy, Spec};
use super::models::{DraftList, DraftResource};
use super::upload::draft_upload;
use super::{API_BASE, UPLOAD_BASE};
use crate::errors::{AppError, Result};
use crate::models::autosave::ServerIds;

/// Fields requested back from every draft call: ids only.
const DRAFT_FIELDS: &str = "id,message(id,threadId)";
const LIST_PAGE_SIZE: &str = "100";
const MAX_LIST_PAGES: usize = 5;

fn ids_of(resource: DraftResource, fallback_thread: Option<&str>) -> ServerIds {
    ServerIds {
        draft_id: resource.id,
        thread_id: resource
            .message
            .and_then(|m| m.thread_id)
            .or_else(|| fallback_thread.map(str::to_owned)),
    }
}

impl GmailClient {
    /// `drafts.create` via upload. `thread_id` makes the draft part of an existing thread.
    pub async fn create_draft(
        &self,
        rfc822: Vec<u8>,
        thread_id: Option<&str>,
    ) -> Result<ServerIds> {
        if let Some(thread) = thread_id {
            require_valid_id(thread)?;
        }
        let size = rfc822.len();
        let (upload_type, body) = draft_upload(rfc822, thread_id);
        let query = [("uploadType", upload_type), ("fields", DRAFT_FIELDS)];
        let spec = Spec {
            method: Method::POST,
            base: UPLOAD_BASE,
            path: "/users/me/drafts",
            query: &query,
            body,
            policy: RetryPolicy::NoBlindRetry,
            timeout: Some(upload_timeout(size)),
        };
        let resource: DraftResource = self.call(&spec).await.map_err(|failure| failure.error)?;
        Ok(ids_of(resource, thread_id))
    }

    /// `drafts.update`: replaces the draft's message. Idempotent.
    pub async fn update_draft(
        &self,
        draft_id: &str,
        rfc822: Vec<u8>,
        thread_id: Option<&str>,
    ) -> Result<ServerIds> {
        require_valid_id(draft_id)?;
        if let Some(thread) = thread_id {
            require_valid_id(thread)?;
        }
        let size = rfc822.len();
        let (upload_type, body) = draft_upload(rfc822, thread_id);
        let path = format!("/users/me/drafts/{draft_id}");
        let query = [("uploadType", upload_type), ("fields", DRAFT_FIELDS)];
        let spec = Spec {
            method: Method::PUT,
            base: UPLOAD_BASE,
            path: &path,
            query: &query,
            body,
            policy: RetryPolicy::Idempotent,
            timeout: Some(upload_timeout(size)),
        };
        let resource: DraftResource = self.call(&spec).await.map_err(|failure| failure.error)?;
        Ok(ids_of(resource, thread_id))
    }

    /// `drafts.delete`. A draft that is already gone counts as deleted.
    pub async fn delete_draft(&self, draft_id: &str) -> Result<()> {
        require_valid_id(draft_id)?;
        let path = format!("/users/me/drafts/{draft_id}");
        let spec = Spec {
            method: Method::DELETE,
            base: API_BASE,
            path: &path,
            query: &[],
            body: Body::Empty,
            policy: RetryPolicy::Idempotent,
            timeout: None,
        };
        match self.call_empty(&spec).await {
            Ok(()) => Ok(()),
            Err(failure) => match failure.error {
                AppError::Api { status: 404, .. } => Ok(()),
                other => Err(other),
            },
        }
    }

    /// `drafts.get?format=raw`: the draft's ids and its RFC 822 bytes.
    pub async fn get_draft_raw(&self, draft_id: &str) -> Result<(ServerIds, Vec<u8>)> {
        require_valid_id(draft_id)?;
        let resource: DraftResource = self
            .get(
                &format!("/users/me/drafts/{draft_id}"),
                &[("format", "raw"), ("fields", "id,message(id,threadId,raw)")],
            )
            .await?;
        let raw = resource
            .message
            .as_ref()
            .and_then(|m| m.raw.as_deref())
            .ok_or(AppError::Decode)
            .and_then(decode_raw)?;
        Ok((ids_of(resource, None), raw))
    }

    /// Does the draft still exist? `drafts.send` consumes it, so after a send of unknown
    /// outcome "still exists" proves the message was *not* sent.
    pub async fn draft_exists(&self, draft_id: &str) -> Result<bool> {
        require_valid_id(draft_id)?;
        match self
            .get::<DraftResource>(&format!("/users/me/drafts/{draft_id}"), &[("fields", "id")])
            .await
        {
            Ok(_) => Ok(true),
            Err(AppError::Api { status: 404, .. }) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The Drafts mailbox lists *threads*; editing needs the draft id. This pages through
    /// `drafts.list` (newest first) for the draft whose message lives in `thread_id`.
    /// `draft_message_ids` (the thread's messages labelled DRAFT) disambiguates threads
    /// that contain several drafts.
    pub async fn find_draft_for_thread(
        &self,
        thread_id: &str,
        draft_message_ids: &[String],
    ) -> Result<Option<ServerIds>> {
        require_valid_id(thread_id)?;
        let mut page_token: Option<String> = None;
        for _ in 0..MAX_LIST_PAGES {
            let mut params: Vec<(&str, &str)> = vec![
                ("maxResults", LIST_PAGE_SIZE),
                ("fields", "drafts(id,message(id,threadId)),nextPageToken"),
            ];
            if let Some(token) = &page_token {
                params.push(("pageToken", token.as_str()));
            }
            let list: DraftList = self.get("/users/me/drafts", &params).await?;
            if let Some(found) = pick_draft(&list, thread_id, draft_message_ids) {
                return Ok(Some(found));
            }
            match list.next_page_token {
                Some(token) => page_token = Some(token),
                None => break,
            }
        }
        Ok(None)
    }
}

/// First draft of `thread_id`, preferring one whose message id is in `draft_message_ids`.
fn pick_draft(
    list: &DraftList,
    thread_id: &str,
    draft_message_ids: &[String],
) -> Option<ServerIds> {
    let in_thread = |d: &&DraftResource| {
        d.message.as_ref().and_then(|m| m.thread_id.as_deref()) == Some(thread_id)
    };
    let preferred = list.drafts.iter().filter(in_thread).find(|d| {
        d.message
            .as_ref()
            .and_then(|m| m.id.as_ref())
            .is_some_and(|id| draft_message_ids.contains(id))
    });
    let chosen = preferred.or_else(|| list.drafts.iter().find(in_thread))?;
    Some(ServerIds {
        draft_id: chosen.id.clone(),
        thread_id: Some(thread_id.to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> DraftList {
        serde_json::from_str(
            r#"{"drafts":[
              {"id":"d1","message":{"id":"m1","threadId":"tA"}},
              {"id":"d2","message":{"id":"m2","threadId":"tB"}},
              {"id":"d3","message":{"id":"m3","threadId":"tB"}}],
              "nextPageToken":"n"}"#,
        )
        .unwrap()
    }

    #[test]
    fn finds_the_draft_of_a_thread() {
        let l = list();
        assert_eq!(pick_draft(&l, "tA", &[]).unwrap().draft_id, "d1");
        assert_eq!(pick_draft(&l, "tB", &[]).unwrap().draft_id, "d2");
        assert_eq!(
            pick_draft(&l, "tB", &["m3".to_owned()]).unwrap().draft_id,
            "d3"
        );
        assert!(pick_draft(&l, "tZ", &[]).is_none());
    }

    #[test]
    fn draft_resources_parse_with_missing_fields() {
        let r: DraftResource = serde_json::from_str(r#"{"id":"d"}"#).unwrap();
        let ids = ids_of(r, Some("t"));
        assert_eq!(
            ids,
            ServerIds {
                draft_id: "d".into(),
                thread_id: Some("t".into())
            }
        );
    }
}
