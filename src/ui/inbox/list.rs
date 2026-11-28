//! Inbox component: toolbar (select-all, refresh / bulk actions, loaded count), category
//! tabs and a virtualised list with loading, empty and error states.
//!
//! * **Infinite scroll.** There are no pages. While the viewport is within
//!   [`LOOKAHEAD_VIEWPORTS`] screens of the end of the list, the component asks its owner for
//!   more ([`InboxOutput::LoadMore`]); each batch that arrives pushes the end further away,
//!   so requests keep coming exactly as long as the person keeps scrolling and stop by
//!   themselves once enough is loaded ahead. Which batch to fetch, and cancelling it when the
//!   person goes elsewhere, is the owner's job (`window.rs`).
//! * The list uses a `SingleSelection`; the selected row is the keyboard **cursor**
//!   (`j`/`k`/`o`). Checkbox selection is separate and survives scrolling.
//! * Actions apply **optimistically**: `Apply` / `ApplyLabels` change or remove rows at once;
//!   the window reloads the page if the server rejects the change.
//! * Tabs are rebuilt when the set of enabled categories changes (Settings).

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use chrono::{DateTime, Utc};
use relm4::gtk::glib;
use relm4::gtk::prelude::*;
use relm4::prelude::*;
use relm4::typed_view::list::TypedListView;
use relm4::{adw, gtk, Sender};

use super::row::ThreadRow;
use crate::models::action::ThreadAction;
use crate::models::label::{check_state, Category, CheckState, Label, LabelEdit, LabelId};
use crate::models::thread::{
    loaded_label, merge_refreshed, same_row, ThreadId, ThreadPage, ThreadSummary,
};
use crate::ui::icons::Icon;
use crate::ui::{action_icon, icon_button, label_picker, snooze};

/// How far ahead of the viewport's bottom edge the list should already be loaded, in
/// viewport heights, and the floor for tiny viewports (pixels).
const LOOKAHEAD_VIEWPORTS: f64 = 1.5;
const MIN_LOOKAHEAD_PX: f64 = 320.0;

/// Whether the viewport is close enough to the end of the list that more should be loading.
/// A list shorter than the viewport counts as "at the end" so a tall window fills itself.
fn near_end(adjustment: &gtk::Adjustment) -> bool {
    let page = adjustment.page_size();
    if page <= 0.0 {
        return false; // not laid out (hidden behind the spinner)
    }
    let remaining = adjustment.upper() - (adjustment.value() + page);
    remaining < (page * LOOKAHEAD_VIEWPORTS).max(MIN_LOOKAHEAD_PX)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Loading,
    List,
    Empty,
    Error,
}

impl View {
    fn page_name(self) -> &'static str {
        match self {
            View::Loading => "loading",
            View::List => "list",
            View::Empty => "empty",
            View::Error => "error",
        }
    }
}

/// Keyboard-driven operations on the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxCommand {
    Next,
    Previous,
    Open,
    ToggleSelect,
    /// Stars the targets, or unstars them when they are all starred already.
    ToggleStar,
    /// Applies to the checked conversations, or to the one under the cursor.
    Action(ThreadAction),
    Snooze,
    Label,
    /// Back to the newest conversations.
    Top,
}

pub struct Inbox {
    list: TypedListView<ThreadRow, gtk::SingleSelection>,
    input: Sender<InboxInput>,
    /// Where keyboard-opened menus attach.
    list_anchor: gtk::Widget,
    label_button: gtk::Button,
    labels: Vec<Label>,
    categories: Vec<Category>,
    active_category: Category,
    scroller: gtk::ScrolledWindow,
    range: String,
    show_tabs: bool,
    view: View,
    error: String,
    selected_count: usize,
    /// Gmail has older conversations that are not loaded yet.
    has_more: bool,
    /// A batch was requested and has not arrived yet (drives the "Loading more" pill).
    loading_more: bool,
    /// Gmail's rough size of the result set, for the toolbar text.
    estimate: u32,
    /// The next page of rows belongs to a new view: start at the top instead of keeping the
    /// scroll position.
    expect_top: bool,
}

