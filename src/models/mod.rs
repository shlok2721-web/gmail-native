//! Gmail-specific domain types. Deliberately free of any GTK dependency so this
//! layer can be unit-tested headlessly (and split into its own crate if ever needed).
//!
//! Some items are only used by later milestones; they are the stable surface the
//! Gmail client builds on.
#![allow(dead_code)]

pub mod account;
pub mod action;
pub mod autosave;
pub mod body;
pub mod contacts;
pub mod draft;
pub mod label;
pub mod message;
pub mod notify;
pub mod shortcuts;
pub mod snooze;
pub mod thread;
