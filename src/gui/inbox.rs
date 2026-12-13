//! The conversation list: tabs, bulk toolbar, rows with hover actions and infinite scroll.

use std::collections::HashSet;

use egui::{Align, Color32, CursorIcon, FontId, Layout, RichText, Sense, Ui, Vec2};
use jiff::ZonedDateTime;

use crate::config::Density;
use crate::models::action::ThreadAction;
use crate::models::label::{Category, Label, LabelEdit};
use crate::models::thread::{loaded_label, merge_refreshed, ThreadId, ThreadPage, ThreadSummary};

use super::app::{OverlayTarget, WindowInput};
use super::icons;
use super::images::Avatars;
use super::msg::Tx;
use super::theme;
use super::widgets::{avatar, icon_button, icon_toggle};

/// How close to the end of the list (in rows) loading the next batch starts.
const LOOKAHEAD_ROWS: f32 = 12.0;

#[derive(Debug)]
pub enum InboxInput {
    ShowPage(ThreadPage),
    RefreshPage(ThreadPage),
    AppendThreads {
        threads: Vec<ThreadSummary>,
        has_more: bool,
        estimate: u32,
    },
    SetLoadingMore(bool),
    SetLoading,
    SetError(String),
    SetTabsVisible(bool),
    SetCategories(Vec<Category>),
    SetLabels(Vec<Label>),
    Command(InboxCommand),
    Apply {
        ids: Vec<ThreadId>,
        action: ThreadAction,
        remove: bool,
    },
    ApplyLabels {
        ids: Vec<ThreadId>,
        edit: LabelEdit,
        remove: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxCommand {
    Next,
    Previous,
    Open,
    ToggleSelect,
    ToggleStar,
    Action(ThreadAction),
    Snooze,
    Label,
    Top,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Loading,
    List,
    Empty,
    Error,
}

struct Row {
    thread: ThreadSummary,
    selected: bool,
}

pub struct Inbox {
    tx: Tx,
    rows: Vec<Row>,
    view: View,
    error: String,
    has_more: bool,
    loading_more: bool,
    asked_more: bool,
    estimate: u32,
    range: String,
    categories: Vec<Category>,
    active_category: Category,
    show_tabs: bool,
    labels: Vec<Label>,
    cursor: Option<usize>,
    scroll_to_cursor: bool,
    scroll_to_top: bool,
    /// Rows hold dates relative to this; refreshed once a minute.
    now: ZonedDateTime,
    /// Senders whose photo has already been asked for, so scrolling does not ask again.
    photos_requested: HashSet<String>,
}

impl Inbox {
    pub fn new(tx: Tx, categories: Vec<Category>) -> Self {
        Self {
            tx,
            rows: Vec::new(),
            view: View::Loading,
            error: String::new(),
            has_more: false,
            loading_more: false,
            asked_more: false,
            estimate: 0,
            range: String::new(),
            categories,
            active_category: Category::Primary,
            show_tabs: true,
            labels: Vec::new(),
            cursor: None,
            scroll_to_cursor: false,
            scroll_to_top: false,
            now: ZonedDateTime::now(),
            photos_requested: HashSet::new(),
        }
    }

    fn threads(&self) -> Vec<ThreadSummary> {
        self.rows.iter().map(|r| r.thread.clone()).collect()
    }

    fn refresh_range(&mut self) {
        self.range = loaded_label(self.rows.len() as u32, self.estimate);
    }

    /// Replaces the rows with `target`, keeping selection and the cursor on surviving ids.
    fn apply_target(&mut self, target: Vec<ThreadSummary>) {
        let selected: HashSet<String> = self
            .rows
            .iter()
            .filter(|r| r.selected)
            .map(|r| r.thread.id.as_str().to_owned())
            .collect();
        let cursor_id = self.cursor_id();
        self.rows = target
            .into_iter()
            .map(|thread| Row {
                selected: selected.contains(thread.id.as_str()),
                thread,
            })
            .collect();
        self.cursor = cursor_id
            .and_then(|id| self.rows.iter().position(|r| r.thread.id == id))
            .or(if self.rows.is_empty() {
                None
            } else {
                self.cursor.map(|c| c.min(self.rows.len() - 1))
            });
    }

    fn cursor_id(&self) -> Option<ThreadId> {
        self.cursor
            .and_then(|c| self.rows.get(c))
            .map(|r| r.thread.id.clone())
    }

    fn selected_ids(&self) -> Vec<ThreadId> {
        self.rows
            .iter()
            .filter(|r| r.selected)
            .map(|r| r.thread.id.clone())
            .collect()
    }

    /// The selection, or the cursor row when nothing is ticked.
    fn target_ids(&self) -> Vec<ThreadId> {
        let selected = self.selected_ids();
        if selected.is_empty() {
            self.cursor_id().into_iter().collect()
        } else {
            selected
        }
    }

    fn move_cursor(&mut self, position: usize) {
        self.cursor = Some(position);
        self.scroll_to_cursor = true;
    }

    fn out(&self, message: WindowInput) {
        self.tx.emit(message);
    }

    pub fn emit(&mut self, input: InboxInput) {
        match input {
            InboxInput::ShowPage(page) => {
                self.estimate = page.total_estimate;
                self.has_more = page.next_page_token.is_some();
                self.loading_more = false;
                self.asked_more = false;
                self.view = if page.threads.is_empty() {
                    View::Empty
                } else {
                    View::List
                };
                self.apply_target(page.threads);
                self.refresh_range();
            }
            InboxInput::RefreshPage(page) => {
                if page.from_cache {
                    return;
                }
                let old = self.threads();
                let merged = merge_refreshed(page.threads, &old);
                self.estimate = self.estimate.max(page.total_estimate);
                self.view = if merged.is_empty() {
                    View::Empty
                } else {
                    View::List
                };
                self.apply_target(merged);
                self.refresh_range();
            }
            InboxInput::AppendThreads {
                threads,
                has_more,
                estimate,
            } => {
                let mut known: HashSet<String> = self
                    .rows
                    .iter()
                    .map(|r| r.thread.id.as_str().to_owned())
                    .collect();
                for thread in threads {
                    if known.insert(thread.id.as_str().to_owned()) {
                        self.rows.push(Row {
                            thread,
                            selected: false,
                        });
                    }
                }
                self.has_more = has_more;
                self.loading_more = false;
                self.asked_more = false;
                if estimate > 0 {
                    self.estimate = estimate;
                }
                self.refresh_range();
            }
            InboxInput::SetLoadingMore(on) => self.loading_more = on,
            InboxInput::SetLoading => {
                self.view = View::Loading;
                self.rows.clear();
                self.cursor = None;
                self.has_more = false;
                self.loading_more = false;
                self.asked_more = false;
                self.estimate = 0;
                self.range.clear();
                self.scroll_to_top = true;
            }
            InboxInput::SetError(message) => {
                self.error = message;
                self.view = View::Error;
            }
            InboxInput::SetTabsVisible(visible) => self.show_tabs = visible,
            InboxInput::SetCategories(categories) => {
                self.categories = categories;
                if !self.categories.contains(&self.active_category) {
                    self.active_category = Category::Primary;
                    self.out(WindowInput::CategorySelected(Category::Primary));
                }
            }
            InboxInput::SetLabels(labels) => self.labels = labels,
            InboxInput::Command(command) => self.command(command),
            InboxInput::Apply {
                ids,
                action,
                remove,
            } => {
                if remove {
                    self.remove_rows(&ids);
                } else {
                    for row in self.rows.iter_mut().filter(|r| ids.contains(&r.thread.id)) {
                        action.apply_to(&mut row.thread);
                    }
                }
            }
            InboxInput::ApplyLabels { ids, edit, remove } => {
                if remove {
                    self.remove_rows(&ids);
                } else {
                    for row in self.rows.iter_mut().filter(|r| ids.contains(&r.thread.id)) {
                        edit.apply_to(&mut row.thread.label_ids);
                    }
                }
            }
        }
    }

    fn remove_rows(&mut self, ids: &[ThreadId]) {
        let cursor_before = self.cursor;
        self.rows.retain(|r| !ids.contains(&r.thread.id));
        if self.rows.is_empty() {
            self.view = View::Empty;
            self.cursor = None;
        } else if let Some(cursor) = cursor_before {
            self.cursor = Some(cursor.min(self.rows.len() - 1));
        }
        self.refresh_range();
    }

    fn command(&mut self, command: InboxCommand) {
        let len = self.rows.len();
        match command {
            InboxCommand::Next => {
                if len > 0 {
                    let p = self.cursor.map_or(0, |c| (c + 1).min(len - 1));
                    self.move_cursor(p);
                }
            }
            InboxCommand::Previous => {
                if len > 0 {
                    let p = self.cursor.map_or(0, |c| c.saturating_sub(1));
                    self.move_cursor(p);
                }
            }
            InboxCommand::Open => {
                if let Some(id) = self.cursor_id() {
                    self.out(WindowInput::OpenThread(id));
                }
            }
            InboxCommand::ToggleSelect => {
                if let Some(row) = self.cursor.and_then(|c| self.rows.get_mut(c)) {
                    row.selected = !row.selected;
                }
            }
            InboxCommand::Action(action) => {
                let ids = self.target_ids();
                if !ids.is_empty() {
                    self.out(WindowInput::Action { ids, action });
                }
            }
            InboxCommand::ToggleStar => {
                let ids = self.target_ids();
                if ids.is_empty() {
                    return;
                }
                let all_starred = self
                    .rows
                    .iter()
                    .filter(|r| ids.contains(&r.thread.id))
                    .all(|r| r.thread.starred);
                let action = if all_starred {
                    ThreadAction::Unstar
                } else {
                    ThreadAction::Star
                };
                self.out(WindowInput::Action { ids, action });
            }
            InboxCommand::Top => {
                self.scroll_to_top = true;
                if len > 0 {
                    self.cursor = Some(0);
                }
            }
            InboxCommand::Snooze => {
                let ids = self.target_ids();
                if !ids.is_empty() {
                    self.out(WindowInput::OpenSnooze(OverlayTarget::Threads(ids)));
                }
            }
            InboxCommand::Label => {
                let ids = self.target_ids();
                if !ids.is_empty() {
                    self.out(WindowInput::OpenLabels(OverlayTarget::Threads(ids)));
                }
            }
        }
    }

    /// The labels of the given conversations, for the label dialog's tri-state boxes.
    pub fn labels_of(&self, ids: &[ThreadId]) -> Vec<Vec<crate::models::label::LabelId>> {
        self.rows
            .iter()
            .filter(|r| ids.contains(&r.thread.id))
            .map(|r| r.thread.label_ids.clone())
            .collect()
    }

    pub fn user_labels(&self) -> &[Label] {
        &self.labels
    }

    pub fn set_now(&mut self, now: ZonedDateTime) {
        self.now = now;
    }

    // ---- drawing -----------------------------------------------------------------------------

    pub fn ui(&mut self, ui: &mut Ui, avatars: &Avatars, density: Density) {
        self.toolbar(ui);
        if self.show_tabs {
            self.tabs(ui);
        }
        ui.separator();
        match self.view {
            View::Loading => {
                ui.centered_and_justified(|ui| {
                    ui.spinner();
                });
            }
            View::Empty => {
                ui.centered_and_justified(|ui| {
                    ui.weak("Nothing here");
                });
            }
            View::Error => {
                ui.vertical_centered(|ui| {
                    ui.add_space(40.0);
                    ui.label(RichText::new("Couldn't load this view").strong());
                    ui.label(&self.error);
                    if ui.button("Try again").clicked() {
                        self.out(WindowInput::Refresh);
                    }
                });
            }
            View::List => self.list(ui, avatars, density),
        }
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        let selected = self.rows.iter().filter(|r| r.selected).count();
        ui.horizontal(|ui| {
            let mut all = !self.rows.is_empty() && selected == self.rows.len();
            let partial = selected > 0 && !all;
            let mut check = all;
            let response = ui.checkbox(&mut check, "");
            if partial {
                ui.painter().text(
                    response.rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "–",
                    egui::FontId::proportional(14.0),
                    ui.visuals().text_color(),
                );
            }
            if response.changed() {
                all = check;
                for row in &mut self.rows {
                    row.selected = all;
                }
            }
            if selected > 0 {
                ui.label(format!("{selected} selected"));
                let ids = self.selected_ids();
                let bulk = |ui: &mut Ui,
                            icon: &str,
                            tip: &str,
                            action: ThreadAction,
                            tx: &Tx,
                            ids: &Vec<ThreadId>| {
                    if icon_button(ui, icon, tip).clicked() {
                        tx.emit(WindowInput::Action {
                            ids: ids.clone(),
                            action,
                        });
                    }
                };
                bulk(
                    ui,
                    icons::ARCHIVE,
                    "Archive",
                    ThreadAction::Archive,
                    &self.tx,
                    &ids,
                );
                bulk(
                    ui,
                    icons::TRASH,
                    "Move to Trash",
                    ThreadAction::Trash,
                    &self.tx,
                    &ids,
                );
                bulk(
                    ui,
                    icons::WARNING_OCTAGON,
                    "Report spam",
                    ThreadAction::ReportSpam,
                    &self.tx,
                    &ids,
                );
                bulk(
                    ui,
                    icons::ENVELOPE_SIMPLE_OPEN,
                    "Mark as read",
                    ThreadAction::MarkRead,
                    &self.tx,
                    &ids,
                );
                bulk(
                    ui,
                    icons::ENVELOPE_SIMPLE,
                    "Mark as unread",
                    ThreadAction::MarkUnread,
                    &self.tx,
                    &ids,
                );
                if icon_button(ui, icons::CLOCK, "Snooze").clicked() {
                    self.out(WindowInput::OpenSnooze(OverlayTarget::Threads(ids.clone())));
                }
                if icon_button(ui, icons::TAG, "Label as…").clicked() {
                    self.out(WindowInput::OpenLabels(OverlayTarget::Threads(ids)));
                }
            } else if icon_button(ui, icons::ARROW_CLOCKWISE, "Refresh").clicked() {
                self.out(WindowInput::Refresh);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.loading_more {
                    ui.spinner();
                }
                ui.weak(&self.range);
            });
        });
    }

    /// The category tabs: large and centred. The active one gets the same flat, softly red
    /// pill as the selected mailbox in the sidebar (and the same plain hover fill); there is
    /// no glow. Drawn by hand so the row can be centred exactly.
    fn tabs(&mut self, ui: &mut Ui) {
        const GAP: f32 = 22.0;
        const PAD: Vec2 = Vec2::new(24.0, 11.0);
        const ICON_GAP: f32 = 9.0;
        const ROW_MARGIN: f32 = 6.0;

        let categories = self.categories.clone();
        let accent = theme::accent();
        let text_color = ui.visuals().text_color();
        let strong_color = ui.visuals().strong_text_color();
        let hover_fill = ui.visuals().widgets.hovered.weak_bg_fill;

        // Lay out every tab first so the whole row can be centred.
        let mut tabs = Vec::with_capacity(categories.len());
        for category in &categories {
            let active = *category == self.active_category;
            let icon_color = icons::category_color(*category);
            let title_font = if active {
                FontId::new(18.0, theme::bold_family())
            } else {
                FontId::proportional(18.0)
            };
            let title_color = if active { strong_color } else { text_color };
            let icon = ui.painter().layout_no_wrap(
                icons::for_category(*category).to_owned(),
                FontId::proportional(22.0),
                icon_color,
            );
            let title =
                ui.painter()
                    .layout_no_wrap(category.title().to_owned(), title_font, title_color);
            let size = Vec2::new(
                icon.size().x + ICON_GAP + title.size().x + PAD.x * 2.0,
                icon.size().y.max(title.size().y) + PAD.y * 2.0,
            );
            tabs.push((*category, active, icon, title, size));
        }
        let count = tabs.len() as f32;
        let total_width = tabs.iter().map(|t| t.4.x).sum::<f32>() + GAP * (count - 1.0).max(0.0);
        let row_height = tabs.iter().map(|t| t.4.y).fold(0.0, f32::max);

        ui.add_space(ROW_MARGIN);
        let (row, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), row_height), Sense::hover());
        let mut x = row.center().x - total_width / 2.0;
        // Never start left of the row when the window is narrower than the tabs.
        x = x.max(row.left());

