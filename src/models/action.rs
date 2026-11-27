//! User actions on conversations, expressed as Gmail label changes.
//!
//! Gmail has no "move" or "archive" primitive: archiving removes `INBOX`, reading
//! removes `UNREAD`, starring adds `STARRED`. Trash has dedicated endpoints.

use super::label::{Mailbox, SystemLabel};
use super::thread::ThreadSummary;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadAction {
    Archive,
    MoveToInbox,
    Trash,
    Untrash,
    MarkRead,
    MarkUnread,
    Star,
    Unstar,
    /// Gmail's "Report spam": adds `SPAM`, removes `INBOX`.
    ReportSpam,
    NotSpam,
}

/// What must be sent to Gmail for an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionRequest {
    Modify {
        add: &'static [&'static str],
        remove: &'static [&'static str],
    },
    Trash,
    Untrash,
}

impl ThreadAction {
    pub fn request(self) -> ActionRequest {
        match self {
            ThreadAction::Archive => ActionRequest::Modify {
                add: &[],
                remove: &["INBOX"],
            },
            ThreadAction::MoveToInbox => ActionRequest::Modify {
                add: &["INBOX"],
                remove: &[],
            },
            ThreadAction::MarkRead => ActionRequest::Modify {
                add: &[],
                remove: &["UNREAD"],
            },
            ThreadAction::MarkUnread => ActionRequest::Modify {
                add: &["UNREAD"],
                remove: &[],
            },
            ThreadAction::Star => ActionRequest::Modify {
                add: &["STARRED"],
                remove: &[],
            },
            ThreadAction::Unstar => ActionRequest::Modify {
                add: &[],
                remove: &["STARRED"],
            },
            ThreadAction::ReportSpam => ActionRequest::Modify {
                add: &["SPAM"],
                remove: &["INBOX"],
            },
            ThreadAction::NotSpam => ActionRequest::Modify {
                add: &["INBOX"],
                remove: &["SPAM"],
            },
            ThreadAction::Trash => ActionRequest::Trash,
            ThreadAction::Untrash => ActionRequest::Untrash,
        }
    }

    pub fn inverse(self) -> ThreadAction {
        match self {
            ThreadAction::Archive => ThreadAction::MoveToInbox,
            ThreadAction::MoveToInbox => ThreadAction::Archive,
            ThreadAction::Trash => ThreadAction::Untrash,
            ThreadAction::Untrash => ThreadAction::Trash,
            ThreadAction::MarkRead => ThreadAction::MarkUnread,
            ThreadAction::MarkUnread => ThreadAction::MarkRead,
            ThreadAction::Star => ThreadAction::Unstar,
            ThreadAction::Unstar => ThreadAction::Star,
            ThreadAction::ReportSpam => ThreadAction::NotSpam,
            ThreadAction::NotSpam => ThreadAction::ReportSpam,
        }
    }

    /// Only destructive-looking actions offer "Undo" (as gmail.com does).
    pub fn is_undoable(self) -> bool {
        matches!(
            self,
            ThreadAction::Archive | ThreadAction::Trash | ThreadAction::ReportSpam
        )
    }

    /// Text for the confirmation toast; `None` for actions that need no announcement.
    pub fn confirmation(self, count: usize) -> Option<String> {
        let noun = if count == 1 {
            "Conversation".to_owned()
        } else {
            format!("{count} conversations")
        };
        match self {
            ThreadAction::Archive => Some(format!("{noun} archived")),
            ThreadAction::Trash => Some(format!("{noun} moved to Trash")),
            ThreadAction::MarkRead => Some(format!("{noun} marked as read")),
            ThreadAction::MarkUnread => Some(format!("{noun} marked as unread")),
            ThreadAction::ReportSpam => Some(format!("{noun} reported as spam")),
            ThreadAction::NotSpam => Some(format!("{noun} marked as not spam")),
            _ => None,
        }
    }

    /// Whether a thread stops belonging to `mailbox` after this action.
    /// In a search every result stays visible (they match by text, not by label).
    pub fn removes_from_view(self, mailbox: &Mailbox, searching: bool) -> bool {
        if searching {
            return false;
        }
        match (self, mailbox) {
            (ThreadAction::Archive, Mailbox::System(SystemLabel::Inbox)) => true,
            (ThreadAction::Trash, Mailbox::System(SystemLabel::Trash)) => false,
            (ThreadAction::Trash, _) => true,
            (ThreadAction::Untrash, Mailbox::System(SystemLabel::Trash)) => true,
            (ThreadAction::ReportSpam, Mailbox::System(SystemLabel::Spam)) => false,
            (ThreadAction::ReportSpam, _) => true,
            (ThreadAction::NotSpam, Mailbox::System(SystemLabel::Spam)) => true,
            (ThreadAction::Unstar, Mailbox::System(SystemLabel::Starred)) => true,
            _ => false,
        }
    }

