//! Settings: appearance, reading pane, inbox tabs, sending, notifications, labels.
//!
//! Every change is applied immediately (no Save button) by emitting a [`SettingsOutput`];
//! the main window owns the configuration and writes it to disk.

use std::cell::RefCell;
use std::rc::Rc;

use relm4::adw::prelude::*;
use relm4::prelude::*;
use relm4::{adw, gtk};

use crate::config::{
    ColorSchemePref, Config, Density, ReadingPane, CACHE_SIZE_CHOICES, POLL_INTERVAL_CHOICES,
    UNDO_DELAYS,
};
use crate::models::label::{validate_label_name, Category, Label, LabelId};
use crate::models::notify::{NotifyContent, NotifyScope, NotifySettings};
use crate::ui::icon_button;
use crate::ui::icons::Icon;

pub struct SettingsWindow {
    labels: Vec<Label>,
}

pub struct SettingsInit {
    pub config: Config,
    pub labels: Vec<Label>,
    pub parent: gtk::Window,
}

#[derive(Debug)]
pub enum SettingsInput {
    SetLabels(Vec<Label>),
}

#[derive(Debug)]
pub enum SettingsOutput {
    ColorScheme(ColorSchemePref),
    Density(Density),
    ReadingPane(ReadingPane),
    Tab {
        category: Category,
        enabled: bool,
    },
    UndoDelay(u32),
    CacheSize(u32),
    /// Database size cap in megabytes (0 = unlimited).
    DbLimit(u32),
    ProfilePhotos(bool),
    /// Load remote images in messages automatically.
    RemoteImages(bool),
    /// Look up sender photos on Gravatar.
    SenderPhotos(bool),
    PollInterval(u32),
    BackgroundPollInterval(u32),
    Notifications(NotifySettings),
    Background(bool),
    CreateLabel(String),
    RenameLabel {
        id: LabelId,
        name: String,
    },
    DeleteLabel(LabelId),
}

pub struct SettingsWidgets {
    window: adw::PreferencesWindow,
    labels_group: adw::PreferencesGroup,
    label_rows: Vec<adw::ActionRow>,
    sender: ComponentSender<SettingsWindow>,
}

/// A drop-down row over a fixed list of choices.
fn combo_row<T: Copy + PartialEq + 'static>(
    title: &str,
    subtitle: Option<&str>,
    choices: &[(&str, T)],
    selected: T,
    on_change: impl Fn(T) + 'static,
) -> adw::ComboRow {
    let row = adw::ComboRow::new();
    row.set_title(title);
    if let Some(subtitle) = subtitle {
        row.set_subtitle(subtitle);
    }
    let names: Vec<&str> = choices.iter().map(|(name, _)| *name).collect();
    row.set_model(Some(&gtk::StringList::new(&names)));
    let values: Vec<T> = choices.iter().map(|(_, value)| *value).collect();
    if let Some(index) = values.iter().position(|v| *v == selected) {
        row.set_selected(index as u32);
    }
    // Connected after the initial selection, so opening the window reports nothing.
    row.connect_selected_notify(move |row| {
        if let Some(value) = values.get(row.selected() as usize) {
            on_change(*value);
        }
    });
    row
}

