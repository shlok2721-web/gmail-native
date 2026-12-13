//! The icon set: Phosphor icons, subsetted at compile time to just the glyphs used here
//! (a few kilobytes instead of the half-megabyte full font).

use egui::{Color32, FontDefinitions, RichText};

use crate::models::label::{Category, Mailbox, SystemLabel};

use super::palette;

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

pub use ph::regular::*;
pub use ph::fill::STAR as STAR_FILLED;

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

// ---- colours (from `ui-colors.toml`, per theme) ----

pub fn system_label_color(label: SystemLabel) -> Color32 {
    let c = palette::active().icons;
    match label {
        SystemLabel::Inbox => c.inbox,
        SystemLabel::Starred => c.starred,
        SystemLabel::Snoozed => c.snoozed,
        SystemLabel::Sent => c.sent,
        SystemLabel::Drafts => c.drafts,
        SystemLabel::Important => c.important,
        SystemLabel::AllMail => c.all_mail,
        SystemLabel::Spam => c.spam,
        SystemLabel::Trash => c.trash,
    }
    .color()
}

/// Colour of a user label's tag icon.
pub fn label_color() -> Color32 {
    palette::active().icons.label.color()
}

pub fn category_color(category: Category) -> Color32 {
    let c = palette::active().icons;
    match category {
        Category::Primary => c.primary,
        Category::Promotions => c.promotions,
        Category::Social => c.social,
        Category::Updates => c.updates,
        Category::Forums => c.forums,
    }
    .color()
}

/// Colour for a toolbar / button icon, picked by the glyph itself.
pub fn tint(icon: &str) -> Color32 {
    let c = palette::active().icons;
    let table: [(&str, palette::Hex); 21] = [
        (TRAY, c.inbox),
        (STAR, c.starred),
        (CLOCK, c.snoozed),
        (PAPER_PLANE_TILT, c.sent),
        (FILE_TEXT, c.drafts),
        (SPARKLE, c.important),
        (ENVELOPE_SIMPLE, c.all_mail),
        (ENVELOPE_SIMPLE_OPEN, c.all_mail),
        (WARNING_OCTAGON, c.spam),
        (TRASH, c.trash),
        (TAG, c.label),
        (ARCHIVE, c.archive),
        (ARROW_CLOCKWISE, c.refresh),
        (ARROW_BEND_UP_LEFT, c.reply),
        (ARROW_BEND_DOUBLE_UP_LEFT, c.reply),
        (ARROW_BEND_UP_RIGHT, c.forward),
        (PAPERCLIP, c.attach),
        (DOWNLOAD_SIMPLE, c.download),
        (GEAR, c.settings),
        (MAGNIFYING_GLASS, c.search),
        (LIST, c.menu),
    ];
    for (glyph, color) in table {
        if icon == glyph {
            return color.color();
        }
    }
    if icon == DOTS_THREE {
        return c.more.color();
    }
    if icon == ARROW_LEFT {
        return c.back.color();
    }
    c.default.color()
}
