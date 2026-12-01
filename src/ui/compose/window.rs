//! One compose window.
//!
//! ## Lifecycle
//!
//! ```text
//!  Editing ──Send──▶ Finalizing(Send) ──saved──▶ ReadyToSend + Closed
//!     │  ▲                 │ save failed
//!     │  └─────────────────┘ (back to Editing with an error toast)
//!     ├──close/discard──▶ Finalizing(Keep | Discard) ──settled──▶ Closed
//! ```
//!
//! Editing never blocks: every change bumps a revision in [`DraftSync`], and a debounced
//! timer (2 s after the last keystroke) asks it for the next network call. `DraftSync`
//! guarantees a single request in flight, so a draft is created exactly once and updated
//! afterwards. Sending first flushes the final content into the draft; the main window
//! then waits out the undo delay and runs `drafts.send` (see `ComposeOutput::ReadyToSend`).

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use relm4::adw::prelude::*;
use relm4::gtk::{gdk, gio, glib};
use relm4::prelude::*;
use relm4::{adw, gtk};

use super::recipient::RecipientField;
use super::SharedContacts;
use crate::errors::AppError;
use crate::gmail::client::GmailClient;
use crate::gmail::mime;
use crate::mail::outgoing;
use crate::models::account::SendAs;
use crate::models::autosave::{DraftSync, SaveStatus, ServerIds, SyncStep};
use crate::models::body::{human_size, MAX_HTML_BYTES};
use crate::models::draft::{
    attachment_fits, sanitize_filename, swap_signature, Attachment, ComposeSeed, Draft,
    ReplyContext, MAX_ATTACHMENT_BYTES,
};
use crate::models::message::Address;
use crate::session::Session;
use crate::ui::icons::Icon;
use crate::ui::{icon_button, toggle_class};

/// Quiet period after the last keystroke before the draft is saved.
const AUTOSAVE_DELAY: Duration = Duration::from_secs(2);
/// Wait before retrying after a failed autosave.
const RETRY_DELAY: Duration = Duration::from_secs(10);

pub struct ComposeInit {
    pub id: u64,
    pub seed: ComposeSeed,
    pub session: Session,
    /// Never empty: the account's send-as identities, or a fallback built from the account.
    pub identities: Vec<SendAs>,
    pub contacts: SharedContacts,
    pub parent: gtk::Window,
}

/// Everything the main window needs to send a saved draft after the undo delay, and to
/// reopen it if the user undoes or the send fails.
#[derive(Debug)]
pub struct SendJob {
    pub compose_id: u64,
    pub ids: ServerIds,
    /// `Message-ID` (no brackets) of the saved message; used to find it after a send of
    /// unknown outcome.
    pub rfc822_id: String,
    /// For recipient completion.
    pub recipients: Vec<Address>,
    pub restore: ComposeSeed,
}

#[derive(Debug)]
pub enum ComposeOutput {
    ReadyToSend(Box<SendJob>),
    /// The first save created this server draft (lets the main window avoid opening it twice).
    DraftCreated {
        compose_id: u64,
        draft_id: String,
    },
    /// The window is gone (sent, kept, or discarded).
    Closed(u64),
}

#[derive(Debug, Clone)]
pub struct SaveFailure {
    message: String,
    /// Network-type failures are retried automatically; validation failures are not.
    retryable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseChoice {
    Keep,
    Discard,
    Cancel,
}

#[derive(Debug)]
pub enum ComposeInput {
    /// Any field changed.
    Edited,
    MarkdownToggled(bool),
    /// Formatted content was pasted (copied from a web page, or the source of an HTML file).
    /// `prefix` / `suffix` are the text before and after the cursor at the moment of pasting;
    /// `text` is the clipboard's own plain-text version, used only if the HTML is unusable.
    PasteRich {
        html: String,
        text: String,
        prefix: String,
        suffix: String,
    },
    /// Drop the pasted formatting and go back to editing the plain-text version.
    RemoveFormatting,
    AutosaveTick(u64),
    FromChanged(u32),
    AddAttachments,
    AttachmentsPicked(Vec<PathBuf>),
    AttachmentLoaded(Result<Attachment, String>),
    RemoveAttachment(u64),
    SaveFinished {
        revision: u64,
        result: Result<ServerIds, SaveFailure>,
    },
    DeleteFinished {
        draft_id: String,
        ok: bool,
    },
    SendClicked,
    SendConfirmed,
    DiscardClicked,
    CloseRequested,
    CloseChoice(CloseChoice),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Keep,
    Discard,
    Send,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Editing,
    Finalizing(Purpose),
}

pub struct ComposeWindow {
    id: u64,
    window: adw::Window,
    session: Session,
    identities: Vec<SendAs>,
    from_index: usize,
    ui: Ui,
    sync: DraftSync,
    baseline: Draft,
    message_id: String,
    keep_when_pristine: bool,
    reply: Option<ReplyContext>,
    lossy_html: bool,
    markdown: bool,
    /// Sanitized HTML body pasted by the person; while set, the text view shows (read-only)
    /// its plain-text twin and the message is sent as multipart/alternative.
    rich_html: Option<String>,
    attachments: Vec<Attachment>,
    next_attachment_id: u64,
    phase: Phase,
    /// Only the timer with the current generation acts; older ones are stale.
    tick_generation: u64,
    /// Lets the close handler distinguish "user clicked ×" from "we are done".
    force_close: Rc<Cell<bool>>,
}

/// Widget handles the component reads from and writes to.
struct Ui {
    shell: adw::ToolbarView,
    toasts: adw::ToastOverlay,
    title: adw::WindowTitle,
    to: RecipientField,
    cc: RecipientField,
    bcc: RecipientField,
    subject: gtk::Entry,
    body: gtk::TextView,
    rich_banner: adw::Banner,
    markdown_toggle: gtk::ToggleButton,
    attachment_box: gtk::Box,
    attachment_list: gtk::ListBox,
    attachment_total: gtk::Label,
}

impl SimpleComponent for ComposeWindow {
    type Init = ComposeInit;
    type Input = ComposeInput;
    type Output = ComposeOutput;
    type Root = adw::Window;
    type Widgets = ();

