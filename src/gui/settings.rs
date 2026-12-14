//! The settings window: General, Notifications and Labels.

use egui::{Align2, ComboBox, Context, RichText, Ui};

use crate::config::{
    ColorSchemePref, Config, Density, ReadingPane, CACHE_SIZE_CHOICES, MAX_DB_MB_LIMIT,
    POLL_INTERVAL_CHOICES, UNDO_DELAYS,
};
use crate::models::label::{validate_label_name, Category, Label, LabelId};
use crate::models::notify::{NotifyContent, NotifyScope, NotifySettings};

use super::app::WindowInput;
use super::msg::Tx;

#[derive(Debug)]
pub enum SettingsOutput {
    ColorScheme(ColorSchemePref),
    Density(Density),
    ReadingPane(ReadingPane),
    Tab { category: Category, enabled: bool },
    UndoDelay(u32),
    CacheSize(u32),
    DbLimit(u32),
    ProfilePhotos(bool),
    RemoteImages(bool),
    SenderPhotos(bool),
    PollInterval(u32),
    BackgroundPollInterval(u32),
    Notifications(NotifySettings),
    Background(bool),
    CreateLabel(String),
    RenameLabel { id: LabelId, name: String },
    DeleteLabel(LabelId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    General,
    Notifications,
    Labels,
    About,
}

pub struct SettingsWindow {
    tx: Tx,
    pub open: bool,
    tab: Tab,
    labels: Vec<Label>,
    blacklist: String,
    blacklist_loaded: bool,
    db_limit: u32,
    new_label: String,
    label_error: Option<&'static str>,
    renaming: Option<(LabelId, String)>,
}

fn poll_label(seconds: u32) -> String {
    match seconds {
        s if s < 60 => format!("{s} seconds"),
        60 => "1 minute".to_owned(),
        s if s % 60 == 0 && s < 3600 => format!("{} minutes", s / 60),
        3600 => "1 hour".to_owned(),
        s => format!("{s} seconds"),
    }
}

fn undo_label(seconds: u32) -> String {
    if seconds == 0 {
        "Off (send immediately)".to_owned()
    } else {
        format!("{seconds} seconds")
    }
}

/// A labelled drop-down over `choices`; returns the new value when it changed.
fn combo<T: Copy + PartialEq>(
    ui: &mut Ui,
    id: &str,
    title: &str,
    hint: Option<&str>,
    choices: &[(String, T)],
    current: T,
) -> Option<T> {
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.label(title);
        let shown = choices
            .iter()
            .find(|(_, v)| *v == current)
            .map(|(n, _)| n.as_str())
            .unwrap_or("");
        ComboBox::from_id_salt(id)
            .selected_text(shown)
            .show_ui(ui, |ui| {
                for (name, value) in choices {
                    if ui.selectable_label(*value == current, name).clicked() && *value != current {
                        picked = Some(*value);
                    }
                }
            });
    });
    if let Some(hint) = hint {
        ui.label(RichText::new(hint).small().weak());
    }
    ui.add_space(4.0);
    picked
}

fn switch(ui: &mut Ui, title: &str, hint: Option<&str>, value: bool) -> Option<bool> {
    let mut on = value;
    let changed = ui.checkbox(&mut on, title).changed();
    if let Some(hint) = hint {
        ui.label(RichText::new(hint).small().weak());
    }
    ui.add_space(4.0);
    changed.then_some(on)
}

impl SettingsWindow {
    pub fn new(tx: Tx, config: &Config) -> Self {
        Self {
            tx,
            open: false,
            tab: Tab::General,
            labels: Vec::new(),
            blacklist: config.notifications.blacklist.join(", "),
            blacklist_loaded: true,
            db_limit: config.sync.clamped_max_db_mb(),
            new_label: String::new(),
            label_error: None,
            renaming: None,
        }
    }

    pub fn set_labels(&mut self, labels: Vec<Label>) {
        self.labels = labels;
    }

    pub fn show_window(&mut self) {
        self.open = true;
    }

    fn out(&self, output: SettingsOutput) {
        self.tx.emit(WindowInput::Settings(output));
    }

