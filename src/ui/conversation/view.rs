//! Conversation component: back button, subject and one card per message.

use std::cell::RefCell;
use std::rc::Rc;

use relm4::gtk::prelude::*;
use relm4::prelude::*;
use relm4::{adw, gtk};

use super::message_card::{self, OnCompose, OnDownload};
use crate::models::action::ThreadAction;
use crate::models::body::MessageBody;
use chrono::{DateTime, Utc};

use crate::models::draft::ComposeAction;
use crate::models::label::{check_state, CheckState, Label, LabelEdit, LabelId};
use crate::models::message::Conversation;
use crate::ui::icons::Icon;
use crate::ui::{action_icon, icon_button, label_picker, snooze};

enum State {
    /// Nothing open (reading pane without a selection).
    Empty,
    Loading,
    Ready {
        conversation: Conversation,
        me: String,
    },
    Error(String),
}

pub struct ConversationView {
    state: State,
    back_visible: bool,
    /// The user's labels and the open conversation's labels; the label menu reads them
    /// when it opens.
    labels: Rc<RefCell<Vec<Label>>>,
    thread_labels: Rc<RefCell<Vec<LabelId>>>,
    snooze_button: gtk::Button,
    label_button: gtk::Button,
}

#[derive(Debug)]
pub enum ConversationInput {
    /// Show the "select a conversation" placeholder.
    Clear,
    /// The Back button only makes sense when the conversation replaces the list.
    SetBackVisible(bool),
    SetLabels(Vec<Label>),
    SetThreadLabels(Vec<LabelId>),
    OpenSnoozeMenu,
    OpenLabelMenu,
    SetLoading,
    Show {
        conversation: Conversation,
        me: String,
    },
    SetError(String),
    /// Plain-text bodies arrived (they load after the headers).
    SetBodies {
        thread: String,
        bodies: Vec<(String, MessageBody)>,
    },
}

#[derive(Debug)]
pub enum ConversationOutput {
    Back,
    Action(ThreadAction),
    Snooze(DateTime<Utc>),
    EditLabels(LabelEdit),
    CreateLabel(String),
    /// Reply, reply-all or forward the message with this id.
    Compose {
        message_id: String,
        action: ComposeAction,
    },
    /// Save attachment number `index` of this message to disk.
    DownloadAttachment {
        message_id: String,
        index: usize,
        filename: String,
    },
}

pub struct ConversationWidgets {
    back: gtk::Button,
    scroller: gtk::ScrolledWindow,
    /// Conversation currently drawn, so a body refresh keeps the scroll position.
    rendered_thread: String,
    /// Id of the newest message; the footer buttons act on it.
    last_message: Rc<RefCell<Option<String>>>,
    on_compose: OnCompose,
    on_download: OnDownload,
    stack: gtk::Stack,
    title: gtk::Label,
    messages: gtk::Box,
    error_page: adw::StatusPage,
}

impl SimpleComponent for ConversationView {
    type Init = ();
    type Input = ConversationInput;
    type Output = ConversationOutput;
    type Root = gtk::Box;
    type Widgets = ConversationWidgets;

    fn init_root() -> Self::Root {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("gm-card");
        root.set_overflow(gtk::Overflow::Hidden);
        root.set_hexpand(true);
        root
    }