    fn init_root() -> Self::Root {
        adw::Window::builder()
            .default_width(680)
            .default_height(620)
            .build()
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let ComposeInit {
            id,
            seed,
            session,
            identities,
            contacts,
            parent,
        } = init;
        let draft = &seed.draft;
        root.set_transient_for(Some(&parent));
        root.set_destroy_with_parent(true);

        // ---- which identity is selected -------------------------------------------------
        let from_index = draft
            .from
            .as_ref()
            .and_then(|from| {
                identities
                    .iter()
                    .position(|i| i.email.eq_ignore_ascii_case(&from.email))
            })
            .unwrap_or_else(|| identities.iter().position(|i| i.is_default).unwrap_or(0));

        // ---- header bar -------------------------------------------------------------------
        let title = adw::WindowTitle::new(&window_title(&draft.subject), "");
        let header = adw::HeaderBar::new();
        header.set_title_widget(Some(&title));

        let discard = icon_button(Icon::Trash, "Discard draft");
        {
            let input = sender.input_sender().clone();
            discard.connect_clicked(move |_| input.emit(ComposeInput::DiscardClicked));
        }
        header.pack_start(&discard);

        let send = gtk::Button::new();
        let send_content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        send_content.append(&Icon::Send.image());
        send_content.append(&gtk::Label::new(Some("Send")));
        send.set_child(Some(&send_content));
        send.add_css_class("suggested-action");
        send.set_tooltip_text(Some("Send (Ctrl+Enter)"));
        {
            let input = sender.input_sender().clone();
            send.connect_clicked(move |_| input.emit(ComposeInput::SendClicked));
        }
        header.pack_end(&send);

        let attach = icon_button(Icon::Attachment, "Attach files");
        {
            let input = sender.input_sender().clone();
            attach.connect_clicked(move |_| input.emit(ComposeInput::AddAttachments));
        }
        header.pack_end(&attach);

        let markdown_toggle = gtk::ToggleButton::with_label("Markdown");
        markdown_toggle.set_tooltip_text(Some("Write this message using Markdown formatting"));
        markdown_toggle.set_active(draft.markdown);
        markdown_toggle.set_sensitive(draft.html.is_none());
        markdown_toggle.add_css_class("flat");
        {
            let input = sender.input_sender().clone();
            markdown_toggle.connect_toggled(move |toggle| {
                input.emit(ComposeInput::MarkdownToggled(toggle.is_active()));
            });
        }
        header.pack_end(&markdown_toggle);

        // ---- address rows -----------------------------------------------------------------
        let on_edit = {
            let input = sender.input_sender().clone();
            move || input.emit(ComposeInput::Edited)
        };

        let from_dropdown = (identities.len() > 1).then(|| {
            let labels: Vec<String> = identities.iter().map(SendAs::label).collect();
            let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            let dropdown = gtk::DropDown::from_strings(&refs);
            dropdown.set_selected(from_index as u32);
            dropdown.set_hexpand(true);
            dropdown.add_css_class("flat");
            dropdown
        });

        let to = RecipientField::new("To", contacts.clone(), on_edit.clone());
        let cc = RecipientField::new("Cc", contacts.clone(), on_edit.clone());
        let bcc = RecipientField::new("Bcc", contacts, on_edit.clone());
        to.set_addresses(&draft.to);
        cc.set_addresses(&draft.cc);
        bcc.set_addresses(&draft.bcc);
        cc.widget().set_visible(!draft.cc.is_empty());
        bcc.widget().set_visible(!draft.bcc.is_empty());

        // Cc / Bcc toggles live at the end of the To row.
        for (label, field) in [("Cc", &cc), ("Bcc", &bcc)] {
            let toggle = gtk::ToggleButton::with_label(label);
            toggle.add_css_class("flat");
            toggle.set_active(field.widget().is_visible());
            let row = field.widget().clone();
            let field = field.clone();
            toggle.connect_toggled(move |toggle| {
                row.set_visible(toggle.is_active());
                if toggle.is_active() {
                    field.grab_focus();
                }
            });
            to.append_end(&toggle);
        }

        let subject_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        subject_row.add_css_class("gm-compose-row");
        let subject_label = gtk::Label::new(Some("Subject"));
        subject_label.set_xalign(0.0);
        subject_label.add_css_class("gm-compose-label");
        let subject = gtk::Entry::new();
        subject.set_hexpand(true);
        subject.add_css_class("flat");
        subject.add_css_class("gm-compose-entry");
        subject.set_text(&draft.subject);
        subject.update_property(&[gtk::accessible::Property::Label("Subject")]);
        subject_row.append(&subject_label);
        subject_row.append(&subject);
        {
            let input = sender.input_sender().clone();
            subject.connect_changed(move |_| input.emit(ComposeInput::Edited));
        }

        // ---- body ---------------------------------------------------------------------------
        let body = gtk::TextView::new();
        body.set_wrap_mode(gtk::WrapMode::WordChar);
        body.add_css_class("gm-compose-body");
        body.set_vexpand(true);
        body.buffer().set_text(&draft.body);
        body.buffer().place_cursor(&body.buffer().start_iter());
        // A formatted body is shown as its plain-text twin and cannot be edited in place:
        // edits here would silently drift away from the HTML that is actually sent.
        body.set_editable(draft.html.is_none());
        body.set_cursor_visible(draft.html.is_none());
        {
            // Copying from a web page puts `text/html` on the clipboard beside the text, and
            // the text view only ever reads the text. Take over the paste so the formatting
            // is kept; everything that is not rich content is inserted exactly as before.
            let input = sender.input_sender().clone();
            body.connect_paste_clipboard(move |view| {
                if !view.is_editable() {
                    return;
                }
                let clipboard = view.clipboard();
                let formats = clipboard.formats();
                let has_html = formats.contain_mime_type("text/html");
                let has_text = formats.contains_type(glib::Type::STRING);
                if !has_html && !has_text {
                    return; // e.g. an image: leave it to GTK
                }
                view.stop_signal_emission_by_name("paste-clipboard");
                let (view, input) = (view.clone(), input.clone());
                glib::MainContext::default().spawn_local(async move {
                    handle_paste(view, clipboard, has_html, input).await;
                });
            });
        }
        {
            let input = sender.input_sender().clone();
            body.buffer()
                .connect_changed(move |_| input.emit(ComposeInput::Edited));
        }
        let body_scroller = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&body)
            .build();

