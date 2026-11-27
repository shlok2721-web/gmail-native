//! The Gmail-style search field. It only reports the raw query string; the
//! string is later passed verbatim to Gmail's `q` parameter (operators such as
//! `from:` or `has:attachment` are interpreted server-side, never re-implemented).

use std::rc::Rc;

use relm4::gtk::prelude::*;
use relm4::{adw, gtk};

/// `on_query` is called with the text on Enter, and with `""` when the field is cleared.
pub fn build(on_query: impl Fn(String) + 'static) -> (adw::Clamp, gtk::SearchEntry) {
    let entry = gtk::SearchEntry::new();
    entry.set_placeholder_text(Some("Search mail"));
    entry.set_hexpand(true);
    entry.add_css_class("gm-search");

    let on_query = Rc::new(on_query);

    {
        let on_query = on_query.clone();
        entry.connect_activate(move |entry| (*on_query)(entry.text().to_string()));
    }
    entry.connect_search_changed(move |entry| {
        if entry.text().is_empty() {
            (*on_query)(String::new());
        }
    });

    let clamp = adw::Clamp::builder()
        .maximum_size(680)
        .tightening_threshold(480)
        .hexpand(true)
        .child(&entry)
        .build();
    (clamp, entry)
}
