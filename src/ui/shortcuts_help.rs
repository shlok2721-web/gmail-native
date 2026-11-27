//! The keyboard-shortcut reference (`?`), generated from the same table that drives the keys.

use relm4::gtk;
use relm4::gtk::prelude::*;

use crate::models::shortcuts::{Section, SHORTCUTS};

pub fn present(parent: Option<&gtk::Window>) {
    let window = gtk::Window::builder()
        .title("Keyboard shortcuts")
        .default_width(480)
        .default_height(620)
        .build();
    if let Some(parent) = parent {
        window.set_transient_for(Some(parent));
        window.set_destroy_with_parent(true);
    }

    let page = gtk::Box::new(gtk::Orientation::Vertical, 6);
    page.set_margin_top(18);
    page.set_margin_bottom(18);
    page.set_margin_start(22);
    page.set_margin_end(22);

    for section in Section::ALL {
        let title = gtk::Label::new(Some(section.title()));
        title.set_xalign(0.0);
        title.add_css_class("heading");
        title.set_margin_top(12);
        page.append(&title);

        for shortcut in SHORTCUTS.iter().filter(|s| s.section == section) {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            let description = gtk::Label::new(Some(shortcut.description));
            description.set_xalign(0.0);
            description.set_hexpand(true);
            row.append(&description);

            let keys = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            for part in shortcut.keys.split(' ') {
                let cap = gtk::Label::new(Some(part));
                cap.add_css_class("gm-keycap");
                keys.append(&cap);
                keys.append(&gtk::Label::new(Some("then")));
            }
            // A sequence has "then" between its keys, not after the last one.
            if let Some(last) = keys.last_child() {
                keys.remove(&last);
            }
            row.append(&keys);
            page.append(&row);
        }
    }

    let note = gtk::Label::new(Some(
        "Shortcuts work while no text field has focus. Press Esc to leave a conversation.",
    ));
    note.set_xalign(0.0);
    note.set_wrap(true);
    note.add_css_class("dim-label");
    note.set_margin_top(18);
    page.append(&note);

    let scroller = gtk::ScrolledWindow::builder().child(&page).build();
    window.set_child(Some(&scroller));
    window.present();
}
