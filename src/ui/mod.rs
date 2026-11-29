//! Native GTK4 / libadwaita user interface (no web view anywhere).

pub mod bundled_icons;
pub mod compose;
pub mod conversation;
pub mod header;
pub mod icons;
pub mod inbox;
pub mod label_picker;
pub mod search_bar;
pub mod settings;
pub mod shortcuts_help;
pub mod sidebar;
pub mod signin;
pub mod snooze;
pub mod window;

use relm4::adw;
use relm4::gtk;
use relm4::gtk::prelude::*;

use crate::config::ColorSchemePref;
use crate::models::action::ThreadAction;
use icons::Icon;

/// Adds or removes a CSS class. Needed for recycled list rows, where a class
/// left over from the previously bound item would otherwise leak into the next.
pub fn toggle_class(widget: &impl IsA<gtk::Widget>, class: &str, enabled: bool) {
    if enabled {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}

pub fn apply_color_scheme(pref: ColorSchemePref) {
    let scheme = match pref {
        ColorSchemePref::System => adw::ColorScheme::Default,
        ColorSchemePref::Light => adw::ColorScheme::ForceLight,
        ColorSchemePref::Dark => adw::ColorScheme::ForceDark,
    };
    adw::StyleManager::default().set_color_scheme(scheme);
}

/// Icon for each conversation action (used by rows, the bulk bar and the conversation view).
pub fn action_icon(action: ThreadAction) -> Icon {
    match action {
        ThreadAction::Archive => Icon::Archive,
        ThreadAction::MoveToInbox => Icon::Inbox,
        ThreadAction::Trash => Icon::Trash,
        ThreadAction::Untrash => Icon::Undo,
        ThreadAction::MarkRead => Icon::MarkRead,
        ThreadAction::MarkUnread => Icon::MarkUnread,
        ThreadAction::Star => Icon::StarOn,
        ThreadAction::Unstar => Icon::StarOff,
        ThreadAction::ReportSpam => Icon::Spam,
        ThreadAction::NotSpam => Icon::NotSpam,
    }
}

/// A flat icon button with a tooltip.
pub fn icon_button(icon: Icon, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::new();
    button.set_child(Some(&icon.image()));
    button.set_tooltip_text(Some(tooltip));
    button.add_css_class("flat");
    button
}
