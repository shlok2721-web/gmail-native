//! Email-safe HTML: sanitize -> parse -> style cascade -> toolkit-independent document model
//! (`doc`). The window draws the model with egui (`gui::html_view`).

pub mod doc;
pub mod parse;
pub mod sanitize;
pub mod style;
