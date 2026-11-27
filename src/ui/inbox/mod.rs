//! The central message list: toolbar, category tabs and a virtualised thread list.

mod list;
mod row;

pub use list::{Inbox, InboxCommand, InboxInput, InboxOutput};
