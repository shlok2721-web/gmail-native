//! Gmail labels, system mailboxes and inbox categories.
//!
//! Gmail labels are not folders: a message may carry several. Categories are
//! themselves labels (`CATEGORY_*`), and "All Mail" / "Snoozed" have no plain
//! label query, so they return `None` from [`SystemLabel::gmail_id`].

use std::fmt;

use serde::{Deserialize, Serialize};

/// Server-owned label identifier (e.g. `INBOX`, `Label_12`). Kept opaque.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LabelId(String);

impl LabelId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for LabelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Mirrors the `type` field of the `users.labels` resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LabelKind {
    System,
    User,
}

#[derive(Debug, Clone)]
pub struct Label {
    pub id: LabelId,
    pub name: String,
    pub kind: LabelKind,
    pub threads_unread: u32,
}

/// Everything the sidebar needs: counts for the fixed mailboxes plus the user's labels.
#[derive(Debug, Clone, Default)]
pub struct LabelsSnapshot {
    pub counts: Vec<(SystemLabel, u32)>,
    pub user: Vec<Label>,
}

/// The fixed mailboxes in Gmail's sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SystemLabel {
    Inbox,
    Starred,
    Snoozed,
    Sent,
    Drafts,
    Important,
    AllMail,
    Spam,
    Trash,
}

impl SystemLabel {
    /// Sidebar order, matching Gmail.
    pub const SIDEBAR: [SystemLabel; 9] = [
        SystemLabel::Inbox,
        SystemLabel::Starred,
        SystemLabel::Snoozed,
        SystemLabel::Sent,
        SystemLabel::Drafts,
        SystemLabel::Important,
        SystemLabel::AllMail,
        SystemLabel::Spam,
        SystemLabel::Trash,
    ];

    pub fn title(self) -> &'static str {
        match self {
            SystemLabel::Inbox => "Inbox",
            SystemLabel::Starred => "Starred",
            SystemLabel::Snoozed => "Snoozed",
            SystemLabel::Sent => "Sent",
            SystemLabel::Drafts => "Drafts",
            SystemLabel::Important => "Important",
            SystemLabel::AllMail => "All Mail",
            SystemLabel::Spam => "Spam",
            SystemLabel::Trash => "Trash",
        }
    }

    /// Gmail API system label id. `None` where Gmail has no equivalent label:
    /// All Mail is "everything except Spam/Trash", and snooze is a local scheduler.
    pub fn gmail_id(self) -> Option<&'static str> {
        match self {
            SystemLabel::Inbox => Some("INBOX"),
            SystemLabel::Starred => Some("STARRED"),
            SystemLabel::Snoozed => None,
            SystemLabel::Sent => Some("SENT"),
            SystemLabel::Drafts => Some("DRAFT"),
            SystemLabel::Important => Some("IMPORTANT"),
            SystemLabel::AllMail => None,
            SystemLabel::Spam => Some("SPAM"),
            SystemLabel::Trash => Some("TRASH"),
        }
    }
}

/// Inbox category tabs (Gmail implements these as `CATEGORY_*` labels).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Primary,
    Promotions,
    Social,
    Updates,
    Forums,
}

impl Category {
    /// Tabs Gmail enables by default.
    pub const DEFAULT_TABS: [Category; 3] =
        [Category::Primary, Category::Promotions, Category::Social];

    /// Categories the user may switch on in addition to [`Category::DEFAULT_TABS`].
    /// (Gmail's API does not reveal which tabs are enabled in the web UI, so the app
    /// keeps its own setting.)
    pub const OPTIONAL_TABS: [Category; 2] = [Category::Updates, Category::Forums];

    /// The tab bar for a given set of enabled optional categories: the defaults, then the
    /// optional ones in Gmail's order. Unknown or duplicate entries are ignored.
    pub fn tabs(extra: &[Category]) -> Vec<Category> {
        let mut tabs = Category::DEFAULT_TABS.to_vec();
        for optional in Category::OPTIONAL_TABS {
            if extra.contains(&optional) {
                tabs.push(optional);
            }
        }
        tabs
    }

    pub fn title(self) -> &'static str {
        match self {
            Category::Primary => "Primary",
            Category::Promotions => "Promotions",
            Category::Social => "Social",
            Category::Updates => "Updates",
            Category::Forums => "Forums",
        }
    }

    pub fn gmail_id(self) -> &'static str {
        match self {
            Category::Primary => "CATEGORY_PERSONAL",
            Category::Promotions => "CATEGORY_PROMOTIONS",
            Category::Social => "CATEGORY_SOCIAL",
            Category::Updates => "CATEGORY_UPDATES",
            Category::Forums => "CATEGORY_FORUMS",
        }
    }
}

/// What the main list is currently showing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mailbox {
    System(SystemLabel),
    User(LabelId),
}

impl Mailbox {
    pub fn gmail_label_id(&self) -> Option<&str> {
        match self {
            Mailbox::System(label) => label.gmail_id(),
            Mailbox::User(id) => Some(id.as_str()),
        }
    }
}

// ---- applying labels to conversations ---------------------------------------------------

/// How a label relates to a set of conversations (Gmail's tri-state checkbox).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckState {
    None,
    Some,
    All,
}

