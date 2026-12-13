//! Labels: the sidebar's mailbox list and unread counts.

use std::collections::HashMap;

use reqwest::Method;
use serde::de::IgnoredAny;
use serde_json::json;

use super::client::{
    gather_bounded, require_valid_id, Body, BoxFuture, GmailClient, RetryPolicy, Spec,
};
use super::models::{LabelList, LabelResource, Profile};
use super::API_BASE;
use crate::errors::{AppError, Result};
use crate::models::label::{Label, LabelId, LabelKind, LabelsSnapshot, SystemLabel};

/// Counting every label of a huge account would burn quota for little value.
const MAX_USER_LABELS: usize = 100;
const COUNT_CONCURRENCY: usize = 6;

impl GmailClient {
    /// `users.getProfile`
    pub async fn get_profile(&self) -> Result<Profile> {
        self.get("/users/me/profile", &[("fields", "emailAddress,historyId")])
            .await
    }

    /// `users.labels.list` (ids and names only; counts need `labels.get`).
    pub async fn list_labels(&self) -> Result<Vec<LabelResource>> {
        let list: LabelList = self
            .get("/users/me/labels", &[("fields", "labels(id,name,type)")])
            .await?;
        Ok(list.labels)
    }

    /// `users.labels.create`. Not retried blindly: a second attempt would answer "already exists".
    pub async fn create_label(&self, name: &str) -> Result<LabelResource> {
        let body = json!({
            "name": name,
            "labelListVisibility": "labelShow",
            "messageListVisibility": "show",
        });
        let spec = Spec {
            method: Method::POST,
            base: API_BASE,
            path: "/users/me/labels",
            query: &[("fields", "id,name,type")],
            body: Body::Json(&body),
            policy: RetryPolicy::NoBlindRetry,
            timeout: None,
        };
        self.call(&spec).await.map_err(|failure| failure.error)
    }

    /// `users.labels.patch` (rename).
    pub async fn rename_label(&self, id: &str, name: &str) -> Result<()> {
        require_valid_id(id)?;
        let body = json!({ "name": name });
        let path = format!("/users/me/labels/{id}");
        let spec = Spec {
            method: Method::PATCH,
            base: API_BASE,
            path: &path,
            query: &[("fields", "id")],
            body: Body::Json(&body),
            policy: RetryPolicy::Idempotent,
            timeout: None,
        };
        let _: IgnoredAny = self.call(&spec).await.map_err(|failure| failure.error)?;
        Ok(())
    }

    /// `users.labels.delete`. Conversations keep existing; they just lose the label.
    /// A label that is already gone counts as deleted.
    pub async fn delete_label(&self, id: &str) -> Result<()> {
        require_valid_id(id)?;
        let path = format!("/users/me/labels/{id}");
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

    /// `users.labels.get`
    pub async fn get_label(&self, id: &str) -> Result<LabelResource> {
        require_valid_id(id)?;
        self.get(
            &format!("/users/me/labels/{id}"),
            &[("fields", "id,name,type,threadsUnread,threadsTotal")],
        )
        .await
    }
}

/// Loads user labels plus the counts Gmail shows: unread threads for the inbox and
/// user labels, total threads for Drafts.
pub async fn load_snapshot(client: &GmailClient) -> Result<LabelsSnapshot> {
    let all = client.list_labels().await?;

    let mut user: Vec<&LabelResource> = all
        .iter()
        .filter(|l| l.kind.as_deref() == Some("user"))
        .collect();
    user.sort_by_key(|l| l.name.to_lowercase());
    user.truncate(MAX_USER_LABELS);

    let mut wanted: Vec<String> = vec!["INBOX".to_owned(), "DRAFT".to_owned()];
    wanted.extend(user.iter().map(|l| l.id.clone()));

    let tasks: Vec<BoxFuture<Result<LabelResource>>> = wanted
        .into_iter()
        .map(|id| {
            let client = client.clone();
            Box::pin(async move { client.get_label(&id).await }) as BoxFuture<Result<LabelResource>>
        })
        .collect();

    let details: HashMap<String, LabelResource> = gather_bounded(COUNT_CONCURRENCY, tasks)
        .await
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|label| (label.id.clone(), label))
        .collect();

    let mut counts = Vec::new();
    if let Some(inbox) = details.get("INBOX") {
        counts.push((SystemLabel::Inbox, inbox.threads_unread.unwrap_or(0)));
    }
    if let Some(drafts) = details.get("DRAFT") {
        counts.push((SystemLabel::Drafts, drafts.threads_total.unwrap_or(0)));
    }

    let user = user
        .into_iter()
        .map(|label| Label {
            id: LabelId::new(label.id.clone()),
            name: label.name.clone(),
            kind: LabelKind::User,
            threads_unread: details
                .get(&label.id)
                .and_then(|d| d.threads_unread)
                .unwrap_or(0),
        })
        .collect();

    Ok(LabelsSnapshot { counts, user })
}
