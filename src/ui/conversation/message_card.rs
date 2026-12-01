//! One message of a conversation: header metadata, the plain-text body once it has been
//! fetched (the snippet until then) and Reply / Reply all / Forward buttons.

use std::rc::Rc;

use jiff::tz::TimeZone;
use relm4::gtk::prelude::*;
use relm4::gtk::{gdk, glib};
use relm4::{adw, gtk};

use crate::models::body::human_size;
use crate::models::draft::ComposeAction;
use crate::models::message::{Address, MessageMeta};
use crate::ui::icons::Icon;
use crate::ui::{icon_button, toggle_class};

/// Called with the message id and what the user asked to do with it.
pub type OnCompose = Rc<dyn Fn(&str, ComposeAction)>;
/// Called with the message id, the attachment's position and its file name.
pub type OnDownload = Rc<dyn Fn(&str, usize, &str)>;

pub fn build(
    message: &MessageMeta,
    me: &str,
    on_compose: &OnCompose,
    on_download: &OnDownload,
) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("gm-message");
    toggle_class(&card, "gm-unread", message.unread);

    let sender_name = message
        .from
        .as_ref()
        .map(|a| a.display_name(me))
        .unwrap_or_else(|| "(unknown sender)".to_owned());
    let sender_email = message.from.as_ref().map(|a| a.email.as_str());

    let avatar = adw::Avatar::new(40, Some(sender_name.as_str()), true);
    avatar.set_valign(gtk::Align::Start);
    if let Some(email) = sender_email {
        load_sender_photo(&avatar, email);
    }

    let name = gtk::Label::new(Some(&sender_name));
    name.set_xalign(0.0);
    name.add_css_class("gm-message-sender");
    if let Some(email) = sender_email {
        name.set_tooltip_text(Some(email));
    }

    let recipients = gtk::Label::new(Some(&recipients_line(message, me)));
    recipients.set_xalign(0.0);
    recipients.set_ellipsize(gtk::pango::EllipsizeMode::End);
    recipients.add_css_class("gm-message-meta");

    let names = gtk::Box::new(gtk::Orientation::Vertical, 2);
    names.set_hexpand(true);
    names.append(&name);
    names.append(&recipients);

    let date = gtk::Label::new(Some(
        &message
            .sent_at
            .to_zoned_datetime(TimeZone::system())
            .strftime("%a, %b %-d, %Y, %-I:%M %p")
            .to_string(),
    ));
    date.add_css_class("gm-message-meta");
    date.set_valign(gtk::Align::Start);

    let header = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    header.append(&avatar);
    header.append(&names);
    if message.is_draft {
        let badge = gtk::Label::new(Some("Draft"));
        badge.add_css_class("gm-draft-badge");
        badge.set_valign(gtk::Align::Start);
        header.append(&badge);
    }
    header.append(&date);
    if !message.is_draft {
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        buttons.set_valign(gtk::Align::Start);
        for (icon, tooltip, action) in [
            (Icon::Reply, "Reply", ComposeAction::Reply),
            (Icon::ReplyAll, "Reply all", ComposeAction::ReplyAll),
            (Icon::Forward, "Forward", ComposeAction::Forward),
        ] {
            let button = icon_button(icon, tooltip);
            let id = message.id.clone();
            let on_compose = on_compose.clone();
            button.connect_clicked(move |_| on_compose(&id, action));
            buttons.append(&button);
        }
        header.append(&buttons);
    }

    // The plain-text body replaces the snippet as soon as it has been fetched.
    let (text, truncated) = match &message.body {
        Some(body) if !body.text.is_empty() => (body.text.as_str(), body.truncated),
        _ => (message.snippet.as_str(), false),
    };
    let body = gtk::Label::new(Some(text));
    body.set_xalign(0.0);
    body.set_wrap(true);
    body.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    body.set_selectable(true);
    body.add_css_class("gm-message-snippet");

    let html_body = message
        .body
        .as_ref()
        .and_then(|body| body.html.as_deref().map(|html| (body, html)))
        .and_then(|(body, html)| {
            crate::mail::html::layout::render(html, &message.id, &body.inline_images)
        })
        .map(|widget| {
            let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
            container.set_margin_start(54);
            container.add_css_class("gm-html-body");
            container.append(&widget);
            container
        });

    card.append(&header);
    if let Some(body) = &message.body {
        if !body.attachments.is_empty() {
            let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
            list.set_margin_start(54);
            list.set_margin_top(8);
            list.set_margin_bottom(8);
            list.add_css_class("gm-attachments");
            for attachment in &body.attachments {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                row.add_css_class("gm-attachment-row");
                row.append(&Icon::Attachment.image());

                let label = gtk::Label::new(Some(&format!(
                    "{} ({})",
                    attachment.filename,
                    human_size(attachment.size)
                )));
                label.set_xalign(0.0);
                label.set_hexpand(true);
                label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                label.set_selectable(true);
                label.add_css_class("gm-attachment-name");
                row.append(&label);

                let save = icon_button(Icon::Download, "Save attachment…");
                save.update_property(&[gtk::accessible::Property::Label(&format!(
                    "Save {}",
                    attachment.filename
                ))]);
                let (id, index, name) = (
                    message.id.clone(),
                    attachment.index,
                    attachment.filename.clone(),
                );
                let on_download = on_download.clone();
                save.connect_clicked(move |_| on_download(&id, index, &name));
                row.append(&save);
                list.append(&row);
            }
            card.append(&list);
        }
    }
    if let Some(html_body) = html_body {
        card.append(&html_body);
    } else {
        card.append(&body);
    }

    if truncated {
        let note = gtk::Label::new(Some("This message is long; the rest is not shown here."));
        note.set_xalign(0.0);
        note.add_css_class("gm-message-meta");
        note.set_margin_start(54);
        note.set_margin_top(6);
        card.append(&note);
    }
    card
}

fn recipients_line(message: &MessageMeta, me: &str) -> String {
    let names = |list: &[Address]| {
        list.iter()
            .map(|a| a.display_name(me))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut line = String::new();
    if !message.to.is_empty() {
        line.push_str("to ");
        line.push_str(&names(&message.to));
    }
    if !message.cc.is_empty() {
        if !line.is_empty() {
            line.push_str(" · ");
        }
        line.push_str("cc ");
        line.push_str(&names(&message.cc));
    }
    line
}

/// Shows the sender's stored or looked-up photo in `avatar` once it is available; until then
/// (and when there is none) the avatar keeps its initials.
fn load_sender_photo(avatar: &adw::Avatar, email: &str) {
    let email = email.to_owned();
    let avatar = avatar.downgrade();
    glib::spawn_future_local(async move {
        let png =
            relm4::spawn(async move { crate::services::avatar::sender_thumbnail(&email).await })
                .await
                .ok()
                .flatten();
        let (Some(png), Some(avatar)) = (png, avatar.upgrade()) else {
            return;
        };
        if let Ok(texture) = gdk::Texture::from_bytes(&glib::Bytes::from(&png[..])) {
            avatar.set_custom_image(Some(&texture));
        }
    });
}
