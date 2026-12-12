//! The open conversation: toolbar, subject and one card per message (plain text or HTML).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use egui::{Align, Layout, RichText, Ui};
use jiff::tz::TimeZone;

use crate::mail::html::doc::{self, Doc};
use crate::models::action::ThreadAction;
use crate::models::body::{human_size, MessageBody};
use crate::models::draft::ComposeAction;
use crate::models::label::{Label, LabelId};
use crate::models::message::{Address, Conversation, MessageMeta};

use super::app::{OverlayTarget, WindowInput};
use super::html_view;
use super::icons;
use super::images::{Avatars, ImageCache};
use super::msg::Tx;
use super::theme;
use super::widgets::{avatar, icon_button};

enum State {
    Empty,
    Loading,
    Ready {
        conversation: Conversation,
        me: String,
    },
    Error(String),
}

pub enum ConversationInput {
    Clear,
    SetBackVisible(bool),
    SetLabels(Vec<Label>),
    SetThreadLabels(Vec<LabelId>),
    SetLoading,
    Show {
        conversation: Conversation,
        me: String,
    },
    SetError(String),
    SetBodies {
        thread: String,
        bodies: Vec<(String, MessageBody)>,
    },
}

pub struct ConversationView {
    tx: Tx,
    state: State,
    back_visible: bool,
    labels: Vec<Label>,
    thread_labels: Vec<LabelId>,
    docs: HashMap<String, Option<Rc<Doc>>>,
    photos_requested: HashSet<String>,
    #[cfg(feature = "blitz")]
    rich: super::rich_view::RichViews,
}

impl ConversationView {
    pub fn new(tx: Tx) -> Self {
        Self {
            tx,
            state: State::Empty,
            back_visible: true,
            labels: Vec::new(),
            thread_labels: Vec::new(),
            docs: HashMap::new(),
            photos_requested: HashSet::new(),
            #[cfg(feature = "blitz")]
            rich: super::rich_view::RichViews::default(),
        }
    }

    pub fn labels(&self) -> &[Label] {
        &self.labels
    }

    pub fn thread_labels(&self) -> &[LabelId] {
        &self.thread_labels
    }