        // ---- attachments ----------------------------------------------------------------------
        let attachment_list = gtk::ListBox::new();
        attachment_list.set_selection_mode(gtk::SelectionMode::None);
        attachment_list.add_css_class("boxed-list");
        let attachment_total = gtk::Label::new(None);
        attachment_total.set_xalign(0.0);
        attachment_total.add_css_class("gm-message-meta");
        let attachment_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        attachment_box.add_css_class("gm-compose-attachments");
        attachment_box.append(&attachment_list);
        attachment_box.append(&attachment_total);
        attachment_box.set_visible(false);

        // ---- assemble -------------------------------------------------------------------------
        let banner = adw::Banner::new(
            "This draft has rich formatting. Editing it here saves it as plain text.",
        );
        banner.set_revealed(draft.lossy_html);

        let rich_banner = adw::Banner::new(
            "This message keeps the formatting you pasted. The box below is its plain-text version.",
        );
        rich_banner.set_button_label(Some("Remove formatting"));
        rich_banner.set_revealed(draft.html.is_some());
        {
            let input = sender.input_sender().clone();
            rich_banner.connect_button_clicked(move |_| input.emit(ComposeInput::RemoveFormatting));
        }

        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.append(&banner);
        column.append(&rich_banner);
        if let Some(dropdown) = &from_dropdown {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.add_css_class("gm-compose-row");
            let label = gtk::Label::new(Some("From"));
            label.set_xalign(0.0);
            label.add_css_class("gm-compose-label");
            row.append(&label);
            row.append(dropdown);
            column.append(&row);
        }
        column.append(to.widget());
        column.append(cc.widget());
        column.append(bcc.widget());
        column.append(&subject_row);
        column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        column.append(&attachment_box);
        column.append(&body_scroller);

        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&column));
        let shell = adw::ToolbarView::new();
        shell.add_top_bar(&header);
        shell.set_content(Some(&toasts));
        root.set_content(Some(&shell));

        if let Some(dropdown) = &from_dropdown {
            let input = sender.input_sender().clone();
            dropdown.connect_selected_notify(move |d| {
                input.emit(ComposeInput::FromChanged(d.selected()))
            });
        }

        // ---- window-level behaviour --------------------------------------------------------------
        let force_close = Rc::new(Cell::new(false));
        {
            let (force, input) = (force_close.clone(), sender.input_sender().clone());
            root.connect_close_request(move |_| {
                if force.get() {
                    glib::Propagation::Proceed
                } else {
                    input.emit(ComposeInput::CloseRequested);
                    glib::Propagation::Stop
                }
            });
        }
        // Ctrl+Enter sends, like gmail.com.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let input = sender.input_sender().clone();
            keys.connect_key_pressed(move |_, key, _, state| {
                let enter = matches!(
                    key,
                    relm4::gtk::gdk::Key::Return | relm4::gtk::gdk::Key::KP_Enter
                );
                if enter && state.contains(relm4::gtk::gdk::ModifierType::CONTROL_MASK) {
                    input.emit(ComposeInput::SendClicked);
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
        }
        root.add_controller(keys);

        // New messages start in To; replies and forwards with recipients start in the body.
        if draft.to.is_empty() && draft.cc.is_empty() {
            to.grab_focus();
        } else {
            body.grab_focus();
        }

        let attachments = draft.attachments.clone();
        let next_attachment_id = attachments.iter().map(|a| a.id).max().unwrap_or(0) + 1;
        let model = ComposeWindow {
            id,
            window: root.clone(),
            session,
            from_index,
            sync: DraftSync::new(seed.ids.clone()),
            baseline: seed.baseline.clone(),
            message_id: seed.message_id.clone(),
            keep_when_pristine: seed.keep_when_pristine,
            reply: draft.reply.clone(),
            lossy_html: draft.lossy_html,
            markdown: draft.markdown && draft.html.is_none(),
            rich_html: draft.html.clone(),
            attachments,
            next_attachment_id,
            identities,
            ui: Ui {
                shell,
                toasts,
                title,
                to,
                cc,
                bcc,
                subject,
                body,
                rich_banner,
                markdown_toggle,
                attachment_box,
                attachment_list,
                attachment_total,
            },
            phase: Phase::Editing,
            tick_generation: 0,
            force_close,
        };
        model.rebuild_attachment_list(&sender);
        model.refresh_status();

        let mut model = model;
        // Content that has no server draft yet (see `ComposeSeed::unsent`) is saved right away.
        if seed.ids.is_none() && !seed.draft.is_pristine(&seed.baseline) {
            model.sync.edit();
            model.schedule_tick(&sender, Duration::from_millis(300));
        }

        ComponentParts { model, widgets: () }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            ComposeInput::PasteRich {
                html,
                text,
                prefix,
                suffix,
            } => {
                if self.phase != Phase::Editing || self.rich_html.is_some() {
                    return;
                }
                let combined = outgoing::prepare(&html).and_then(|rich| {
                    let join = |before: &str, middle: &str, after: &str| {
                        let mut out = String::from(before);
                        if !before.is_empty() && !before.ends_with('\n') {
                            out.push('\n');
                        }
                        out.push_str(middle);
                        if !after.is_empty() && !after.starts_with('\n') {
                            out.push('\n');
                        }
                        out.push_str(after);
                        out
                    };
                    let page = format!(
                        "{}{}{}",
                        outgoing::text_to_html(&prefix),
                        rich.html,
                        outgoing::text_to_html(&suffix)
                    );
                    (page.len() <= MAX_HTML_BYTES)
                        .then(|| (page, join(&prefix, &rich.text, &suffix)))
                });
                match combined {
                    Some((page, plain)) => {
                        self.rich_html = Some(page);
                        self.markdown = false;
                        self.ui.markdown_toggle.set_active(false);
                        self.ui.markdown_toggle.set_sensitive(false);
                        self.ui.body.buffer().set_text(&plain); // fires Edited
                        self.ui.body.set_editable(false);
                        self.ui.body.set_cursor_visible(false);
                        self.ui.rich_banner.set_revealed(true);
                        sender.input(ComposeInput::Edited);
                    }
                    None => {
                        self.toast("That content couldn't be kept as formatted text, so it was pasted as plain text.");
                        let fallback = if text.trim().is_empty() {
                            crate::gmail::bodies::html_to_plain(&html)
                        } else {
                            text
                        };
                        insert_plain(&self.ui.body, &fallback);
                    }
                }
            }

            ComposeInput::RemoveFormatting => {
                if self.phase == Phase::Editing && self.rich_html.take().is_some() {
                    self.ui.body.set_editable(true);
                    self.ui.body.set_cursor_visible(true);
                    self.ui.rich_banner.set_revealed(false);
                    self.ui.markdown_toggle.set_sensitive(true);
                    self.ui.body.grab_focus();
                    sender.input(ComposeInput::Edited);
                }
            }

            ComposeInput::MarkdownToggled(enabled) => {
                if self.phase == Phase::Editing
                    && self.rich_html.is_none()
                    && self.markdown != enabled
                {
                    self.markdown = enabled;
                    // The toggle affects the MIME representation, so it is part of the
                    // autosaved draft even when the text itself did not change.
                    sender.input(ComposeInput::Edited);
                }
            }

            ComposeInput::Edited => {
                if self.phase != Phase::Editing {
                    return;
                }
                self.sync.edit();
                self.ui
                    .title
                    .set_title(&window_title(&self.ui.subject.text()));
                self.schedule_tick(&sender, AUTOSAVE_DELAY);
                self.refresh_status();
            }

            ComposeInput::AutosaveTick(generation) => {
                if generation != self.tick_generation || self.phase != Phase::Editing {
                    return;
                }
                self.pump(&sender, false);
                self.refresh_status();
            }

            ComposeInput::FromChanged(index) => {
                let index = index as usize;
                if index >= self.identities.len() || index == self.from_index {
                    return;
                }
                let old = self.identities[self.from_index].signature.clone();
                let new = self.identities[index].signature.clone();
                self.from_index = index;
                if self.rich_html.is_some() {
                    // The signature is part of the formatted body already; swapping it in the
                    // plain-text twin alone would make the two halves disagree.
                    sender.input(ComposeInput::Edited);
                    return;
                }
                let current = self.body_text();
                let swapped = swap_signature(&current, old.as_deref(), new.as_deref());
                if swapped != current {
                    self.ui.body.buffer().set_text(&swapped); // fires Edited
                } else {
                    sender.input(ComposeInput::Edited);
                }
            }

            ComposeInput::AddAttachments => self.pick_files(&sender),

            ComposeInput::AttachmentsPicked(paths) => {
                for path in paths {
                    let input = sender.input_sender().clone();
                    relm4::spawn(async move {
                        let loaded = tokio::task::spawn_blocking(move || load_file(&path))
                            .await
                            .unwrap_or_else(|_| Err("Could not read that file.".to_owned()));
                        input.emit(ComposeInput::AttachmentLoaded(loaded));
                    });
                }
            }

            ComposeInput::AttachmentLoaded(result) => match result {
                Err(message) => self.toast(&message),
                Ok(mut attachment) => {
                    if !attachment_fits(self.attachment_bytes(), attachment.size()) {
                        self.toast("Attachments can add up to at most 25 MB.");
                        return;
                    }
                    attachment.id = self.next_attachment_id;
                    self.next_attachment_id += 1;
                    self.attachments.push(attachment);
                    self.rebuild_attachment_list(&sender);
                    sender.input(ComposeInput::Edited);
                }
            },

            ComposeInput::RemoveAttachment(id) => {
                self.attachments.retain(|a| a.id != id);
                self.rebuild_attachment_list(&sender);
                sender.input(ComposeInput::Edited);
            }

            ComposeInput::SaveFinished { revision, result } => {
                match result {
                    Ok(ids) => {
                        let first = self.sync.ids().is_none();
                        let draft_id = ids.draft_id.clone();
                        self.sync.save_succeeded(revision, ids);
                        if first {
                            let _ = sender.output(ComposeOutput::DraftCreated {
                                compose_id: self.id,
                                draft_id,
                            });
                        }
                    }
                    Err(failure) => {
                        self.sync.save_failed();
                        match self.phase {
                            // Sending or keeping is only safe after a successful save: stop and
                            // let the user decide. (A discard does not depend on saving.)
                            Phase::Finalizing(Purpose::Send | Purpose::Keep) => {
                                self.abort_finalizing(&failure.message);
                                return;
                            }
                            Phase::Finalizing(Purpose::Discard) => {}
                            Phase::Editing if failure.retryable => {
                                self.schedule_tick(&sender, RETRY_DELAY)
                            }
                            Phase::Editing => {}
                        }
                    }
                }
                self.advance(&sender);
            }

            ComposeInput::DeleteFinished { draft_id, ok } => {
                if ok {
                    self.sync.delete_succeeded();
                } else {
                    self.sync.delete_failed(ServerIds {
                        draft_id,
                        thread_id: None,
                    });
                    // The draft stays on the server; do not keep the user waiting.
                    if self.phase == Phase::Finalizing(Purpose::Discard) {
                        self.finish(&sender, None);
                        return;
                    }
                }
                self.advance(&sender);
            }

            ComposeInput::SendClicked => {
                if self.phase != Phase::Editing {
                    return;
                }
                let (draft, invalid) = self.collect_draft();
                self.mark_invalid_fields();
                if !invalid.is_empty() {
                    self.toast("One of the recipients isn't a valid email address.");
                    return;
                }
                if let Err(error) = draft.validate_for_send() {
                    self.toast(&error.to_string());
                    return;
                }
                if draft.subject.trim().is_empty() {
                    self.ask_empty_subject(&sender);
                } else {
                    sender.input(ComposeInput::SendConfirmed);
                }
            }

            ComposeInput::SendConfirmed => {
                if self.phase != Phase::Editing {
                    return;
                }
                // An untouched reply has nothing to save yet: force the first save so a
                // server draft exists to send.
                if self.sync.ids().is_none() {
                    self.sync.edit();
                }
                self.begin_finalizing(Purpose::Send, &sender);
            }

            ComposeInput::DiscardClicked => {
                if self.phase != Phase::Editing {
                    return;
                }
                let (draft, _) = self.collect_draft();
                if draft.is_pristine(&self.baseline) && !self.keep_when_pristine {
                    self.begin_finalizing(Purpose::Discard, &sender);
                } else {
                    self.ask_discard(&sender);
                }
            }

            ComposeInput::CloseRequested => {
                if self.phase != Phase::Editing {
                    return;
                }
                let (draft, _) = self.collect_draft();
                if draft.is_pristine(&self.baseline) {
                    let purpose = if self.keep_when_pristine {
                        Purpose::Keep
                    } else {
                        Purpose::Discard
                    };
                    self.begin_finalizing(purpose, &sender);
                } else {
                    self.ask_keep_or_discard(&sender);
                }
            }

            ComposeInput::CloseChoice(choice) => match choice {
                CloseChoice::Cancel => {}
                CloseChoice::Keep => self.begin_finalizing(Purpose::Keep, &sender),
                CloseChoice::Discard => self.begin_finalizing(Purpose::Discard, &sender),
            },
        }
    }
}

