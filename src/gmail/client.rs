//! Authenticated, retrying HTTP access to the Gmail REST API.
//!
//! * Access tokens are cached in memory only and refreshed shortly before expiry.
//! * 429 / 5xx / rate-limit 403 / transient network errors are retried with
//!   exponential backoff (honouring `Retry-After`); a 401 forces one token refresh.
//!   That is the [`RetryPolicy::Idempotent`] policy, safe for reads and label changes.
//! * Requests that must not happen twice (sending mail, creating a draft) use
//!   [`RetryPolicy::NoBlindRetry`]: they are retried only when the request provably never
//!   reached Gmail, and an outcome nobody can know is reported as *ambiguous* instead of
//!   being guessed (see [`classify`]).
//! * Bulk fan-out (many `get` calls) goes through [`gather_bounded`] so the app stays
//!   well inside Gmail's per-user rate limits.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use rand::Rng;
use reqwest::header::CONTENT_TYPE;
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinSet;

use super::auth::{self, OAuthClient, TokenSet};
use super::quota::{quota_cost, QuotaLimiter};
use super::API_BASE;
use crate::errors::{AppError, Result};

const MAX_ATTEMPTS: u32 = 4;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

pub fn build_http_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("gmail-native/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

struct CachedToken {
    value: String,
    expires_at: Instant,
}

struct TokenManager {
    http: reqwest::Client,
    oauth: OAuthClient,
    refresh_token: String,
    cached: Mutex<Option<CachedToken>>,
}

impl TokenManager {
    async fn access_token(&self) -> Result<String> {
        // Holding the lock across the refresh serialises concurrent refreshes.
        let mut cached = self.cached.lock().await;
        if let Some(token) = cached.as_ref() {
            if token.expires_at > Instant::now() + Duration::from_secs(60) {
                return Ok(token.value.clone());
            }
        }
        let fresh =
            auth::refresh_access_token(&self.http, &self.oauth, &self.refresh_token).await?;
        // A token granted by an older version (read-only) must go through consent again.
        if let Some(scope) = &fresh.scope {
            if !auth::grants_required_scope(scope) {
                return Err(AppError::InsufficientScope);
            }
        }
        *cached = Some(CachedToken {
            value: fresh.access_token.clone(),
            expires_at: fresh.expires_at,
        });
        Ok(fresh.access_token)
    }

    async fn invalidate(&self) {
        *self.cached.lock().await = None;
    }
}

struct Inner {
    http: reqwest::Client,
    tokens: TokenManager,
    /// Paces requests to Gmail's per-user quota (see `gmail::quota`).
    quota: QuotaLimiter,
}

#[derive(Clone)]
pub struct GmailClient {
    inner: Arc<Inner>,
}

impl fmt::Debug for GmailClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GmailClient")
    }
}

#[derive(Deserialize)]
struct ApiErrorEnvelope {
    error: ApiErrorBody,
}

#[derive(Deserialize)]
struct ApiErrorBody {
    #[serde(default)]
    message: String,
    #[serde(default)]
    errors: Vec<ApiErrorDetail>,
}

#[derive(Deserialize)]
struct ApiErrorDetail {
    #[serde(default)]
    reason: String,
}

impl GmailClient {
    pub fn new(
        http: reqwest::Client,
        oauth: OAuthClient,
        refresh_token: String,
        initial: Option<TokenSet>,
    ) -> Self {
        let cached = initial.map(|t| CachedToken {
            value: t.access_token,
            expires_at: t.expires_at,
        });
        Self {
            inner: Arc::new(Inner {
                quota: QuotaLimiter::new(),
                http: http.clone(),
                tokens: TokenManager {
                    http,
                    oauth,
                    refresh_token,
                    cached: Mutex::new(cached),
                },
            }),
        }
    }

    /// The shared HTTPS-only client, for the few downloads that are not Gmail API calls
    /// (profile pictures, see `gmail::profile`).
    pub(super) fn http(&self) -> &reqwest::Client {
        &self.inner.http
    }

    /// Revokes the refresh token at Google (best effort).
    pub async fn revoke(&self) {
        auth::revoke_token(&self.inner.http, &self.inner.tokens.refresh_token).await;
    }

    /// `GET {API_BASE}{path}` with query parameters (keys may repeat).
    pub async fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<T> {
        self.json_request(Method::GET, path, query, Body::Empty)
            .await
    }

