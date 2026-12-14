//! Gmail Native — a small, cross-platform, Gmail-only desktop client built on egui.
//!
//! One executable, three modes: the window (default), `--background`, the headless new-mail
//! notifier (started when the window closes and at login), and `--register`, which only
//! creates the application entry, icon and login entry and exits (run by the installers).

// No console window on Windows; logs still go to stderr when started from a terminal.
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    if std::env::args()
        .skip(1)
        .any(|a| a == gmail_native::integration::REGISTER_FLAG)
    {
        // Used by the installers: create the menu entry, the icon and the notifier's login
        // entry, without opening a window.
        gmail_native::init_logging();
        if let Err(error) = gmail_native::integration::register_now() {
            eprintln!("could not register the application entry: {error}");
            std::process::exit(1);
        }
    } else if std::env::args()
        .skip(1)
        .any(|a| a == gmail_native::ipc::BACKGROUND_FLAG)
    {
        gmail_native::init_logging();
        gmail_native::notifier::run();
    } else {
        gmail_native::gui::run();
    }
}
