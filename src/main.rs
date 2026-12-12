//! Gmail Native — a small, cross-platform, Gmail-only desktop client built on egui.
//!
//! One executable, two modes: the window (default) and `--background`, the headless
//! new-mail notifier started when the window closes in background mode. Builds with the
//! `blitz` feature add a third, internal one: `--render-html`, the isolated HTML renderer.

// No console window on Windows; logs still go to stderr when started from a terminal.
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    // Rendering child of the optional Blitz rich view: no window, no account, no network.
    #[cfg(feature = "blitz")]
    if std::env::args().nth(1).as_deref() == Some(gmail_native::rich_render::RENDER_FLAG) {
        std::process::exit(gmail_native::rich_render::run_child());
    }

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
