//! A message being written: recipients, subject, body, attachments, autosave to a Gmail draft,
//! and the hand-off to the send queue. Shown as a floating window inside the main window, so
//! it behaves the same on every platform.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use egui::{Align, Align2, Context, Id, Layout, RichText, Ui};

use crate::errors::AppError;
use crate::gmail::client::GmailClient;
use crate::gmail::mime;
use crate::models::account::SendAs;
use crate::models::autosave::{DraftSync, SaveStatus, ServerIds, SyncStep};
use crate::models::body::human_size;
use crate::models::contacts::Contacts;
use crate::models::draft::{
    attachment_fits, format_address, parse_recipients, sanitize_filename, split_last_token,
    swap_signature, Attachment, ComposeSeed, Draft, ReplyContext, MAX_ATTACHMENT_BYTES,
};
use crate::models::message::Address;
use crate::session::Session;

use super::app::WindowInput;
use super::icons;
use super::msg::Tx;
use super::theme;
use super::widgets::icon_button;

pub type SharedContacts = Rc<RefCell<Contacts>>;

const AUTOSAVE_DELAY: Duration = Duration::from_secs(2);
const RETRY_DELAY: Duration = Duration::from_secs(10);
const MAX_SUGGESTIONS: usize = 5;

#[derive(Debug)]
pub struct SendJob {
    pub compose_id: u64,
    pub ids: ServerIds,
    pub rfc822_id: String,
    pub recipients: Vec<Address>,
    pub restore: ComposeSeed,
}

#[derive(Debug)]
pub enum ComposeOutput {
    ReadyToSend(Box<SendJob>),
    DraftCreated { compose_id: u64, draft_id: String },
    Closed(u64),
}

#[derive(Debug, Clone)]
pub struct SaveFailure {
    pub message: String,
    pub retryable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseChoice {
    Keep,
    Discard,
    Cancel,
}

#[derive(Debug)]
pub enum ComposeInput {
    AttachmentsPicked(Vec<PathBuf>),
    AttachmentLoaded(Result<Attachment, String>),
    SaveFinished {
        revision: u64,
        result: Result<ServerIds, SaveFailure>,
    },
    DeleteFinished {
        draft_id: String,
        ok: bool,
    },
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Confirm {
    EmptySubject,
    KeepOrDiscard,
    Discard,
}

struct RecipientBox {
    text: String,
    invalid: bool,
}

impl RecipientBox {
    fn new(list: &[Address]) -> Self {
        Self {
            text: crate::models::draft::format_address_list(list),
            invalid: false,
        }
    }
}

pub struct Composer {
    pub id: u64,
    tx: Tx,
    session: Session,
    identities: Vec<SendAs>,
    from_index: usize,
    contacts: SharedContacts,
    sync: DraftSync,
    baseline: Draft,
    message_id: String,
    keep_when_pristine: bool,
    reply: Option<ReplyContext>,
    lossy_html: bool,
    markdown: bool,
    rich_html: Option<String>,
    attachments: Vec<Attachment>,
    next_attachment_id: u64,
    phase: Phase,
    confirm: Option<Confirm>,
    autosave_at: Option<Instant>,
    to: RecipientBox,
    cc: RecipientBox,
    bcc: RecipientBox,
    show_cc: bool,
    show_bcc: bool,
    subject: String,
    body: String,
    notice: Option<(String, Instant)>,
    focus_to: bool,
    done: bool,
}

pub struct ComposeInit {
    pub id: u64,
    pub seed: ComposeSeed,
    pub session: Session,
    pub identities: Vec<SendAs>,
    pub contacts: SharedContacts,
}

fn window_title(subject: &str) -> String {
    let subject = subject.trim();
    if subject.is_empty() {
        "New message".to_owned()
    } else {
        subject.chars().take(60).collect()
    }
}

impl Composer {
    pub fn new(tx: Tx, init: ComposeInit) -> Self {
        let ComposeInit {
            id,
            seed,
            session,
            identities,
            contacts,
        } = init;
        let draft = &seed.draft;
        let from_index = draft
            .from
            .as_ref()
            .and_then(|from| {
                identities
                    .iter()
                    .position(|i| i.email.eq_ignore_ascii_case(&from.email))
            })
            .unwrap_or_else(|| identities.iter().position(|i| i.is_default).unwrap_or(0));
        let attachments = draft.attachments.clone();
        let next_attachment_id = attachments.iter().map(|a| a.id).max().unwrap_or(0) + 1;
        let mut composer = Composer {
            id,
            tx,
            session,
            identities,
            from_index,
            contacts,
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
            phase: Phase::Editing,
            confirm: None,
            autosave_at: None,
            to: RecipientBox::new(&draft.to),
            cc: RecipientBox::new(&draft.cc),
            bcc: RecipientBox::new(&draft.bcc),
            show_cc: !draft.cc.is_empty(),
            show_bcc: !draft.bcc.is_empty(),
            subject: draft.subject.clone(),
            body: draft.body.clone(),
            notice: None,
            focus_to: draft.to.is_empty() && draft.cc.is_empty(),
            done: false,
        };
        if seed.ids.is_none() && !seed.draft.is_pristine(&seed.baseline) {
            composer.sync.edit();
            composer.autosave_at = Some(Instant::now() + Duration::from_millis(300));
        }
        composer
    }