    pub fn emit(&mut self, input: ConversationInput) {
        match input {
            ConversationInput::SetLoading => self.state = State::Loading,
            ConversationInput::Clear => {
                self.state = State::Empty;
                self.docs.clear();
                #[cfg(feature = "blitz")]
                self.rich.forget_all();
            }
            ConversationInput::SetBackVisible(visible) => self.back_visible = visible,
            ConversationInput::SetLabels(labels) => self.labels = labels,
            ConversationInput::SetThreadLabels(labels) => self.thread_labels = labels,
            ConversationInput::Show { conversation, me } => {
                self.thread_labels = conversation.label_ids.clone();
                let same_thread = matches!(&self.state, State::Ready { conversation: shown, .. } if shown.id == conversation.id);
                if !same_thread {
                    self.docs.clear();
                }
                // Bodies may have changed: drop cached documents of this thread's messages.
                for message in &conversation.messages {
                    self.docs.remove(&message.id);
                }
                self.state = State::Ready { conversation, me };
            }
            ConversationInput::SetError(message) => self.state = State::Error(message),
            ConversationInput::SetBodies { thread, bodies } => {
                if let State::Ready { conversation, .. } = &mut self.state {
                    if conversation.id.as_str() == thread {
                        for (id, body) in bodies {
                            self.docs.remove(&id);
                            if let Some(message) =
                                conversation.messages.iter_mut().find(|m| m.id == id)
                            {
                                message.body = Some(body);
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, avatars: &Avatars, images: &mut ImageCache) {
        if self.back_visible || matches!(self.state, State::Ready { .. }) {
            self.toolbar(ui);
            ui.separator();
        }
        match &self.state {
            State::Empty => {
                ui.centered_and_justified(|ui| {
                    ui.weak("Select a conversation to read it");
                });
            }
            State::Loading => {
                ui.centered_and_justified(|ui| {
                    ui.spinner();
                });
            }
            State::Error(message) => {
                ui.vertical_centered(|ui| {
                    ui.add_space(40.0);
                    ui.label(RichText::new("Couldn't open this conversation").strong());
                    ui.label(message);
                });
            }
            State::Ready { .. } => self.messages(ui, avatars, images),
        }
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        let ready = matches!(self.state, State::Ready { .. });
        ui.horizontal(|ui| {
            if self.back_visible && icon_button(ui, icons::ARROW_LEFT, "Back to list").clicked() {
                self.tx.emit(WindowInput::BackToList);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !ready {
                    return;
                }
                let act = |ui: &mut Ui, icon: &str, tip: &str, action: ThreadAction| {
                    if icon_button(ui, icon, tip).clicked() {
                        self.tx.emit(WindowInput::ConversationAction(action));
                    }
                };
                act(
                    ui,
                    icons::ENVELOPE_SIMPLE,
                    "Mark as unread",
                    ThreadAction::MarkUnread,
                );
                if icon_button(ui, icons::TAG, "Label as…").clicked() {
                    self.tx
                        .emit(WindowInput::OpenLabels(OverlayTarget::Conversation));
                }
                if icon_button(ui, icons::CLOCK, "Snooze").clicked() {
                    self.tx
                        .emit(WindowInput::OpenSnooze(OverlayTarget::Conversation));
                }
                act(ui, icons::TRASH, "Move to Trash", ThreadAction::Trash);
                act(
                    ui,
                    icons::WARNING_OCTAGON,
                    "Report spam",
                    ThreadAction::ReportSpam,
                );
                act(ui, icons::ARCHIVE, "Archive", ThreadAction::Archive);
            });
        });
    }

    fn messages(&mut self, ui: &mut Ui, avatars: &Avatars, images: &mut ImageCache) {
        // Take the conversation out for the duration of drawing so cards can borrow `self`.
        let State::Ready { conversation, me } = std::mem::replace(&mut self.state, State::Empty)
        else {
            return;
        };
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .id_salt(conversation.id.as_str().to_owned())
            .show(ui, |ui| {
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new(if conversation.subject.is_empty() {
                            "(no subject)"
                        } else {
                            &conversation.subject
                        })
                        .size(21.0)
                        .strong(),
                    );
                });
                ui.add_space(6.0);
                for message in &conversation.messages {
                    self.card(ui, message, &me, avatars, images);
                    ui.add_space(6.0);
                }
            });
        self.state = State::Ready { conversation, me };
    }

    fn card(
        &mut self,
        ui: &mut Ui,
        message: &MessageMeta,
        me: &str,
        avatars: &Avatars,
        images: &mut ImageCache,
    ) {
        let sender_name = message
            .from
            .as_ref()
            .map(|a| a.display_name(me))
            .unwrap_or_else(|| "(unknown sender)".to_owned());
        let sender_email = message.from.as_ref().map(|a| a.email.clone());
        if let Some(email) = &sender_email {
            if !avatars.has(email) && self.photos_requested.insert(email.to_ascii_lowercase()) {
                self.tx.emit(WindowInput::NeedSenderPhoto(email.clone()));
            }
        }

        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_top(|ui| {
                    avatar(
                        ui,
                        avatars,
                        sender_email.as_deref().unwrap_or(""),
                        &sender_name,
                        40.0,
                    );
                    ui.vertical(|ui| {
                        let name = ui.label(RichText::new(&sender_name).strong());
                        if let Some(email) = &sender_email {
                            name.on_hover_text(email);
                        }
                        ui.add(
                            egui::Label::new(
                                RichText::new(recipients_line(message, me)).small().weak(),
                            )
                            .truncate(),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        if !message.is_draft {
                            for (icon, tip, action) in [
                                (
                                    icons::ARROW_BEND_UP_RIGHT,
                                    "Forward",
                                    ComposeAction::Forward,
                                ),
                                (
                                    icons::ARROW_BEND_DOUBLE_UP_LEFT,
                                    "Reply all",
                                    ComposeAction::ReplyAll,
                                ),
                                (icons::ARROW_BEND_UP_LEFT, "Reply", ComposeAction::Reply),
                            ] {
                                if icon_button(ui, icon, tip).clicked() {
                                    self.tx.emit(WindowInput::ComposeFromMessage {
                                        message_id: message.id.clone(),
                                        action,
                                    });
                                }
                            }
                        } else {
                            ui.label(RichText::new("Draft").color(theme::ACCENT).small());
                        }
                        let date = message
                            .sent_at
                            .to_zoned_datetime(TimeZone::system())
                            .strftime("%a, %b %-d, %Y, %-I:%M %p")
                            .to_string();
                        ui.label(RichText::new(date).small().weak());
                    });
                });

                ui.add_space(6.0);
                let indent = 50.0;
                ui.horizontal_top(|ui| {
                    ui.add_space(indent);
                    ui.vertical(|ui| {
                        ui.set_width((ui.available_width() - 4.0).max(100.0));
                        self.body(ui, message, images);
                    });
                });
            });
    }

    fn body(&mut self, ui: &mut Ui, message: &MessageMeta, images: &mut ImageCache) {
        if let Some(body) = &message.body {
            for attachment in &body.attachments {
                ui.horizontal(|ui| {
                    ui.label(icons::PAPERCLIP);
                    ui.add(
                        egui::Label::new(format!(
                            "{} ({})",
                            attachment.filename,
                            human_size(attachment.size)
                        ))
                        .truncate(),
                    );
                    if icon_button(ui, icons::DOWNLOAD_SIMPLE, "Save attachment…").clicked() {
                        self.tx.emit(WindowInput::DownloadAttachment {
                            message_id: message.id.clone(),
                            index: attachment.index,
                            filename: attachment.filename.clone(),
                        });
                    }
                });
            }
        }

        let html = message
            .body
            .as_ref()
            .and_then(|body| body.html.as_deref().map(|html| (body, html)));
        let doc = html.and_then(|(body, html)| {
            self.docs
                .entry(message.id.clone())
                .or_insert_with(|| doc::build(html, &message.id, &body.inline_images).map(Rc::new))
                .clone()
        });

        if let Some(doc) = doc {
            // With the optional Blitz renderer compiled in, a per-message toggle can replace
            // the standard view; `false` means "draw the standard view as usual".
            #[cfg(feature = "blitz")]
            let rich_shown = match html {
                Some((_, source)) => self.rich.show(ui, &message.id, source),
                None => false,
            };
            #[cfg(not(feature = "blitz"))]
            let rich_shown = false;

            if !rich_shown {
                if doc.has_remote_images && !images.message_allowed(&message.id) {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Remote images are blocked to protect your privacy.")
                                .small(),
                        );
                        if ui.small_button("Load images").clicked() {
                            images.allow_message(&message.id);
                        }
                    });
                }
                if let Some(link) = html_view::show(ui, &doc, images, &message.id) {
                    self.tx.emit(WindowInput::OpenUrl(link));
                }
            }
        } else {
            let (text, _) = match &message.body {
                Some(body) if !body.text.is_empty() => (body.text.as_str(), body.truncated),
                _ => (message.snippet.as_str(), false),
            };
            ui.add(egui::Label::new(text).selectable(true));
        }

        if message.body.as_ref().is_some_and(|b| b.truncated) {
            ui.label(
                RichText::new("This message is long; the rest is not shown here.")
                    .small()
                    .weak(),
            );
        }
    }
}

fn recipients_line(message: &MessageMeta, me: &str) -> String {
    let names = |list: &[Address]| {
        list.iter()
            .map(|a| a.display_name(me))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut line = String::new();
    if !message.to.is_empty() {
        line.push_str("to ");
        line.push_str(&names(&message.to));
    }
    if !message.cc.is_empty() {
        if !line.is_empty() {
            line.push_str(" · ");
        }
        line.push_str("cc ");
        line.push_str(&names(&message.cc));
    }
    line
}
