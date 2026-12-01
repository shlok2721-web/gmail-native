//! One inbox row. Rendered through `gtk::ListView`, so only the visible rows exist as
//! widgets and they are recycled while scrolling.
//!
//! Signal handlers are connected **once** in `setup` and read the currently bound thread
//! from a shared `Binding` at click time. `bind` fills it, `unbind` clears it, so a
//! recycled widget can never act on the thread it showed before.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use jiff::ZonedDateTime;
use relm4::gtk::glib;
use relm4::gtk::prelude::*;
use relm4::typed_view::list::RelmListItem;
use relm4::{gtk, Sender};

use super::list::InboxInput;
use crate::models::action::ThreadAction;
use crate::models::thread::{ThreadId, ThreadSummary};
use crate::ui::icons::Icon;
use crate::ui::{action_icon, icon_button, snooze, toggle_class};

pub struct ThreadRow {
    pub thread: ThreadSummary,
    /// Selection lives on the item, not the widget, so it survives recycling.
    pub selected: Rc<Cell<bool>>,
    pub inbox: Sender<InboxInput>,
    /// Set for a row that has just been revealed: the first `bind` plays the fade-in once
    /// and clears it, so scrolling (which rebinds recycled widgets) never replays it.
    pub fresh: bool,
}

impl ThreadRow {
    pub fn new(thread: ThreadSummary, inbox: Sender<InboxInput>) -> Self {
        Self {
            thread,
            selected: Rc::new(Cell::new(false)),
            inbox,
            fresh: false,
        }
    }

    /// A row that fades in when it first appears.
    pub fn new_fresh(thread: ThreadSummary, inbox: Sender<InboxInput>) -> Self {
        let mut row = Self::new(thread, inbox);
        row.fresh = true;
        row
    }
}

/// CSS class (see `style.css`) that runs the one-off fade-in, and how long it runs.
const REVEAL_CLASS: &str = "gm-row-reveal";
const REVEAL_ANIMATION: std::time::Duration = std::time::Duration::from_millis(450);

struct Binding {
    id: ThreadId,
    starred: bool,
    unread: bool,
    selected: Rc<Cell<bool>>,
    inbox: Sender<InboxInput>,
}

type SharedBinding = Rc<RefCell<Option<Binding>>>;

pub struct ThreadRowWidgets {
    check: gtk::CheckButton,
    star_image: gtk::Image,
    participants: gtk::Label,
    subject: gtk::Label,
    snippet: gtk::Label,
    attachment: gtk::Image,
    date: gtk::Label,
    actions: gtk::Box,
    read_toggle: gtk::Button,
    read_image: gtk::Image,
    binding: SharedBinding,
}

/// Connects `button` so that a click sends the action chosen by `pick` for the bound thread.
fn connect_action(
    button: &gtk::Button,
    binding: &SharedBinding,
    pick: impl Fn(&Binding) -> ThreadAction + 'static,
) {
    let binding = binding.clone();
    button.connect_clicked(move |_| {
        if let Some(bound) = binding.borrow().as_ref() {
            bound
                .inbox
                .emit(InboxInput::RowAction(bound.id.clone(), pick(bound)));
        }
    });
}

impl RelmListItem for ThreadRow {
    type Root = gtk::Box;
    type Widgets = ThreadRowWidgets;