#[derive(Debug)]
pub enum InboxInput {
    /// First rows of a view (and its progressive updates while it loads): replaces the list.
    ShowPage(ThreadPage),
    /// A background refresh of the newest rows: merged into the list so everything the person
    /// has scrolled down to stays, and so does the scroll position.
    RefreshPage(ThreadPage),
    /// Older conversations from infinite scroll, added at the end.
    AppendThreads {
        threads: Vec<ThreadSummary>,
        has_more: bool,
        estimate: u32,
    },
    /// The requested batch will not arrive (declined, failed, cancelled).
    SetLoadingMore(bool),
    /// The viewport is near the end of the list (internal).
    NearEnd,
    SetLoading,
    SetError(String),
    SetTabsVisible(bool),
    SetCategories(Vec<Category>),
    SetLabels(Vec<Label>),
    /// A tab was clicked (internal).
    TabSelected(Category),
    Activated(u32),
    SelectionChanged,
    SelectAll(bool),
    RowAction(ThreadId, ThreadAction),
    BulkAction(ThreadAction),
    Command(InboxCommand),
    /// Open "Label as…" (`from_button`: anchored to the bulk-bar button).
    LabelMenu {
        from_button: bool,
    },
    Snooze {
        ids: Vec<ThreadId>,
        until: DateTime<Utc>,
    },
    /// Optimistic local change; `remove` drops the rows instead of updating them.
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

#[derive(Debug)]
pub enum InboxOutput {
    CategoryChanged(Category),
    RefreshRequested,
    OpenThread(ThreadId),
    Action {
        ids: Vec<ThreadId>,
        action: ThreadAction,
    },
    Snooze {
        ids: Vec<ThreadId>,
        until: DateTime<Utc>,
    },
    EditLabels {
        ids: Vec<ThreadId>,
        edit: LabelEdit,
    },
    CreateLabel {
        name: String,
        ids: Vec<ThreadId>,
    },
    /// Near the end of the list: fetch the next batch of older conversations.
    LoadMore,
}

pub struct InboxWidgets {
    select_all: gtk::CheckButton,
    /// Set while the checkbox is reset programmatically, so no event is emitted.
    suppress: Rc<Cell<bool>>,
    refresh: gtk::Button,
    bulk: gtk::Box,
    selected_label: gtk::Label,
    range: gtk::Label,
    more_pill: gtk::Box,
    tabs: gtk::Box,
    rendered_categories: Vec<Category>,
    stack: gtk::Stack,
    error_page: adw::StatusPage,
}

impl Inbox {
    fn len(&self) -> u32 {
        self.list.len()
    }

    // ---- rows ----------------------------------------------------------------------------

    fn rows(&self) -> Vec<ThreadSummary> {
        (0..self.len())
            .filter_map(|i| self.list.get(i))
            .map(|item| {
                let thread = item.borrow().thread.clone();
                thread
            })
            .collect()
    }

    fn refresh_range(&mut self) {
        self.range = loaded_label(self.len(), self.estimate);
    }

    /// Replaces every row. The checked rows and the keyboard cursor stay on the same
    /// conversations; the scroll position is kept (after layout) unless `keep_scroll` is false.
    fn rebuild(&mut self, threads: Vec<ThreadSummary>, keep_scroll: bool) {
        let checked: HashSet<String> = self
            .selected_ids()
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect();
        let cursor = self.cursor_id();
        let adjustment = self.scroller.vadjustment();
        let value = adjustment.value();

        let input = self.input.clone();
        self.list.clear();
        self.list
            .extend_from_iter(threads.into_iter().map(|thread| {
                let row = ThreadRow::new(thread, input.clone());
                row.selected.set(checked.contains(row.thread.id.as_str()));
                row
            }));
        if let Some(position) = cursor.and_then(|id| {
            self.positions_of(std::slice::from_ref(&id))
                .into_iter()
                .next()
        }) {
            self.list.selection_model.set_selected(position);
        }
        self.recount();

        if keep_scroll {
            // The new rows have no size until the next layout pass.
            glib::idle_add_local_once(move || adjustment.set_value(value));
        } else {
            adjustment.set_value(0.0);
        }
    }

    // ---- cursor ------------------------------------------------------------------------

    fn cursor(&self) -> Option<u32> {
        let position = self.list.selection_model.selected();
        (position != gtk::INVALID_LIST_POSITION && position < self.len()).then_some(position)
    }

