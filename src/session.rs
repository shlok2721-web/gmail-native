//! Sign-in, session restore and sign-out: glues OAuth, the keyring and the Gmail client.
//! Everything here is async and runs off the UI thread.

use std::fmt;

use crate::errors::{AppError, Result};
use crate::gmail::auth::{grants_required_scope, OAuthClient, PendingAuthorization};
use crate::gmail::client::{build_http_client, GmailClient};
use crate::gmail::token_store;
use crate::models::account::Account;

#[derive(Clone)]
pub struct Session {
    pub account: Account,
    pub client: GmailClient,
    /// Mailbox cursor at sign-in; seeds the change-detection poll.
    pub history_id: Option<String>,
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

    Ok(Session {
        account: Account::from_email(&profile.email_address),
        history_id: profile.history_id,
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
        Ok(profile) => Ok(Session {
            account: Account::from_email(&profile.email_address),
            history_id: profile.history_id,
            client,
        }),
        Err(error @ (AppError::AuthExpired | AppError::InsufficientScope)) => {
            // Revoked, expired or under-scoped: the stored token is useless, so drop it.
            let _ = token_store::delete(email).await;
            Err(error)
        }
        Err(error) => Err(error),
    }
}

/// Removes the stored token and revokes it at Google.
pub async fn sign_out(session: Session) {
    session.client.revoke().await;
    if let Err(error) = token_store::delete(&session.account.email_address).await {
        tracing::warn!(%error, "could not delete the stored refresh token");
    }
}