    /// `POST {API_BASE}{path}` with an optional JSON body. Only use for idempotent
    /// calls (label changes, trash): the retry loop may send the request twice.
    /// Anything that must not happen twice goes through [`GmailClient::call`] with
    /// [`RetryPolicy::NoBlindRetry`].
    pub async fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&serde_json::Value>,
    ) -> Result<T> {
        let body = body.map_or(Body::Empty, Body::Json);
        self.json_request(Method::POST, path, query, body).await
    }

    async fn json_request<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Body<'_>,
    ) -> Result<T> {
        let spec = Spec {
            method,
            base: API_BASE,
            path,
            query,
            body,
            policy: RetryPolicy::Idempotent,
            timeout: None,
        };
        self.call(&spec).await.map_err(|failure| failure.error)
    }

    /// Runs `spec` and decodes the JSON response. The error says whether the request may
    /// nevertheless have been processed by Gmail.
    pub(super) async fn call<T: DeserializeOwned>(
        &self,
        spec: &Spec<'_>,
    ) -> std::result::Result<T, RequestFailure> {
        let bytes = self.execute(spec).await?;
        serde_json::from_slice(&bytes).map_err(|_| RequestFailure {
            error: AppError::Decode,
            // The server answered "success" but we cannot read what it did.
            ambiguous: spec.policy == RetryPolicy::NoBlindRetry,
        })
    }

    /// Like [`GmailClient::call`] for responses without a body (`DELETE` answers 204).
    pub(super) async fn call_empty(
        &self,
        spec: &Spec<'_>,
    ) -> std::result::Result<(), RequestFailure> {
        self.execute(spec).await.map(|_| ())
    }

    /// The request loop. Returns the body of the first successful response.
    pub(super) async fn execute(
        &self,
        spec: &Spec<'_>,
    ) -> std::result::Result<Bytes, RequestFailure> {
        let url = format!("{}{}", spec.base, spec.path);
        let cost = quota_cost(&spec.method, spec.path, spec.query);
        let mut attempt = 0;
        let mut refreshed = false;

        loop {
            attempt += 1;
            // Every attempt spends quota at Google, retries included.
            self.inner.quota.acquire(cost).await;
            let token = self
                .inner
                .tokens
                .access_token()
                .await
                .map_err(RequestFailure::rejected)?;
            let mut builder = self
                .inner
                .http
                .request(spec.method.clone(), &url)
                .bearer_auth(&token)
                .query(spec.query);
            match &spec.body {
                Body::Empty => {}
                Body::Json(value) => builder = builder.json(value),
                Body::Raw { content_type, data } => {
                    builder = builder
                        .header(CONTENT_TYPE, content_type.as_str())
                        .body(data.clone());
                }
            }
            if let Some(timeout) = spec.timeout {
                builder = builder.timeout(timeout);
            }

            let response = match builder.send().await {
                Ok(response) => response,
                Err(error) => {
                    let failure = if error.is_connect() {
                        Failure::Connect
                    } else if error.is_timeout() {
                        Failure::Timeout
                    } else {
                        Failure::Transport
                    };
                    match classify(spec.policy, &failure) {
                        Disposition::Retry { .. } if attempt < MAX_ATTEMPTS => {
                            tokio::time::sleep(backoff(attempt, None)).await;
                            continue;
                        }
                        Disposition::Ambiguous => {
                            return Err(RequestFailure::ambiguous(error.into()))
                        }
                        // Includes "retries used up": a connect failure never delivered anything.
                        Disposition::Retry { .. } | Disposition::Reject => {
                            return Err(RequestFailure::rejected(error.into()))
                        }
                    }
                }
            };

            let status = response.status();
            if status.is_success() {
                match response.bytes().await {
                    Ok(bytes) => return Ok(bytes),
                    Err(_) if spec.policy == RetryPolicy::Idempotent && attempt < MAX_ATTEMPTS => {
                        // A GET can be repeated safely when the response body is truncated
                        // after a successful status line.
                        tokio::time::sleep(backoff(attempt, None)).await;
                        continue;
                    }
                    Err(error) => {
                        return Err(if spec.policy == RetryPolicy::NoBlindRetry {
                            RequestFailure::ambiguous(error.into())
                        } else {
                            RequestFailure::rejected(error.into())
                        });
                    }
                }
            }

            if status == StatusCode::UNAUTHORIZED {
                // Gmail refused before doing anything, so a retry is safe for every policy.
                if !refreshed {
                    refreshed = true;
                    self.inner.tokens.invalidate().await;
                    continue;
                }
                return Err(RequestFailure::rejected(AppError::AuthExpired));
            }

            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok());
            let body_text = response.text().await.unwrap_or_default();

            let failure = Failure::Status {
                code: status.as_u16(),
                rate_limited: is_google_rate_limit_error(status, &body_text),
                retry_after,
            };
            match classify(spec.policy, &failure) {
                Disposition::Retry { after } if attempt < MAX_ATTEMPTS => {
                    tokio::time::sleep(backoff(attempt, after)).await;
                }
                Disposition::Ambiguous => {
                    return Err(RequestFailure::ambiguous(api_error(status, &body_text)))
                }
                Disposition::Retry { .. } | Disposition::Reject => {
                    return Err(RequestFailure::rejected(api_error(status, &body_text)))
                }
            }
        }
    }
}

