//! Desktop notifications through GIO (`GNotification`), which talks to the notification
//! daemon or the desktop portal. libnotify is not needed.
//!
//! Clicking a notification activates the application action `app.open-thread` with the
//! conversation id (empty = just show the window). The notification is attributed to the
//! application through its id, so a desktop file named `<APP_ID>.desktop` must be installed.

use relm4::gtk::gio;
use relm4::gtk::glib;
use relm4::gtk::glib::prelude::*;
use relm4::gtk::prelude::*;

use crate::models::notify::Notice;

const OPEN_THREAD: &str = "open-thread";
const QUIT: &str = "quit";

/// Registers `app.open-thread` and `app.quit` (Ctrl+Q). Call once, when the window exists.
pub fn install_actions(on_open: impl Fn(String) + 'static) {
    let app = relm4::main_application();

    let open = gio::SimpleAction::new(OPEN_THREAD, Some(glib::VariantTy::STRING));
    open.connect_activate(move |_, parameter| {
        let thread = parameter
            .and_then(|value| value.get::<String>())
            .unwrap_or_default();
        on_open(thread);
    });
    app.add_action(&open);

    let quit = gio::SimpleAction::new(QUIT, None);
    quit.connect_activate(|_, _| relm4::main_application().quit());
    app.add_action(&quit);
    app.set_accels_for_action("app.quit", &["<Primary>q"]);
}

pub fn send(notice: &Notice) {
    let notification = gio::Notification::new(&notice.title);
    if !notice.body.is_empty() {
        notification.set_body(Some(&notice.body));
    }
    notification.set_priority(gio::NotificationPriority::Normal);
    let target = notice
        .thread
        .as_ref()
        .map(|thread| thread.as_str().to_owned())
        .unwrap_or_default()
        .to_variant();
    notification.set_default_action_and_target_value(&format!("app.{OPEN_THREAD}"), Some(&target));
    relm4::main_application().send_notification(Some(&notice.key), &notification);
}

/// Removes the notification of a conversation the user has now opened.
pub fn withdraw_thread(thread_id: &str) {
    relm4::main_application().withdraw_notification(&format!("thread-{thread_id}"));
}