    pub fn draft_id(&self) -> Option<String> {
        self.sync.ids().map(|ids| ids.draft_id.clone())
    }

    fn out(&self, output: ComposeOutput) {
        self.tx.emit(WindowInput::Composer(output));
    }

    fn toast(&mut self, text: &str) {
        self.notice = Some((text.to_owned(), Instant::now() + Duration::from_secs(5)));
    }

    fn edited(&mut self) {
        if self.phase != Phase::Editing {
            return;
        }
        self.sync.edit();
        self.autosave_at = Some(Instant::now() + AUTOSAVE_DELAY);
    }

    fn attachment_bytes(&self) -> usize {
        self.attachments.iter().map(Attachment::size).sum()
    }

    fn collect_draft(&self) -> (Draft, Vec<String>) {
        let to = parse_recipients(&self.to.text);
        let cc = parse_recipients(&self.cc.text);
        let bcc = parse_recipients(&self.bcc.text);
        let invalid: Vec<String> = [&to, &cc, &bcc]
            .into_iter()
            .flat_map(|p| p.invalid.iter().cloned())
            .collect();
        let draft = Draft {
            from: self.identities.get(self.from_index).map(SendAs::address),
            to: to.valid,
            cc: cc.valid,
            bcc: bcc.valid,
            subject: self.subject.clone(),
            body: self.body.clone(),
            attachments: self.attachments.clone(),
            reply: self.reply.clone(),
            markdown: self.markdown && self.rich_html.is_none(),
            lossy_html: self.lossy_html,
            html: self.rich_html.clone(),
        };
        (draft, invalid)
    }

    // ---- messages from background tasks -------------------------------------------------------

