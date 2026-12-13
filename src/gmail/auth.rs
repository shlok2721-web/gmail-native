//! OAuth 2.0 Authorization Code flow with PKCE for an installed application.
//!
//! The consent screen opens in the user's *own browser* (never an embedded web view).
//! Google redirects to a one-shot HTTP listener on `127.0.0.1:<random port>`. The
//! `state` parameter protects against forged callbacks and the PKCE verifier never
//! leaves this process until the code exchange.

use std::fmt;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

use crate::errors::{AppError, Result};

pub const AUTH_ENDPOINT: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const TOKEN_ENDPOINT: &str = "https://oauth2.googleapis.com/token";
pub const REVOKE_ENDPOINT: &str = "https://oauth2.googleapis.com/revoke";

/// Read, compose, send and label changes, but no permanent delete. One scope covers
/// archive/star/read/trash now and (per Google's scope table) sending in Milestone 4,
/// so users should not need to consent again. Narrower scopes can be adopted later
/// if Google's verification process asks for it.
pub const GMAIL_MODIFY: &str = "https://www.googleapis.com/auth/gmail.modify";
/// Lets the app read the account's own profile picture (`userinfo` endpoint). Optional:
/// a token without it keeps working, the account just shows its initials instead of a photo.
pub const USERINFO_PROFILE: &str = "https://www.googleapis.com/auth/userinfo.profile";
pub const SCOPES: [&str; 2] = [GMAIL_MODIFY, USERINFO_PROFILE];
/// A stored token that lacks this scope (granted by an older version) must re-consent.
pub const REQUIRED_SCOPE: &str = GMAIL_MODIFY;

/// True when a space-separated `scope` string from Google includes [`REQUIRED_SCOPE`].
pub fn grants_required_scope(scope: &str) -> bool {
    scope.split_whitespace().any(|s| s == REQUIRED_SCOPE)
}

const CALLBACK_PATH: &str = "/callback";
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Clone, PartialEq, Eq)]
pub struct OAuthClient {
    pub client_id: String,
    pub client_secret: Option<String>,
}

/// The client secret must never reach a log line or a panic message.
impl fmt::Debug for OAuthClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthClient")
            .field("client", &"<redacted>")
            .finish()
    }
}

pub struct TokenSet {
    pub access_token: String,
    pub expires_at: Instant,
    pub refresh_token: Option<String>,
    pub scope: Option<String>,
}

impl fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenSet")
            .field("tokens", &"<redacted>")
            .finish()
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: u64,
    refresh_token: Option<String>,
    scope: Option<String>,
}

#[derive(Deserialize, Default)]
struct TokenError {
    #[serde(default)]
    error: String,
}

/// An authorization that has been prepared but not yet completed by the user.
pub struct PendingAuthorization {
    url: String,
    listener: TcpListener,
    redirect_uri: String,
    state: String,
    verifier: String,
    oauth: OAuthClient,
}

impl PendingAuthorization {
    /// Binds the loopback listener and builds the consent URL.
    pub async fn start(oauth: &OAuthClient) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let redirect_uri = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");

        let verifier = random_urlsafe(32);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let state = random_urlsafe(16);
        let scope = SCOPES.join(" ");

        let url = Url::parse_with_params(
            AUTH_ENDPOINT,
            [
                ("client_id", oauth.client_id.as_str()),
                ("redirect_uri", redirect_uri.as_str()),
                ("response_type", "code"),
                ("scope", scope.as_str()),
                ("code_challenge", challenge.as_str()),
                ("code_challenge_method", "S256"),
                ("state", state.as_str()),
                ("access_type", "offline"),
                ("include_granted_scopes", "true"),
                ("prompt", "consent"),
            ],
        )
        .map_err(|e| AppError::Auth(format!("could not build the authorization URL: {e}")))?;

        Ok(Self {
            url: url.into(),
            listener,
            redirect_uri,
            state,
            verifier,
            oauth: oauth.clone(),
        })
    }

    /// The consent URL to open in the user's browser.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Waits for the browser redirect (up to five minutes), then exchanges the code.
    pub async fn complete(self, http: &reqwest::Client) -> Result<TokenSet> {
        let code = tokio::time::timeout(
            CALLBACK_TIMEOUT,
            wait_for_callback(&self.listener, &self.state),
        )
        .await
        .map_err(|_| AppError::Auth("Sign-in timed out. Please try again.".to_owned()))??;

        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", self.redirect_uri.as_str()),
            ("client_id", self.oauth.client_id.as_str()),
            ("code_verifier", self.verifier.as_str()),
        ];
        if let Some(secret) = &self.oauth.client_secret {
            form.push(("client_secret", secret.as_str()));
        }
        request_tokens(http, &form).await.map_err(|e| match e {
            AppError::AuthExpired => {
                AppError::Auth("Google rejected the authorization code. Please try again.".into())
            }
            other => other,
        })
    }
}

/// Exchanges a stored refresh token for a fresh access token.
pub async fn refresh_access_token(
    http: &reqwest::Client,
    oauth: &OAuthClient,
    refresh_token: &str,
) -> Result<TokenSet> {
    let mut form = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("client_id", oauth.client_id.as_str()),
    ];
    if let Some(secret) = &oauth.client_secret {
        form.push(("client_secret", secret.as_str()));
    }
    request_tokens(http, &form).await
}