    fn init(
        _init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let back = gtk::Button::new();
        back.set_child(Some(&Icon::Previous.image()));
        back.add_css_class("flat");
        back.set_tooltip_text(Some("Back to list"));
        {
            let sender = sender.clone();
            back.connect_clicked(move |_| {
                let _ = sender.output(ConversationOutput::Back);
            });
        }
        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        toolbar.add_css_class("gm-toolbar");
        toolbar.append(&back);
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        toolbar.append(&spacer);
        let action_button = |action: ThreadAction, tooltip: &str| {
            let button = icon_button(action_icon(action), tooltip);
            let sender = sender.clone();
            button.connect_clicked(move |_| {
                let _ = sender.output(ConversationOutput::Action(action));
            });
            button
        };
        toolbar.append(&action_button(ThreadAction::Archive, "Archive"));
        toolbar.append(&action_button(ThreadAction::ReportSpam, "Report spam"));
        toolbar.append(&action_button(ThreadAction::Trash, "Move to Trash"));

        let labels: Rc<RefCell<Vec<Label>>> = Rc::new(RefCell::new(Vec::new()));
        let thread_labels: Rc<RefCell<Vec<LabelId>>> = Rc::new(RefCell::new(Vec::new()));
        let snooze_button = icon_button(Icon::Snooze, "Snooze");
        {
            let sender = sender.clone();
            snooze_button.connect_clicked(move |button| open_snooze(button, &sender));
        }
        let label_button = icon_button(Icon::Label, "Label as…");
        {
            let (sender, labels, thread_labels) =
                (sender.clone(), labels.clone(), thread_labels.clone());
            label_button.connect_clicked(move |button| {
                open_labels(button, &labels, &thread_labels, &sender)
            });
        }
        toolbar.append(&snooze_button);
        toolbar.append(&label_button);
        toolbar.append(&action_button(ThreadAction::MarkUnread, "Mark as unread"));

        let title = gtk::Label::new(None);
        title.set_xalign(0.0);
        title.set_wrap(true);
        title.set_selectable(true);
        title.add_css_class("gm-conversation-title");

        let messages = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&title);
        content.append(&messages);
        let scroller = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&content)
            .build();

        let spinner = gtk::Spinner::builder()
            .spinning(true)
            .width_request(32)
            .height_request(32)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .vexpand(true)
            .build();
        let error_page = adw::StatusPage::builder()
            .icon_name(Icon::Error.name())
            .title("Couldn't open this conversation")
            .vexpand(true)
            .build();

        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        stack.add_named(&spinner, Some("loading"));
        stack.add_named(&scroller, Some("content"));
        stack.add_named(&error_page, Some("error"));
        let empty_page = adw::StatusPage::builder()
            .icon_name(Icon::Inbox.name())
            .title("Select a conversation")
            .description("Choose one from the list to read it here.")
            .vexpand(true)
            .build();
        stack.add_named(&empty_page, Some("empty"));
        stack.set_visible_child_name("loading");

        // Footer: reply to the newest message, like gmail.com.
        let last_message: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        footer.set_margin_top(8);
        footer.set_margin_bottom(12);
        footer.set_margin_start(20);
        for (icon, label, action) in [
            (Icon::Reply, "Reply", ComposeAction::Reply),
            (Icon::ReplyAll, "Reply all", ComposeAction::ReplyAll),
            (Icon::Forward, "Forward", ComposeAction::Forward),
        ] {
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            content.append(&icon.image());
            content.append(&gtk::Label::new(Some(label)));
            let button = gtk::Button::new();
            button.set_child(Some(&content));
            button.add_css_class("pill");
            let last = last_message.clone();
            let sender = sender.clone();
            button.connect_clicked(move |_| {
                if let Some(id) = last.borrow().clone() {
                    let _ = sender.output(ConversationOutput::Compose {
                        message_id: id,
                        action,
                    });
                }
            });
            footer.append(&button);
        }

        let on_compose: OnCompose = {
            let sender = sender.clone();
            Rc::new(move |id: &str, action: ComposeAction| {
                let _ = sender.output(ConversationOutput::Compose {
                    message_id: id.to_owned(),
                    action,
                });
            })
        };

        let on_download: OnDownload = {
            let sender = sender.clone();
            Rc::new(move |id: &str, index: usize, filename: &str| {
                let _ = sender.output(ConversationOutput::DownloadAttachment {
                    message_id: id.to_owned(),
                    index,
                    filename: filename.to_owned(),
                });
            })
        };

        root.append(&toolbar);
        root.append(&stack);
        root.append(&footer);

        ComponentParts {
            model: ConversationView {
                state: State::Loading,
                back_visible: true,
                labels,
                thread_labels,
                snooze_button,
                label_button,
            },
            widgets: ConversationWidgets {
                back,
                scroller,
                rendered_thread: String::new(),
                last_message,
                on_compose,
                on_download,
                stack,
                title,
                messages,
                error_page,
            },
        }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        self.state = match message {
            ConversationInput::SetLoading => State::Loading,
            ConversationInput::Clear => State::Empty,
            ConversationInput::SetBackVisible(visible) => {
                self.back_visible = visible;
                return;
            }
            ConversationInput::SetLabels(labels) => {
                *self.labels.borrow_mut() = labels;
                return;
            }
            ConversationInput::SetThreadLabels(labels) => {
                *self.thread_labels.borrow_mut() = labels;
                return;
            }
            ConversationInput::OpenSnoozeMenu => {
                open_snooze(&self.snooze_button, &sender);
                return;
            }
            ConversationInput::OpenLabelMenu => {
                open_labels(
                    &self.label_button,
                    &self.labels,
                    &self.thread_labels,
                    &sender,
                );
                return;
            }
            ConversationInput::Show { conversation, me } => {
                *self.thread_labels.borrow_mut() = conversation.label_ids.clone();
                State::Ready { conversation, me }
            }
            ConversationInput::SetError(message) => State::Error(message),
            ConversationInput::SetBodies { thread, bodies } => {
                if let State::Ready { conversation, .. } = &mut self.state {
                    // Ignore bodies of a conversation the user has already left.
                    if conversation.id.as_str() == thread {
                        for (id, body) in bodies {
                            if let Some(message) =
                                conversation.messages.iter_mut().find(|m| m.id == id)
                            {
                                message.body = Some(body);
                            }
                        }
                    }
                }
                return;
            }
        };
    }

    fn update_view(&self, widgets: &mut Self::Widgets, _sender: ComponentSender<Self>) {
        widgets.back.set_visible(self.back_visible);
        match &self.state {
            State::Empty => widgets.stack.set_visible_child_name("empty"),
            State::Loading => widgets.stack.set_visible_child_name("loading"),
            State::Error(message) => {
                widgets.error_page.set_description(Some(message));
                widgets.stack.set_visible_child_name("error");
            }
            State::Ready { conversation, me } => {
                let same_thread = widgets.rendered_thread == conversation.id.as_str();
                let adjustment = widgets.scroller.vadjustment();
                let scroll = adjustment.value();

                widgets.title.set_label(&conversation.subject);
                while let Some(child) = widgets.messages.first_child() {
                    widgets.messages.remove(&child);
                }
                for message in &conversation.messages {
                    widgets
                        .messages
                        .append(&message_card::build(
                            message,
                            me,
                            &widgets.on_compose,
                            &widgets.on_download,
                        ));
                }
                *widgets.last_message.borrow_mut() =
                    conversation.messages.last().map(|m| m.id.clone());
                widgets.rendered_thread = conversation.id.as_str().to_owned();
                widgets.stack.set_visible_child_name("content");

                if same_thread {
                    // Bodies arrived: rebuilding must not throw the reader back to the top.
                    relm4::gtk::glib::idle_add_local_once(move || adjustment.set_value(scroll));
                }
            }
        }
    }
}

fn open_snooze(anchor: &gtk::Button, sender: &ComponentSender<ConversationView>) {
    let sender = sender.clone();
    snooze::present_menu(
        anchor,
        move |until| {
            let _ = sender.output(ConversationOutput::Snooze(until));
        },
        || {},
    );
}

fn open_labels(
    anchor: &gtk::Button,
    labels: &Rc<RefCell<Vec<Label>>>,
    thread_labels: &Rc<RefCell<Vec<LabelId>>>,
    sender: &ComponentSender<ConversationView>,
) {
    let current = thread_labels.borrow();
    let choices: Vec<(Label, CheckState)> = labels
        .borrow()
        .iter()
        .map(|label| (label.clone(), check_state([current.as_slice()], &label.id)))
        .collect();
    drop(current);

    let (apply, create) = (sender.clone(), sender.clone());
    label_picker::present(
        anchor,
        choices,
        move |edit| {
            let _ = apply.output(ConversationOutput::EditLabels(edit));
        },
        move |name| {
            let _ = create.output(ConversationOutput::CreateLabel(name));
        },
        || {},
    );
}