    pub fn emit(&mut self, input: ComposeInput) {
        match input {
            ComposeInput::AttachmentsPicked(paths) => {
                for path in paths {
                    let tx = self.tx.clone();
                    let id = self.id;
                    crate::platform::spawn(async move {
                        let loaded = tokio::task::spawn_blocking(move || load_file(&path))
                            .await
                            .unwrap_or_else(|_| Err("Could not read that file.".to_owned()));
                        tx.emit(WindowInput::ComposerInput {
                            id,
                            input: ComposeInput::AttachmentLoaded(loaded),
                        });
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
                    self.edited();
                }
            },
            ComposeInput::SaveFinished { revision, result } => {
                match result {
                    Ok(ids) => {
                        let first = self.sync.ids().is_none();
                        let draft_id = ids.draft_id.clone();
                        self.sync.save_succeeded(revision, ids);
                        if first {
                            self.out(ComposeOutput::DraftCreated {
                                compose_id: self.id,
                                draft_id,
                            });
                        }
                    }
                    Err(failure) => {
                        self.sync.save_failed();
                        match self.phase {
                            Phase::Finalizing(Purpose::Send | Purpose::Keep) => {
                                self.abort_finalizing(&failure.message);
                                return;
                            }
                            Phase::Finalizing(Purpose::Discard) => {}
                            Phase::Editing if failure.retryable => {
                                self.autosave_at = Some(Instant::now() + RETRY_DELAY);
                            }
                            Phase::Editing => {}
                        }
                    }
                }
                self.advance();
            }
            ComposeInput::DeleteFinished { draft_id, ok } => {
                if ok {
                    self.sync.delete_succeeded();
                } else {
                    self.sync.delete_failed(ServerIds {
                        draft_id,
                        thread_id: None,
                    });
                    if self.phase == Phase::Finalizing(Purpose::Discard) {
                        self.finish(None);
                        return;
                    }
                }
                self.advance();
            }
        }
    }

    // ---- saving ------------------------------------------------------------------------------

    fn pump(&mut self, force: bool) {
        let (draft, _) = self.collect_draft();
        let blank = !force && draft.is_pristine(&self.baseline);
        let Some(step) = self.sync.next_step(blank) else {
            return;
        };
        let client = self.session.client.clone();
        let (tx, id) = (self.tx.clone(), self.id);
        match step {
            SyncStep::Delete { draft_id } => {
                crate::platform::spawn(async move {
                    let ok = client.delete_draft(&draft_id).await.is_ok();
                    tx.emit(WindowInput::ComposerInput {
                        id,
                        input: ComposeInput::DeleteFinished { draft_id, ok },
                    });
                });
            }
            SyncStep::Create { revision } => {
                let message_id = self.message_id.clone();
                crate::platform::spawn(async move {
                    let result = save_draft(client, None, draft, message_id).await;
                    tx.emit(WindowInput::ComposerInput {
                        id,
                        input: ComposeInput::SaveFinished { revision, result },
                    });
                });
            }
            SyncStep::Update { ids, revision } => {
                let message_id = self.message_id.clone();
                crate::platform::spawn(async move {
                    let result = save_draft(client, Some(ids), draft, message_id).await;
                    tx.emit(WindowInput::ComposerInput {
                        id,
                        input: ComposeInput::SaveFinished { revision, result },
                    });
                });
            }
        }
    }

    fn advance(&mut self) {
        match self.phase {
            Phase::Editing => {
                if self.sync.is_dirty() && !self.sync.in_flight() {
                    self.autosave_at = Some(Instant::now() + AUTOSAVE_DELAY);
                }
            }
            Phase::Finalizing(purpose) => {
                self.pump(purpose == Purpose::Send);
                if self.sync.is_settled() {
                    self.complete(purpose);
                }
            }
        }
    }

    fn begin_finalizing(&mut self, purpose: Purpose) {
        self.phase = Phase::Finalizing(purpose);
        self.confirm = None;
        if purpose == Purpose::Discard {
            self.sync.request_delete();
        }
        self.advance();
    }

    fn abort_finalizing(&mut self, message: &str) {
        self.phase = Phase::Editing;
        self.toast(&format!("Couldn't save the message: {message}"));
    }

    fn complete(&mut self, purpose: Purpose) {
        match purpose {
            Purpose::Keep | Purpose::Discard => self.finish(None),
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
                self.finish(Some(job));
            }
        }
    }

    fn finish(&mut self, job: Option<SendJob>) {
        if self.done {
            return;
        }
        self.done = true;
        if let Some(job) = job {
            self.out(ComposeOutput::ReadyToSend(Box::new(job)));
        }
        self.out(ComposeOutput::Closed(self.id));
    }

    // ---- user actions ----------------------------------------------------------------------------

    fn send_clicked(&mut self) {
        if self.phase != Phase::Editing {
            return;
        }
        let (draft, invalid) = self.collect_draft();
        self.to.invalid = !parse_recipients(&self.to.text).invalid.is_empty();
        self.cc.invalid = !parse_recipients(&self.cc.text).invalid.is_empty();
        self.bcc.invalid = !parse_recipients(&self.bcc.text).invalid.is_empty();
        if !invalid.is_empty() {
            self.toast("One of the recipients isn't a valid email address.");
            return;
        }
        if let Err(error) = draft.validate_for_send() {
            self.toast(&error.to_string());
            return;
        }
        if draft.subject.trim().is_empty() {
            self.confirm = Some(Confirm::EmptySubject);
        } else {
            self.send_confirmed();
        }
    }

    fn send_confirmed(&mut self) {
        if self.phase != Phase::Editing {
            return;
        }
        if self.sync.ids().is_none() {
            self.sync.edit();
        }
        self.begin_finalizing(Purpose::Send);
    }

    fn discard_clicked(&mut self) {
        if self.phase != Phase::Editing {
            return;
        }
        let (draft, _) = self.collect_draft();
        if draft.is_pristine(&self.baseline) && !self.keep_when_pristine {
            self.begin_finalizing(Purpose::Discard);
        } else {
            self.confirm = Some(Confirm::Discard);
        }
    }

    fn close_requested(&mut self) {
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
            self.begin_finalizing(purpose);
        } else {
            self.confirm = Some(Confirm::KeepOrDiscard);
        }
    }

