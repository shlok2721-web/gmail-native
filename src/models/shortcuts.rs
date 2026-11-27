//! Gmail's keyboard shortcuts, as one table that drives both behaviour and the help window,
//! so the two can never disagree.
//!
//! Keys are typed characters (`"#"`, `"I"`), not key codes, so they follow the user's layout.
//! `"g i"` is a two-key sequence: press `g`, then `i`.

use super::label::SystemLabel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Next,
    Previous,
    Open,
    Back,
    Select,
    Star,
    Archive,
    Trash,
    ReportSpam,
    MarkRead,
    MarkUnread,
    Snooze,
    Label,
    Compose,
    Search,
    Reply,
    ReplyAll,
    Forward,
    GoTo(SystemLabel),
    NextPage,
    PreviousPage,
    UndoLast,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Navigation,
    Actions,
    Compose,
    GoTo,
}

impl Section {
    pub const ALL: [Section; 4] = [
        Section::Navigation,
        Section::Actions,
        Section::Compose,
        Section::GoTo,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Section::Navigation => "Navigation",
            Section::Actions => "Working with conversations",
            Section::Compose => "Writing",
            Section::GoTo => "Go to",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Shortcut {
    pub keys: &'static str,
    pub command: Command,
    pub description: &'static str,
    pub section: Section,
}

const fn s(
    keys: &'static str,
    command: Command,
    description: &'static str,
    section: Section,
) -> Shortcut {
    Shortcut {
        keys,
        command,
        description,
        section,
    }
}

use Section::{Actions, Compose as Writing, GoTo as Go, Navigation};

pub const SHORTCUTS: &[Shortcut] = &[
    s("j", Command::Next, "Next conversation", Navigation),
    s("k", Command::Previous, "Previous conversation", Navigation),
    s("o", Command::Open, "Open conversation", Navigation),
    s("u", Command::Back, "Back to the list", Navigation),
    s(
        "]",
        Command::NextPage,
        "Older conversations (next page)",
        Navigation,
    ),
    s(
        "[",
        Command::PreviousPage,
        "Newer conversations (previous page)",
        Navigation,
    ),
    s("/", Command::Search, "Search mail", Navigation),
    s("?", Command::Help, "Show keyboard shortcuts", Navigation),
    s("x", Command::Select, "Select conversation", Actions),
    s("s", Command::Star, "Star or unstar", Actions),
    s("e", Command::Archive, "Archive", Actions),
    s("#", Command::Trash, "Move to Trash", Actions),
    s("!", Command::ReportSpam, "Report spam", Actions),
    s("I", Command::MarkRead, "Mark as read (Shift+I)", Actions),
    s(
        "U",
        Command::MarkUnread,
        "Mark as unread (Shift+U)",
        Actions,
    ),
    s("b", Command::Snooze, "Snooze", Actions),
    s("l", Command::Label, "Label as…", Actions),
    s("z", Command::UndoLast, "Undo the last action", Actions),
    s("c", Command::Compose, "Compose", Writing),
    s("r", Command::Reply, "Reply", Writing),
    s("a", Command::ReplyAll, "Reply all", Writing),
    s("f", Command::Forward, "Forward", Writing),
    s("g i", Command::GoTo(SystemLabel::Inbox), "Go to Inbox", Go),
    s(
        "g s",
        Command::GoTo(SystemLabel::Starred),
        "Go to Starred",
        Go,
    ),
    s(
        "g b",
        Command::GoTo(SystemLabel::Snoozed),
        "Go to Snoozed",
        Go,
    ),
    s("g t", Command::GoTo(SystemLabel::Sent), "Go to Sent", Go),
    s(
        "g d",
        Command::GoTo(SystemLabel::Drafts),
        "Go to Drafts",
        Go,
    ),
    s(
        "g a",
        Command::GoTo(SystemLabel::AllMail),
        "Go to All Mail",
        Go,
    ),
];

impl Shortcut {
    /// "j", or "g then i" for a sequence.
    pub fn display_keys(&self) -> String {
        self.keys.replace(' ', " then ")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Command(Command),
    /// The key starts a sequence (`g`); wait for the next one.
    Pending,
    /// Not a shortcut: let the key through.
    None,
}

/// Interprets one typed character. `pending` is the first key of a sequence, if one is open.
pub fn resolve(pending: Option<char>, key: char) -> Resolution {
    match pending {
        Some(first) => {
            let sequence = format!("{first} {key}");
            SHORTCUTS
                .iter()
                .find(|shortcut| shortcut.keys == sequence)
                .map_or(Resolution::None, |shortcut| {
                    Resolution::Command(shortcut.command)
                })
        }
        None => {
            let single = key.to_string();
            if let Some(shortcut) = SHORTCUTS.iter().find(|shortcut| shortcut.keys == single) {
                return Resolution::Command(shortcut.command);
            }
            let starts_sequence = SHORTCUTS
                .iter()
                .any(|shortcut| shortcut.keys.len() == 3 && shortcut.keys.starts_with(key));
            if starts_sequence {
                Resolution::Pending
            } else {
                Resolution::None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_unique_and_well_formed() {
        for (i, a) in SHORTCUTS.iter().enumerate() {
            assert!(
                a.keys.len() == 1 || (a.keys.len() == 3 && a.keys.as_bytes()[1] == b' '),
                "{}",
                a.keys
            );
            for b in &SHORTCUTS[i + 1..] {
                assert_ne!(a.keys, b.keys);
            }
        }
    }

    #[test]
    fn no_single_key_is_also_a_sequence_prefix() {
        // Otherwise `g` would be both a command and the start of a sequence.
        for a in SHORTCUTS.iter().filter(|s| s.keys.len() == 3) {
            let first = &a.keys[..1];
            assert!(SHORTCUTS.iter().all(|s| s.keys != first), "{first}");
        }
    }

    #[test]
    fn single_keys_and_sequences_resolve() {
        assert_eq!(resolve(None, 'j'), Resolution::Command(Command::Next));
        assert_eq!(resolve(None, '#'), Resolution::Command(Command::Trash));
        assert_eq!(resolve(None, 'I'), Resolution::Command(Command::MarkRead));
        assert_eq!(resolve(None, 'i'), Resolution::None);
        assert_eq!(resolve(None, 'g'), Resolution::Pending);
        assert_eq!(
            resolve(Some('g'), 'i'),
            Resolution::Command(Command::GoTo(SystemLabel::Inbox))
        );
        assert_eq!(
            resolve(Some('g'), 'b'),
            Resolution::Command(Command::GoTo(SystemLabel::Snoozed))
        );
        assert_eq!(resolve(Some('g'), 'x'), Resolution::None);
        assert_eq!(resolve(None, 'É'), Resolution::None);
    }

    #[test]
    fn every_sidebar_mailbox_with_a_shortcut_is_reachable_and_documented() {
        for label in [
            SystemLabel::Inbox,
            SystemLabel::Starred,
            SystemLabel::Snoozed,
            SystemLabel::Sent,
            SystemLabel::Drafts,
            SystemLabel::AllMail,
        ] {
            assert!(
                SHORTCUTS.iter().any(|s| s.command == Command::GoTo(label)),
                "{label:?}"
            );
        }
        for section in Section::ALL {
            assert!(SHORTCUTS.iter().any(|s| s.section == section));
        }
        assert_eq!(
            SHORTCUTS
                .iter()
                .find(|s| s.keys == "g d")
                .unwrap()
                .display_keys(),
            "g then d"
        );
    }
}
