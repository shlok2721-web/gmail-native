//! The arithmetic behind the cache size cap: *when* to evict, *how much*, and *what to
//! evict first*. Nothing here touches SQLite, GTK or the clock, so every formula can be
//! unit-tested with plain numbers (the database side is in `db::cache::enforce_size_limit`).
//!
//! # The model
//!
//! Let `L` be the limit the person chose. Evicting only when the file touches `L` and
//! stopping the moment it is back under `L` is the worst possible policy: the very next
//! sync pushes it over again, so the app would evict (and re-download) on *every* write.
//! Instead the cap works like a thermostat with two watermarks:
//!
//! ```text
//!   trigger      :  used > L
//!   target       :  T = L - headroom
//!   bytes to free:  used - T
//! ```
//!
//! and `headroom` is sized to what the app is *about to write*, estimated from what it has
//! been writing recently:
//!
//! ```text
//!   r_i      = bytes the file grew by in window i / length of window i      (bytes/s)
//!   mu_i     = mu_{i-1} + a (r_i - mu_{i-1})                                (EWMA of the rate)
//!   var_i    = (1 - a) (var_{i-1} + a (r_i - mu_{i-1})^2)                   (EWMA of its variance)
//!   headroom = clamp( (mu + Z * sqrt(var)) * H ,  lo, hi )
//! ```
//!
//! with `a = 0.2` (about the last five windows count), `Z = 2` (cover the mean plus two
//! standard deviations, so a burst heavier than usual still fits), `H = 15 min` (the time we
//! want to get through before the next eviction pass), `lo = max(1 MiB, 2 % of L)` and
//! `hi = 30 % of L`. The clamp matters at both ends: with no history the floor still leaves
//! some room, and a runaway estimate can never make the app throw away most of its cache.
//!
//! # Converting file bytes into rows
//!
//! The file shrinks by more than the payload we delete (row and B-tree overhead, and the FTS5
//! index that mirrors `body_text`) but never by exactly that. Rather than guess, the ratio
//! `k = file bytes freed / payload bytes removed` is *measured* after every eviction round and
//! smoothed (`k <- k + a (k_obs - k)`), so the next round asks for `need / k` bytes of payload
//! and lands close to the target on the first try.
//!
//! # What to evict first
//!
//! Each candidate gets a reuse probability and is judged by probability *per byte*; the lowest
//! first, because those free the most space for the least expected re-download:
//!
//! ```text
//!   p       = 2^(-age / half_life)  /  (1 + rank / tau)
//!   density = p / max(bytes, 1)
//! ```
//!
//! `age` is how long ago the row was last written or opened, `rank` is its best (smallest)
//! position in any cached list (0 = newest), `half_life` is 3 days and `tau` is 20 positions.
//! Old and deep-in-the-list rows lose; recent, near-the-top ones win; and between two equally
//! likely rows the bigger one goes first.

/// Smallest cap that is honoured. An empty encrypted database with its schema is already a few
/// hundred kilobytes; a cap below this could never be met and would make the app evict forever.
pub const MIN_LIMIT_MB: u32 = 8;

/// Smoothing factor of both exponential moving averages.
const ALPHA: f64 = 0.2;
/// How many standard deviations of safety go on top of the mean write rate.
const Z: f64 = 2.0;
/// How long the headroom should last, in seconds.
const HORIZON_SECS: f64 = 15.0 * 60.0;
/// A growth sample is taken once a window has lasted at least this long.
const WINDOW_SECS: f64 = 5.0;
const MIN_HEADROOM_BYTES: u64 = 1024 * 1024;
const MIN_HEADROOM_FRACTION: f64 = 0.02;
const MAX_HEADROOM_FRACTION: f64 = 0.30;
/// Starting guess for file bytes freed per payload byte removed (row + index overhead).
const INITIAL_OVERHEAD: f64 = 1.5;
/// Ask for a little more than the estimate so rounding never leaves us a page short.
const SAFETY: f64 = 1.05;

/// Half-life of a row's reuse probability, in seconds.
pub const HALF_LIFE_SECS: f64 = 3.0 * 24.0 * 3600.0;
/// Position scale: a row at rank `TAU` is half as likely to be reused as one at rank 0.
pub const RANK_TAU: f64 = 20.0;

