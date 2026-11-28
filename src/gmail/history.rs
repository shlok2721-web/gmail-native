//! Incremental sync: `users.history.list`, turned into "which threads need refetching"
//! rather than a replayed diff. Gmail's history entries say *that* a message gained or
//! lost a label, or arrived, or was permanently deleted — but reconstructing a thread's
//! new state from that stream correctly (counts, snippets, the newest `labelIds` after
//! several interleaved changes) is exactly what `threads.get` already does for us. So
//! this module answers one question — "which thread ids were touched since
//! `start_history_id`?" — and leaves re-fetching and caching them to `crate::sync`.
//!
//! `history.list` itself is cheap (2 units/page, see `quota::quota_cost`); the refetches
//! it triggers are the real cost, which is why callers should expect a handful of
//! `threads.get` calls per sync, not one per history entry.

use std::collections::BTreeSet;

use super::client::{require_valid_id, GmailClient};
use super::models::HistoryList;
use crate::errors::{AppError, Result};

/// A bound on how many `history.list` pages one sync follows before giving up and
/// asking for a full resync instead — a mailbox that has had thousands of changes since
/// the last successful sync (a long time offline) is cheaper and safer to resync in full
/// than to keep paging through.
const MAX_HISTORY_PAGES: u32 = 10;

// Keep the pagination bound within a safe range at compile time. A runtime test of
// compile-time constants is redundant and triggers Clippy's `assertions_on_constants`.
const _: () = {
    assert!(MAX_HISTORY_PAGES >= 1);
    assert!(MAX_HISTORY_PAGES <= 50);
};

#[derive(Debug, Clone, Default)]
pub struct HistorySync {
    /// Thread ids touched by any change kind, in no particular order, de-duplicated.
    pub touched_thread_ids: Vec<String>,
    /// The mailbox's cursor after this sync; persist it (`db::cache::set_sync_value`)
    /// and pass it as `start_history_id` next time.
    pub new_history_id: Option<String>,
    /// `start_history_id` had already expired (Gmail keeps only ~1 week of history) or
    /// paging hit [`MAX_HISTORY_PAGES`]: the caller must fall back to a full resync
    /// (list + refetch everything in every view that matters) and take a fresh baseline
    /// `historyId` from `get_profile`.
    pub need_full_resync: bool,
}

impl GmailClient {
    /// Pages through `history.list` from `start_history_id`, collecting every thread id
    /// any change touched. A 404 (expired cursor) is reported as `need_full_resync`,
    /// not an error — it is the documented, expected way this call eventually fails.
    pub async fn sync_since(&self, start_history_id: &str) -> Result<HistorySync> {
        require_valid_id(start_history_id)?;
        let mut touched: BTreeSet<String> = BTreeSet::new();
        let mut page_token: Option<String> = None;
        let mut latest_history_id: Option<String> = None;

        for _ in 0..MAX_HISTORY_PAGES {
            let mut params: Vec<(&str, &str)> = vec![
                ("startHistoryId", start_history_id),
                (
                    "fields",
                    "history(messagesAdded,messagesDeleted,labelsAdded,labelsRemoved),\
                     historyId,nextPageToken",
                ),
            ];
            if let Some(token) = &page_token {
                params.push(("pageToken", token.as_str()));
            }
            let page = match self.get::<HistoryList>("/users/me/history", &params).await {
                Ok(page) => page,
                Err(AppError::Api { status: 404, .. }) => {
                    return Ok(HistorySync {
                        touched_thread_ids: Vec::new(),
                        new_history_id: None,
                        need_full_resync: true,
                    });
                }
                Err(error) => return Err(error),
            };
            if page.history_id.is_some() {
                latest_history_id = page.history_id;
            }
            for entry in &page.history {
                for reference in entry
                    .messages_added
                    .iter()
                    .chain(&entry.messages_deleted)
                    .chain(&entry.labels_added)
                    .chain(&entry.labels_removed)
                {
                    touched.insert(reference.message.thread_id.clone());
                }
            }
            match page.next_page_token {
                Some(token) => page_token = Some(token),
                None => {
                    return Ok(HistorySync {
                        touched_thread_ids: touched.into_iter().collect(),
                        new_history_id: latest_history_id,
                        need_full_resync: false,
                    })
                }
            }
        }

        // Too many pages: treat like an expired cursor rather than keep spending quota
        // chasing a mailbox that changed faster than we synced it.
        Ok(HistorySync {
            touched_thread_ids: Vec::new(),
            new_history_id: None,
            need_full_resync: true,
        })
    }
}

