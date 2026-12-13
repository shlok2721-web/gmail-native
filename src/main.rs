//! Gmail Native — a small, cross-platform, Gmail-only desktop client built on egui.
//!
//! One executable, two modes: the window (default) and `--background`, the headless
//! new-mail notifier started when the window closes in background mode.

// No console window on Windows; logs still go to stderr when started from a terminal.
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    if std::env::args()
        .skip(1)
        .any(|a| a == gmail_native::ipc::BACKGROUND_FLAG)
    {
        gmail_native::init_logging();
        gmail_native::notifier::run();
    } else {
        gmail_native::gui::run();
    }
}