    /// Mirrors the action on a bare list of label ids (the open conversation's labels).
    pub fn apply_to_labels(self, labels: &mut Vec<super::label::LabelId>) {
        use super::label::LabelId;
        match self.request() {
            ActionRequest::Modify { add, remove } => {
                labels.retain(|l| !remove.contains(&l.as_str()));
                for id in add {
                    if !labels.iter().any(|l| l.as_str() == *id) {
                        labels.push(LabelId::new(*id));
                    }
                }
            }
            ActionRequest::Trash => {
                if !labels.iter().any(|l| l.as_str() == "TRASH") {
                    labels.push(LabelId::new("TRASH"));
                }
            }
            ActionRequest::Untrash => labels.retain(|l| l.as_str() != "TRASH"),
        }
    }

    /// Mirrors the action on a locally held summary (optimistic update).
    pub fn apply_to(self, thread: &mut ThreadSummary) {
        use super::label::LabelId;
        let set = |labels: &mut Vec<LabelId>, id: &str, present: bool| {
            labels.retain(|l| l.as_str() != id);
            if present {
                labels.push(LabelId::new(id));
            }
        };
        match self {
            ThreadAction::MarkRead => {
                thread.unread = false;
                set(&mut thread.label_ids, "UNREAD", false);
            }
            ThreadAction::MarkUnread => {
                thread.unread = true;
                set(&mut thread.label_ids, "UNREAD", true);
            }
            ThreadAction::Star => {
                thread.starred = true;
                set(&mut thread.label_ids, "STARRED", true);
            }
            ThreadAction::Unstar => {
                thread.starred = false;
                set(&mut thread.label_ids, "STARRED", false);
            }
            ThreadAction::Archive => set(&mut thread.label_ids, "INBOX", false),
            ThreadAction::MoveToInbox => set(&mut thread.label_ids, "INBOX", true),
            ThreadAction::Trash => set(&mut thread.label_ids, "TRASH", true),
            ThreadAction::Untrash => set(&mut thread.label_ids, "TRASH", false),
            ThreadAction::ReportSpam => {
                set(&mut thread.label_ids, "SPAM", true);
                set(&mut thread.label_ids, "INBOX", false);
            }
            ThreadAction::NotSpam => {
                set(&mut thread.label_ids, "SPAM", false);
                set(&mut thread.label_ids, "INBOX", true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverse_is_an_involution() {
        use ThreadAction::*;
        for action in [
            Archive,
            MoveToInbox,
            Trash,
            Untrash,
            MarkRead,
            MarkUnread,
            Star,
            Unstar,
            ReportSpam,
            NotSpam,
        ] {
            assert_eq!(action.inverse().inverse(), action);
        }
    }

    #[test]
    fn archive_only_leaves_the_inbox_view() {
        let inbox = Mailbox::System(SystemLabel::Inbox);
        let sent = Mailbox::System(SystemLabel::Sent);
        assert!(ThreadAction::Archive.removes_from_view(&inbox, false));
        assert!(!ThreadAction::Archive.removes_from_view(&sent, false));
        assert!(!ThreadAction::Archive.removes_from_view(&inbox, true));
        assert!(ThreadAction::Trash.removes_from_view(&sent, false));
    }

    #[test]
    fn spam_leaves_every_view_except_spam_itself() {
        let inbox = Mailbox::System(SystemLabel::Inbox);
        let spam = Mailbox::System(SystemLabel::Spam);
        assert!(ThreadAction::ReportSpam.removes_from_view(&inbox, false));
        assert!(!ThreadAction::ReportSpam.removes_from_view(&spam, false));
        assert!(ThreadAction::NotSpam.removes_from_view(&spam, false));
        assert!(ThreadAction::ReportSpam.is_undoable());
        assert_eq!(
            ThreadAction::ReportSpam.request(),
            ActionRequest::Modify {
                add: &["SPAM"],
                remove: &["INBOX"]
            }
        );
    }

    #[test]
    fn actions_mirror_on_a_bare_label_list() {
        use crate::models::label::LabelId;
        let mut labels = vec![LabelId::new("INBOX"), LabelId::new("UNREAD")];
        ThreadAction::Star.apply_to_labels(&mut labels);
        ThreadAction::MarkRead.apply_to_labels(&mut labels);
        ThreadAction::Archive.apply_to_labels(&mut labels);
        assert_eq!(labels, vec![LabelId::new("STARRED")]);
        ThreadAction::Trash.apply_to_labels(&mut labels);
        ThreadAction::Trash.apply_to_labels(&mut labels);
        assert_eq!(labels.iter().filter(|l| l.as_str() == "TRASH").count(), 1);
        ThreadAction::Untrash.apply_to_labels(&mut labels);
        assert!(!labels.iter().any(|l| l.as_str() == "TRASH"));
    }

    #[test]
    fn confirmation_text_pluralises() {
        assert_eq!(
            ThreadAction::Archive.confirmation(1).unwrap(),
            "Conversation archived"
        );
        assert_eq!(
            ThreadAction::Trash.confirmation(3).unwrap(),
            "3 conversations moved to Trash"
        );
        assert!(ThreadAction::Star.confirmation(1).is_none());
    }
}