fn switch_row(
    title: &str,
    subtitle: Option<&str>,
    active: bool,
    on_change: impl Fn(bool) + 'static,
) -> adw::SwitchRow {
    let row = adw::SwitchRow::new();
    row.set_title(title);
    if let Some(subtitle) = subtitle {
        row.set_subtitle(subtitle);
    }
    row.set_active(active);
    row.connect_active_notify(move |row| on_change(row.is_active()));
    row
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

impl SimpleComponent for SettingsWindow {
    type Init = SettingsInit;
    type Input = SettingsInput;
    type Output = SettingsOutput;
    type Root = adw::PreferencesWindow;
    type Widgets = SettingsWidgets;

    fn init_root() -> Self::Root {
        let window = adw::PreferencesWindow::new();
        window.set_title(Some("Settings"));
        window.set_default_size(640, 720);
        window.set_search_enabled(false);
        // Closing only hides it, so the same window is reused (and keeps its state).
        window.set_hide_on_close(true);
        window
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        root.set_transient_for(Some(&init.parent));
        let config = &init.config;

        // ---- General --------------------------------------------------------------------
        let general = adw::PreferencesPage::new();
        general.set_title("General");
        general.set_icon_name(Some(Icon::Settings.name()));

        let appearance = adw::PreferencesGroup::new();
        appearance.set_title("Appearance");
        appearance.add(&combo_row(
            "Theme",
            None,
            &ColorSchemePref::ALL.map(|v| (v.label(), v)),
            config.color_scheme,
            {
                let sender = sender.clone();
                move |v| {
                    let _ = sender.output(SettingsOutput::ColorScheme(v));
                }
            },
        ));
        appearance.add(&combo_row(
            "List density",
            None,
            &Density::ALL.map(|v| (v.label(), v)),
            config.density,
            {
                let sender = sender.clone();
                move |v| {
                    let _ = sender.output(SettingsOutput::Density(v));
                }
            },
        ));
        appearance.add(&combo_row(
            "Reading pane",
            Some("Read a conversation next to the list instead of replacing it."),
            &ReadingPane::ALL.map(|v| (v.label(), v)),
            config.reading_pane,
            {
                let sender = sender.clone();
                move |v| {
                    let _ = sender.output(SettingsOutput::ReadingPane(v));
                }
            },
        ));
        general.add(&appearance);

        let inbox = adw::PreferencesGroup::new();
        inbox.set_title("Inbox tabs");
        inbox.set_description(Some(
            "Primary, Promotions and Social are always shown. Google does not tell other apps \
             which tabs you use on gmail.com, so choose them here.",
        ));
        for (category, subtitle) in [
            (Category::Updates, "Receipts, bills and statements"),
            (Category::Forums, "Mailing lists and discussion groups"),
        ] {
            let sender = sender.clone();
            inbox.add(&switch_row(
                category.title(),
                Some(subtitle),
                config.inbox.extra_tabs.contains(&category),
                move |enabled| {
                    let _ = sender.output(SettingsOutput::Tab { category, enabled });
                },
            ));
        }
        general.add(&inbox);

        let sending = adw::PreferencesGroup::new();
        sending.set_title("Sending");
        let delays: Vec<(String, u32)> = UNDO_DELAYS.iter().map(|s| (undo_label(*s), *s)).collect();
        let delay_choices: Vec<(&str, u32)> =
            delays.iter().map(|(n, s)| (n.as_str(), *s)).collect();
        sending.add(&combo_row(
            "Undo send",
            Some("How long a message waits before it is really sent."),
            &delay_choices,
            config.compose.undo_delay_seconds(),
            {
                let sender = sender.clone();
                move |v| {
                    let _ = sender.output(SettingsOutput::UndoDelay(v));
                }
            },
        ));
        general.add(&sending);

        let cache = adw::PreferencesGroup::new();
        cache.set_title("Mail cache");
        let selected_cache_size = config.sync.clamped_max_cached_messages();
        let mut cache_sizes = CACHE_SIZE_CHOICES.to_vec();
        if !cache_sizes.contains(&selected_cache_size) {
            cache_sizes.push(selected_cache_size);
            cache_sizes.sort_unstable();
        }
        let cache_labels: Vec<String> = cache_sizes
            .iter()
            .map(|count| format!("{count} conversations"))
            .collect();
        let cache_choices: Vec<(&str, u32)> = cache_labels
            .iter()
            .zip(cache_sizes.iter())
            .map(|(label, count)| (label.as_str(), *count))
            .collect();
        cache.add(&combo_row(
            "Conversations kept per view",
            Some("Newest conversations are kept synced locally for each mailbox. Older mail remains available through Gmail search."),
            &cache_choices,
            selected_cache_size,
            {
                let sender = sender.clone();
                move |count| {
                    let _ = sender.output(SettingsOutput::CacheSize(count));
                }
            },
        ));
        // Disk budget for the whole cache. Over it, the least useful cached data is dropped.
        let limit = adw::SpinRow::with_range(0.0, f64::from(crate::config::MAX_DB_MB_LIMIT), 1.0);
        limit.set_title("Cache size limit (MB)");
        limit.set_subtitle(
            "0 means no limit; otherwise at least 8. When the cache grows past this, old message \
             bodies are removed first, down to a margin sized to how fast new mail arrives. \
             Removed mail is downloaded again when you open it.",
        );
        limit.set_value(f64::from(config.sync.clamped_max_db_mb()));
        {
            let sender = sender.clone();
            limit.connect_value_notify(move |row| {
                let _ = sender.output(SettingsOutput::DbLimit(row.value().max(0.0) as u32));
            });
        }
        cache.add(&limit);
        cache.add(&switch_row(
            "Show profile photos",
            Some("Downloads 64×64 thumbnails of your account photo for the account menu. Needs a fresh sign-in to grant photo access."),
            config.profile_photos,
            {
                let sender = sender.clone();
                move |on| {
                    let _ = sender.output(SettingsOutput::ProfilePhotos(on));
                }
            },
        ));
        general.add(&cache);

        let privacy = adw::PreferencesGroup::new();
        privacy.set_title("Privacy");
        privacy.add(&switch_row(
            "Load remote images automatically",
            Some("Shows images hosted on the web without asking. Senders can then see that you opened a message."),
            config.auto_load_remote_images,
            {
                let sender = sender.clone();
                move |on| {
                    let _ = sender.output(SettingsOutput::RemoteImages(on));
                }
            },
        ));
        privacy.add(&switch_row(
            "Show sender photos",
            Some("Looks up each sender's picture on Gravatar, which sends a hash of their address to gravatar.com. Takes effect for conversations opened from now on."),
            config.sender_photos,
            {
                let sender = sender.clone();
                move |on| {
                    let _ = sender.output(SettingsOutput::SenderPhotos(on));
                }
            },
        ));
        general.add(&privacy);

        let checking = adw::PreferencesGroup::new();
        checking.set_title("New mail");
        let current_poll = config.sync.poll_interval().as_secs() as u32;
        let mut poll_values = POLL_INTERVAL_CHOICES.to_vec();
        if !poll_values.contains(&current_poll) {
            poll_values.push(current_poll);
            poll_values.sort_unstable();
        }
        let poll_labels: Vec<String> = poll_values.iter().map(|s| poll_label(*s)).collect();
        let poll_choices: Vec<(&str, u32)> = poll_labels
            .iter()
            .zip(poll_values.iter())
            .map(|(label, s)| (label.as_str(), *s))
            .collect();
        checking.add(&combo_row(
            "Check for new mail every",
            Some("Shorter means faster arrival and more requests to Gmail. Takes effect after you restart the app."),
            &poll_choices,
            current_poll,
            {
                let sender = sender.clone();
                move |seconds| {
                    let _ = sender.output(SettingsOutput::PollInterval(seconds));
                }
            },
        ));
        let current_bg_poll = config.sync.background_poll_interval().as_secs() as u32;
        let mut bg_values = POLL_INTERVAL_CHOICES.to_vec();
        if !bg_values.contains(&current_bg_poll) {
            bg_values.push(current_bg_poll);
            bg_values.sort_unstable();
        }
        let bg_labels: Vec<String> = bg_values.iter().map(|s| poll_label(*s)).collect();
        let bg_choices: Vec<(&str, u32)> = bg_labels
            .iter()
            .zip(bg_values.iter())
            .map(|(label, s)| (label.as_str(), *s))
            .collect();
        checking.add(&combo_row(
            "Check for new mail every (window closed)",
            Some("How often the background notifier checks while the window is closed. Applies on its next check."),
            &bg_choices,
            current_bg_poll,
            {
                let sender = sender.clone();
                move |seconds| {
                    let _ = sender.output(SettingsOutput::BackgroundPollInterval(seconds));
                }
            },
        ));
        general.add(&checking);
        root.add(&general);

        // ---- Notifications ----------------------------------------------------------------
        let notices = adw::PreferencesPage::new();
        notices.set_title("Notifications");
        notices.set_icon_name(Some(Icon::Notifications.name()));

        let current = Rc::new(RefCell::new(config.notifications.clone()));
        let publish = {
            let (sender, current) = (sender.clone(), current.clone());
            Rc::new(move |change: &dyn Fn(&mut NotifySettings)| {
                let mut settings = current.borrow().clone();
                change(&mut settings);
                *current.borrow_mut() = settings.clone();
                let _ = sender.output(SettingsOutput::Notifications(settings));
            })
        };

        let new_mail = adw::PreferencesGroup::new();
        new_mail.set_title("New mail");
        new_mail.set_description(Some(
            "Notifications can show message details on your lock screen or while sharing your \
             screen. Choose how much they reveal.",
        ));
        {
            let publish = publish.clone();
            new_mail.add(&switch_row(
                "Notify me about new mail",
                None,
                config.notifications.enabled,
                move |on| (*publish)(&|s| s.enabled = on),
            ));
        }
        {
            let publish = publish.clone();
            new_mail.add(&combo_row(
                "Which mail",
                None,
                &NotifyScope::ALL.map(|v| (v.label(), v)),
                config.notifications.scope,
                move |v| (*publish)(&|s| s.scope = v),
            ));
        }
        {
            let publish = publish.clone();
            new_mail.add(&combo_row(
                "What to show",
                None,
                &NotifyContent::ALL.map(|v| (v.label(), v)),
                config.notifications.content,
                move |v| (*publish)(&|s| s.content = v),
            ));
        }
        {
            let blacklist_row = adw::EntryRow::new();
            blacklist_row.set_title("Never notify for these senders");
            blacklist_row.set_text(&config.notifications.blacklist.join(", "));
            blacklist_row.set_show_apply_button(true);
            let publish = publish.clone();
            blacklist_row.connect_apply(move |row| {
                let entries = crate::models::notify::parse_blacklist(&row.text());
                row.set_text(&entries.join(", "));
                (*publish)(&|s| s.blacklist = entries.clone());
            });
            new_mail.add(&blacklist_row);
            let hint = adw::ActionRow::new();
            hint.add_css_class("property");
            hint.set_subtitle(
                "Comma-separated. An address (person@example.com) blocks just them; \
                 @example.com blocks the whole domain. Press Enter to apply.",
            );
            new_mail.add(&hint);
        }
        notices.add(&new_mail);

        let background = adw::PreferencesGroup::new();
        background.set_title("Background");
        background.add(&switch_row(
            "Run a lightweight background helper when the window is closed",
            Some(
                "Instead of staying open hidden, closing the window hands off to a tiny, \
                 separate helper process (no GTK — very low memory) that keeps checking \
                 for mail and shows notifications through notify-send; click one to reopen \
                 the app at that message. Snoozed conversations only come back while the \
                 app itself is open. Quit from the account menu or with Ctrl+Q to skip the \
                 helper entirely.",
            ),
            config.background,
            {
                let sender = sender.clone();
                move |on| {
                    let _ = sender.output(SettingsOutput::Background(on));
                }
            },
        ));
        notices.add(&background);
        root.add(&notices);

        // ---- Labels ---------------------------------------------------------------------
        let labels_page = adw::PreferencesPage::new();
        labels_page.set_title("Labels");
        labels_page.set_icon_name(Some(Icon::Label.name()));

        let create_group = adw::PreferencesGroup::new();
        create_group.set_title("New label");
        let create = adw::EntryRow::new();
        create.set_title("Label name");
        create.set_show_apply_button(true);
        {
            let sender = sender.clone();
            create.connect_apply(move |row| match validate_label_name(&row.text()) {
                Ok(name) => {
                    row.remove_css_class("error");
                    row.set_text("");
                    let _ = sender.output(SettingsOutput::CreateLabel(name));
                }
                Err(_) => row.add_css_class("error"),
            });
        }
        create_group.add(&create);
        labels_page.add(&create_group);

        let labels_group = adw::PreferencesGroup::new();
        labels_group.set_title("Your labels");
        labels_group.set_description(Some(
            "Deleting a label removes it from your conversations; the conversations themselves are kept.",
        ));
        labels_page.add(&labels_group);
        root.add(&labels_page);

        let mut widgets = SettingsWidgets {
            window: root,
            labels_group,
            label_rows: Vec::new(),
            sender: sender.clone(),
        };
        rebuild_labels(&mut widgets, &init.labels);

        ComponentParts {
            model: SettingsWindow {
                labels: init.labels,
            },
            widgets,
        }
    }

    fn update(&mut self, message: Self::Input, _sender: ComponentSender<Self>) {
        match message {
            SettingsInput::SetLabels(labels) => self.labels = labels,
        }
    }

    fn update_view(&self, widgets: &mut Self::Widgets, _sender: ComponentSender<Self>) {
        rebuild_labels(widgets, &self.labels);
    }
}

fn rebuild_labels(widgets: &mut SettingsWidgets, labels: &[Label]) {
    for row in widgets.label_rows.drain(..) {
        widgets.labels_group.remove(&row);
    }
    if labels.is_empty() {
        let row = adw::ActionRow::new();
        row.set_title("No labels yet");
        row.set_subtitle("Create one above, or from “Label as…” in the inbox.");
        widgets.labels_group.add(&row);
        widgets.label_rows.push(row);
        return;
    }
    for label in labels {
        let row = adw::ActionRow::new();
        // Names are shown literally ("R&D" must not be read as markup).
        row.set_use_markup(false);
        row.set_title(&label.name);

        let rename = icon_button(Icon::Draft, "Rename");
        rename.set_valign(gtk::Align::Center);
        {
            let (window, sender, label) = (
                widgets.window.clone(),
                widgets.sender.clone(),
                label.clone(),
            );
            rename.connect_clicked(move |_| ask_new_name(&window, &sender, &label));
        }
        let delete = icon_button(Icon::Trash, "Delete label");
        delete.set_valign(gtk::Align::Center);
        {
            let (window, sender, label) = (
                widgets.window.clone(),
                widgets.sender.clone(),
                label.clone(),
            );
            delete.connect_clicked(move |_| confirm_delete(&window, &sender, &label));
        }
        row.add_suffix(&rename);
        row.add_suffix(&delete);
        widgets.labels_group.add(&row);
        widgets.label_rows.push(row);
    }
}

fn ask_new_name(
    window: &adw::PreferencesWindow,
    sender: &ComponentSender<SettingsWindow>,
    label: &Label,
) {
    let entry = gtk::Entry::new();
    entry.set_text(&label.name);
    entry.set_activates_default(true);

    let dialog = adw::MessageDialog::new(Some(window), Some("Rename label"), None);
    dialog.add_responses(&[("cancel", "Cancel"), ("rename", "Rename")]);
    dialog.set_response_appearance("rename", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("rename"));
    dialog.set_extra_child(Some(&entry));

    let (sender, id) = (sender.clone(), label.id.clone());
    dialog.connect_response(None, move |_, response| {
        if response != "rename" {
            return;
        }
        if let Ok(name) = validate_label_name(&entry.text()) {
            let _ = sender.output(SettingsOutput::RenameLabel {
                id: id.clone(),
                name,
            });
        }
    });
    dialog.present();
}

fn confirm_delete(
    window: &adw::PreferencesWindow,
    sender: &ComponentSender<SettingsWindow>,
    label: &Label,
) {
    let heading = format!("Delete “{}”?", label.name);
    let dialog = adw::MessageDialog::new(
        Some(window),
        Some(heading.as_str()),
        Some("Conversations with this label are kept; they just lose the label."),
    );
    dialog.add_responses(&[("cancel", "Cancel"), ("delete", "Delete")]);
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let (sender, id) = (sender.clone(), label.id.clone());
    dialog.connect_response(None, move |_, response| {
        if response == "delete" {
            let _ = sender.output(SettingsOutput::DeleteLabel(id.clone()));
        }
    });
    dialog.present();
}