    fn move_cursor(&mut self, position: u32) {
        self.list.selection_model.set_selected(position);
        self.list
            .view
            .scroll_to(position, gtk::ListScrollFlags::NONE, None);
    }

    fn cursor_id(&self) -> Option<ThreadId> {
        let item = self.list.get(self.cursor()?)?;
        let id = item.borrow().thread.id.clone();
        Some(id)
    }

    // ---- selection and targets -----------------------------------------------------------

    fn selected_ids(&self) -> Vec<ThreadId> {
        (0..self.len())
            .filter_map(|i| self.list.get(i))
            .filter_map(|item| {
                let row = item.borrow();
                let selected = row.selected.get();
                let id = row.thread.id.clone();
                if selected {
                    Some(id)
                } else {
                    None
                }
            })
            .collect()
    }

    fn recount(&mut self) {
        self.selected_count = self.selected_ids().len();
    }

    /// The conversations an action applies to: the checked ones, else the one under the cursor.
    fn target_ids(&self) -> Vec<ThreadId> {
        let selected = self.selected_ids();
        if selected.is_empty() {
            self.cursor_id().into_iter().collect()
        } else {
            selected
        }
    }

    fn positions_of(&self, ids: &[ThreadId]) -> Vec<u32> {
        (0..self.len())
            .filter(|&i| {
                self.list
                    .get(i)
                    .is_some_and(|item| ids.contains(&item.borrow().thread.id))
            })
            .collect()
    }

    /// Re-creates the row at `position` so the (recycled) widget is bound again.
    fn replace(&mut self, position: u32, change: impl FnOnce(&mut ThreadRow)) {
        let was_cursor = self.cursor() == Some(position);
        let Some(item) = self.list.get(position) else {
            return;
        };
        let mut row = {
            let current = item.borrow();
            ThreadRow {
                thread: current.thread.clone(),
                selected: current.selected.clone(),
                inbox: current.inbox.clone(),
            }
        };
        drop(item);
        change(&mut row);
        self.list.remove(position);
        self.list.insert(position, row);
        if was_cursor {
            self.list.selection_model.set_selected(position);
        }
    }

    /// Removes rows (highest position first, so the others stay valid) and keeps the
    /// cursor on the neighbouring conversation, like gmail.com.
    fn remove_rows(&mut self, positions: &[u32]) {
        let cursor_before = self.cursor();
        for &position in positions.iter().rev() {
            self.list.remove(position);
        }
        let len = self.len();
        if len == 0 {
            self.view = View::Empty;
        } else if let Some(cursor) = cursor_before {
            self.list.selection_model.set_selected(cursor.min(len - 1));
        }
    }

    // ---- menus -------------------------------------------------------------------------

    fn open_label_menu(&self, from_button: bool, sender: &ComponentSender<Self>) {
        let ids = self.target_ids();
        if ids.is_empty() {
            return;
        }
        let sets: Vec<Vec<LabelId>> = ids
            .iter()
            .filter_map(|id| {
                let position = self
                    .positions_of(std::slice::from_ref(id))
                    .into_iter()
                    .next()?;
                let item = self.list.get(position)?;
                let labels = item.borrow().thread.label_ids.clone();
                Some(labels)
            })
            .collect();
        let choices: Vec<(Label, CheckState)> = self
            .labels
            .iter()
            .map(|label| {
                let state = check_state(sets.iter().map(Vec::as_slice), &label.id);
                (label.clone(), state)
            })
            .collect();

        let anchor: gtk::Widget = if from_button && self.selected_count > 0 {
            self.label_button.clone().upcast()
        } else {
            self.list_anchor.clone()
        };
        let (apply_sender, create_sender) = (sender.clone(), sender.clone());
        let apply_ids = ids.clone();
        label_picker::present(
            &anchor,
            choices,
            move |edit| {
                let _ = apply_sender.output(InboxOutput::EditLabels {
                    ids: apply_ids.clone(),
                    edit,
                });
            },
            move |name| {
                let _ = create_sender.output(InboxOutput::CreateLabel {
                    name,
                    ids: ids.clone(),
                });
            },
            || {},
        );
    }

