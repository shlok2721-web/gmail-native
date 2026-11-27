//! Left navigation: Compose, system mailboxes, then the user's labels.
//! The list can be rebuilt at any time (labels load asynchronously) without
//! losing the current selection or emitting spurious selection events.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use relm4::gtk;
use relm4::gtk::prelude::*;
use relm4::prelude::*;

use crate::models::label::{LabelsSnapshot, Mailbox, SystemLabel};
use crate::ui::icons::Icon;

pub struct Sidebar {
    snapshot: LabelsSnapshot,
    /// A selection requested from outside (keyboard `g i`, notifications); applied on the next
    /// redraw and forgotten when the labels change.
    pending: Option<Mailbox>,
}

pub struct SidebarInit {
    pub selected: Mailbox,
}

#[derive(Debug)]
pub enum SidebarInput {
    SetLabels(LabelsSnapshot),
    /// Highlight `Mailbox` without reporting a selection.
    Select(Mailbox),
}

#[derive(Debug)]
pub enum SidebarOutput {
    Compose,
    Selected(Mailbox),
}

pub struct SidebarWidgets {
    nav: gtk::ListBox,
    /// `targets[i]` is what row `i` selects (`None` for non-selectable headings).
    targets: Rc<RefCell<Vec<Option<Mailbox>>>>,
    selected: Rc<RefCell<Mailbox>>,
    /// Set while rows are rebuilt so GTK's selection signals are ignored.
    suppress: Rc<Cell<bool>>,
}

impl SimpleComponent for Sidebar {
    type Init = SidebarInit;
    type Input = SidebarInput;
    type Output = SidebarOutput;
    type Root = gtk::Box;
    type Widgets = SidebarWidgets;

    fn init_root() -> Self::Root {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
        root.add_css_class("gm-sidebar");
        root
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let compose_content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        compose_content.append(&Icon::Compose.image());
        compose_content.append(&gtk::Label::new(Some("Compose")));
        let compose = gtk::Button::builder()
            .child(&compose_content)
            .halign(gtk::Align::Start)
            .build();
        compose.add_css_class("gm-compose");
        {
            let sender = sender.clone();
            compose.connect_clicked(move |_| {
                let _ = sender.output(SidebarOutput::Compose);
            });
        }

        let nav = gtk::ListBox::new();
        nav.set_selection_mode(gtk::SelectionMode::Single);
        nav.add_css_class("navigation-sidebar");
        nav.add_css_class("gm-nav");

        let widgets = SidebarWidgets {
            nav: nav.clone(),
            targets: Rc::new(RefCell::new(Vec::new())),
            selected: Rc::new(RefCell::new(init.selected)),
            suppress: Rc::new(Cell::new(false)),
        };

        {
            let targets = widgets.targets.clone();
            let selected = widgets.selected.clone();
            let suppress = widgets.suppress.clone();
            nav.connect_row_selected(move |_, row| {
                if suppress.get() {
                    return;
                }
                let Some(row) = row else { return };
                let Ok(index) = usize::try_from(row.index()) else {
                    return;
                };
                let mailbox = match targets.borrow().get(index) {
                    Some(Some(mailbox)) => mailbox.clone(),
                    _ => return,
                };
                *selected.borrow_mut() = mailbox.clone();
                let _ = sender.output(SidebarOutput::Selected(mailbox));
            });
        }

        let snapshot = LabelsSnapshot::default();
        rebuild(&widgets, &snapshot);

        let scroller = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&nav)
            .build();
        root.append(&compose);
        root.append(&scroller);

        ComponentParts {
            model: Sidebar {
                snapshot,
                pending: None,
            },
            widgets,
        }
    }

    fn update(&mut self, message: Self::Input, _sender: ComponentSender<Self>) {
        match message {
            SidebarInput::SetLabels(snapshot) => {
                self.snapshot = snapshot;
                self.pending = None;
            }
            SidebarInput::Select(mailbox) => self.pending = Some(mailbox),
        }
    }

    fn update_view(&self, widgets: &mut Self::Widgets, _sender: ComponentSender<Self>) {
        if let Some(mailbox) = &self.pending {
            *widgets.selected.borrow_mut() = mailbox.clone();
        }
        rebuild(widgets, &self.snapshot);
    }
}

fn rebuild(widgets: &SidebarWidgets, snapshot: &LabelsSnapshot) {
    widgets.suppress.set(true);
    widgets.nav.remove_all();

    let selected = widgets.selected.borrow().clone();
    let mut targets = widgets.targets.borrow_mut();
    targets.clear();

    let mut selected_row: Option<gtk::ListBoxRow> = None;
    let mut inbox_row: Option<gtk::ListBoxRow> = None;

    for label in SystemLabel::SIDEBAR {
        let count = snapshot
            .counts
            .iter()
            .find(|(l, _)| *l == label)
            .map(|(_, n)| *n);
        let row = nav_row(Icon::for_system_label(label), label.title(), count);
        let mailbox = Mailbox::System(label);
        if label == SystemLabel::Inbox {
            inbox_row = Some(row.clone());
        }
        if mailbox == selected {
            selected_row = Some(row.clone());
        }
        widgets.nav.append(&row);
        targets.push(Some(mailbox));
    }

    if !snapshot.user.is_empty() {
        let heading = gtk::Label::new(Some("Labels"));
        heading.set_xalign(0.0);
        heading.add_css_class("gm-nav-heading");
        let heading_row = gtk::ListBoxRow::new();
        heading_row.set_child(Some(&heading));
        heading_row.set_selectable(false);
        heading_row.set_activatable(false);
        widgets.nav.append(&heading_row);
        targets.push(None);

        for label in &snapshot.user {
            let row = nav_row(Icon::Label, &label.name, Some(label.threads_unread));
            let mailbox = Mailbox::User(label.id.clone());
            if mailbox == selected {
                selected_row = Some(row.clone());
            }
            widgets.nav.append(&row);
            targets.push(Some(mailbox));
        }
    }

    if let Some(row) = selected_row.or(inbox_row) {
        widgets.nav.select_row(Some(&row));
    }
    widgets.suppress.set(false);
}

fn nav_row(icon: Icon, title: &str, count: Option<u32>) -> gtk::ListBoxRow {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 14);

    let image = icon.image();
    image.add_css_class("gm-nav-icon");

    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);

    content.append(&image);
    content.append(&label);

    if let Some(count) = count.filter(|n| *n > 0) {
        let badge = gtk::Label::new(Some(&count.to_string()));
        badge.add_css_class("gm-nav-count");
        content.append(&badge);
    }

    let row = gtk::ListBoxRow::new();
    row.set_child(Some(&content));
    row
}