    fn change_sender(&mut self, index: usize) {
        if index >= self.identities.len() || index == self.from_index {
            return;
        }
        let old = self.identities[self.from_index].signature.clone();
        let new = self.identities[index].signature.clone();
        self.from_index = index;
        if self.rich_html.is_none() {
            self.body = swap_signature(&self.body, old.as_deref(), new.as_deref());
        }
        self.edited();
    }

    fn pick_files(&self) {
        let (tx, id) = (self.tx.clone(), self.id);
        crate::platform::spawn(async move {
            let picked = rfd::AsyncFileDialog::new()
                .set_title("Attach files")
                .pick_files()
                .await;
            if let Some(files) = picked {
                let paths: Vec<PathBuf> = files.iter().map(|f| f.path().to_path_buf()).collect();
                if !paths.is_empty() {
                    tx.emit(WindowInput::ComposerInput {
                        id,
                        input: ComposeInput::AttachmentsPicked(paths),
                    });
                }
            }
        });
    }

    // ---- drawing -----------------------------------------------------------------------------------

    pub fn ui(&mut self, ctx: &Context) {
        if self.done {
            return;
        }
        // Autosave timer.
        if let Some(at) = self.autosave_at {
            let now = Instant::now();
            if now >= at {
                self.autosave_at = None;
                if self.phase == Phase::Editing {
                    self.pump(false);
                }
            } else {
                ctx.request_repaint_after(at - now);
            }
        }
        if let Some((_, until)) = &self.notice {
            if Instant::now() >= *until {
                self.notice = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }

        let status = match (self.phase, self.sync.status()) {
            (_, SaveStatus::Saving) => "Saving…",
            (Phase::Finalizing(_), _) => "Saving…",
            (_, SaveStatus::Saved) => "Saved",
            (_, SaveStatus::Pending) => "Unsaved changes",
            (_, SaveStatus::Failed) => "Couldn't save — will retry",
            (_, SaveStatus::Idle) => "",
        };
        let title = if status.is_empty() {
            window_title(&self.subject)
        } else {
            format!("{} — {status}", window_title(&self.subject))
        };

        let mut open = true;
        let enabled = self.phase == Phase::Editing && self.confirm.is_none();
        let window_id = Id::unique(("compose", self.id));
        egui::Window::new(title)
            .id(window_id)
            .open(&mut open)
            .default_size([680.0, 560.0])
            .min_size([320.0, 300.0])
            .collapsible(true)
            .resizable(true)
            .anchor(
                Align2::CENTER_CENTER,
                [self.id as f32 * 14.0 % 70.0, self.id as f32 * 14.0 % 70.0],
            )
            .show(ctx, |ui| {
                ui.add_enabled_ui(enabled, |ui| self.contents(ui));
            });
        if !open {
            self.close_requested();
        }
        self.confirm_dialog(ctx);
    }

    fn contents(&mut self, ui: &mut Ui) {
        // Toolbar.
        ui.horizontal(|ui| {
            let send = egui::Button::new(
                RichText::new(format!("{}  Send", icons::PAPER_PLANE_TILT))
                    .strong()
                    .color(egui::Color32::WHITE),
            )
            .fill(theme::accent());
            if ui.add(send).on_hover_text("Send (Ctrl+Enter)").clicked() {
                self.send_clicked();
            }
            if icon_button(ui, icons::PAPERCLIP, "Attach files").clicked() {
                self.pick_files();
            }
            let mut markdown = self.markdown;
            if ui
                .add_enabled(
                    self.rich_html.is_none(),
                    egui::Checkbox::new(&mut markdown, "Markdown"),
                )
                .on_hover_text("Write this message using Markdown formatting")
                .changed()
            {
                self.markdown = markdown;
                self.edited();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_button(ui, icons::TRASH, "Discard draft").clicked() {
                    self.discard_clicked();
                }
                if let Some((text, _)) = &self.notice {
                    ui.colored_label(ui.visuals().warn_fg_color, text);
                }
            });
        });
        if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter)) {
            self.send_clicked();
        }

