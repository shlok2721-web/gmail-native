//! Snooze: Gmail's API has no snooze primitive, so the app schedules it itself.
//!
//! Strategy (stated plainly, because it is *not* a server feature):
//! 1. Snoozing archives the conversation (removes `INBOX`) and records `(thread id, wake
//!    time)` in a small local file.
//! 2. While the app runs, a timer wakes due conversations: it adds `INBOX` and `UNREAD`.
//! 3. If the app was closed at the wake time, everything that is due wakes at the next start.
//!
//! Consequence: a conversation snoozed here does not come back while the app is not
//! running. Conversations snoozed in Gmail's web UI are managed by Google, not by this app.

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{ToSpan, ZonedDateTime};
use serde::{Deserialize, Serialize};

/// A hand-edited or corrupted file must not be able to grow without bound.
const MAX_ENTRIES: usize = 2000;

// ---- choosing a time -------------------------------------------------------------------

fn local_at(date: Date, hour: i8) -> Option<ZonedDateTime> {
    date.at(hour, 0, 0, 0)
        .to_zoned_datetime(TimeZone::system())
        .ok()
}

/// Gmail's quick choices, relative to `now`: later today (6 PM, only while that is at least
/// three hours away), tomorrow, this weekend (Saturday, on weekdays) and next week (Monday),
/// all at 8 AM. Choices that would coincide are listed once.
pub fn presets(now: &ZonedDateTime) -> Vec<(&'static str, ZonedDateTime)> {
    let today = now.date();
    let weekday = today.weekday().to_monday_one_offset(); // Monday = 1 .. Sunday = 7
    let mut choices: Vec<(&'static str, ZonedDateTime)> = Vec::new();
    let mut push = |label: &'static str, at: Option<ZonedDateTime>| {
        if let Some(at) = at {
            if &at > now && !choices.iter().any(|(_, existing)| existing == &at) {
                choices.push((label, at));
            }
        }
    };

    if now.hour() < 15 {
        push("Later today", local_at(today, 18));
    }
    push(
        "Tomorrow",
        today.tomorrow().ok().and_then(|d| local_at(d, 8)),
    );
    if weekday <= 5 {
        let saturday = today + (6 - weekday).days();
        push("This weekend", local_at(saturday, 8));
    }
    let monday = today + (8 - weekday).days();
    push("Next week", local_at(monday, 8));
    choices
}

/// A date and time picked by hand; it must exist and lie in the future.
pub fn custom_time(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    now: &ZonedDateTime,
) -> Result<ZonedDateTime, &'static str> {
    // Checked (not `as`) conversions: a wildly out-of-range value must be rejected
    // cleanly rather than silently wrapping into some other, in-range number.
    let year = i16::try_from(year).map_err(|_| "That date does not exist.")?;
    let month = i8::try_from(month).map_err(|_| "That date does not exist.")?;
    let day = i8::try_from(day).map_err(|_| "That date does not exist.")?;
    let date = Date::new(year, month, day).map_err(|_| "That date does not exist.")?;
    let hour = i8::try_from(hour).map_err(|_| "That time does not exist.")?;
    let minute = i8::try_from(minute).map_err(|_| "That time does not exist.")?;
    jiff::civil::Time::new(hour, minute, 0, 0).map_err(|_| "That time does not exist.")?;
    let at = date
        .at(hour, minute, 0, 0)
        .to_zoned_datetime(TimeZone::system())
        .map_err(|_| "That time does not exist (the clocks change then).")?;
    if at <= now.saturating_add(1.minute()) {
        Err("Pick a time in the future.")
    } else {
        Ok(at)
    }
}

/// "Today 6:00 PM", "Tomorrow 8:00 AM", "Sat 8:00 AM", "Dec 7, 8:00 AM", "Dec 7, 2027, 8:00 AM".
pub fn describe_wake(at: &ZonedDateTime, now: &ZonedDateTime) -> String {
    let days = (at.date() - now.date()).get_days();
    match days {
        0 => at.strftime("Today %-I:%M %p").to_string(),
        1 => at.strftime("Tomorrow %-I:%M %p").to_string(),
        2..=6 => at.strftime("%a %-I:%M %p").to_string(),
        _ if at.year() == now.year() => at.strftime("%b %-d, %-I:%M %p").to_string(),
        _ => at.strftime("%b %-d, %Y, %-I:%M %p").to_string(),
    }
}