// ---- state machine plumbing ---------------------------------------------------------------------

impl ComposeWindow {
    fn schedule_tick(&mut self, sender: &ComponentSender<Self>, delay: Duration) {
        self.tick_generation += 1;
        let generation = self.tick_generation;
        let input = sender.input_sender().clone();
        glib::timeout_add_local_once(delay, move || {
            input.emit(ComposeInput::AutosaveTick(generation))
        });
    }

    /// Asks the state machine for the next network call and starts it.
    fn pump(&mut self, sender: &ComponentSender<Self>, force: bool) {
        let (draft, _) = self.collect_draft();
        let blank = !force && draft.is_pristine(&self.baseline);
        let Some(step) = self.sync.next_step(blank) else {
            return;
        };
        let client = self.session.client.clone();
        let input = sender.input_sender().clone();
        match step {
            SyncStep::Delete { draft_id } => {
                relm4::spawn(async move {
                    let ok = client.delete_draft(&draft_id).await.is_ok();
                    input.emit(ComposeInput::DeleteFinished { draft_id, ok });
                });
            }
            SyncStep::Create { revision } => {
                let message_id = self.message_id.clone();
                relm4::spawn(async move {
                    let result = save_draft(client, None, draft, message_id).await;
                    input.emit(ComposeInput::SaveFinished { revision, result });
                });
            }
            SyncStep::Update { ids, revision } => {
                let message_id = self.message_id.clone();
                relm4::spawn(async move {
                    let result = save_draft(client, Some(ids), draft, message_id).await;
                    input.emit(ComposeInput::SaveFinished { revision, result });
                });
            }
        }
    }