        if self.lossy_html {
            ui.label(
                RichText::new(
                    "This draft has rich formatting. Editing it here saves it as plain text.",
                )
                .small()
                .color(ui.visuals().warn_fg_color),
            );
        }
        if self.rich_html.is_some() {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("This message keeps its formatting. The box below is its plain-text version.")
                        .small(),
                );
                if ui.small_button("Remove formatting").clicked() {
                    self.rich_html = None;
                    self.edited();
                }
            });
        }
        ui.separator();

        // From.
        if self.identities.len() > 1 {
            ui.horizontal(|ui| {
                ui.add_sized([52.0, 20.0], egui::Label::new(RichText::new("From").weak()));
                let current = self.identities[self.from_index].label();
                let mut picked = None;
                egui::ComboBox::from_id_salt(("from", self.id))
                    .selected_text(current)
                    .width(320.0)
                    .show_ui(ui, |ui| {
                        for (index, identity) in self.identities.iter().enumerate() {
                            if ui
                                .selectable_label(index == self.from_index, identity.label())
                                .clicked()
                            {
                                picked = Some(index);
                            }
                        }
                    });
                if let Some(index) = picked {
                    self.change_sender(index);
                }
            });
        }

        // Recipients.
        let mut changed = false;
        let focus_to = std::mem::take(&mut self.focus_to);
        {
            let (show_cc, show_bcc) = (self.show_cc, self.show_bcc);
            let contacts = self.contacts.clone();
            changed |= recipient_row(ui, "To", &mut self.to, &contacts, focus_to, |ui| {
                if ui.selectable_label(show_cc, "Cc").clicked() {
                    self.show_cc = !self.show_cc;
                }
                if ui.selectable_label(show_bcc, "Bcc").clicked() {
                    self.show_bcc = !self.show_bcc;
                }
            });
            if self.show_cc {
                changed |= recipient_row(ui, "Cc", &mut self.cc, &contacts, false, |_| {});
            }
            if self.show_bcc {
                changed |= recipient_row(ui, "Bcc", &mut self.bcc, &contacts, false, |_| {});
            }
        }
        ui.horizontal(|ui| {
            ui.add_sized(
                [52.0, 20.0],
                egui::Label::new(RichText::new("Subject").weak()),
            );
            let subject = ui.add(
                egui::TextEdit::singleline(&mut self.subject)
                    .desired_width(f32::INFINITY)
                    .frame(egui::Frame::NONE),
            );
            changed |= subject.changed();
        });
        ui.separator();

        // Attachments.
        if !self.attachments.is_empty() {
            let mut remove = None;
            for attachment in &self.attachments {
                ui.horizontal(|ui| {
                    ui.label(icons::PAPERCLIP);
                    ui.add(egui::Label::new(&attachment.filename).truncate());
                    ui.label(RichText::new(human_size(attachment.size())).small().weak());
                    if icon_button(ui, icons::X, "Remove attachment").clicked() {
                        remove = Some(attachment.id);
                    }
                });
            }
            let count = self.attachments.len();
            let total = self.attachment_bytes();
            let text = format!(
                "{count} file{} · {} of {}",
                if count == 1 { "" } else { "s" },
                human_size(total),
                human_size(MAX_ATTACHMENT_BYTES)
            );
            if total > MAX_ATTACHMENT_BYTES {
                ui.colored_label(ui.visuals().error_fg_color, text);
            } else {
                ui.label(RichText::new(text).small().weak());
            }
            if let Some(id) = remove {
                self.attachments.retain(|a| a.id != id);
                changed = true;
            }
            ui.separator();
        }

        // Body.
        let editable = self.rich_html.is_none();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let body = ui.add_enabled(
                    editable,
                    egui::TextEdit::multiline(&mut self.body)
                        .desired_width(f32::INFINITY)
                        .desired_rows(14)
                        .lock_focus(true)
                        .frame(egui::Frame::NONE),
                );
                changed |= body.changed();
            });
        if changed {
            self.edited();
        }
    }

    fn confirm_dialog(&mut self, ctx: &Context) {
        let Some(kind) = self.confirm else {
            return;
        };
        let (title, text) = match kind {
            Confirm::EmptySubject => ("Send without a subject?", "This message has no subject."),
            Confirm::KeepOrDiscard => (
                "Keep this draft?",
                "You can finish this message later from Drafts.",
            ),
            Confirm::Discard => (
                "Discard this draft?",
                "The message and any attachments will be deleted.",
            ),
        };
        let mut choice = None::<&str>;
        egui::Modal::new(Id::unique(("compose-confirm", self.id))).show(ctx, |ui| {
            ui.set_width(300.0);
            ui.label(RichText::new(title).strong().size(16.0));
            ui.label(text);
            ui.add_space(8.0);
            ui.horizontal(|ui| match kind {
                Confirm::EmptySubject => {
                    if ui.button("Cancel").clicked() {
                        choice = Some("cancel");
                    }
                    if ui.button("Send anyway").clicked() {
                        choice = Some("send");
                    }
                }
                Confirm::KeepOrDiscard => {
                    if ui.button("Keep editing").clicked() {
                        choice = Some("cancel");
                    }
                    if ui.button("Discard").clicked() {
                        choice = Some("discard");
                    }
                    if ui
                        .add(egui::Button::new("Keep draft").fill(theme::accent()))
                        .clicked()
                    {
                        choice = Some("keep");
                    }
                }
                Confirm::Discard => {
                    if ui.button("Cancel").clicked() {
                        choice = Some("cancel");
                    }
                    if ui
                        .add(egui::Button::new("Discard").fill(theme::accent()))
                        .clicked()
                    {
                        choice = Some("discard");
                    }
                }
            });
        });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            choice = Some("cancel");
        }
        match choice {
            Some("send") => {
                self.confirm = None;
                self.send_confirmed();
            }
            Some("keep") => self.begin_finalizing(Purpose::Keep),
            Some("discard") => self.begin_finalizing(Purpose::Discard),
            Some(_) => self.confirm = None,
            None => {}
        }
    }
}

