//! Recipient completion data: addresses seen in the user's own mail, kept locally.
//!
//! The People API would need another OAuth scope, so M4 only learns from mail the app
//! has already shown (senders on list pages, participants of opened conversations,
//! recipients of sent messages). The store lives in the user's data directory with
//! owner-only permissions and is deleted at sign-out (see `store.rs`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::draft::is_valid_email;
use super::message::Address;

const MAX_CONTACTS: usize = 5_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contact {
    pub email: String,
    pub name: Option<String>,
    /// How often the address was seen; the main ranking signal.
    pub count: u32,
    /// Unix seconds of the last sighting; breaks ties in favour of recent contacts.
    pub last_seen: i64,
}

impl Contact {
    pub fn address(&self) -> Address {
        Address {
            name: self.name.clone(),
            email: self.email.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contacts {
    /// The account these contacts were learned from; a different account starts empty.
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    entries: BTreeMap<String, Contact>,
}

impl Contacts {
    pub fn new(account: &str) -> Self {
        Self {
            account: account.to_owned(),
            entries: BTreeMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Records one sighting. Own addresses and malformed ones are ignored.
    pub fn observe(&mut self, address: &Address, me: &[String], now: i64) {
        let email = address.email.trim();
        if !is_valid_email(email) || me.iter().any(|mine| mine.eq_ignore_ascii_case(email)) {
            return;
        }
        let name = address
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty() && !n.contains(['\r', '\n']))
            .map(str::to_owned);
        let entry = self
            .entries
            .entry(email.to_ascii_lowercase())
            .or_insert_with(|| Contact {
                email: email.to_owned(),
                name: None,
                count: 0,
                last_seen: now,
            });
        entry.count = entry.count.saturating_add(1);
        entry.last_seen = entry.last_seen.max(now);
        if name.is_some() {
            // The newest display name wins (people fix typos and change names).
            entry.name = name;
        }
    }

    pub fn observe_all<'a>(
        &mut self,
        addresses: impl IntoIterator<Item = &'a Address>,
        me: &[String],
        now: i64,
    ) {
        for address in addresses {
            self.observe(address, me, now);
        }
        self.prune();
    }

    /// Keeps the store bounded: the least used, least recent contacts go first.
    fn prune(&mut self) {
        if self.entries.len() <= MAX_CONTACTS {
            return;
        }
        let mut ranked: Vec<(u32, i64, String)> = self
            .entries
            .iter()
            .map(|(key, c)| (c.count, c.last_seen, key.clone()))
            .collect();
        ranked.sort();
        let excess = self.entries.len() - MAX_CONTACTS;
        for (_, _, key) in ranked.into_iter().take(excess) {
            self.entries.remove(&key);
        }
    }

    /// Completion candidates for what the user has typed so far.
    ///
    /// Ranked: address starts with the text, then a word of the name starts with it, then
    /// the address merely contains it; ties by how often and how recently the contact was seen.
    pub fn suggest(&self, typed: &str, limit: usize) -> Vec<Address> {
        let needle = typed.trim().trim_matches('"').to_lowercase();
        if needle.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut hits: Vec<(u8, &Contact)> = self
            .entries
            .iter()
            .filter_map(|(key, contact)| {
                let rank = if key.starts_with(&needle) {
                    0
                } else if contact.name.as_deref().is_some_and(|n| {
                    n.to_lowercase()
                        .split_whitespace()
                        .any(|w| w.starts_with(&needle))
                }) {
                    1
                } else if key.contains(&needle) {
                    2
                } else {
                    return None;
                };
                Some((rank, contact))
            })
            .collect();
        hits.sort_by(|(rank_a, a), (rank_b, b)| {
            rank_a
                .cmp(rank_b)
                .then(b.count.cmp(&a.count))
                .then(b.last_seen.cmp(&a.last_seen))
                .then(a.email.cmp(&b.email))
        });
        hits.into_iter()
            .take(limit)
            .map(|(_, c)| c.address())
            .collect()
    }

    pub fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }

    pub fn from_json(text: &str) -> serde_json::Result<Self> {
        serde_json::from_str(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(raw: &str) -> Address {
        Address::parse(raw).unwrap()
    }

    fn me() -> Vec<String> {
        vec!["me@example.com".to_owned()]
    }

    #[test]
    fn learns_and_ranks_by_frequency() {
        let mut c = Contacts::new("me@example.com");
        let alice = a("Alice Smith <alice@example.org>");
        let alan = a("alan@example.net");
        c.observe_all([&alice, &alan, &alan, &alan], &me(), 100);
        let hits = c.suggest("al", 5);
        assert_eq!(hits[0].email, "alan@example.net", "seen more often");
        assert_eq!(hits[1].email, "alice@example.org");
        assert_eq!(hits[1].name.as_deref(), Some("Alice Smith"));
    }

    #[test]
    fn matches_name_words_and_substrings_after_prefixes() {
        let mut c = Contacts::new("me@example.com");
        c.observe(&a("Bob Smith <robert@example.org>"), &me(), 1);
        c.observe(&a("smithers@example.net"), &me(), 1);
        c.observe(&a("blacksmith@example.net"), &me(), 1);
        let emails: Vec<String> = c
            .suggest("smith", 10)
            .into_iter()
            .map(|x| x.email)
            .collect();
        assert_eq!(
            emails,
            [
                "smithers@example.net",
                "robert@example.org",
                "blacksmith@example.net"
            ]
        );
        assert!(c.suggest("zzz", 5).is_empty());
        assert!(c.suggest("  ", 5).is_empty());
    }

    #[test]
    fn ignores_me_and_malformed_addresses_and_dedupes_case() {
        let mut c = Contacts::new("me@example.com");
        c.observe(&a("ME@example.com"), &me(), 1);
        c.observe(
            &Address {
                name: None,
                email: "not an address".into(),
            },
            &me(),
            1,
        );
        c.observe(&a("Dan <Dan@Example.org>"), &me(), 1);
        c.observe(&a("dan@example.org"), &me(), 2);
        assert_eq!(c.len(), 1);
        let dan = &c.suggest("dan", 1)[0];
        assert_eq!(
            dan.name.as_deref(),
            Some("Dan"),
            "a later nameless sighting keeps the name"
        );
    }

    #[test]
    fn json_round_trip() {
        let mut c = Contacts::new("me@example.com");
        c.observe(&a("Eve <eve@example.org>"), &me(), 5);
        let back = Contacts::from_json(&c.to_json().unwrap()).unwrap();
        assert_eq!(back, c);
        assert_eq!(back.account, "me@example.com");
    }

    #[test]
    fn store_stays_bounded() {
        let mut c = Contacts::new("me@example.com");
        let many: Vec<Address> = (0..MAX_CONTACTS + 10)
            .map(|i| Address {
                name: None,
                email: format!("user{i}@example.org"),
            })
            .collect();
        c.observe_all(&many, &me(), 1);
        assert_eq!(c.len(), MAX_CONTACTS);
    }
}