#[derive(Debug, Clone)]
pub struct Budget {
    last_used: Option<u64>,
    window_start: f64,
    window_growth: u64,
    mean: f64,
    var: f64,
    samples: u32,
    overhead: f64,
}

impl Default for Budget {
    fn default() -> Self {
        Self::new()
    }
}

impl Budget {
    pub fn new() -> Self {
        Self {
            last_used: None,
            window_start: 0.0,
            window_growth: 0,
            mean: 0.0,
            var: 0.0,
            samples: 0,
            overhead: INITIAL_OVERHEAD,
        }
    }

    /// Feeds one size observation. Only growth counts: a shrink is an eviction or a vacuum, not
    /// a change in how fast mail arrives.
    pub fn observe(&mut self, now: f64, used: u64) {
        let Some(previous) = self.last_used else {
            self.last_used = Some(used);
            self.window_start = now;
            return;
        };
        if used > previous {
            self.window_growth = self.window_growth.saturating_add(used - previous);
        }
        self.last_used = Some(used);
        let elapsed = now - self.window_start;
        if elapsed >= WINDOW_SECS {
            self.push_sample(self.window_growth as f64 / elapsed);
            self.window_start = now;
            self.window_growth = 0;
        }
    }

    fn push_sample(&mut self, rate: f64) {
        if self.samples == 0 {
            self.mean = rate;
            self.var = 0.0;
        } else {
            let diff = rate - self.mean;
            self.mean += ALPHA * diff;
            self.var = (1.0 - ALPHA) * (self.var + ALPHA * diff * diff);
        }
        self.samples = self.samples.saturating_add(1);
    }

    /// Smoothed write rate in bytes per second (0 until a first window has closed).
    #[allow(dead_code)]
    pub fn rate(&self) -> f64 {
        self.mean
    }

    /// Room to leave free below the limit `limit` (bytes), per the formula in the module docs.
    pub fn headroom(&self, limit: u64) -> u64 {
        let hi = (limit as f64 * MAX_HEADROOM_FRACTION) as u64;
        let lo = MIN_HEADROOM_BYTES
            .max((limit as f64 * MIN_HEADROOM_FRACTION) as u64)
            .min(hi);
        let predicted = (self.mean + Z * self.var.max(0.0).sqrt()) * HORIZON_SECS;
        (predicted as u64).clamp(lo, hi)
    }

    /// The size an eviction pass drives the file down to.
    pub fn target(&self, limit: u64) -> u64 {
        limit.saturating_sub(self.headroom(limit))
    }

    /// File bytes to free when the file is `used` bytes and the limit is `limit` (0 = within
    /// the limit, nothing to do).
    #[allow(dead_code)]
    pub fn bytes_to_free(&self, used: u64, limit: u64) -> u64 {
        if used <= limit {
            0
        } else {
            used.saturating_sub(self.target(limit))
        }
    }

    /// Payload bytes to delete in order to free `file_bytes` of file.
    pub fn payload_needed(&self, file_bytes: u64) -> u64 {
        ((file_bytes as f64 / self.overhead) * SAFETY).ceil() as u64
    }

    /// Learns the file-bytes-per-payload-byte ratio from one finished eviction round.
    pub fn learn_overhead(&mut self, freed_file_bytes: u64, removed_payload_bytes: u64) {
        if removed_payload_bytes == 0 {
            return;
        }
        let observed = (freed_file_bytes as f64 / removed_payload_bytes as f64).clamp(0.5, 4.0);
        self.overhead += ALPHA * (observed - self.overhead);
    }

    #[allow(dead_code)]
    pub fn overhead(&self) -> f64 {
        self.overhead
    }

    /// Restarts the growth window after an eviction, so the shrink is not read as a rate.
    pub fn after_eviction(&mut self, now: f64, used: u64) {
        self.last_used = Some(used);
        self.window_start = now;
        self.window_growth = 0;
    }
}