    /// Called after every network result.
    fn advance(&mut self, sender: &ComponentSender<Self>) {
        match self.phase {
            Phase::Editing => {
                // Edits made while a request was in flight still need their own save.
                if self.sync.is_dirty() && !self.sync.in_flight() {
                    self.schedule_tick(sender, AUTOSAVE_DELAY);
                }
            }
            Phase::Finalizing(purpose) => {
                self.pump(sender, purpose == Purpose::Send);
                if self.sync.is_settled() {
                    self.complete(purpose, sender);
                }
            }
        }
        self.refresh_status();
    }

    fn begin_finalizing(&mut self, purpose: Purpose, sender: &ComponentSender<Self>) {
        self.phase = Phase::Finalizing(purpose);
        self.ui.shell.set_sensitive(false);
        if purpose == Purpose::Discard {
            self.sync.request_delete();
        }
        self.advance(sender);
    }

    fn abort_finalizing(&mut self, message: &str) {
        self.phase = Phase::Editing;
        self.ui.shell.set_sensitive(true);
        self.toast(&format!("Couldn't save the message: {message}"));
        self.refresh_status();
    }

    fn complete(&mut self, purpose: Purpose, sender: &ComponentSender<Self>) {
        match purpose {
            Purpose::Keep | Purpose::Discard => self.finish(sender, None),
            Purpose::Send => {
                let (draft, _) = self.collect_draft();
                let Some(ids) = self.sync.ids().cloned() else {
                    self.abort_finalizing("the draft could not be created.");
                    return;
                };
                let job = SendJob {
                    compose_id: self.id,
                    ids: ids.clone(),
                    rfc822_id: self.message_id.clone(),
                    recipients: draft.all_recipients().cloned().collect(),
                    restore: ComposeSeed::restored(
                        draft,
                        self.baseline.clone(),
                        ids,
                        self.message_id.clone(),
                    ),
                };
                self.finish(sender, Some(job));
            }
        }
    }