        for (index, (category, active, icon, title, size)) in tabs.into_iter().enumerate() {
            let rect =
                egui::Rect::from_min_size(egui::pos2(x, row.center().y - size.y / 2.0), size);
            x += size.x + GAP;
            let response = ui
                .interact(
                    rect,
                    ui.scope_id().with(("category-tab", index)),
                    Sense::click(),
                )
                .on_hover_cursor(CursorIcon::PointingHand);
            // Same look as the selected row in the sidebar: a flat accent tint, radius 16.
            if active {
                ui.painter()
                    .rect_filled(rect, 16.0, accent.gamma_multiply(0.22));
            } else if response.hovered() {
                ui.painter().rect_filled(rect, 16.0, hover_fill);
            }
            let painter = ui.painter();
            let icon_pos = egui::pos2(rect.left() + PAD.x, rect.center().y - icon.size().y / 2.0);
            let title_pos = egui::pos2(
                icon_pos.x + icon.size().x + ICON_GAP,
                rect.center().y - title.size().y / 2.0,
            );
            painter.galley(icon_pos, icon, Color32::PLACEHOLDER);
            painter.galley(title_pos, title, Color32::PLACEHOLDER);
            if response.clicked() && !active {
                self.active_category = category;
                self.out(WindowInput::CategorySelected(category));
            }
        }
        ui.add_space(ROW_MARGIN);
    }

    fn list(&mut self, ui: &mut Ui, avatars: &Avatars, density: Density) {
        let row_height = density.row_height();
        let total = self.rows.len();
        let mut scroll = egui::ScrollArea::vertical().auto_shrink([false, false]);
        if std::mem::take(&mut self.scroll_to_top) {
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        let cursor_to_show = if std::mem::take(&mut self.scroll_to_cursor) {
            self.cursor
        } else {
            None
        };
        let mut open: Option<ThreadId> = None;
        let mut row_action: Option<(ThreadId, ThreadAction)> = None;
        let mut snooze_for: Option<ThreadId> = None;
        let mut new_cursor: Option<usize> = None;

        let mut visible_end = 0usize;
        let output = scroll.show_rows(ui, row_height, total, |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            visible_end = range.end;
            if let Some(index) = cursor_to_show {
                if !range.contains(&index) || index == range.start || index + 1 == range.end {
                    let y = ui.cursor().top() + (index as f32 - range.start as f32) * row_height;
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(ui.max_rect().left(), y),
                        Vec2::new(ui.available_width(), row_height),
                    );
                    ui.scroll_to_rect(rect, None);
                }
            }
            for index in range {
                let is_cursor = self.cursor == Some(index);
                // Ask for the sender's photo once; until it arrives (or if there is none)
                // the row shows a coloured circle with their initial.
                if let Some(email) = self.rows[index].thread.sender_emails.last() {
                    if !avatars.has(email) && self.photos_requested.insert(email.clone()) {
                        self.tx.emit(WindowInput::NeedSenderPhoto(email.clone()));
                    }
                }
                let row = &mut self.rows[index];
                let outcome = draw_row(ui, row, is_cursor, row_height, &self.now, avatars);
                if outcome.clicked {
                    new_cursor = Some(index);
                    open = Some(row.thread.id.clone());
                }
                if let Some(action) = outcome.action {
                    row_action = Some((row.thread.id.clone(), action));
                }
                if outcome.snooze {
                    snooze_for = Some(row.thread.id.clone());
                }
            }
        });
        let _ = output;

        if let Some(c) = new_cursor {
            self.cursor = Some(c);
        }
        if let Some(id) = open {
            self.out(WindowInput::OpenThread(id));
        }
        if let Some((id, action)) = row_action {
            self.out(WindowInput::Action {
                ids: vec![id],
                action,
            });
        }
        if let Some(id) = snooze_for {
            self.out(WindowInput::OpenSnooze(OverlayTarget::Threads(vec![id])));
        }

        // Infinite scroll: ask for more when the end is within sight.
        let rows_left = total.saturating_sub(visible_end) as f32;
        if self.has_more && !self.loading_more && !self.asked_more && rows_left < LOOKAHEAD_ROWS {
            self.loading_more = true;
            self.asked_more = true;
            self.out(WindowInput::LoadMore);
        }
    }
}