/// Probability-per-byte that a row is worth keeping; lower = evict sooner.
/// `age_secs` is clamped at 0, `rank` is the row's best position in any cached list.
pub fn keep_density(age_secs: f64, rank: i64, bytes: u64) -> f64 {
    let recency = 0.5_f64.powf(age_secs.max(0.0) / HALF_LIFE_SECS);
    let position = 1.0 / (1.0 + rank.max(0) as f64 / RANK_TAU);
    recency * position / bytes.max(1) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    #[test]
    fn no_history_leaves_the_floor_as_headroom() {
        let budget = Budget::new();
        // 2 % of 500 MiB is 10 MiB, above the 1 MiB floor (allow 1 byte of float rounding).
        assert!(budget.headroom(500 * MB).abs_diff(10 * MB) <= 1);
        // 2 % of 20 MB is under 1 MiB, so the absolute floor wins.
        assert_eq!(budget.headroom(20 * MB), MB);
    }

    #[test]
    fn headroom_grows_with_the_write_rate_and_is_capped() {
        let mut budget = Budget::new();
        budget.observe(0.0, 0);
        // 50 KiB/s for a window.
        budget.observe(10.0, 500 * 1024);
        let slow = budget.headroom(500 * MB);
        assert!(
            slow > 10 * MB,
            "50 KiB/s over 15 minutes is ~44 MiB, got {slow}"
        );
        // A huge burst cannot push headroom past 30 % of the limit.
        budget.observe(20.0, 500 * 1024 + 900 * MB);
        assert!(budget.headroom(500 * MB) <= 150 * MB);
    }

    #[test]
    fn variance_adds_a_safety_margin() {
        let mut steady = Budget::new();
        let mut bursty = Budget::new();
        let (mut s, mut b) = (0u64, 0u64);
        steady.observe(0.0, 0);
        bursty.observe(0.0, 0);
        for i in 1..=10u32 {
            let now = f64::from(i) * 6.0;
            s += 60_000; // 10 kB/s every window
            b += if i % 2 == 0 { 0 } else { 120_000 }; // same average, alternating
            steady.observe(now, s);
            bursty.observe(now, b);
        }
        assert!((steady.rate() - bursty.rate()).abs() < 4_000.0);
        assert!(bursty.headroom(500 * MB) > steady.headroom(500 * MB));
    }

    #[test]
    fn shrinking_is_not_growth() {
        let mut budget = Budget::new();
        budget.observe(0.0, 100 * MB);
        budget.observe(10.0, 40 * MB); // an eviction
        assert_eq!(budget.rate(), 0.0);
    }

    #[test]
    fn target_and_bytes_to_free_follow_the_watermarks() {
        let budget = Budget::new();
        let limit = 100 * MB;
        assert_eq!(
            budget.bytes_to_free(100 * MB, limit),
            0,
            "at the limit: nothing yet"
        );
        assert_eq!(budget.bytes_to_free(60 * MB, limit), 0);
        let target = budget.target(limit);
        assert!(target < limit);
        assert_eq!(budget.bytes_to_free(limit + 1, limit), limit + 1 - target);
    }

    #[test]
    fn overhead_is_learned_and_bounded() {
        let mut budget = Budget::new();
        let before = budget.payload_needed(10 * MB);
        // Rows turned out to free 3x their payload: ask for less next time.
        for _ in 0..10 {
            budget.learn_overhead(3 * MB, MB);
        }
        assert!(budget.overhead() > 2.5 && budget.overhead() <= 4.0);
        assert!(budget.payload_needed(10 * MB) < before);
        budget.learn_overhead(0, 0); // nothing removed: ignored
        budget.learn_overhead(1, 1_000_000_000); // absurdly low: clamped
        assert!(budget.overhead() > 0.5);
    }

    #[test]
    fn old_deep_and_big_rows_go_first() {
        let day = 24.0 * 3600.0;
        let fresh_top = keep_density(0.0, 0, 10_000);
        let old_top = keep_density(30.0 * day, 0, 10_000);
        let fresh_deep = keep_density(0.0, 200, 10_000);
        let fresh_big = keep_density(0.0, 0, 1_000_000);
        assert!(old_top < fresh_top);
        assert!(fresh_deep < fresh_top);
        assert!(fresh_big < fresh_top);
        // Half-life: three days halves the probability.
        let ratio = keep_density(3.0 * day, 0, 1) / keep_density(0.0, 0, 1);
        assert!((ratio - 0.5).abs() < 1e-9);
    }
}
