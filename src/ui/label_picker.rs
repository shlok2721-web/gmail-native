//! "Label as…": a popover of checkboxes (tri-state for a mixed selection) with a field to
//! create a new label. Choices are applied together when the user presses Apply.

use std::cell::RefCell;
use std::rc::Rc;

use relm4::gtk;
use relm4::gtk::glib;
use relm4::gtk::prelude::*;

use crate::models::label::{validate_label_name, CheckState, Label, LabelEdit, LabelId};
use crate::ui::icons::Icon;

/// Opens the picker next to `anchor`. `choices` pairs each user label with its current state
/// across the targeted conversations.
pub fn present(
    anchor: &impl IsA<gtk::Widget>,
    choices: Vec<(Label, CheckState)>,
    on_apply: impl Fn(LabelEdit) + 'static,
    on_create: impl Fn(String) + 'static,
    on_closed: impl Fn() + 'static,
) {
    let popover = gtk::Popover::new();
    popover.set_parent(anchor);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.set_margin_top(10);
    content.set_margin_bottom(10);
    content.set_margin_start(10);
    content.set_margin_end(10);
    content.set_width_request(260);

    let heading = gtk::Label::new(Some("Label as…"));
    heading.set_xalign(0.0);
    heading.add_css_class("heading");
    content.append(&heading);

    // What the user ticked or unticked; `None` while a box is untouched.
    let wishes: Rc<RefCell<Vec<Option<bool>>>> = Rc::new(RefCell::new(vec![None; choices.len()]));

    let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
    if choices.is_empty() {
        let empty = gtk::Label::new(Some("You have no labels yet. Create one below."));
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        empty.add_css_class("dim-label");
        list.append(&empty);
    }
    for (index, (label, state)) in choices.iter().enumerate() {
        let check = gtk::CheckButton::with_label(&label.name);
        match state {
            CheckState::All => check.set_active(true),
            CheckState::Some => check.set_inconsistent(true),
            CheckState::None => {}
        }
        let wishes = wishes.clone();
        check.connect_toggled(move |check| {
            check.set_inconsistent(false);
            if let Some(slot) = wishes.borrow_mut().get_mut(index) {
                *slot = Some(check.is_active());
            }
        });
        list.append(&check);
    }
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .max_content_height(240)
        .propagate_natural_height(true)
        .child(&list)
        .build();
    content.append(&scroller);

    // Create a new label.
    let entry = gtk::Entry::new();
    entry.set_placeholder_text(Some("Create new label"));
    entry.set_hexpand(true);
    let add = gtk::Button::new();
    add.set_child(Some(&Icon::Add.image()));
    add.set_tooltip_text(Some("Create label"));
    let create_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    create_row.append(&entry);
    create_row.append(&add);
    content.append(&create_row);

    let on_create = Rc::new(on_create);
    let try_create = {
        let (popover, entry) = (popover.clone(), entry.clone());
        move || match validate_label_name(&entry.text()) {
            Ok(name) => {
                popover.popdown();
                (*on_create)(name);
            }
            Err(message) => {
                entry.add_css_class("error");
                entry.set_tooltip_text(Some(message));
            }
        }
    };
    let try_create = Rc::new(try_create);
    {
        let try_create = try_create.clone();
        add.connect_clicked(move |_| (*try_create)());
    }
    {
        let try_create = try_create.clone();
        entry.connect_activate(move |_| (*try_create)());
    }
    entry.connect_changed(|entry| {
        entry.remove_css_class("error");
        entry.set_tooltip_text(None);
    });

    // Apply.
    let apply = gtk::Button::with_label("Apply");
    apply.add_css_class("suggested-action");
    apply.set_halign(gtk::Align::End);
    {
        let popover = popover.clone();
        let choices: Vec<(LabelId, CheckState)> = choices
            .iter()
            .map(|(label, state)| (label.id.clone(), *state))
            .collect();
        apply.connect_clicked(move |_| {
            let picked: Vec<(LabelId, CheckState, Option<bool>)> = choices
                .iter()
                .zip(wishes.borrow().iter())
                .map(|((id, state), wish)| (id.clone(), *state, *wish))
                .collect();
            let edit = LabelEdit::from_choices(&picked);
            popover.popdown();
            if !edit.is_empty() {
                on_apply(edit);
            }
        });
    }
    content.append(&apply);

    popover.set_child(Some(&content));
    popover.connect_closed(move |popover| {
        on_closed();
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover.popup();
}
