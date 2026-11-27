//! The draft autosave state machine (pure, no I/O).
//!
//! The compose window feeds it events (`edit`, results of network calls) and asks it
//! what to do next. Its two jobs:
//!
//! 1. **Single flight.** At most one request for a draft is ever in the air. Without this,
//!    two quick autosaves could both run `drafts.create` and leave two copies on the
//!    server; with it, the second save waits for the id the first one returns and
//!    becomes a `drafts.update`.
//! 2. **Never lose or resurrect content.** A failed save keeps the draft dirty so the next
//!    tick retries; a discard that arrives while a create is still in flight deletes
//!    the draft as soon as its id is known; after a discard or a send nothing is
//!    ever saved again.

/// Server-side identity of a draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerIds {
    pub draft_id: String,
    pub thread_id: Option<String>,
}

/// The one network call the caller should make next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncStep {
    Create { revision: u64 },
    Update { ids: ServerIds, revision: u64 },
    Delete { draft_id: String },
}

/// What the "Saving… / Saved" label shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveStatus {
    /// Nothing has been saved and nothing needs to be.
    Idle,
    /// Edited, waiting for the autosave timer.
    Pending,
    Saving,
    Saved,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flight {
    Saving(u64),
    Deleting,
}

#[derive(Debug, Clone)]
pub struct DraftSync {
    ids: Option<ServerIds>,
    /// Bumped by every user edit.
    revision: u64,
    /// The newest revision known to be on the server.
    saved_revision: u64,
    flight: Option<Flight>,
    wants_delete: bool,
    /// After a discard or a send the server draft is gone; never save again.
    finished: bool,
    failed: bool,
}

impl DraftSync {
    /// `ids` is `Some` when the window opened an existing draft (it starts clean).
    pub fn new(ids: Option<ServerIds>) -> Self {
        Self {
            ids,
            revision: 0,
            saved_revision: 0,
            flight: None,
            wants_delete: false,
            finished: false,
            failed: false,
        }
    }

    pub fn ids(&self) -> Option<&ServerIds> {
        self.ids.as_ref()
    }

    /// The user changed something.
    pub fn edit(&mut self) {
        self.revision += 1;
    }

    pub fn is_dirty(&self) -> bool {
        !self.finished && self.saved_revision < self.revision
    }

    pub fn in_flight(&self) -> bool {
        self.flight.is_some()
    }

    /// True when nothing is pending and nothing is in the air: safe to send, keep or close.
    pub fn is_settled(&self) -> bool {
        self.flight.is_none() && !self.wants_delete && !self.is_dirty()
    }

    /// What should happen now? `blank` says the draft has no content worth saving
    /// (so an untouched compose window never creates an empty draft on the server).
    /// Returns `None` while a request is in flight; call again when it finishes.
    pub fn next_step(&mut self, blank: bool) -> Option<SyncStep> {
        if self.flight.is_some() {
            return None;
        }
        if self.wants_delete {
            return match self.ids.take() {
                Some(ids) => {
                    self.flight = Some(Flight::Deleting);
                    Some(SyncStep::Delete {
                        draft_id: ids.draft_id,
                    })
                }
                None => {
                    // Nothing exists on the server (yet); the discard is complete.
                    self.wants_delete = false;
                    self.finished = true;
                    None
                }
            };
        }
        if !self.is_dirty() {
            return None;
        }
        if blank && self.ids.is_none() {
            self.saved_revision = self.revision;
            return None;
        }
        let revision = self.revision;
        self.flight = Some(Flight::Saving(revision));
        Some(match &self.ids {
            None => SyncStep::Create { revision },
            Some(ids) => SyncStep::Update {
                ids: ids.clone(),
                revision,
            },
        })
    }

    pub fn save_succeeded(&mut self, revision: u64, ids: ServerIds) {
        if matches!(self.flight, Some(Flight::Saving(_))) {
            self.flight = None;
        }
        self.ids = Some(ids);
        self.saved_revision = self.saved_revision.max(revision);
        self.failed = false;
    }

    /// The content stays dirty, so the next tick retries.
    pub fn save_failed(&mut self) {
        if matches!(self.flight, Some(Flight::Saving(_))) {
            self.flight = None;
        }
        self.failed = true;
    }

    /// Ask for the server draft to be removed (as soon as no request is in flight).
    pub fn request_delete(&mut self) {
        self.wants_delete = true;
    }

    pub fn delete_succeeded(&mut self) {
        self.flight = None;
        self.wants_delete = false;
        self.finished = true;
        self.failed = false;
    }

    /// A failed delete puts the id back so a retry (or a later send) still knows it.
    pub fn delete_failed(&mut self, ids: ServerIds) {
        self.flight = None;
        self.ids = Some(ids);
        self.failed = true;
    }

    /// `drafts.send` consumed the draft: it no longer exists on the server.
    pub fn mark_sent(&mut self) {
        self.flight = None;
        self.ids = None;
        self.wants_delete = false;
        self.finished = true;
    }