fn is_google_rate_limit_error(status: StatusCode, body_text: &str) -> bool {
    if status != StatusCode::FORBIDDEN {
        return false;
    }
    serde_json::from_str::<ApiErrorEnvelope>(body_text)
        .ok()
        .is_some_and(|envelope| {
            envelope.error.errors.iter().any(|detail| {
                matches!(
                    detail.reason.as_str(),
                    "rateLimitExceeded" | "userRateLimitExceeded"
                )
            })
        })
}

fn api_error(status: StatusCode, body_text: &str) -> AppError {
    let message = serde_json::from_str::<ApiErrorEnvelope>(body_text)
        .ok()
        .and_then(|envelope| {
            let message = envelope.error.message.trim().to_owned();
            if !message.is_empty() {
                return Some(message);
            }
            envelope
                .error
                .errors
                .into_iter()
                .find(|detail| !detail.reason.trim().is_empty())
                .map(|detail| format!("Google API error: {}", detail.reason))
        })
        .unwrap_or_else(|| "unexpected response".to_owned());
    AppError::Api {
        status: status.as_u16(),
        message,
    }
}

// ---- request description and retry policy ------------------------------------------------

/// How a failed request may be retried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryPolicy {
    /// Repeating the request is harmless (reads, label changes, `drafts.update`).
    Idempotent,
    /// Repeating could do the thing twice (`messages.send`, `drafts.send`, `drafts.create`).
    NoBlindRetry,
}

pub enum Body<'a> {
    Empty,
    Json(&'a serde_json::Value),
    /// Raw bytes with their own content type (media and multipart uploads). `Bytes` is
    /// reference-counted, so retries never copy a 25 MB attachment.
    Raw {
        content_type: String,
        data: Bytes,
    },
}

pub(super) struct Spec<'a> {
    pub method: Method,
    /// `API_BASE` or `UPLOAD_BASE`; both live on `gmail.googleapis.com`.
    pub base: &'static str,
    pub path: &'a str,
    pub query: &'a [(&'a str, &'a str)],
    pub body: Body<'a>,
    pub policy: RetryPolicy,
    /// Overrides the client-wide timeout (large uploads need longer).
    pub timeout: Option<Duration>,
}

/// A failed request. `ambiguous` is only ever set for [`RetryPolicy::NoBlindRetry`]
/// requests whose effect on the server cannot be known.
#[derive(Debug)]
pub struct RequestFailure {
    pub error: AppError,
    pub ambiguous: bool,
}

impl RequestFailure {
    fn rejected(error: AppError) -> Self {
        Self {
            error,
            ambiguous: false,
        }
    }

    fn ambiguous(error: AppError) -> Self {
        Self {
            error,
            ambiguous: true,
        }
    }
}