    fn open_snooze_menu(&self) {
        let ids = self.target_ids();
        if ids.is_empty() {
            return;
        }
        let input = self.input.clone();
        snooze::present_menu(
            &self.list_anchor,
            move |until| {
                input.emit(InboxInput::Snooze {
                    ids: ids.clone(),
                    until,
                })
            },
            || {},
        );
    }
}

fn bulk_button(action: ThreadAction, tooltip: &str, input: &Sender<InboxInput>) -> gtk::Button {
    let button = icon_button(action_icon(action), tooltip);
    let input = input.clone();
    button.connect_clicked(move |_| input.emit(InboxInput::BulkAction(action)));
    button
}

/// CSS class that gives each category tab the colour of its icon.
fn category_class(category: Category) -> &'static str {
    match category {
        Category::Primary => "gm-tab-primary",
        Category::Promotions => "gm-tab-promotions",
        Category::Social => "gm-tab-social",
        Category::Updates => "gm-tab-updates",
        Category::Forums => "gm-tab-forums",
    }
}

/// (Re)creates the category tabs. The active tab is set *before* the handlers are
/// connected, so building them never reports a change.
fn build_tabs(
    tabs: &gtk::Box,
    categories: &[Category],
    active: Category,
    input: &Sender<InboxInput>,
) {
    while let Some(child) = tabs.first_child() {
        tabs.remove(&child);
    }
    let mut leader: Option<gtk::ToggleButton> = None;
    for &category in categories {
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        content.set_halign(gtk::Align::Center);
        content.append(&Icon::for_category(category).image());
        content.append(&gtk::Label::new(Some(category.title())));

        let tab = gtk::ToggleButton::new();
        tab.set_child(Some(&content));
        tab.set_hexpand(true);
        tab.add_css_class("flat");
        tab.add_css_class("gm-tab");
        tab.add_css_class(category_class(category));
        match &leader {
            Some(first) => tab.set_group(Some(first)),
            None => leader = Some(tab.clone()),
        }
        tab.set_active(category == active);

        let input = input.clone();
        tab.connect_toggled(move |tab| {
            if tab.is_active() {
                input.emit(InboxInput::TabSelected(category));
            }
        });
        tabs.append(&tab);
    }
}

impl SimpleComponent for Inbox {
    /// The enabled category tabs.
    type Init = Vec<Category>;
    type Input = InboxInput;
    type Output = InboxOutput;
    type Root = gtk::Box;
    type Widgets = InboxWidgets;

    fn init_root() -> Self::Root {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("gm-card");
        root.set_overflow(gtk::Overflow::Hidden); // clip children to the rounded corners
        root.set_hexpand(true);
        root
    }