    /// Closes the window for good and tells the main window.
    fn finish(&mut self, sender: &ComponentSender<Self>, job: Option<SendJob>) {
        self.force_close.set(true);
        self.window.destroy();
        if let Some(job) = job {
            let _ = sender.output(ComposeOutput::ReadyToSend(Box::new(job)));
        }
        let _ = sender.output(ComposeOutput::Closed(self.id));
    }

    fn refresh_status(&self) {
        let text = match (self.phase, self.sync.status()) {
            (_, SaveStatus::Saving) => "Saving…",
            (Phase::Finalizing(_), _) => "Saving…",
            (_, SaveStatus::Saved) => "Saved",
            (_, SaveStatus::Pending) => "Unsaved changes",
            (_, SaveStatus::Failed) => "Couldn't save — will retry",
            (_, SaveStatus::Idle) => "",
        };
        self.ui.title.set_subtitle(text);
    }

    // ---- reading the widgets ----------------------------------------------------------------------

    fn body_text(&self) -> String {
        let buffer = self.ui.body.buffer();
        buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .to_string()
    }

    fn attachment_bytes(&self) -> usize {
        self.attachments.iter().map(Attachment::size).sum()
    }

    /// The draft as it is on screen, plus every recipient token that is not an address.
    fn collect_draft(&self) -> (Draft, Vec<String>) {
        let to = self.ui.to.parsed();
        let cc = self.ui.cc.parsed();
        let bcc = self.ui.bcc.parsed();
        let invalid: Vec<String> = [&to, &cc, &bcc]
            .into_iter()
            .flat_map(|p| p.invalid.iter().cloned())
            .collect();
        let draft = Draft {
            from: self.identities.get(self.from_index).map(SendAs::address),
            to: to.valid,
            cc: cc.valid,
            bcc: bcc.valid,
            subject: self.ui.subject.text().to_string(),
            body: self.body_text(),
            attachments: self.attachments.clone(),
            reply: self.reply.clone(),
            markdown: self.markdown && self.rich_html.is_none(),
            lossy_html: self.lossy_html,
            html: self.rich_html.clone(),
        };
        (draft, invalid)
    }