/// One address row with contact suggestions for the token being typed. Returns whether the
/// text changed.
fn recipient_row(
    ui: &mut Ui,
    label: &str,
    field: &mut RecipientBox,
    contacts: &SharedContacts,
    focus: bool,
    extra: impl FnOnce(&mut Ui),
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.add_sized([52.0, 20.0], egui::Label::new(RichText::new(label).weak()));
        let mut edit = egui::TextEdit::singleline(&mut field.text)
            .desired_width((ui.available_width() - 90.0).max(80.0))
            .frame(egui::Frame::NONE);
        if field.invalid {
            edit = edit.text_color(ui.visuals().error_fg_color);
        }
        let response = ui.add(edit);
        if focus {
            response.request_focus();
        }
        if response.changed() {
            field.invalid = false;
            changed = true;
        }
        extra(ui);

        if response.has_focus() {
            let (_, last) = split_last_token(&field.text);
            let typed = last.trim_start_matches([',', ';', ' ', '\n']).trim();
            if typed.chars().count() >= 1 {
                let hits = contacts.borrow().suggest(typed, MAX_SUGGESTIONS);
                if !hits.is_empty() {
                    egui::Popup::from_response(&response)
                        .open(true)
                        .close_behavior(egui::PopupCloseBehavior::IgnoreClicks)
                        .show(|ui| {
                            for hit in hits {
                                let shown = format_address(&hit);
                                if ui.selectable_label(false, &shown).clicked() {
                                    let (head, _) = split_last_token(&field.text);
                                    let head = head.to_owned();
                                    field.text = format!("{head}{shown}, ");
                                    changed = true;
                                }
                            }
                        });
                }
            }
        }
    });
    changed
}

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