    fn init(
        categories: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let input = sender.input_sender().clone();

        // --- Toolbar -------------------------------------------------------
        let suppress = Rc::new(Cell::new(false));
        let select_all = gtk::CheckButton::new();
        select_all.set_tooltip_text(Some("Select all"));
        select_all.set_margin_start(4);
        {
            let (input, suppress) = (input.clone(), suppress.clone());
            select_all.connect_toggled(move |check| {
                if !suppress.get() {
                    input.emit(InboxInput::SelectAll(check.is_active()));
                }
            });
        }

        let refresh = icon_button(Icon::Refresh, "Refresh");
        {
            let sender = sender.clone();
            refresh.connect_clicked(move |_| {
                let _ = sender.output(InboxOutput::RefreshRequested);
            });
        }

        let selected_label = gtk::Label::new(None);
        selected_label.add_css_class("gm-selected-count");

        let snooze_button = icon_button(Icon::Snooze, "Snooze");
        {
            let input = input.clone();
            snooze_button.connect_clicked(move |_| {
                input.emit(InboxInput::Command(InboxCommand::Snooze));
            });
        }
        let label_button = icon_button(Icon::Label, "Label as…");
        {
            let input = input.clone();
            label_button.connect_clicked(move |_| {
                input.emit(InboxInput::LabelMenu { from_button: true });
            });
        }

        let bulk = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        bulk.set_visible(false);
        bulk.append(&selected_label);
        bulk.append(&bulk_button(ThreadAction::Archive, "Archive", &input));
        bulk.append(&bulk_button(
            ThreadAction::ReportSpam,
            "Report spam",
            &input,
        ));
        bulk.append(&bulk_button(ThreadAction::Trash, "Move to Trash", &input));
        bulk.append(&snooze_button);
        bulk.append(&label_button);
        bulk.append(&bulk_button(ThreadAction::MarkRead, "Mark as read", &input));
        bulk.append(&bulk_button(
            ThreadAction::MarkUnread,
            "Mark as unread",
            &input,
        ));

        let range_label = gtk::Label::new(None);
        range_label.add_css_class("caption");
        range_label.add_css_class("dim-label");
        range_label.set_hexpand(true);
        range_label.set_xalign(1.0);

        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        toolbar.add_css_class("gm-toolbar");
        toolbar.append(&select_all);
        toolbar.append(&refresh);
        toolbar.append(&bulk);
        toolbar.append(&range_label);

        // --- Category tabs ---------------------------------------------------
        let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        tabs.add_css_class("gm-tabs");
        tabs.set_homogeneous(true);
        build_tabs(&tabs, &categories, Category::Primary, &input);

        // --- Virtualised list ------------------------------------------------
        let list: TypedListView<ThreadRow, gtk::SingleSelection> = TypedListView::new();
        // No row is selected until the user moves the cursor or clicks one.
        list.selection_model.set_autoselect(false);
        list.selection_model.set_can_unselect(true);
        list.view.add_css_class("gm-thread-list");
        list.view.set_single_click_activate(true);
        {
            let input = input.clone();
            list.view
                .connect_activate(move |_, position| input.emit(InboxInput::Activated(position)));
        }
        let scroller = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&list.view)
            .build();

        // Infinite scroll: report whenever the viewport is close to the end of the list.
        let adjustment = scroller.vadjustment();
        {
            let input = input.clone();
            adjustment.connect_value_changed(move |adj| {
                if near_end(adj) {
                    input.emit(InboxInput::NearEnd);
                }
            });
        }
        {
            let input = input.clone();
            adjustment.connect_upper_notify(move |adj| {
                if near_end(adj) {
                    input.emit(InboxInput::NearEnd);
                }
            });
        }
        {
            let input = input.clone();
            adjustment.connect_page_size_notify(move |adj| {
                if near_end(adj) {
                    input.emit(InboxInput::NearEnd);
                }
            });
        }

        let more_spinner = gtk::Spinner::new();
        more_spinner.set_spinning(true);
        let more_pill = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        more_pill.add_css_class("gm-more-pill");
        more_pill.append(&more_spinner);
        more_pill.append(&gtk::Label::new(Some("Loading more…")));
        more_pill.set_halign(gtk::Align::Center);
        more_pill.set_valign(gtk::Align::End);
        more_pill.set_can_target(false); // never blocks clicks on the rows underneath
        more_pill.set_visible(false);

        let list_overlay = gtk::Overlay::new();
        list_overlay.set_child(Some(&scroller));
        list_overlay.add_overlay(&more_pill);

        // --- Non-list states -------------------------------------------------
        let loading = gtk::Spinner::builder()
            .spinning(true)
            .width_request(32)
            .height_request(32)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .vexpand(true)
            .build();

        let empty = adw::StatusPage::builder()
            .icon_name(Icon::Inbox.name())
            .title("No conversations")
            .description("There is nothing to show here.")
            .vexpand(true)
            .build();

        let retry = gtk::Button::with_label("Try again");
        retry.add_css_class("pill");
        retry.set_halign(gtk::Align::Center);
        {
            let sender = sender.clone();
            retry.connect_clicked(move |_| {
                let _ = sender.output(InboxOutput::RefreshRequested);
            });
        }
        let error_page = adw::StatusPage::builder()
            .icon_name(Icon::Error.name())
            .title("Couldn't load your mail")
            .vexpand(true)
            .child(&retry)
            .build();

        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        stack.add_named(&loading, Some(View::Loading.page_name()));
        stack.add_named(&list_overlay, Some(View::List.page_name()));
        stack.add_named(&empty, Some(View::Empty.page_name()));
        stack.add_named(&error_page, Some(View::Error.page_name()));
        stack.set_visible_child_name(View::Loading.page_name());

