//! The compose window: one `adw::Window` per message, so several drafts can be open at once.

mod recipient;
mod window;

use std::cell::RefCell;
use std::rc::Rc;

use crate::models::contacts::Contacts;

pub use window::{ComposeInit, ComposeOutput, ComposeWindow, SendJob};

/// Recipient-completion data shared by every compose window (UI thread only).
pub type SharedContacts = Rc<RefCell<Contacts>>;