/// Best-effort revocation on sign-out. Failures are not fatal.
pub async fn revoke_token(http: &reqwest::Client, token: &str) {
    let result = http
        .post(REVOKE_ENDPOINT)
        .form(&[("token", token)])
        .send()
        .await;
    if let Err(error) = result {
        tracing::warn!(%error, "token revocation request failed");
    }
}

async fn request_tokens(http: &reqwest::Client, form: &[(&str, &str)]) -> Result<TokenSet> {
    let response = http.post(TOKEN_ENDPOINT).form(form).send().await?;
    if response.status().is_success() {
        let body: TokenResponse = response.json().await?;
        return Ok(TokenSet {
            access_token: body.access_token,
            expires_at: Instant::now() + Duration::from_secs(body.expires_in),
            refresh_token: body.refresh_token,
            scope: body.scope,
        });
    }

    // Only the machine-readable error code is used; the body is never logged.
    let body = response.text().await.unwrap_or_default();
    let error: TokenError = serde_json::from_str(&body).unwrap_or_default();
    if error.error == "invalid_grant" {
        Err(AppError::AuthExpired)
    } else {
        let code = if error.error.is_empty() {
            "unknown"
        } else {
            error.error.as_str()
        };
        Err(AppError::Auth(format!(
            "Google rejected the sign-in request ({code})."
        )))
    }
}

fn random_urlsafe(byte_len: usize) -> String {
    let mut bytes = vec![0u8; byte_len];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

// ---- loopback callback ---------------------------------------------------------------

async fn wait_for_callback(listener: &TcpListener, expected_state: &str) -> Result<String> {
    loop {
        let (mut stream, _) = listener.accept().await?;

        let head =
            match tokio::time::timeout(Duration::from_secs(10), read_request_head(&mut stream))
                .await
            {
                Ok(Ok(head)) => head,
                _ => continue,
            };
        let Some(target) = request_target(&head) else {
            respond(&mut stream, 400, "Bad request").await;
            continue;
        };
        let Ok(url) = Url::parse(&format!("http://127.0.0.1{target}")) else {
            respond(&mut stream, 400, "Bad request").await;
            continue;
        };
        if url.path() != CALLBACK_PATH {
            respond(&mut stream, 404, "Not found").await;
            continue;
        }

        let (mut code, mut state, mut error) = (None, None, None);
        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "code" => code = Some(value.into_owned()),
                "state" => state = Some(value.into_owned()),
                "error" => error = Some(value.into_owned()),
                _ => {}
            }
        }

        // A request without the right state is not ours (or is forged): ignore it.
        if state.as_deref() != Some(expected_state) {
            respond(&mut stream, 400, "Invalid sign-in state").await;
            continue;
        }
        if let Some(error) = error {
            respond(
                &mut stream,
                200,
                "Sign-in was cancelled. You can close this tab.",
            )
            .await;
            return Err(AppError::Auth(format!("Google reported: {error}")));
        }
        match code {
            Some(code) => {
                respond(
                    &mut stream,
                    200,
                    "Signed in. You can close this tab and return to Gmail Native.",
                )
                .await;
                return Ok(code);
            }
            None => respond(&mut stream, 400, "Missing authorization code").await,
        }
    }
}

async fn read_request_head(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut buffer = vec![0u8; 8192];
    let mut len = 0;
    loop {
        let read = stream.read(&mut buffer[len..]).await?;
        if read == 0 {
            break;
        }
        len += read;
        if buffer[..len].windows(4).any(|w| w == b"\r\n\r\n") || len == buffer.len() {
            break;
        }
    }
    buffer.truncate(len);
    Ok(buffer)
}

/// Request target of a `GET <target> HTTP/1.x` line.
fn request_target(head: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(head);
    let mut parts = text.lines().next()?.split_whitespace();
    (parts.next()? == "GET").then_some(())?;
    let target = parts.next()?;
    target.starts_with('/').then(|| target.to_owned())
}

async fn respond(stream: &mut TcpStream, status: u16, message: &str) {
    let reason = match status {
        200 => "OK",
        404 => "Not Found",
        _ => "Bad Request",
    };
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>Gmail Native</title>\
         <body style=\"font-family:sans-serif;max-width:32rem;margin:4rem auto;padding:0 1rem\">\
         <h2>Gmail Native</h2><p>{message}</p></body>"
    );
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_target_requires_get() {
        assert_eq!(
            request_target(b"GET /callback?code=1&state=2 HTTP/1.1\r\nHost: x\r\n\r\n").as_deref(),
            Some("/callback?code=1&state=2")
        );
        assert!(request_target(b"POST /callback HTTP/1.1\r\n\r\n").is_none());
        assert!(request_target(b"GET http://evil/ HTTP/1.1\r\n\r\n").is_none());
    }

    #[test]
    fn scope_check() {
        assert!(grants_required_scope(&format!("openid {GMAIL_MODIFY}")));
        assert!(!grants_required_scope(
            "https://www.googleapis.com/auth/gmail.readonly"
        ));
    }

    #[test]
    fn pkce_values_are_urlsafe_and_long_enough() {
        let verifier = random_urlsafe(32);
        assert!(verifier.len() >= 43);
        assert!(verifier
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    }
}
