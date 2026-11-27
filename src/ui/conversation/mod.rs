//! Conversation view. Milestone 2 shows header-level data (senders, recipients, dates,
//! snippets); full bodies and the sanitised HTML renderer arrive in Milestone 6.

mod message_card;
mod view;

pub use view::{ConversationInput, ConversationOutput, ConversationView};