        root.append(&toolbar);
        root.append(&tabs);
        root.append(&stack);

        ComponentParts {
            model: Inbox {
                list,
                input,
                list_anchor: scroller.clone().upcast(),
                label_button,
                labels: Vec::new(),
                categories: categories.clone(),
                active_category: Category::Primary,
                scroller: scroller.clone(),
                range: String::new(),
                show_tabs: true,
                view: View::Loading,
                error: String::new(),
                selected_count: 0,
                has_more: false,
                loading_more: false,
                estimate: 0,
                expect_top: true,
            },
            widgets: InboxWidgets {
                select_all,
                suppress,
                refresh,
                bulk,
                selected_label,
                range: range_label,
                more_pill,
                tabs,
                rendered_categories: categories,
                stack,
                error_page,
            },
        }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            InboxInput::ShowPage(page) => {
                self.estimate = page.total_estimate;
                self.has_more = page.next_page_token.is_some();
                self.loading_more = false;
                self.view = if page.threads.is_empty() {
                    View::Empty
                } else {
                    View::List
                };
                let keep_scroll = !std::mem::take(&mut self.expect_top);
                self.rebuild(page.threads, keep_scroll);
                self.refresh_range();
            }
            InboxInput::RefreshPage(page) => {
                let old = self.rows();
                let merged = merge_refreshed(page.threads, &old);
                let unchanged = merged.len() == old.len()
                    && merged.iter().zip(&old).all(|(a, b)| same_row(a, b));
                if unchanged {
                    return;
                }
                self.estimate = self.estimate.max(page.total_estimate);
                self.view = if merged.is_empty() {
                    View::Empty
                } else {
                    View::List
                };
                self.rebuild(merged, true);
                self.refresh_range();
            }
            InboxInput::AppendThreads {
                threads,
                has_more,
                estimate,
            } => {
                let existing: HashSet<String> = self
                    .rows()
                    .iter()
                    .map(|t| t.id.as_str().to_owned())
                    .collect();
                let input = self.input.clone();
                let fresh: Vec<ThreadSummary> = threads
                    .into_iter()
                    .filter(|t| !existing.contains(t.id.as_str()))
                    .collect();
                let added = fresh.len();
                self.list
                    .extend_from_iter(fresh.into_iter().map(|t| ThreadRow::new(t, input.clone())));
                self.has_more = has_more;
                self.loading_more = false;
                if estimate > 0 {
                    self.estimate = estimate;
                }
                self.refresh_range();
                // A batch that added nothing (all duplicates) does not change the list's
                // height, so nothing would trigger the next request: check explicitly.
                if added == 0 && has_more && near_end(&self.scroller.vadjustment()) {
                    self.input.emit(InboxInput::NearEnd);
                }
            }
            InboxInput::SetLoadingMore(on) => self.loading_more = on,
            InboxInput::NearEnd => {
                if self.has_more && !self.loading_more && self.view == View::List {
                    self.loading_more = true;
                    let _ = sender.output(InboxOutput::LoadMore);
                }
            }
            InboxInput::SetLoading => {
                // A new view: drop the old rows now so none of them can leak into it.
                self.view = View::Loading;
                self.list.clear();
                self.recount();
                self.has_more = false;
                self.loading_more = false;
                self.estimate = 0;
                self.range.clear();
                self.expect_top = true;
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
                    let _ = sender.output(InboxOutput::CategoryChanged(Category::Primary));
                }
            }
            InboxInput::SetLabels(labels) => self.labels = labels,
            InboxInput::TabSelected(category) => {
                if category != self.active_category {
                    self.active_category = category;
                    let _ = sender.output(InboxOutput::CategoryChanged(category));
                }
            }
            InboxInput::Activated(position) => {
                if let Some(item) = self.list.get(position) {
                    let id = item.borrow().thread.id.clone();
                    let _ = sender.output(InboxOutput::OpenThread(id));
                }
            }
            InboxInput::SelectionChanged => self.recount(),
            InboxInput::SelectAll(on) => {
                if !on && self.selected_count == 0 {
                    return;
                }
                for position in 0..self.len() {
                    self.replace(position, |row| row.selected.set(on));
                }
                self.recount();
            }
            InboxInput::RowAction(id, action) => {
                let _ = sender.output(InboxOutput::Action {
                    ids: vec![id],
                    action,
                });
            }
            InboxInput::BulkAction(action) => {
                let ids = self.selected_ids();
                if !ids.is_empty() {
                    let _ = sender.output(InboxOutput::Action { ids, action });
                }
            }
            InboxInput::Command(command) => match command {
                InboxCommand::Next => {
                    let len = self.len();
                    if len > 0 {
                        let position = self.cursor().map_or(0, |c| (c + 1).min(len - 1));
                        self.move_cursor(position);
                    }
                }
                InboxCommand::Previous => {
                    if self.len() > 0 {
                        let position = self.cursor().map_or(0, |c| c.saturating_sub(1));
                        self.move_cursor(position);
                    }
                }
                InboxCommand::Open => {
                    if let Some(id) = self.cursor_id() {
                        let _ = sender.output(InboxOutput::OpenThread(id));
                    }
                }
                InboxCommand::ToggleSelect => {
                    if let Some(cursor) = self.cursor() {
                        self.replace(cursor, |row| row.selected.set(!row.selected.get()));
                        self.recount();
                    }
                }
                InboxCommand::Action(action) => {
                    let ids = self.target_ids();
                    if !ids.is_empty() {
                        let _ = sender.output(InboxOutput::Action { ids, action });
                    }
                }
                InboxCommand::ToggleStar => {
                    let ids = self.target_ids();
                    if ids.is_empty() {
                        return;
                    }
                    let all_starred = self.positions_of(&ids).into_iter().all(|position| {
                        self.list
                            .get(position)
                            .is_some_and(|item| item.borrow().thread.starred)
                    });
                    let action = if all_starred {
                        ThreadAction::Unstar
                    } else {
                        ThreadAction::Star
                    };
                    let _ = sender.output(InboxOutput::Action { ids, action });
                }
                InboxCommand::Top => {
                    self.scroller.vadjustment().set_value(0.0);
                    if self.len() > 0 {
                        self.move_cursor(0);
                    }
                }
                InboxCommand::Snooze => self.open_snooze_menu(),
                InboxCommand::Label => self.open_label_menu(false, &sender),
            },
            InboxInput::LabelMenu { from_button } => self.open_label_menu(from_button, &sender),
            InboxInput::Snooze { ids, until } => {
                let _ = sender.output(InboxOutput::Snooze { ids, until });
            }
            InboxInput::Apply {
                ids,
                action,
                remove,
            } => {
                let positions = self.positions_of(&ids);
                if remove {
                    self.remove_rows(&positions);
                } else {
                    for &position in positions.iter().rev() {
                        self.replace(position, |row| action.apply_to(&mut row.thread));
                    }
                }
                self.recount();
            }
            InboxInput::ApplyLabels { ids, edit, remove } => {
                let positions = self.positions_of(&ids);
                if remove {
                    self.remove_rows(&positions);
                } else {
                    for &position in positions.iter().rev() {
                        self.replace(position, |row| edit.apply_to(&mut row.thread.label_ids));
                    }
                }
                self.recount();
            }
        }
    }

    fn update_view(&self, widgets: &mut Self::Widgets, sender: ComponentSender<Self>) {
        let has_selection = self.selected_count > 0;
        widgets.bulk.set_visible(has_selection);
        widgets.refresh.set_visible(!has_selection);
        widgets
            .selected_label
            .set_label(&format!("{} selected", self.selected_count));
        if !has_selection && widgets.select_all.is_active() {
            widgets.suppress.set(true);
            widgets.select_all.set_active(false);
            widgets.suppress.set(false);
        }

        if widgets.rendered_categories != self.categories {
            build_tabs(
                &widgets.tabs,
                &self.categories,
                self.active_category,
                sender.input_sender(),
            );
            widgets.rendered_categories = self.categories.clone();
        }

        widgets.range.set_label(&self.range);
        widgets.more_pill.set_visible(self.loading_more);
        widgets.tabs.set_visible(self.show_tabs);
        widgets.error_page.set_description(Some(&self.error));
        widgets.stack.set_visible_child_name(self.view.page_name());
    }
}