    fn setup(_item: &gtk::ListItem) -> (Self::Root, Self::Widgets) {
        let binding: SharedBinding = Rc::new(RefCell::new(None));

        let root = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        root.add_css_class("gm-thread-row");

        // Selection checkbox. `bind` sets its state while the binding is empty, so only
        // real user clicks reach this handler.
        let check = gtk::CheckButton::new();
        check.set_valign(gtk::Align::Center);
        {
            let binding = binding.clone();
            check.connect_toggled(move |check| {
                if let Some(bound) = binding.borrow().as_ref() {
                    bound.selected.set(check.is_active());
                    bound.inbox.emit(InboxInput::SelectionChanged);
                }
            });
        }

        // Star (clickable).
        let star_image = Icon::StarOff.image();
        star_image.add_css_class("gm-star");
        let star = gtk::Button::new();
        star.set_child(Some(&star_image));
        star.add_css_class("flat");
        star.add_css_class("circular");
        star.set_valign(gtk::Align::Center);
        connect_action(&star, &binding, |b| {
            if b.starred {
                ThreadAction::Unstar
            } else {
                ThreadAction::Star
            }
        });

        let participants = text_label("gm-sender");
        participants.set_width_request(220);

        let subject = text_label("gm-subject");
        let snippet = text_label("gm-snippet");
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        text.append(&subject);
        text.append(&snippet);

        let attachment = Icon::Attachment.image();
        attachment.add_css_class("gm-attachment");

        // Right slot: the date, replaced by quick actions while the pointer is over the row.
        let date = gtk::Label::new(None);
        date.add_css_class("gm-date");
        date.set_xalign(1.0);
        date.set_hexpand(true);

        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        actions.set_halign(gtk::Align::End);
        actions.set_hexpand(true);
        actions.set_visible(false);
        // While the snooze menu is open the pointer is over the menu, not the row; the
        // quick actions (the menu's parent) must stay put until it closes.
        let menu_open = Rc::new(Cell::new(false));

        let archive = icon_button(Icon::Archive, "Archive");
        connect_action(&archive, &binding, |_| ThreadAction::Archive);
        let trash = icon_button(Icon::Trash, "Move to Trash");
        connect_action(&trash, &binding, |_| ThreadAction::Trash);
        let snooze_button = icon_button(Icon::Snooze, "Snooze");
        {
            let (binding, menu_open) = (binding.clone(), menu_open.clone());
            let (actions, date) = (actions.clone(), date.clone());
            snooze_button.connect_clicked(move |button| {
                let bound = binding
                    .borrow()
                    .as_ref()
                    .map(|b| (b.id.clone(), b.inbox.clone()));
                let Some((id, inbox)) = bound else { return };
                menu_open.set(true);
                let (menu_open, actions, date) = (menu_open.clone(), actions.clone(), date.clone());
                snooze::present_menu(
                    button,
                    move |until| {
                        inbox.emit(InboxInput::Snooze {
                            ids: vec![id.clone()],
                            until,
                        })
                    },
                    move || {
                        menu_open.set(false);
                        actions.set_visible(false);
                        date.set_visible(true);
                    },
                );
            });
        }
        let read_toggle = icon_button(Icon::MarkRead, "Mark as read");
        let read_image = Icon::MarkRead.image();
        read_toggle.set_child(Some(&read_image));
        connect_action(&read_toggle, &binding, |b| {
            if b.unread {
                ThreadAction::MarkRead
            } else {
                ThreadAction::MarkUnread
            }
        });

        actions.append(&archive);
        actions.append(&trash);
        actions.append(&snooze_button);
        actions.append(&read_toggle);

        let slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        slot.set_width_request(136);
        slot.set_valign(gtk::Align::Center);
        slot.append(&date);
        slot.append(&actions);

        let motion = gtk::EventControllerMotion::new();
        {
            let (actions, date) = (actions.clone(), date.clone());
            let show = move || {
                actions.set_visible(true);
                date.set_visible(false);
            };
            let show_on_move = show.clone();
            motion.connect_enter(move |_, _, _| show());
            motion.connect_motion(move |_, _, _| show_on_move());
        }
        {
            let (actions, date, menu_open) = (actions.clone(), date.clone(), menu_open.clone());
            motion.connect_leave(move |_| {
                if !menu_open.get() {
                    actions.set_visible(false);
                    date.set_visible(true);
                }
            });
        }
        root.add_controller(motion);

        root.append(&check);
        root.append(&star);
        root.append(&participants);
        root.append(&text);
        root.append(&attachment);
        root.append(&slot);

        (
            root,
            ThreadRowWidgets {
                check,
                star_image,
                participants,
                subject,
                snippet,
                attachment,
                date,
                actions,
                read_toggle,
                read_image,
                binding,
            },
        )
    }

    fn bind(&mut self, widgets: &mut Self::Widgets, root: &mut Self::Root) {
        let thread = &self.thread;

        widgets
            .participants
            .set_label(&thread.participants_display());
        widgets.subject.set_label(&thread.subject);
        widgets.snippet.set_label(&thread.snippet);
        widgets.date.set_label(&thread.date_display(&ZonedDateTime::now()));
        widgets.attachment.set_visible(thread.has_attachment);

        Icon::star(thread.starred).set_on(&widgets.star_image);
        toggle_class(&widgets.star_image, "gm-starred", thread.starred);

        let toggle_action = if thread.unread {
            ThreadAction::MarkRead
        } else {
            ThreadAction::MarkUnread
        };
        action_icon(toggle_action).set_on(&widgets.read_image);
        widgets.read_toggle.set_tooltip_text(Some(if thread.unread {
            "Mark as read"
        } else {
            "Mark as unread"
        }));
        toggle_class(&*root, "gm-unread", thread.unread);

        // A freshly revealed row fades in once. The class is taken off again when the
        // animation is over (and in `unbind`), so a recycled widget never keeps it.
        root.remove_css_class(REVEAL_CLASS);
        if std::mem::take(&mut self.fresh) {
            root.add_css_class(REVEAL_CLASS);
            let root = root.clone();
            glib::timeout_add_local_once(REVEAL_ANIMATION, move || {
                root.remove_css_class(REVEAL_CLASS);
            });
        }

        // The binding is empty here (cleared by `unbind`), so this does not notify.
        widgets.check.set_active(self.selected.get());

        *widgets.binding.borrow_mut() = Some(Binding {
            id: thread.id.clone(),
            starred: thread.starred,
            unread: thread.unread,
            selected: self.selected.clone(),
            inbox: self.inbox.clone(),
        });
    }

    fn unbind(&mut self, widgets: &mut Self::Widgets, root: &mut Self::Root) {
        root.remove_css_class(REVEAL_CLASS);
        *widgets.binding.borrow_mut() = None;
        widgets.actions.set_visible(false);
        widgets.date.set_visible(true);
    }
}

fn text_label(class: &str) -> gtk::Label {
    let label = gtk::Label::new(None);
    label.add_css_class(class);
    label.set_xalign(0.0);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label
}