/// State of `label` across conversations, each given as its label ids.
pub fn check_state<'a>(
    conversations: impl IntoIterator<Item = &'a [LabelId]>,
    label: &LabelId,
) -> CheckState {
    let (mut total, mut with) = (0usize, 0usize);
    for labels in conversations {
        total += 1;
        if labels.contains(label) {
            with += 1;
        }
    }
    match (total, with) {
        (0, _) | (_, 0) => CheckState::None,
        (t, w) if t == w => CheckState::All,
        _ => CheckState::Some,
    }
}

/// A change to apply to conversations: labels to add and labels to remove.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LabelEdit {
    pub add: Vec<LabelId>,
    pub remove: Vec<LabelId>,
}

impl LabelEdit {
    pub fn is_empty(&self) -> bool {
        self.add.is_empty() && self.remove.is_empty()
    }

    /// What the user's checkbox choices amount to. Each choice is
    /// `(label, state before, wish)`; `wish` is `None` while the box is untouched.
    /// Only real changes become part of the edit.
    pub fn from_choices(choices: &[(LabelId, CheckState, Option<bool>)]) -> Self {
        let mut edit = LabelEdit::default();
        for (label, before, wish) in choices {
            match (wish, before) {
                (Some(true), CheckState::None | CheckState::Some) => edit.add.push(label.clone()),
                (Some(false), CheckState::All | CheckState::Some) => {
                    edit.remove.push(label.clone())
                }
                _ => {}
            }
        }
        edit
    }

    /// Mirrors the edit on a locally held list of label ids (optimistic update).
    pub fn apply_to(&self, labels: &mut Vec<LabelId>) {
        labels.retain(|l| !self.remove.contains(l));
        for id in &self.add {
            if !labels.contains(id) {
                labels.push(id.clone());
            }
        }
    }

    /// Whether the edit takes a conversation out of the mailbox being viewed.
    pub fn leaves_mailbox(&self, mailbox: &Mailbox) -> bool {
        match mailbox {
            Mailbox::User(id) => self.remove.contains(id),
            Mailbox::System(_) => false,
        }
    }
}

/// Longest label name Gmail accepts.
pub const MAX_LABEL_NAME: usize = 225;

/// Trims and checks a label name typed by the user.
pub fn validate_label_name(raw: &str) -> Result<String, &'static str> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("Enter a name for the label.");
    }
    if name.chars().count() > MAX_LABEL_NAME {
        return Err("Label names can be at most 225 characters long.");
    }
    if name.chars().any(char::is_control) {
        return Err("Label names cannot contain control characters.");
    }
    Ok(name.to_owned())
}

#[cfg(test)]
mod label_tests {
    use super::*;

    fn id(s: &str) -> LabelId {
        LabelId::new(s)
    }

    #[test]
    fn tri_state_over_several_conversations() {
        let a = vec![id("A"), id("B")];
        let b = vec![id("A")];
        let sets = [a.as_slice(), b.as_slice()];
        assert_eq!(check_state(sets, &id("A")), CheckState::All);
        assert_eq!(check_state(sets, &id("B")), CheckState::Some);
        assert_eq!(check_state(sets, &id("C")), CheckState::None);
        assert_eq!(
            check_state(std::iter::empty::<&[LabelId]>(), &id("A")),
            CheckState::None
        );
    }

    #[test]
    fn edits_contain_only_real_changes() {
        let choices = [
            (id("keep"), CheckState::All, Some(true)), // already on everywhere
            (id("add"), CheckState::None, Some(true)), // newly ticked
            (id("fill"), CheckState::Some, Some(true)), // mixed -> everywhere
            (id("drop"), CheckState::All, Some(false)), // unticked
            (id("clear"), CheckState::Some, Some(false)), // mixed -> nowhere
            (id("noop"), CheckState::None, Some(false)), // off and stays off
            (id("untouched"), CheckState::Some, None),
        ];
        let edit = LabelEdit::from_choices(&choices);
        assert_eq!(edit.add, vec![id("add"), id("fill")]);
        assert_eq!(edit.remove, vec![id("drop"), id("clear")]);
        assert!(LabelEdit::from_choices(&[]).is_empty());
    }

    #[test]
    fn edit_applies_locally_and_knows_when_a_thread_leaves() {
        let edit = LabelEdit {
            add: vec![id("B")],
            remove: vec![id("A")],
        };
        let mut labels = vec![id("A"), id("INBOX")];
        edit.apply_to(&mut labels);
        assert_eq!(labels, vec![id("INBOX"), id("B")]);
        assert!(edit.leaves_mailbox(&Mailbox::User(id("A"))));
        assert!(!edit.leaves_mailbox(&Mailbox::User(id("B"))));
        assert!(!edit.leaves_mailbox(&Mailbox::System(SystemLabel::Inbox)));
    }

    #[test]
    fn label_names_are_validated() {
        assert_eq!(validate_label_name("  Work  ").unwrap(), "Work");
        assert!(validate_label_name("   ").is_err());
        assert!(validate_label_name("bad\nname").is_err());
        assert!(validate_label_name(&"x".repeat(226)).is_err());
        assert!(validate_label_name(&"x".repeat(225)).is_ok());
    }

    #[test]
    fn tab_bar_follows_the_enabled_categories() {
        use Category::*;
        assert_eq!(Category::tabs(&[]), vec![Primary, Promotions, Social]);
        assert_eq!(
            Category::tabs(&[Forums, Updates]),
            vec![Primary, Promotions, Social, Updates, Forums]
        );
        assert_eq!(
            Category::tabs(&[Primary, Social, Updates, Updates]),
            vec![Primary, Promotions, Social, Updates]
        );
    }
}