/// What went wrong with one attempt, reduced to what the retry rules need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// TCP/TLS connection could not be established: nothing was sent.
    Connect,
    /// The request was (or may have been) sent and no response arrived in time.
    Timeout,
    /// Any other transport error (reset, truncated response, ...): the request may have arrived.
    Transport,
    Status {
        code: u16,
        /// `403` with a `rateLimitExceeded` reason.
        rate_limited: bool,
        retry_after: Option<u64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Disposition {
    /// Try again (the request provably, or harmlessly, did not take effect).
    Retry { after: Option<u64> },
    /// Give up; the request was refused and had no effect.
    Reject,
    /// Give up; the request *may* have taken effect, so the caller must find out.
    Ambiguous,
}

/// The retry rules, in one pure function so they can be tested exhaustively.
///
/// For [`RetryPolicy::NoBlindRetry`], retry only when delivery is known not to have
/// happened: the connection was never established, or Gmail explicitly refused the
/// request with a rate-limit response (429 or the documented 403 quota reasons). A
/// timeout, a dropped connection or a 5xx could each have happened *after* Gmail accepted
/// the message, so they are never retried.
pub fn classify(policy: RetryPolicy, failure: &Failure) -> Disposition {
    match (policy, failure) {
        (_, Failure::Connect) => Disposition::Retry { after: None },

        (RetryPolicy::Idempotent, Failure::Timeout) => Disposition::Retry { after: None },
        (RetryPolicy::Idempotent, Failure::Transport) => Disposition::Retry { after: None },
        (
            RetryPolicy::Idempotent,
            Failure::Status {
                code,
                rate_limited,
                retry_after,
            },
        ) => {
            if *code == 408 || *code == 429 || *code >= 500 || *rate_limited {
                Disposition::Retry {
                    after: *retry_after,
                }
            } else {
                Disposition::Reject
            }
        }

        (RetryPolicy::NoBlindRetry, Failure::Timeout | Failure::Transport) => {
            Disposition::Ambiguous
        }
        (
            RetryPolicy::NoBlindRetry,
            Failure::Status {
                code: 403,
                rate_limited: true,
                retry_after,
            },
        ) => Disposition::Retry {
            after: *retry_after,
        },
        (
            RetryPolicy::NoBlindRetry,
            Failure::Status {
                code, retry_after, ..
            },
        ) => match *code {
            429 => Disposition::Retry {
                after: *retry_after,
            },
            500..=599 => Disposition::Ambiguous,
            _ => Disposition::Reject,
        },
    }
}

/// Uploads of several megabytes need more than the 30 s used for ordinary calls:
/// 30 s plus one second per 40 kB (a deliberately pessimistic 320 kbit/s uplink), capped at 10 min.
pub fn upload_timeout(bytes: usize) -> Duration {
    Duration::from_secs((30 + bytes as u64 / 40_000).min(600))
}

/// Exponential backoff with jitter (so parallel requests do not retry in lock-step).
/// Gmail recommends starting at one second; an explicit `Retry-After` takes precedence.
fn backoff(attempt: u32, retry_after_secs: Option<u64>) -> Duration {
    if let Some(seconds) = retry_after_secs {
        return Duration::from_secs(seconds);
    }
    let exponent = attempt.saturating_sub(1).min(6);
    let exponential = Duration::from_secs(1u64 << exponent);
    let jitter = Duration::from_millis(rand::thread_rng().gen_range(0..1_000));
    exponential + jitter
}

/// Gmail identifiers are alphanumeric (plus `_`/`-`); anything else must never reach a URL path.
pub fn require_valid_id(id: &str) -> Result<()> {
    let valid = !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if valid {
        Ok(())
    } else {
        Err(AppError::Api {
            status: 400,
            message: "invalid identifier".to_owned(),
        })
    }
}

/// Runs `tasks` with at most `limit` in flight. The result keeps input order;
/// a task that panicked yields `None`.
pub async fn gather_bounded<T>(limit: usize, tasks: Vec<BoxFuture<T>>) -> Vec<Option<T>>
where
    T: Send + 'static,
{
    let semaphore = Arc::new(Semaphore::new(limit.max(1)));
    let mut set = JoinSet::new();
    let count = tasks.len();
    for (index, task) in tasks.into_iter().enumerate() {
        let semaphore = semaphore.clone();
        set.spawn(async move {
            let _permit = semaphore.acquire_owned().await;
            (index, task.await)
        });
    }
    let mut results: Vec<Option<T>> = (0..count).map(|_| None).collect();
    while let Some(joined) = set.join_next().await {
        if let Ok((index, value)) = joined {
            results[index] = Some(value);
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(code: u16) -> Failure {
        Failure::Status {
            code,
            rate_limited: false,
            retry_after: None,
        }
    }

    #[test]
    fn idempotent_requests_retry_transient_failures() {
        let p = RetryPolicy::Idempotent;
        assert_eq!(
            classify(p, &Failure::Connect),
            Disposition::Retry { after: None }
        );
        assert_eq!(
            classify(p, &Failure::Timeout),
            Disposition::Retry { after: None }
        );
        assert_eq!(
            classify(p, &status(503)),
            Disposition::Retry { after: None }
        );
        assert_eq!(
            classify(
                p,
                &Failure::Status {
                    code: 429,
                    rate_limited: false,
                    retry_after: Some(3)
                }
            ),
            Disposition::Retry { after: Some(3) }
        );
        assert_eq!(
            classify(
                p,
                &Failure::Status {
                    code: 403,
                    rate_limited: true,
                    retry_after: None
                }
            ),
            Disposition::Retry { after: None }
        );
        assert_eq!(classify(p, &status(403)), Disposition::Reject);
        assert_eq!(classify(p, &status(404)), Disposition::Reject);
        assert_eq!(
            classify(p, &Failure::Transport),
            Disposition::Retry { after: None }
        );
        assert_eq!(
            classify(p, &status(408)),
            Disposition::Retry { after: None }
        );
    }

    /// The rule that prevents double-sending.
    #[test]
    fn send_is_only_retried_when_it_provably_never_went_out() {
        let p = RetryPolicy::NoBlindRetry;
        // Provably not delivered: retry.
        assert_eq!(
            classify(p, &Failure::Connect),
            Disposition::Retry { after: None }
        );
        assert_eq!(
            classify(
                p,
                &Failure::Status {
                    code: 429,
                    rate_limited: false,
                    retry_after: Some(2)
                }
            ),
            Disposition::Retry { after: Some(2) }
        );
        // Might have been delivered: never retry, report as ambiguous.
        assert_eq!(classify(p, &Failure::Timeout), Disposition::Ambiguous);
        assert_eq!(classify(p, &Failure::Transport), Disposition::Ambiguous);
        for code in [500, 502, 503, 504, 599] {
            assert_eq!(classify(p, &status(code)), Disposition::Ambiguous, "{code}");
        }
        // Refused outright: no effect, no retry, not ambiguous.
        for code in [400, 403, 404, 413] {
            assert_eq!(classify(p, &status(code)), Disposition::Reject, "{code}");
        }
        // Google's explicit 403 quota reasons are definitive refusals, so they are safe
        // to retry; unrelated 403 responses remain permanent refusals.
        assert_eq!(
            classify(
                p,
                &Failure::Status {
                    code: 403,
                    rate_limited: true,
                    retry_after: Some(4)
                }
            ),
            Disposition::Retry { after: Some(4) }
        );
        assert_eq!(classify(p, &status(403)), Disposition::Reject);
    }

    #[test]
    fn google_rate_limit_reasons_are_read_from_structured_error_details() {
        let rate_limit = r#"{"error":{"message":"Rate limited","errors":[{"domain":"usageLimits","reason":"rateLimitExceeded"}]}}"#;
        let user_limit = r#"{"error":{"message":"User rate limited","errors":[{"reason":"userRateLimitExceeded"}]}}"#;
        let forbidden =
            r#"{"error":{"message":"Not allowed","errors":[{"reason":"domainPolicy"}]}}"#;
        assert!(is_google_rate_limit_error(
            StatusCode::FORBIDDEN,
            rate_limit
        ));
        assert!(is_google_rate_limit_error(
            StatusCode::FORBIDDEN,
            user_limit
        ));
        assert!(!is_google_rate_limit_error(
            StatusCode::FORBIDDEN,
            forbidden
        ));
        assert!(!is_google_rate_limit_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            rate_limit
        ));
    }

    #[test]
    fn retry_after_is_not_shortened() {
        assert_eq!(backoff(1, Some(30)), Duration::from_secs(30));
    }

    #[test]
    fn upload_timeouts_scale_with_size_and_are_capped() {
        assert_eq!(upload_timeout(0), Duration::from_secs(30));
        assert_eq!(upload_timeout(4_000_000), Duration::from_secs(130));
        assert_eq!(upload_timeout(usize::MAX / 2), Duration::from_secs(600));
    }
}
