//! Sign-in, session restore and sign-out: glues OAuth, the keyring and the Gmail client.
//! Everything here is async and runs off the UI thread.

use std::fmt;

use crate::config::Config;
use crate::db::{self, key as db_key, CacheDb};
use crate::errors::{AppError, Result};
use crate::gmail::auth::{grants_required_scope, OAuthClient, PendingAuthorization};
use crate::gmail::client::{build_http_client, GmailClient};
use crate::gmail::token_store;
use crate::models::account::Account;
use crate::sync;

#[derive(Clone)]
pub struct Session {
    pub account: Account,
    pub client: GmailClient,
    /// The local SQLCipher-encrypted cache for this account (see `crate::db`,
    /// `crate::sync`). Opened once here so every view shares one connection pool.
    pub db: CacheDb,
    /// Mailbox cursor at sign-in; seeds the change-detection poll and incremental sync
    /// (`crate::sync::apply_incremental_sync`) alike. The cache also persists its own
    /// copy (`db::cache::HISTORY_ID_KEY`) so a restart resumes incrementally instead of
    /// re-baselining; this field is only the value from *this* sign-in/restore.
    pub history_id: Option<String>,
}

/// Opens (or creates) the account's cache database: generates/loads its random key from
/// the keyring, then opens the SQLCipher file at its per-account path.
async fn open_cache_db(email: &str) -> Result<CacheDb> {
    let key = db_key::load_or_create(email).await?;
    CacheDb::open(Config::cache_db_path(email), key).await
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("account", &self.account.email_address)
            .finish()
    }
}

/// Full interactive sign-in. `open_url` is handed the consent URL and must open it in
/// the user's browser (the UI layer does that; this module stays GTK-free).
pub async fn sign_in(oauth: OAuthClient, open_url: impl FnOnce(&str) + Send) -> Result<Session> {
    let http = build_http_client()?;

    let pending = PendingAuthorization::start(&oauth).await?;
    open_url(pending.url());
    let tokens = pending.complete(&http).await?;

    // Google's granular consent lets users untick scopes: verify what was granted.
    if let Some(scope) = &tokens.scope {
        if !grants_required_scope(scope) {
            return Err(AppError::Auth(
                "Gmail access was not granted, so there is nothing to show. Please sign in again \
                 and allow access to your email."
                    .to_owned(),
            ));
        }
    }
    let refresh_token = tokens.refresh_token.clone().ok_or_else(|| {
        AppError::Auth("Google did not return a refresh token. Please try again.".to_owned())
    })?;

    let client = GmailClient::new(http, oauth, refresh_token.clone(), Some(tokens));
    let profile = client.get_profile().await?;
    token_store::save(&profile.email_address, &refresh_token).await?;
    let db = open_cache_db(&profile.email_address).await?;
    let history_id = sync::stored_history_id(&db)
        .await
        .or_else(|| profile.history_id.clone());
    if history_id == profile.history_id {
        sync::persist_history_id(&db, profile.history_id.as_deref()).await;
    }

    Ok(Session {
        account: Account::from_email(&profile.email_address),
        history_id,
        db,
        client,
    })
}

/// Silent start-up path: reuse the refresh token stored in the keyring.
pub async fn restore(oauth: OAuthClient, email: &str) -> Result<Session> {
    let refresh_token = token_store::load(email)
        .await?
        .ok_or(AppError::NotSignedIn)?;
    let client = GmailClient::new(build_http_client()?, oauth, refresh_token, None);

    match client.get_profile().await {
        Ok(profile) => {
            let db = open_cache_db(&profile.email_address).await?;
            let history_id = sync::stored_history_id(&db)
                .await
                .or_else(|| profile.history_id.clone());
            if history_id == profile.history_id {
                sync::persist_history_id(&db, profile.history_id.as_deref()).await;
            }
            Ok(Session {
                account: Account::from_email(&profile.email_address),
                history_id,
                db,
                client,
            })
        }
        Err(error @ (AppError::AuthExpired | AppError::InsufficientScope)) => {
            // Revoked, expired or under-scoped: drop both the credential and its cache key.
            let _ = token_store::delete(email).await;
            wipe_cache_for_account(email).await;
            Err(error)
        }
        Err(error) => Err(error),
    }
}

/// Removes the account's key before its encrypted cache file. If the file deletion is
/// interrupted, the remaining bytes are ciphertext with no key stored in Secret Service.
async fn wipe_cache_for_account(email: &str) {
    if let Err(error) = db_key::delete(email).await {
        tracing::warn!(%error, "could not delete the stored cache key");
    }
    db::delete_for_account(Config::cache_db_path(email));
}

/// Deletes this account's local cache. Drop this session's connection before removing the
/// files; another in-flight Session clone may still hold the same connection open.
pub async fn wipe_cache(session: Session) {
    let email = session.account.email_address.clone();
    drop(session.db);
    wipe_cache_for_account(&email).await;
}

/// Revokes the refresh token and removes both credentials and cached mail.
pub async fn sign_out(session: Session) {
    session.client.revoke().await;
    let email = session.account.email_address.clone();
    if let Err(error) = token_store::delete(&email).await {
        tracing::warn!(%error, "could not delete the stored refresh token");
    }
    wipe_cache(session).await;
}