// ---- the schedule ------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnoozeEntry {
    pub thread_id: String,
    /// Unix time (seconds) at which the conversation returns to the inbox.
    pub wake_at: i64,
}

/// The pending wake-ups of one account.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnoozeStore {
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    entries: Vec<SnoozeEntry>,
}

fn plausible_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

impl SnoozeStore {
    pub fn new(account: &str) -> Self {
        Self {
            account: account.to_owned(),
            entries: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[SnoozeEntry] {
        &self.entries
    }

    /// `(thread id, wake time)` pairs, soonest first.
    pub fn pairs(&self) -> Vec<(String, i64)> {
        let mut pairs: Vec<_> = self
            .entries
            .iter()
            .map(|e| (e.thread_id.clone(), e.wake_at))
            .collect();
        pairs.sort_by_key(|(_, at)| *at);
        pairs
    }

    pub fn wake_time(&self, thread_id: &str) -> Option<i64> {
        self.entries
            .iter()
            .find(|e| e.thread_id == thread_id)
            .map(|e| e.wake_at)
    }

    /// Snoozes (or re-snoozes) a conversation. Returns `false` for an unusable id.
    pub fn snooze(&mut self, thread_id: &str, wake_at: i64) -> bool {
        if !plausible_id(thread_id) {
            return false;
        }
        self.entries.retain(|e| e.thread_id != thread_id);
        if self.entries.len() >= MAX_ENTRIES {
            return false;
        }
        self.entries.push(SnoozeEntry {
            thread_id: thread_id.to_owned(),
            wake_at,
        });
        true
    }

    pub fn remove(&mut self, thread_id: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.thread_id != thread_id);
        self.entries.len() != before
    }

    pub fn remove_all<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>) {
        for id in ids {
            self.remove(id);
        }
    }

    /// Conversations whose time has come, soonest first.
    pub fn due(&self, now: i64) -> Vec<String> {
        let mut due: Vec<&SnoozeEntry> = self.entries.iter().filter(|e| e.wake_at <= now).collect();
        due.sort_by_key(|e| e.wake_at);
        due.into_iter().map(|e| e.thread_id.clone()).collect()
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Parses a saved file, dropping implausible entries and capping the size.
    pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {
        let mut store: SnoozeStore = serde_json::from_str(text)?;
        store.entries.retain(|e| plausible_id(&e.thread_id));
        store.entries.sort_by_key(|e| e.wake_at);
        let mut seen = std::collections::HashSet::new();
        store.entries.retain(|e| seen.insert(e.thread_id.clone()));
        store.entries.truncate(MAX_ENTRIES);
        Ok(store)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i16, m: i8, d: i8, h: i8, min: i8) -> ZonedDateTime {
        Date::new(y, m, d)
            .unwrap()
            .at(h, min, 0, 0)
            .to_zoned_datetime(TimeZone::system())
            .unwrap()
    }

    fn labels(now: &ZonedDateTime) -> Vec<&'static str> {
        presets(now).into_iter().map(|(label, _)| label).collect()
    }

    #[test]
    fn midweek_morning_offers_all_four() {
        let now = at(2026, 11, 25, 9, 0); // Wednesday
        assert_eq!(
            labels(&now),
            ["Later today", "Tomorrow", "This weekend", "Next week"]
        );
        let times: Vec<_> = presets(&now).into_iter().map(|(_, t)| t).collect();
        assert_eq!(times[0], at(2026, 11, 25, 18, 0));
        assert_eq!(times[1], at(2026, 11, 26, 8, 0));
        assert_eq!(times[2], at(2026, 11, 28, 8, 0)); // Saturday
        assert_eq!(times[3], at(2026, 11, 30, 8, 0)); // Monday
    }

    #[test]
    fn later_today_disappears_in_the_afternoon() {
        assert!(!labels(&at(2026, 11, 25, 15, 0)).contains(&"Later today"));
        assert!(labels(&at(2026, 11, 25, 14, 59)).contains(&"Later today"));
    }

