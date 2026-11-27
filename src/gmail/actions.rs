//! Write operations and change detection.
//!
//! Every action is idempotent (adding a label that is present, trashing a trashed
//! thread), which is what makes the client's automatic retries safe.

use serde::de::IgnoredAny;
use serde_json::json;

use super::client::{gather_bounded, require_valid_id, BoxFuture, GmailClient};
use super::models::HistoryList;
use crate::errors::{AppError, Result};
use crate::models::action::{ActionRequest, ThreadAction};
use crate::models::label::LabelEdit;
use crate::models::thread::ThreadId;

const ACTION_CONCURRENCY: usize = 4;

/// Result of asking Gmail whether anything changed since a history cursor.
#[derive(Debug, Clone)]
pub struct HistoryCheck {
    pub changed: bool,
    /// The mailbox's current cursor, to use for the next check.
    pub history_id: Option<String>,
}

/// What happened when a snoozed conversation was due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeOutcome {
    /// Back in the inbox, unread.
    Woken,
    /// The conversation no longer exists (deleted); nothing to wake.
    Gone,
}

impl GmailClient {
    /// `threads.modify` with explicit label ids.
    pub async fn modify_thread_labels(
        &self,
        id: &ThreadId,
        add: &[&str],
        remove: &[&str],
    ) -> Result<()> {
        let id = id.as_str();
        require_valid_id(id)?;
        let body = json!({ "addLabelIds": add, "removeLabelIds": remove });
        let _: IgnoredAny = self
            .post(
                &format!("/users/me/threads/{id}/modify"),
                &[("fields", "id")],
                Some(&body),
            )
            .await?;
        Ok(())
    }

    /// `threads.modify` / `threads.trash` / `threads.untrash` for one thread.
    pub async fn apply_action(&self, id: &ThreadId, action: ThreadAction) -> Result<()> {
        match action.request() {
            ActionRequest::Modify { add, remove } => {
                self.modify_thread_labels(id, add, remove).await
            }
            ActionRequest::Trash => self.thread_verb(id, "trash").await,
            ActionRequest::Untrash => self.thread_verb(id, "untrash").await,
        }
    }

    async fn thread_verb(&self, id: &ThreadId, verb: &str) -> Result<()> {
        let id = id.as_str();
        require_valid_id(id)?;
        let _: IgnoredAny = self
            .post(
                &format!("/users/me/threads/{id}/{verb}"),
                &[("fields", "id")],
                None,
            )
            .await?;
        Ok(())
    }

    /// Runs `operation` for every thread with bounded concurrency. Returns the first
    /// error, if any; threads that succeeded stay changed.
    async fn for_each_thread<F>(&self, ids: Vec<ThreadId>, operation: F) -> Result<()>
    where
        F: Fn(GmailClient, ThreadId) -> BoxFuture<Result<()>> + Send,
    {
        let tasks: Vec<BoxFuture<Result<()>>> = ids
            .into_iter()
            .map(|id| operation(self.clone(), id))
            .collect();

        let mut first_error = None;
        for outcome in gather_bounded(ACTION_CONCURRENCY, tasks).await {
            match outcome {
                Some(Ok(())) => {}
                Some(Err(error)) => {
                    first_error.get_or_insert(error);
                }
                None => {
                    first_error.get_or_insert(AppError::Api {
                        status: 500,
                        message: "an action task failed unexpectedly".to_owned(),
                    });
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Applies one action to many threads.
    pub async fn apply_action_to_all(
        &self,
        ids: Vec<ThreadId>,
        action: ThreadAction,
    ) -> Result<()> {
        self.for_each_thread(ids, move |client, id| {
            Box::pin(async move { client.apply_action(&id, action).await })
        })
        .await
    }

    /// Adds and removes user labels on many threads ("Label as…").
    pub async fn edit_labels(&self, ids: Vec<ThreadId>, edit: LabelEdit) -> Result<()> {
        if edit.is_empty() {
            return Ok(());
        }
        self.for_each_thread(ids, move |client, id| {
            let edit = edit.clone();
            Box::pin(async move {
                let add: Vec<&str> = edit.add.iter().map(|l| l.as_str()).collect();
                let remove: Vec<&str> = edit.remove.iter().map(|l| l.as_str()).collect();
                client.modify_thread_labels(&id, &add, &remove).await
            })
        })
        .await
    }

    /// Returns a snoozed conversation to the inbox as unread, so it stands out.
    pub async fn wake_thread(&self, id: &ThreadId) -> Result<WakeOutcome> {
        match self
            .modify_thread_labels(id, &["INBOX", "UNREAD"], &[])
            .await
        {
            Ok(()) => Ok(WakeOutcome::Woken),
            Err(AppError::Api { status: 404, .. }) => Ok(WakeOutcome::Gone),
            Err(error) => Err(error),
        }
    }

    /// `history.list` used purely as a cheap "has anything changed?" probe: one
    /// result is enough to know. A 404 means the cursor expired, which also means
    /// "assume changed" (a full reload re-baselines everything).
    pub async fn history_changed(&self, start_history_id: &str) -> Result<HistoryCheck> {
        let params = [
            ("startHistoryId", start_history_id),
            ("maxResults", "1"),
            ("fields", "history(id),historyId"),
        ];
        match self.get::<HistoryList>("/users/me/history", &params).await {
            Ok(list) => Ok(HistoryCheck {
                changed: !list.history.is_empty(),
                history_id: list.history_id,
            }),
            Err(AppError::Api { status: 404, .. }) => {
                // Cursor expired: take a fresh baseline so the next poll works again.
                let history_id = self.get_profile().await.ok().and_then(|p| p.history_id);
                Ok(HistoryCheck {
                    changed: true,
                    history_id,
                })
            }
            Err(error) => Err(error),
        }
    }
}
