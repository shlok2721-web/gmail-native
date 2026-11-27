//! A To / Cc / Bcc row: a single-line entry holding a comma-separated list, with a
//! suggestion popover fed by the locally learned contacts.
//!
//! * Typing shows up to five matches for the token being typed (not already in the field).
//! * Down / Up move through the matches, Enter or Tab accepts, Escape closes.
//! * On focus-out the text is normalised (`Name <addr>, ...`); anything that cannot be read
//!   as an address stays in the field, marked with the `error` style, and is reported
//!   when the user tries to send.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use relm4::gtk::prelude::*;
use relm4::gtk::{self, gdk, glib};

use super::SharedContacts;
use crate::models::draft::{
    format_address, format_address_list, parse_recipients, split_last_token, ParsedRecipients,
};
use crate::models::message::Address;

const MAX_SUGGESTIONS: usize = 5;

#[derive(Clone)]
pub struct RecipientField {
    row: gtk::Box,
    entry: gtk::Entry,
    suppress: Rc<Cell<bool>>,
}

impl RecipientField {
    /// `on_edit` runs after every user edit (never for programmatic changes).
    pub fn new(label: &str, contacts: SharedContacts, on_edit: impl Fn() + 'static) -> Self {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.add_css_class("gm-compose-row");

        let title = gtk::Label::new(Some(label));
        title.set_xalign(0.0);
        title.add_css_class("gm-compose-label");

        let entry = gtk::Entry::new();
        entry.set_hexpand(true);
        entry.add_css_class("flat");
        entry.add_css_class("gm-compose-entry");
        entry.set_input_purpose(gtk::InputPurpose::Email);
        entry.update_property(&[gtk::accessible::Property::Label(label)]);

        row.append(&title);
        row.append(&entry);

        let suppress = Rc::new(Cell::new(false));
        let on_edit: Rc<dyn Fn()> = Rc::new(on_edit);
        let hits: Rc<RefCell<Vec<Address>>> = Rc::new(RefCell::new(Vec::new()));

        // ---- suggestion popover (never takes focus, so typing continues uninterrupted)
        let popover = gtk::Popover::new();
        popover.set_parent(&entry);
        popover.set_autohide(false);
        popover.set_has_arrow(false);
        popover.set_can_focus(false);
        popover.set_position(gtk::PositionType::Bottom);
        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::Single);
        list.set_can_focus(false);
        list.add_css_class("gm-compose-suggestions");
        popover.set_child(Some(&list));
        {
            let popover = popover.clone();
            entry.connect_destroy(move |_| popover.unparent());
        }

        // Replace the token being typed with the chosen address.
        let accept: Rc<dyn Fn(&Address)> = {
            let (entry, popover, suppress, on_edit) = (
                entry.clone(),
                popover.clone(),
                suppress.clone(),
                on_edit.clone(),
            );
            Rc::new(move |address: &Address| {
                let text = entry.text().to_string();
                let (head, _) = split_last_token(&text);
                let spacer = if head.is_empty() || head.ends_with(char::is_whitespace) {
                    ""
                } else {
                    " "
                };
                let updated = format!("{head}{spacer}{}, ", format_address(address));
                suppress.set(true);
                entry.set_text(&updated);
                suppress.set(false);
                entry.set_position(-1);
                entry.remove_css_class("error");
                popover.popdown();
                on_edit();
            })
        };

        {
            let (hits, accept) = (hits.clone(), accept.clone());
            list.connect_row_activated(move |_, row| {
                let chosen = hits.borrow().get(row.index() as usize).cloned();
                if let Some(address) = chosen {
                    accept(&address);
                }
            });
        }