    fn mark_invalid_fields(&self) {
        self.ui
            .to
            .mark_invalid(!self.ui.to.parsed().invalid.is_empty());
        self.ui
            .cc
            .mark_invalid(!self.ui.cc.parsed().invalid.is_empty());
        self.ui
            .bcc
            .mark_invalid(!self.ui.bcc.parsed().invalid.is_empty());
    }

    fn toast(&self, message: &str) {
        self.ui.toasts.add_toast(adw::Toast::new(message));
    }

    // ---- attachments --------------------------------------------------------------------------------

    fn pick_files(&self, sender: &ComponentSender<Self>) {
        let dialog = gtk::FileDialog::builder()
            .title("Attach files")
            .modal(true)
            .build();
        let input = sender.input_sender().clone();
        dialog.open_multiple(Some(&self.window), gio::Cancellable::NONE, move |result| {
            let Ok(files) = result else { return }; // cancelled
            let paths: Vec<PathBuf> = (0..files.n_items())
                .filter_map(|i| files.item(i))
                .filter_map(|object| object.downcast::<gio::File>().ok())
                .filter_map(|file| file.path())
                .collect();
            if !paths.is_empty() {
                input.emit(ComposeInput::AttachmentsPicked(paths));
            }
        });
    }

    fn rebuild_attachment_list(&self, sender: &ComponentSender<Self>) {
        let list = &self.ui.attachment_list;
        while let Some(child) = list.first_child() {
            list.remove(&child);
        }
        for attachment in &self.attachments {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            row.set_margin_top(6);
            row.set_margin_bottom(6);
            row.set_margin_start(12);
            row.set_margin_end(6);
            row.append(&Icon::Attachment.image());
            let name = gtk::Label::new(Some(&attachment.filename));
            name.set_xalign(0.0);
            name.set_hexpand(true);
            name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            row.append(&name);
            let size = gtk::Label::new(Some(&human_size(attachment.size())));
            size.add_css_class("gm-message-meta");
            row.append(&size);
            let remove = icon_button(Icon::Close, "Remove attachment");
            let (input, id) = (sender.input_sender().clone(), attachment.id);
            remove.connect_clicked(move |_| input.emit(ComposeInput::RemoveAttachment(id)));
            row.append(&remove);
            list.append(&row);
        }
        let count = self.attachments.len();
        self.ui.attachment_box.set_visible(count > 0);
        toggle_class(
            &self.ui.attachment_total,
            "error",
            self.attachment_bytes() > MAX_ATTACHMENT_BYTES,
        );
        self.ui.attachment_total.set_label(&format!(
            "{count} file{} · {} of {}",
            if count == 1 { "" } else { "s" },
            human_size(self.attachment_bytes()),
            human_size(MAX_ATTACHMENT_BYTES)
        ));
    }

    // ---- dialogs ---------------------------------------------------------------------------------------

    fn ask_empty_subject(&self, sender: &ComponentSender<Self>) {
        let dialog = adw::MessageDialog::new(
            Some(&self.window),
            Some("Send without a subject?"),
            Some("This message has no subject."),
        );
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("send", "Send Anyway");
        dialog.set_default_response(Some("send"));
        dialog.set_close_response("cancel");
        let input = sender.input_sender().clone();
        dialog.connect_response(None, move |_, response| {
            if response == "send" {
                input.emit(ComposeInput::SendConfirmed);
            }
        });
        dialog.present();
    }

    fn ask_keep_or_discard(&self, sender: &ComponentSender<Self>) {
        let dialog = adw::MessageDialog::new(
            Some(&self.window),
            Some("Keep this draft?"),
            Some("You can finish this message later from Drafts."),
        );
        dialog.add_response("cancel", "Keep Editing");
        dialog.add_response("discard", "Discard");
        dialog.add_response("keep", "Keep Draft");
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        dialog.set_response_appearance("keep", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("keep"));
        dialog.set_close_response("cancel");
        let input = sender.input_sender().clone();
        dialog.connect_response(None, move |_, response| {
            let choice = match response {
                "keep" => CloseChoice::Keep,
                "discard" => CloseChoice::Discard,
                _ => CloseChoice::Cancel,
            };
            input.emit(ComposeInput::CloseChoice(choice));
        });
        dialog.present();
    }

    fn ask_discard(&self, sender: &ComponentSender<Self>) {
        let dialog = adw::MessageDialog::new(
            Some(&self.window),
            Some("Discard this draft?"),
            Some("The message and any attachments will be deleted."),
        );
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("discard", "Discard");
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        dialog.set_close_response("cancel");
        let input = sender.input_sender().clone();
        dialog.connect_response(None, move |_, response| {
            if response == "discard" {
                input.emit(ComposeInput::CloseChoice(CloseChoice::Discard));
            }
        });
        dialog.present();
    }
}

// ---- free helpers ----------------------------------------------------------------------------------------

fn window_title(subject: &str) -> String {
    let subject = subject.trim();
    if subject.is_empty() {
        "New message".to_owned()
    } else {
        subject.chars().take(60).collect()
    }
}