    pub fn ui(&mut self, ctx: &Context, config: &Config) {
        if !self.open {
            return;
        }
        let mut open = true;
        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .default_width(520.0)
            .default_height(520.0)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.tab, Tab::General, "General");
                    ui.selectable_value(&mut self.tab, Tab::Notifications, "Notifications");
                    ui.selectable_value(&mut self.tab, Tab::Labels, "Labels");
                    ui.selectable_value(&mut self.tab, Tab::About, "About");
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.tab {
                        Tab::General => self.general(ui, config),
                        Tab::Notifications => self.notifications(ui, config),
                        Tab::Labels => self.labels_tab(ui),
                        Tab::About => about(ui),
                    });
            });
        self.open = open;
    }

    fn general(&mut self, ui: &mut Ui, config: &Config) {
        ui.label(RichText::new("Appearance").strong());
        let schemes: Vec<(String, ColorSchemePref)> = ColorSchemePref::ALL
            .iter()
            .map(|v| (v.label().to_owned(), *v))
            .collect();
        if let Some(v) = combo(ui, "scheme", "Theme", None, &schemes, config.color_scheme) {
            self.out(SettingsOutput::ColorScheme(v));
        }
        let densities: Vec<(String, Density)> = Density::ALL
            .iter()
            .map(|v| (v.label().to_owned(), *v))
            .collect();
        if let Some(v) = combo(
            ui,
            "density",
            "List density",
            None,
            &densities,
            config.density,
        ) {
            self.out(SettingsOutput::Density(v));
        }
        let panes: Vec<(String, ReadingPane)> = ReadingPane::ALL
            .iter()
            .map(|v| (v.label().to_owned(), *v))
            .collect();
        if let Some(v) = combo(
            ui,
            "pane",
            "Reading pane",
            None,
            &panes,
            config.reading_pane,
        ) {
            self.out(SettingsOutput::ReadingPane(v));
        }

        ui.separator();
        ui.label(RichText::new("Inbox tabs").strong());
        ui.label(
            RichText::new("Primary, Promotions and Social are always shown.")
                .small()
                .weak(),
        );
        for category in Category::OPTIONAL_TABS {
            let enabled = config.inbox.extra_tabs.contains(&category);
            if let Some(on) = switch(ui, category.title(), None, enabled) {
                self.out(SettingsOutput::Tab {
                    category,
                    enabled: on,
                });
            }
        }

        ui.separator();
        ui.label(RichText::new("Sending").strong());
        let delays: Vec<(String, u32)> = UNDO_DELAYS.iter().map(|s| (undo_label(*s), *s)).collect();
        if let Some(v) = combo(
            ui,
            "undo",
            "Undo send",
            Some("How long a message waits before it is really sent."),
            &delays,
            config.compose.undo_delay_seconds(),
        ) {
            self.out(SettingsOutput::UndoDelay(v));
        }

        ui.separator();
        ui.label(RichText::new("Mail cache").strong());
        let current = config.sync.clamped_max_cached_messages();
        let mut sizes = CACHE_SIZE_CHOICES.to_vec();
        if !sizes.contains(&current) {
            sizes.push(current);
            sizes.sort_unstable();
        }
        let size_choices: Vec<(String, u32)> = sizes
            .iter()
            .map(|c| (format!("{c} conversations"), *c))
            .collect();
        if let Some(v) = combo(
            ui,
            "cache-size",
            "Conversations kept per view",
            Some("Newest conversations are kept synced locally for each mailbox. Older mail remains available through Gmail search."),
            &size_choices,
            current,
        ) {
            self.out(SettingsOutput::CacheSize(v));
        }
        ui.horizontal(|ui| {
            ui.label("Cache size limit (MB)");
            let response =
                ui.add(egui::DragValue::new(&mut self.db_limit).range(0..=MAX_DB_MB_LIMIT));
            if response.drag_stopped() || response.lost_focus() {
                self.out(SettingsOutput::DbLimit(self.db_limit));
            }
        });
        ui.label(
            RichText::new(
                "0 means no limit; otherwise at least 8. When the cache grows past this, old message \
                 bodies are removed first. Removed mail is downloaded again when you open it.",
            )
            .small()
            .weak(),
        );
        ui.add_space(4.0);
        if let Some(on) = switch(
            ui,
            "Show profile photos",
            Some("Downloads 64×64 thumbnails of your account photo for the account menu. Needs a fresh sign-in to grant photo access."),
            config.profile_photos,
        ) {
            self.out(SettingsOutput::ProfilePhotos(on));
        }

        ui.separator();
        ui.label(RichText::new("Privacy").strong());
        if let Some(on) = switch(
            ui,
            "Load remote images automatically",
            Some("Shows images hosted on the web without asking. Senders can then see that you opened a message."),
            config.auto_load_remote_images,
        ) {
            self.out(SettingsOutput::RemoteImages(on));
        }
        if let Some(on) = switch(
            ui,
            "Look up sender photos",
            Some("Asks Gravatar for a profile picture for each sender. This tells that service which addresses you correspond with."),
            config.sender_photos,
        ) {
            self.out(SettingsOutput::SenderPhotos(on));
        }

        ui.separator();
        ui.label(RichText::new("New mail").strong());
        let poll_now = config.sync.poll_interval().as_secs() as u32;
        let mut polls = POLL_INTERVAL_CHOICES.to_vec();
        if !polls.contains(&poll_now) {
            polls.push(poll_now);
            polls.sort_unstable();
        }
        let poll_choices: Vec<(String, u32)> = polls.iter().map(|s| (poll_label(*s), *s)).collect();
        if let Some(v) = combo(
            ui,
            "poll",
            "Check for new mail every",
            Some("Shorter means faster arrival and more requests to Gmail. Takes effect after you restart the app."),
            &poll_choices,
            poll_now,
        ) {
            self.out(SettingsOutput::PollInterval(v));
        }
        let bg_now = config.sync.background_poll_interval().as_secs() as u32;
        let mut bgs = POLL_INTERVAL_CHOICES.to_vec();
        if !bgs.contains(&bg_now) {
            bgs.push(bg_now);
            bgs.sort_unstable();
        }
        let bg_choices: Vec<(String, u32)> = bgs.iter().map(|s| (poll_label(*s), *s)).collect();
        if let Some(v) = combo(
            ui,
            "bgpoll",
            "…while the window is closed",
            Some("How often the background notifier checks. Applies on its next check."),
            &bg_choices,
            bg_now,
        ) {
            self.out(SettingsOutput::BackgroundPollInterval(v));
        }
    }

    fn notifications(&mut self, ui: &mut Ui, config: &Config) {
        let mut settings = config.notifications.clone();
        let mut changed = false;
        ui.label(
            RichText::new(
                "Notifications can show message details on your lock screen or while sharing your \
                 screen. Choose how much they reveal.",
            )
            .small()
            .weak(),
        );
        if let Some(on) = switch(ui, "Notify me about new mail", None, settings.enabled) {
            settings.enabled = on;
            changed = true;
        }
        let scopes: Vec<(String, NotifyScope)> = NotifyScope::ALL
            .iter()
            .map(|v| (v.label().to_owned(), *v))
            .collect();
        if let Some(v) = combo(ui, "scope", "Which mail", None, &scopes, settings.scope) {
            settings.scope = v;
            changed = true;
        }
        let contents: Vec<(String, NotifyContent)> = NotifyContent::ALL
            .iter()
            .map(|v| (v.label().to_owned(), *v))
            .collect();
        if let Some(v) = combo(
            ui,
            "content",
            "What to show",
            None,
            &contents,
            settings.content,
        ) {
            settings.content = v;
            changed = true;
        }
        ui.label("Never notify for these senders");
        let response =
            ui.add(egui::TextEdit::singleline(&mut self.blacklist).desired_width(f32::INFINITY));
        if response.lost_focus() {
            let entries = crate::models::notify::parse_blacklist(&self.blacklist);
            self.blacklist = entries.join(", ");
            settings.blacklist = entries;
            changed = true;
        }
        ui.label(
            RichText::new(
                "Comma-separated. An address (person@example.com) blocks just them; @example.com \
                 blocks the whole domain.",
            )
            .small()
            .weak(),
        );
        if changed {
            self.out(SettingsOutput::Notifications(settings));
        }
        ui.separator();
        ui.label(RichText::new("Background").strong());
        if let Some(on) = switch(
            ui,
            "Keep checking for mail in the background (also after you log in)",
            Some(
                "Closing the window, and logging in to your computer, start the same program \
                 running without any window (very low memory). It keeps checking for mail and \
                 shows notifications; click one \
                 to reopen the app at that message (Linux). Snoozed conversations only come back \
                 while the app itself is open. Quit from the account menu or with Ctrl+Q to skip \
                 the helper entirely.",
            ),
            config.background,
        ) {
            self.out(SettingsOutput::Background(on));
        }
        let _ = self.blacklist_loaded;
    }

    fn labels_tab(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("New label").strong());
        ui.horizontal(|ui| {
            let response =
                ui.add(egui::TextEdit::singleline(&mut self.new_label).hint_text("Label name"));
            if response.changed() {
                self.label_error = None;
            }
            let submit = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button("Create").clicked() || submit {
                match validate_label_name(&self.new_label) {
                    Ok(name) => {
                        self.out(SettingsOutput::CreateLabel(name));
                        self.new_label.clear();
                    }
                    Err(message) => self.label_error = Some(message),
                }
            }
        });
        if let Some(error) = self.label_error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        ui.separator();
        ui.label(RichText::new("Your labels").strong());
        if self.labels.is_empty() {
            ui.weak("No labels yet. Create one above, or from “Label as…” in the inbox.");
        }
        for label in self.labels.clone() {
            ui.horizontal(|ui| {
                let editing = self
                    .renaming
                    .as_ref()
                    .is_some_and(|(id, _)| *id == label.id);
                if editing {
                    let mut done = None;
                    if let Some((_, text)) = &mut self.renaming {
                        let response =
                            ui.add(egui::TextEdit::singleline(text).desired_width(200.0));
                        if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            done = Some(true);
                        }
                        if ui.button("Save").clicked() {
                            done = Some(true);
                        }
                        if ui.button("Cancel").clicked() {
                            done = Some(false);
                        }
                    }
                    match done {
                        Some(true) => {
                            if let Some((id, text)) = self.renaming.take() {
                                match validate_label_name(&text) {
                                    Ok(name) => self.out(SettingsOutput::RenameLabel { id, name }),
                                    Err(message) => {
                                        self.label_error = Some(message);
                                        self.renaming = Some((id, text));
                                    }
                                }
                            }
                        }
                        Some(false) => self.renaming = None,
                        None => {}
                    }
                } else {
                    ui.label(&label.name);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Delete").clicked() {
                            self.out(SettingsOutput::DeleteLabel(label.id.clone()));
                        }
                        if ui.small_button("Rename").clicked() {
                            self.renaming = Some((label.id.clone(), label.name.clone()));
                        }
                    });
                }
            });
        }
    }
}