struct RowOutcome {
    clicked: bool,
    action: Option<ThreadAction>,
    snooze: bool,
}

fn draw_row(
    ui: &mut Ui,
    row: &mut Row,
    is_cursor: bool,
    height: f32,
    now: &ZonedDateTime,
    avatars: &Avatars,
) -> RowOutcome {
    let mut outcome = RowOutcome {
        clicked: false,
        action: None,
        snooze: false,
    };
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    if !ui.is_rect_visible(rect) {
        return outcome;
    }
    let hovered = response.contains_pointer();
    let visuals = ui.visuals().clone();
    let thread = &mut row.thread;

    // A single, uniform row background. Read and unread messages share the same background
    // (as in Gmail itself) and are told apart by weight and the unread dot below — flipping
    // the whole row's fill color per read-state here used to produce a jarring checkerboard
    // down the list. Hover and selection get a soft, rounded, animated highlight instead of a
    // hard-edged flat rectangle.
    let hover_t = ui
        .ctx()
        .animate_bool(response.id.with("row-hover"), hovered || is_cursor);
    if row.selected {
        ui.painter()
            .rect_filled(rect.shrink(1.5), 8.0, theme::accent().gamma_multiply(0.16));
    } else if hover_t > 0.0 {
        let bg = visuals.widgets.hovered.bg_fill.gamma_multiply(hover_t);
        ui.painter().rect_filled(rect.shrink(1.5), 8.0, bg);
    }
    // A faint separator between rows gives the list structure without needing a background
    // color change.
    ui.painter().hline(
        rect.x_range(),
        rect.bottom(),
        visuals.widgets.noninteractive.bg_stroke,
    );
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if thread.unread {
        ui.painter().circle_filled(
            egui::pos2(rect.left() + 7.0, rect.center().y),
            3.0,
            theme::unread_dot(),
        );
    }

    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(Vec2::new(18.0, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    let ui2 = &mut child;
    ui2.spacing_mut().item_spacing.x = 8.0;
    // Row text must not swallow clicks meant to open the conversation.
    ui2.style_mut().interaction.selectable_labels = false;

    // Selection checkbox and star.
    let mut selected = row.selected;
    if ui2.checkbox(&mut selected, "").changed() {
        row.selected = selected;
    }
    let star = if thread.starred {
        icon_toggle(ui2, icons::filled_star(), true, "Starred")
    } else {
        icon_toggle(ui2, RichText::new(icons::STAR), false, "Not starred")
    };
    if star.clicked() {
        outcome.action = Some(if thread.starred {
            ThreadAction::Unstar
        } else {
            ThreadAction::Star
        });
    }

    // The latest sender's round avatar, sized to the row: their photo when there is one,
    // otherwise a coloured circle with an initial.
    let sender_email = thread.sender_emails.last().map_or("", String::as_str);
    let sender_name = thread.participants.last().map_or("", String::as_str);
    let diameter = (height - 14.0).clamp(20.0, 40.0);
    avatar(
        ui2,
        avatars,
        if sender_email.is_empty() {
            sender_name
        } else {
            sender_email
        },
        sender_name,
        diameter,
    );

    // Right-hand side first (date or hover actions), then the text takes the rest.
    let date_width = 92.0;
    let sender_width = (width * 0.26).clamp(110.0, 220.0);
    let weight = |text: String, unread: bool| {
        let t = RichText::new(text);
        if unread {
            t.strong()
        } else {
            t
        }
    };
    ui2.add_sized(
        [sender_width, height],
        egui::Label::new(weight(thread.participants_display(), thread.unread)).truncate(),
    );

    let text_width = (ui2.available_width() - date_width - 12.0).max(40.0);
    let mut line = egui::text::LayoutJob::default();
    let strong = visuals.strong_text_color();
    let weak = visuals.weak_text_color();
    let subject_color = if thread.unread {
        strong
    } else {
        visuals.text_color()
    };
    line.append(
        if thread.subject.is_empty() {
            "(no subject)"
        } else {
            &thread.subject
        },
        0.0,
        egui::TextFormat {
            color: subject_color,
            ..Default::default()
        },
    );
    if !thread.snippet.is_empty() {
        line.append(
            &format!("  –  {}", thread.snippet),
            0.0,
            egui::TextFormat {
                color: weak,
                ..Default::default()
            },
        );
    }
    line.wrap.max_width = text_width;
    line.wrap.max_rows = 1;
    line.wrap.break_anywhere = true;
    ui2.add_sized([text_width, height], egui::Label::new(line));

    if thread.has_attachment {
        ui2.label(RichText::new(icons::PAPERCLIP).color(weak));
    }

    ui2.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if hovered {
            let read_tip = if thread.unread {
                "Mark as read"
            } else {
                "Mark as unread"
            };
            let read_icon = if thread.unread {
                icons::ENVELOPE_SIMPLE_OPEN
            } else {
                icons::ENVELOPE_SIMPLE
            };
            if icon_button(ui, read_icon, read_tip).clicked() {
                outcome.action = Some(if thread.unread {
                    ThreadAction::MarkRead
                } else {
                    ThreadAction::MarkUnread
                });
            }
            if icon_button(ui, icons::CLOCK, "Snooze").clicked() {
                outcome.snooze = true;
            }
            if icon_button(ui, icons::TRASH, "Move to Trash").clicked() {
                outcome.action = Some(ThreadAction::Trash);
            }
            if icon_button(ui, icons::ARCHIVE, "Archive").clicked() {
                outcome.action = Some(ThreadAction::Archive);
            }
        } else {
            let date = thread.date_display(now);
            ui.label(weight(date, thread.unread));
        }
    });

    if response.clicked() && outcome.action.is_none() && !outcome.snooze {
        outcome.clicked = true;
    }
    outcome
}