    pub fn status(&self) -> SaveStatus {
        if self.failed && self.flight.is_none() {
            return SaveStatus::Failed;
        }
        if matches!(self.flight, Some(Flight::Saving(_))) {
            return SaveStatus::Saving;
        }
        if self.is_dirty() {
            return SaveStatus::Pending;
        }
        if self.ids.is_some() {
            SaveStatus::Saved
        } else {
            SaveStatus::Idle
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(id: &str) -> ServerIds {
        ServerIds {
            draft_id: id.to_owned(),
            thread_id: Some("t".to_owned()),
        }
    }

    #[test]
    fn create_then_update_then_clean() {
        let mut sync = DraftSync::new(None);
        assert_eq!(sync.status(), SaveStatus::Idle);
        assert!(sync.next_step(false).is_none(), "nothing edited yet");

        sync.edit();
        assert_eq!(sync.status(), SaveStatus::Pending);
        assert_eq!(
            sync.next_step(false),
            Some(SyncStep::Create { revision: 1 })
        );
        assert_eq!(sync.status(), SaveStatus::Saving);

        sync.save_succeeded(1, ids("d1"));
        assert_eq!(sync.status(), SaveStatus::Saved);
        assert!(sync.is_settled());
        assert!(sync.next_step(false).is_none());

        sync.edit();
        assert_eq!(
            sync.next_step(false),
            Some(SyncStep::Update {
                ids: ids("d1"),
                revision: 2
            })
        );
    }

    #[test]
    fn only_one_request_is_in_flight_so_create_is_never_duplicated() {
        let mut sync = DraftSync::new(None);
        sync.edit();
        assert!(matches!(
            sync.next_step(false),
            Some(SyncStep::Create { .. })
        ));
        sync.edit(); // typed more while the create is in the air
        assert!(
            sync.next_step(false).is_none(),
            "must wait for the create to finish"
        );
        assert!(!sync.is_settled());

        sync.save_succeeded(1, ids("d1"));
        assert!(sync.is_dirty(), "revision 2 is not on the server yet");
        assert_eq!(
            sync.next_step(false),
            Some(SyncStep::Update {
                ids: ids("d1"),
                revision: 2
            })
        );
        sync.save_succeeded(2, ids("d1"));
        assert!(sync.is_settled());
    }

    #[test]
    fn failures_stay_dirty_and_retry() {
        let mut sync = DraftSync::new(None);
        sync.edit();
        sync.next_step(false);
        sync.save_failed();
        assert_eq!(sync.status(), SaveStatus::Failed);
        assert!(sync.is_dirty());
        assert_eq!(
            sync.next_step(false),
            Some(SyncStep::Create { revision: 1 })
        );
        assert_eq!(sync.status(), SaveStatus::Saving);
    }

    #[test]
    fn blank_drafts_are_not_created_but_existing_ones_are_updated() {
        let mut sync = DraftSync::new(None);
        sync.edit();
        assert!(sync.next_step(true).is_none());
        assert!(sync.is_settled());
        assert_eq!(sync.status(), SaveStatus::Idle);

        let mut existing = DraftSync::new(Some(ids("d9")));
        assert!(existing.is_settled(), "an opened draft starts clean");
        existing.edit();
        assert!(matches!(
            existing.next_step(true),
            Some(SyncStep::Update { .. })
        ));
    }

    #[test]
    fn discard_deletes_the_server_draft_and_stops_all_saving() {
        let mut sync = DraftSync::new(Some(ids("d1")));
        sync.edit();
        sync.request_delete();
        assert_eq!(
            sync.next_step(false),
            Some(SyncStep::Delete {
                draft_id: "d1".into()
            })
        );
        assert!(sync.next_step(false).is_none());
        sync.delete_succeeded();
        assert!(sync.is_settled());
        sync.edit();
        assert!(
            sync.next_step(false).is_none(),
            "no resurrection after discard"
        );
        assert!(!sync.is_dirty());
    }

    #[test]
    fn discard_during_a_create_waits_for_the_id_then_deletes() {
        let mut sync = DraftSync::new(None);
        sync.edit();
        assert!(matches!(
            sync.next_step(false),
            Some(SyncStep::Create { .. })
        ));
        sync.request_delete();
        assert!(sync.next_step(false).is_none());
        sync.save_succeeded(1, ids("late"));
        assert_eq!(
            sync.next_step(false),
            Some(SyncStep::Delete {
                draft_id: "late".into()
            })
        );
        sync.delete_succeeded();
        assert!(sync.is_settled());
    }

    #[test]
    fn discarding_something_never_saved_needs_no_request() {
        let mut sync = DraftSync::new(None);
        sync.edit();
        sync.request_delete();
        assert!(sync.next_step(false).is_none());
        assert!(sync.is_settled());
        assert!(!sync.is_dirty());
    }

    #[test]
    fn failed_delete_keeps_the_id() {
        let mut sync = DraftSync::new(Some(ids("d1")));
        sync.request_delete();
        sync.next_step(false);
        sync.delete_failed(ids("d1"));
        assert_eq!(sync.status(), SaveStatus::Failed);
        assert_eq!(
            sync.next_step(false),
            Some(SyncStep::Delete {
                draft_id: "d1".into()
            })
        );
    }

    #[test]
    fn sending_consumes_the_draft() {
        let mut sync = DraftSync::new(None);
        sync.edit();
        sync.next_step(false);
        sync.save_succeeded(1, ids("d1"));
        sync.mark_sent();
        assert!(sync.ids().is_none());
        sync.edit();
        assert!(sync.next_step(false).is_none());
        assert!(sync.is_settled());
    }
}
