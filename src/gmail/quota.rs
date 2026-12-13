//! Client-side pacing so a page of conversations never trips Gmail's per-user quota.
//!
//! Google's published numbers differ between documentation versions: older pages give
//! `threads.get` 10 units against 250 units/second, the current table gives it 40 units
//! for metadata/minimal and 120 for full/default, against 6,000 units per user per minute
//! (= 100/second). A metadata page of 50 conversations is ~2,000 units. The limiter is sized for the *stricter*,
//! newer numbers (a token bucket refilled at [`DEFAULT_UNITS_PER_MINUTE`]) and can be
//! overridden with `GMAIL_NATIVE_QUOTA_PER_MINUTE` if Google's table changes again.
//!
//! This only delays requests that would likely be refused anyway; the HTTP layer's
//! backoff on `rateLimitExceeded` stays as the second line of defence.

use std::time::{Duration, Instant};

use reqwest::Method;
use tokio::sync::Mutex;

/// A bit below the documented 6,000 units/user/minute, leaving room for the polls and
/// user actions that happen while a list is loading.
pub const DEFAULT_UNITS_PER_MINUTE: f64 = 5_000.0;
/// Enough for one full page of conversations without waiting.
pub const BURST_UNITS: f64 = 2_400.0;

/// Quota units one request consumes, per Google's method table (conservative values).
pub fn quota_cost(method: &Method, path: &str, query: &[(&str, &str)]) -> u32 {
    let trimmed = path.trim_start_matches("/users/me").trim_matches('/');
    let parts: Vec<&str> = trimmed.split('/').filter(|p| !p.is_empty()).collect();
    let get = *method == Method::GET;
    match parts.as_slice() {
        ["threads"] => 10,
        ["threads", _] if get => {
            // The API defaults to `full`; only explicit metadata/minimal requests use
            // the lower-cost representation.
            if has_lightweight_format(query) {
                40
            } else {
                120
            }
        }
        ["threads", _] => 20, // delete
        ["threads", _, "trash"] => 20,
        ["threads", _, _] => 10,  // modify, untrash
        ["messages"] if get => 5, // list
        ["messages"] => 25,       // insert / import
        ["messages", "send"] => 100,
        ["messages", "batchModify" | "batchDelete"] => 50,
        ["messages", "import" | "insert"] => 25,
        ["messages", _, "trash"] => 20,
        ["messages", _, "untrash"] => 5,
        ["messages", _, "modify"] => 5,
        ["messages", _, "attachments", _] if get => 20,
        ["messages", _] if get => {
            if has_lightweight_format(query) {
                20
            } else {
                60
            }
        }
        ["messages", _] if *method == Method::DELETE => 10,
        ["messages", ..] => 5,
        ["drafts", "send"] => 100,
        ["drafts"] if get => 5, // list
        ["drafts"] => 10,       // create
        ["drafts", _] if get => {
            if has_lightweight_format(query) {
                20
            } else {
                60
            }
        }
        ["drafts", _] => match *method {
            Method::PUT => 15,
            _ => 10, // delete
        },
        ["history"] => 2,
        ["profile"] => 1,
        ["labels", ..] => {
            if get {
                1
            } else {
                5
            }
        }
        ["settings", ..] => 1,
        _ => 5,
    }
}

/// `format` is FULL by default for these Gmail get methods. Only an explicit
/// metadata/minimal request qualifies for the lower quota cost.
fn has_lightweight_format(query: &[(&str, &str)]) -> bool {
    query
        .iter()
        .any(|(key, value)| *key == "format" && matches!(*value, "metadata" | "minimal"))
}

/// The pure part: a token bucket measured in quota units.
#[derive(Debug)]
struct Bucket {
    tokens: f64,
    capacity: f64,
    per_second: f64,
    last: Instant,
}

impl Bucket {
    fn new(units_per_minute: f64, capacity: f64, now: Instant) -> Self {
        Self {
            tokens: capacity,
            capacity,
            per_second: (units_per_minute / 60.0).max(0.1),
            last: now,
        }
    }

    /// `None` = granted (tokens deducted); `Some(wait)` = try again after `wait`.
    fn take(&mut self, now: Instant, cost: f64) -> Option<Duration> {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.tokens = (self.tokens + elapsed * self.per_second).min(self.capacity);
        self.last = now;
        let cost = cost.min(self.capacity);
        if self.tokens >= cost {
            self.tokens -= cost;
            None
        } else {
            Some(Duration::from_secs_f64(
                (cost - self.tokens) / self.per_second,
            ))
        }
    }
}

pub struct QuotaLimiter {
    bucket: Mutex<Bucket>,
}

impl QuotaLimiter {
    pub fn new() -> Self {
        let per_minute = std::env::var("GMAIL_NATIVE_QUOTA_PER_MINUTE")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 60.0)
            .unwrap_or(DEFAULT_UNITS_PER_MINUTE);
        let burst = BURST_UNITS.min(per_minute);
        Self {
            bucket: Mutex::new(Bucket::new(per_minute, burst, Instant::now())),
        }
    }

    /// Waits until `cost` units are available, then spends them.
    pub async fn acquire(&self, cost: u32) {
        loop {
            let wait = self
                .bucket
                .lock()
                .await
                .take(Instant::now(), f64::from(cost));
            match wait {
                None => return,
                Some(delay) => tokio::time::sleep(delay).await,
            }
        }
    }
}