/// Settings -> About: what this is, which version, and where to find the project.
fn about(ui: &mut Ui) {
    ui.add_space(4.0);
    ui.label(RichText::new(crate::APP_NAME).heading().strong());
    ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
    ui.add_space(6.0);
    ui.label(
        "A small, private, native Gmail client. Sign-in happens once in your own browser; \
         after that the app talks to the Gmail API directly and draws your mail itself.",
    );
    ui.add_space(8.0);
    ui.separator();

    ui.label(RichText::new("Project").strong());
    open_link(ui, "GitHub page", crate::REPOSITORY_URL);
    open_link(
        ui,
        "Report a problem or suggest something",
        &format!("{}/issues", crate::REPOSITORY_URL),
    );
    open_link(
        ui,
        "Security policy",
        &format!("{}/security/policy", crate::REPOSITORY_URL),
    );
    ui.add_space(6.0);
    ui.label(
        RichText::new(crate::REPOSITORY_URL)
            .small()
            .weak()
            .monospace(),
    );

    ui.add_space(8.0);
    ui.separator();
    ui.label(RichText::new("Licence").strong());
    ui.label(
        "PolyForm Noncommercial 1.0.0. See the LICENSE file in the project for the full text.",
    );
}

/// A link that opens in the default browser (only ever `https`, through `platform::open_uri`).
fn open_link(ui: &mut Ui, text: &str, url: &str) {
    if ui.link(text).on_hover_text(url).clicked() {
        if let Err(error) = crate::platform::open_uri(url) {
            tracing::warn!(%error, "could not open the link");
        }
    }
}