    #[test]
    fn coinciding_choices_are_listed_once() {
        // Friday: tomorrow *is* the weekend.
        let friday = labels(&at(2026, 11, 27, 9, 0));
        assert!(friday.contains(&"Tomorrow") && !friday.contains(&"This weekend"));
        // Saturday and Sunday have no "this weekend"; Sunday's tomorrow is next week.
        assert!(!labels(&at(2026, 11, 28, 9, 0)).contains(&"This weekend"));
        let sunday = labels(&at(2026, 11, 29, 9, 0));
        assert!(sunday.contains(&"Tomorrow") && !sunday.contains(&"Next week"));
        // Monday's "next week" is a full week away.
        let monday = presets(&at(2026, 11, 30, 9, 0));
        assert_eq!(monday.last().unwrap().1, at(2026, 12, 7, 8, 0));
    }

    #[test]
    fn every_preset_lies_in_the_future() {
        let now = at(2026, 11, 25, 23, 59);
        assert!(presets(&now).iter().all(|(_, t)| *t > now));
    }

    #[test]
    fn custom_times_are_validated() {
        let now = at(2026, 11, 25, 12, 0);
        assert_eq!(
            custom_time(2026, 11, 26, 9, 30, &now).unwrap(),
            at(2026, 11, 26, 9, 30)
        );
        assert!(custom_time(2026, 11, 25, 12, 0, &now).is_err());
        assert!(custom_time(2026, 11, 24, 12, 0, &now).is_err());
        assert!(custom_time(2026, 2, 30, 12, 0, &now).is_err());
        assert!(custom_time(2026, 12, 1, 24, 0, &now).is_err());
    }

    #[test]
    fn wake_times_read_naturally() {
        let now = at(2026, 11, 25, 9, 0);
        assert_eq!(
            describe_wake(&at(2026, 11, 25, 18, 0), &now),
            "Today 6:00 PM"
        );
        assert_eq!(
            describe_wake(&at(2026, 11, 26, 8, 0), &now),
            "Tomorrow 8:00 AM"
        );
        assert_eq!(describe_wake(&at(2026, 11, 28, 8, 0), &now), "Sat 8:00 AM");
        assert_eq!(
            describe_wake(&at(2026, 12, 7, 8, 0), &now),
            "Dec 7, 8:00 AM"
        );
        assert_eq!(
            describe_wake(&at(2027, 1, 4, 8, 0), &now),
            "Jan 4, 2027, 8:00 AM"
        );
    }

    #[test]
    fn the_schedule_adds_replaces_and_finds_due_items() {
        let mut store = SnoozeStore::new("me@example.com");
        assert!(store.snooze("aaa", 300));
        assert!(store.snooze("bbb", 100));
        assert!(store.snooze("aaa", 500)); // re-snooze replaces
        assert_eq!(store.len(), 2);
        assert_eq!(store.wake_time("aaa"), Some(500));
        assert_eq!(store.due(99), Vec::<String>::new());
        assert_eq!(store.due(100), ["bbb"]);
        assert_eq!(store.due(1000), ["bbb", "aaa"]);
        assert_eq!(store.pairs()[0], ("bbb".to_owned(), 100));
        assert!(store.remove("bbb") && !store.remove("bbb"));
        assert!(!store.snooze("../etc", 1));
        assert!(!store.snooze("", 1));
    }

    #[test]
    fn a_damaged_file_is_cleaned_not_trusted() {
        let json = r#"{"account":"me@example.com","entries":[
            {"thread_id":"ok1","wake_at":50},
            {"thread_id":"bad id!","wake_at":1},
            {"thread_id":"ok1","wake_at":60},
            {"thread_id":"ok2","wake_at":10}]}"#;
        let store = SnoozeStore::from_json(json).unwrap();
        let ids: Vec<_> = store
            .entries()
            .iter()
            .map(|e| e.thread_id.as_str())
            .collect();
        assert_eq!(ids, ["ok2", "ok1"]);
        assert!(SnoozeStore::from_json("not json").is_err());
        let round = SnoozeStore::from_json(&store.to_json().unwrap()).unwrap();
        assert_eq!(round, store);
    }
}
