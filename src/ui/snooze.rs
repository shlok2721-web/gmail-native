//! The snooze menu: Gmail's quick choices plus a date-and-time picker.
//!
//! One function, [`present_menu`], is used everywhere (row buttons, the bulk bar, the
//! conversation toolbar and the `b` shortcut). The popover is created on demand and
//! removed again when it closes, so it never lingers on a recycled list row.

use std::rc::Rc;

use chrono::{DateTime, Datelike, Local, Utc};
use relm4::gtk;
use relm4::gtk::glib;
use relm4::gtk::prelude::*;

use crate::models::snooze;

type OnPick = Rc<dyn Fn(DateTime<Utc>)>;

/// Opens the menu next to `anchor`. `on_pick` receives the chosen wake-up time (once);
/// `on_closed` runs when the menu has gone away, whether or not something was chosen.
pub fn present_menu(
    anchor: &impl IsA<gtk::Widget>,
    on_pick: impl Fn(DateTime<Utc>) + 'static,
    on_closed: impl Fn() + 'static,
) {
    let parent_window = anchor
        .root()
        .and_then(|root| root.downcast::<gtk::Window>().ok());
    let on_pick: OnPick = Rc::new(on_pick);

    let popover = gtk::Popover::new();
    popover.set_parent(anchor);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 2);
    content.set_margin_top(8);
    content.set_margin_bottom(8);
    content.set_margin_start(8);
    content.set_margin_end(8);

    let heading = gtk::Label::new(Some("Snooze until…"));
    heading.set_xalign(0.0);
    heading.add_css_class("heading");
    heading.set_margin_bottom(4);
    content.append(&heading);

    let now = Local::now();
    for (label, at) in snooze::presets(now) {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 24);
        let name = gtk::Label::new(Some(label));
        name.set_xalign(0.0);
        name.set_hexpand(true);
        let when = gtk::Label::new(Some(&snooze::describe_wake(at, now)));
        when.add_css_class("dim-label");
        row.append(&name);
        row.append(&when);

        let button = gtk::Button::new();
        button.set_child(Some(&row));
        button.add_css_class("flat");
        let (popover, on_pick) = (popover.clone(), on_pick.clone());
        button.connect_clicked(move |_| {
            popover.popdown();
            (*on_pick)(at.with_timezone(&Utc));
        });
        content.append(&button);
    }

    let custom = gtk::Button::with_label("Pick date and time…");
    custom.add_css_class("flat");
    {
        let (popover, on_pick) = (popover.clone(), on_pick.clone());
        custom.connect_clicked(move |_| {
            popover.popdown();
            present_picker(parent_window.clone(), on_pick.clone());
        });
    }
    content.append(&custom);
    popover.set_child(Some(&content));

    popover.connect_closed(move |popover| {
        on_closed();
        // Unparenting inside the signal handler would pull the popover out from under GTK.
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover.popup();
}

/// A small modal window: calendar, hour, minute.
fn present_picker(parent: Option<gtk::Window>, on_pick: OnPick) {
    let window = gtk::Window::builder()
        .title("Snooze until…")
        .modal(true)
        .resizable(false)
        .default_width(340)
        .build();
    if let Some(parent) = &parent {
        window.set_transient_for(Some(parent));
        window.set_destroy_with_parent(true);
    }

    let calendar = gtk::Calendar::new();
    // Start on tomorrow: today's default 8 AM has usually passed.
    if let Some(tomorrow) = Local::now().date_naive().succ_opt() {
        if let Ok(date) = glib::DateTime::from_local(
            tomorrow.year(),
            tomorrow.month() as i32,
            tomorrow.day() as i32,
            0,
            0,
            0.0,
        ) {
            calendar.select_day(&date);
        }
    }

    let hour = gtk::SpinButton::with_range(0.0, 23.0, 1.0);
    hour.set_value(8.0);
    let minute = gtk::SpinButton::with_range(0.0, 59.0, 5.0);
    for spin in [&hour, &minute] {
        spin.set_numeric(true);
        spin.set_wrap(true);
        spin.connect_output(|spin| {
            spin.set_text(&format!("{:02}", spin.value_as_int()));
            glib::Propagation::Stop
        });
    }
    let time = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    time.set_halign(gtk::Align::Center);
    time.append(&hour);
    time.append(&gtk::Label::new(Some(":")));
    time.append(&minute);

    let error = gtk::Label::new(None);
    error.add_css_class("error");
    error.set_visible(false);
    error.set_wrap(true);

    let cancel = gtk::Button::with_label("Cancel");
    let save = gtk::Button::with_label("Snooze");
    save.add_css_class("suggested-action");
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    buttons.append(&cancel);
    buttons.append(&save);

    {
        let window = window.clone();
        cancel.connect_clicked(move |_| window.close());
    }
    {
        let (window, calendar, hour, minute, error) = (
            window.clone(),
            calendar.clone(),
            hour.clone(),
            minute.clone(),
            error.clone(),
        );
        save.connect_clicked(move |_| {
            let date = calendar.date();
            let chosen = snooze::custom_time(
                date.year(),
                date.month() as u32,
                date.day_of_month() as u32,
                hour.value_as_int() as u32,
                minute.value_as_int() as u32,
                Local::now(),
            );
            match chosen {
                Ok(at) => {
                    window.close();
                    (*on_pick)(at.with_timezone(&Utc));
                }
                Err(message) => {
                    error.set_label(message);
                    error.set_visible(true);
                }
            }
        });
    }

    let layout = gtk::Box::new(gtk::Orientation::Vertical, 12);
    layout.set_margin_top(16);
    layout.set_margin_bottom(16);
    layout.set_margin_start(16);
    layout.set_margin_end(16);
    layout.append(&calendar);
    layout.append(&time);
    layout.append(&error);
    layout.append(&buttons);
    window.set_child(Some(&layout));
    window.present();
}
