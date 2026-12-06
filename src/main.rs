//! Gmail Native — a Gmail-only, native GTK4 / libadwaita desktop client.
//!
//! This binary is a thin entry point; everything lives in the library (`src/lib.rs`) so
//! it can be shared with `gmail-native-notifier` (`src/bin/notifier.rs`), the GTK-free
//! background helper. See `crate::ipc` for how the two hand off to each other.

fn main() {
    gmail_native::app::run();
}
