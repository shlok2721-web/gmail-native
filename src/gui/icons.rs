//! The icon set: Phosphor icons, subsetted at compile time to just the glyphs used here
//! (a few kilobytes instead of the half-megabyte full font).

use egui::{FontDefinitions, RichText};

use crate::models::label::{Category, Mailbox, SystemLabel};

egui_phosphor::subset! {
    pub mod ph {
        use regular::{
            ARCHIVE, ARROW_BEND_DOUBLE_UP_LEFT, ARROW_BEND_UP_LEFT, ARROW_BEND_UP_RIGHT,
            ARROW_CLOCKWISE, ARROW_LEFT, BELL, CARET_DOWN, CARET_RIGHT, CHAT_CIRCLE_TEXT, CHECK,
            CLOCK, DOTS_THREE, DOWNLOAD_SIMPLE, ENVELOPE_SIMPLE, ENVELOPE_SIMPLE_OPEN, FILE_TEXT,
            FOLDER, GEAR, INFO, KEYBOARD, LIST, MAGNIFYING_GLASS, PAPERCLIP, PAPER_PLANE_TILT,
            PENCIL_SIMPLE, PLUS, SIGN_OUT, SPARKLE, STAR, TAG, TRASH, TRAY, USERS, USER_CIRCLE,
            WARNING_OCTAGON, X, SIDEBAR_SIMPLE, TEXT_B, TEXT_ITALIC, LINK, SQUARE, CHECK_SQUARE,
        };
        use fill::{STAR};
    }
}

pub use ph::fill::STAR as STAR_FILLED;
pub use ph::regular::*;

/// Registers the icon fonts.
pub fn install(fonts: &mut FontDefinitions) {
    ph::regular::add_to_fonts(fonts);
    ph::fill::add_as_family(fonts);
}

/// A filled star (the starred state), as rich text.
pub fn filled_star() -> RichText {
    RichText::new(STAR_FILLED).family(ph::fill::family())
}

pub fn for_system_label(label: SystemLabel) -> &'static str {
    match label {
        SystemLabel::Inbox => TRAY,
        SystemLabel::Starred => STAR,
        SystemLabel::Snoozed => CLOCK,
        SystemLabel::Sent => PAPER_PLANE_TILT,
        SystemLabel::Drafts => FILE_TEXT,
        SystemLabel::Important => SPARKLE,
        SystemLabel::AllMail => ENVELOPE_SIMPLE,
        SystemLabel::Spam => WARNING_OCTAGON,
        SystemLabel::Trash => TRASH,
    }
}

pub fn for_mailbox(mailbox: &Mailbox) -> &'static str {
    match mailbox {
        Mailbox::System(label) => for_system_label(*label),
        Mailbox::User(_) => TAG,
    }
}

pub fn for_category(category: Category) -> &'static str {
    match category {
        Category::Primary => TRAY,
        Category::Promotions => TAG,
        Category::Social => USERS,
        Category::Updates => INFO,
        Category::Forums => CHAT_CIRCLE_TEXT,
    }
}