/// Builds the RFC 822 message off the UI thread (attachments are base64-encoded) and
/// uploads it, creating or updating the server draft.
async fn save_draft(
    client: GmailClient,
    ids: Option<ServerIds>,
    draft: Draft,
    message_id: String,
) -> Result<ServerIds, SaveFailure> {
    let thread_id = draft
        .reply
        .as_ref()
        .map(|r| r.thread_id.clone())
        .filter(|t| !t.is_empty())
        .or_else(|| ids.as_ref().and_then(|i| i.thread_id.clone()));

    let raw = tokio::task::spawn_blocking(move || mime::build_message(&draft, &message_id))
        .await
        .map_err(|_| SaveFailure {
            message: "could not prepare the message.".to_owned(),
            retryable: false,
        })?
        .map_err(|error| SaveFailure {
            message: error.to_string(),
            retryable: false,
        })?;

    let result = match &ids {
        None => client.create_draft(raw, thread_id.as_deref()).await,
        Some(ids) => {
            client
                .update_draft(&ids.draft_id, raw, thread_id.as_deref())
                .await
        }
    };
    result.map_err(|error| SaveFailure {
        retryable: !matches!(error, AppError::Draft(_)),
        message: error.user_message(),
    })
}

/// Reads one picked file (blocking). Rejects directories and files over the limit before
/// reading them, so a 4 GB file is never loaded into memory.
fn load_file(path: &std::path::Path) -> Result<Attachment, String> {
    let metadata = std::fs::metadata(path).map_err(|_| "Could not read that file.".to_owned())?;
    if !metadata.is_file() {
        return Err("Only files can be attached, not folders.".to_owned());
    }
    if metadata.len() as usize > MAX_ATTACHMENT_BYTES {
        return Err("That file is larger than the 25 MB attachment limit.".to_owned());
    }
    let data = std::fs::read(path).map_err(|_| "Could not read that file.".to_owned())?;
    let filename = sanitize_filename(
        &path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
    );
    let mime_type = mime_guess::from_path(path)
        .first_or_octet_stream()
        .essence_str()
        .to_owned();
    Ok(Attachment {
        id: 0,
        filename,
        mime_type,
        data: std::sync::Arc::new(data),
    })
}

// ---- paste handling ---------------------------------------------------------------------------

/// Reads one clipboard format completely, or `None` if it is unreadable or unreasonably large.
async fn read_clipboard_bytes(clipboard: &gdk::Clipboard, mime: &str) -> Option<Vec<u8>> {
    let (stream, _) = clipboard
        .read_future(&[mime], glib::Priority::DEFAULT)
        .await
        .ok()?;
    let mut out = Vec::new();
    loop {
        let chunk = stream
            .read_bytes_future(64 * 1024, glib::Priority::DEFAULT)
            .await
            .ok()?;
        if chunk.is_empty() {
            break;
        }
        out.extend_from_slice(&chunk);
        if out.len() > MAX_HTML_BYTES * 2 {
            return None; // UTF-16 doubles the size; anything beyond that is not an email body
        }
    }
    let _ = stream.close_future(glib::Priority::DEFAULT).await;
    Some(out)
}

/// The text before and after what a paste replaces (the selection, or the cursor).
fn around_cursor(view: &gtk::TextView) -> (String, String) {
    let buffer = view.buffer();
    let (start, end) = buffer.selection_bounds().unwrap_or_else(|| {
        let at = buffer.iter_at_mark(&buffer.get_insert());
        (at, at)
    });
    let prefix = buffer.text(&buffer.start_iter(), &start, false).to_string();
    let suffix = buffer.text(&end, &buffer.end_iter(), false).to_string();
    (prefix, suffix)
}

/// What GTK's own paste would have done with text: replace the selection, insert, scroll.
fn insert_plain(view: &gtk::TextView, text: &str) {
    if text.is_empty() {
        return;
    }
    let buffer = view.buffer();
    buffer.begin_user_action();
    buffer.delete_selection(true, view.is_editable());
    buffer.insert_at_cursor(text);
    buffer.end_user_action();
    view.scroll_mark_onscreen(&buffer.get_insert());
}

/// Decides what a paste is. Rich content (a copied page, or pasted HTML source) becomes a
/// formatted body; anything else is inserted as plain text, as it always was.
async fn handle_paste(
    view: gtk::TextView,
    clipboard: gdk::Clipboard,
    has_html: bool,
    input: relm4::Sender<ComposeInput>,
) {
    let html = if has_html {
        read_clipboard_bytes(&clipboard, "text/html")
            .await
            .map(|bytes| outgoing::decode_clipboard_html(&bytes))
    } else {
        None
    };
    let text = clipboard
        .read_text_future()
        .await
        .ok()
        .flatten()
        .map(|text| text.to_string())
        .unwrap_or_default();

    let rich = match html {
        Some(html) if outgoing::has_structure(&html) => Some(html),
        _ if outgoing::looks_like_html_source(&text) => Some(text.clone()),
        _ => None,
    };
    match rich {
        Some(html) => {
            let (prefix, suffix) = around_cursor(&view);
            input.emit(ComposeInput::PasteRich {
                html,
                text,
                prefix,
                suffix,
            });
        }
        None => insert_plain(&view, &text),
    }
}