        // ---- typing
        {
            let (popover, list, hits, suppress, on_edit) = (
                popover.clone(),
                list.clone(),
                hits.clone(),
                suppress.clone(),
                on_edit.clone(),
            );
            entry.connect_changed(move |entry| {
                if suppress.get() {
                    return;
                }
                entry.remove_css_class("error");
                on_edit();

                let text = entry.text().to_string();
                let (head, token) = split_last_token(&text);
                let already: Vec<String> = parse_recipients(head)
                    .valid
                    .into_iter()
                    .map(|a| a.email.to_ascii_lowercase())
                    .collect();
                let found: Vec<Address> = contacts
                    .borrow()
                    .suggest(token, MAX_SUGGESTIONS + already.len())
                    .into_iter()
                    .filter(|a| !already.contains(&a.email.to_ascii_lowercase()))
                    .take(MAX_SUGGESTIONS)
                    .collect();

                while let Some(child) = list.first_child() {
                    list.remove(&child);
                }
                if found.is_empty() {
                    hits.borrow_mut().clear();
                    popover.popdown();
                    return;
                }
                for address in &found {
                    let label = gtk::Label::new(Some(&format_address(address)));
                    label.set_xalign(0.0);
                    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    let row = gtk::ListBoxRow::new();
                    row.set_can_focus(false);
                    row.set_child(Some(&label));
                    list.append(&row);
                }
                if let Some(first) = list.row_at_index(0) {
                    list.select_row(Some(&first));
                }
                *hits.borrow_mut() = found;
                list.set_size_request(entry.width().max(240), -1);
                popover.popup();
            });
        }

        // ---- keyboard navigation while the popover is open
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let (popover, list, hits, accept) =
                (popover.clone(), list.clone(), hits.clone(), accept.clone());
            keys.connect_key_pressed(move |_, key, _, _| {
                if !popover.is_visible() {
                    return glib::Propagation::Proceed;
                }
                let selected = list.selected_row().map(|r| r.index()).unwrap_or(-1);
                let count = hits.borrow().len() as i32;
                match key {
                    gdk::Key::Down | gdk::Key::Up => {
                        let next = if key == gdk::Key::Down {
                            (selected + 1).min(count - 1)
                        } else {
                            (selected - 1).max(0)
                        };
                        if let Some(row) = list.row_at_index(next) {
                            list.select_row(Some(&row));
                        }
                        glib::Propagation::Stop
                    }
                    gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::Tab => {
                        let chosen = hits.borrow().get(selected.max(0) as usize).cloned();
                        match chosen {
                            Some(address) => {
                                accept(&address);
                                glib::Propagation::Stop
                            }
                            None => glib::Propagation::Proceed,
                        }
                    }
                    gdk::Key::Escape => {
                        popover.popdown();
                        glib::Propagation::Stop
                    }
                    _ => glib::Propagation::Proceed,
                }
            });
        }
        entry.add_controller(keys);

        let field = Self {
            row,
            entry: entry.clone(),
            suppress,
        };

        // ---- focus-out: close the popover and tidy the text
        let focus = gtk::EventControllerFocus::new();
        {
            let (field, popover) = (field.clone(), popover.clone());
            focus.connect_leave(move |_| {
                popover.popdown();
                field.commit();
            });
        }
        entry.add_controller(focus);

        field
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.row
    }

    /// Appends a widget (the Cc / Bcc toggles) to the end of the row.
    pub fn append_end(&self, widget: &impl IsA<gtk::Widget>) {
        self.row.append(widget);
    }

    pub fn grab_focus(&self) {
        self.entry.grab_focus();
    }

    pub fn parsed(&self) -> ParsedRecipients {
        parse_recipients(&self.entry.text())
    }

    /// Fills the field programmatically (does not count as a user edit).
    pub fn set_addresses(&self, list: &[Address]) {
        self.suppress.set(true);
        self.entry.set_text(&format_address_list(list));
        self.suppress.set(false);
    }

    pub fn mark_invalid(&self, invalid: bool) {
        if invalid {
            self.entry.add_css_class("error");
        } else {
            self.entry.remove_css_class("error");
        }
    }

    /// Rewrites the text as `Name <addr>, ...`, keeping unreadable tokens visible.
    fn commit(&self) {
        let text = self.entry.text().to_string();
        if text.trim().is_empty() {
            return;
        }
        let parsed = parse_recipients(&text);
        let mut tidy = format_address_list(&parsed.valid);
        for bad in &parsed.invalid {
            if !tidy.is_empty() {
                tidy.push_str(", ");
            }
            tidy.push_str(bad);
        }
        if tidy != text {
            self.suppress.set(true);
            self.entry.set_text(&tidy);
            self.suppress.set(false);
        }
        self.mark_invalid(!parsed.invalid.is_empty());
    }
}