impl Default for QuotaLimiter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn costs_follow_the_method_table() {
        let c = |m: Method, p: &str, q: &[(&str, &str)]| quota_cost(&m, p, q);
        assert_eq!(c(Method::GET, "/users/me/threads", &[]), 10);
        assert_eq!(c(Method::GET, "/users/me/threads/abc", &[]), 120);
        assert_eq!(
            c(
                Method::GET,
                "/users/me/threads/abc",
                &[("format", "metadata")]
            ),
            40
        );
        assert_eq!(
            c(
                Method::GET,
                "/users/me/threads/abc",
                &[("format", "minimal")]
            ),
            40
        );
        assert_eq!(
            c(Method::GET, "/users/me/threads/abc", &[("format", "full")]),
            120
        );
        assert_eq!(c(Method::POST, "/users/me/threads/abc/modify", &[]), 10);
        assert_eq!(c(Method::POST, "/users/me/threads/abc/trash", &[]), 20);
        assert_eq!(c(Method::GET, "/users/me/messages", &[]), 5);
        assert_eq!(c(Method::GET, "/users/me/messages/abc", &[]), 60);
        assert_eq!(
            c(
                Method::GET,
                "/users/me/messages/abc",
                &[("format", "metadata")]
            ),
            20
        );
        assert_eq!(
            c(Method::GET, "/users/me/messages/abc", &[("format", "raw")]),
            60
        );
        assert_eq!(
            c(Method::GET, "/users/me/messages/abc", &[("format", "full")]),
            60
        );
        assert_eq!(
            c(Method::GET, "/users/me/messages/abc/attachments/part", &[]),
            20
        );
        assert_eq!(c(Method::DELETE, "/users/me/messages/abc", &[]), 10);
        assert_eq!(c(Method::POST, "/users/me/messages/abc/trash", &[]), 20);
        assert_eq!(c(Method::POST, "/users/me/messages/abc/untrash", &[]), 5);
        assert_eq!(c(Method::POST, "/users/me/messages/abc/modify", &[]), 5);
        assert_eq!(c(Method::POST, "/users/me/messages/import", &[]), 25);
        assert_eq!(c(Method::POST, "/users/me/messages/insert", &[]), 25);
        assert_eq!(c(Method::POST, "/users/me/messages/batchDelete", &[]), 50);
        assert_eq!(c(Method::POST, "/users/me/messages/send", &[]), 100);
        assert_eq!(c(Method::POST, "/users/me/drafts/send", &[]), 100);
        assert_eq!(c(Method::GET, "/users/me/drafts", &[]), 5);
        assert_eq!(c(Method::POST, "/users/me/drafts", &[]), 10);
        assert_eq!(c(Method::GET, "/users/me/drafts/d1", &[]), 60);
        assert_eq!(
            c(Method::GET, "/users/me/drafts/d1", &[("format", "minimal")]),
            20
        );
        assert_eq!(
            c(Method::GET, "/users/me/drafts/d1", &[("format", "raw")]),
            60
        );
        assert_eq!(c(Method::PUT, "/users/me/drafts/d1", &[]), 15);
        assert_eq!(c(Method::DELETE, "/users/me/drafts/d1", &[]), 10);
        assert_eq!(c(Method::GET, "/users/me/history", &[]), 2);
        assert_eq!(c(Method::GET, "/users/me/profile", &[]), 1);
        assert_eq!(c(Method::GET, "/users/me/labels", &[]), 1);
        assert_eq!(c(Method::POST, "/users/me/labels", &[]), 5);
        assert_eq!(c(Method::GET, "/users/me/settings/sendAs", &[]), 1);
    }

    #[test]
    fn a_page_fits_the_burst_and_the_next_one_waits() {
        let t0 = Instant::now();
        let mut bucket = Bucket::new(DEFAULT_UNITS_PER_MINUTE, BURST_UNITS, t0);
        // 50 conversations at 40 units each = 2,000 units: allowed immediately.
        for _ in 0..50 {
            assert!(bucket.take(t0, 40.0).is_none());
        }
        // The next page must wait for the bucket to refill.
        let wait = bucket.take(t0, 40.0 * 50.0).expect("should have to wait");
        assert!(wait > Duration::from_secs(5), "{wait:?}");
        // After enough time everything is available again.
        assert!(bucket.take(t0 + Duration::from_secs(60), 2_000.0).is_none());
    }

    #[test]
    fn oversized_requests_never_wait_forever() {
        let t0 = Instant::now();
        let mut bucket = Bucket::new(6_000.0, 100.0, t0);
        assert!(bucket.take(t0, 10_000.0).is_none()); // clamped to the capacity
    }
}
