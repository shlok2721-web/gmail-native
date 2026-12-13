//! The mailbox list on the left: Compose, the fixed mailboxes with unread counts, user labels.

use egui::{Color32, Layout, RichText, Sense, Ui, Vec2};

use crate::models::label::{LabelsSnapshot, Mailbox, SystemLabel};

use super::app::WindowInput;
use super::icons;
use super::msg::Tx;
use super::theme;

pub enum SidebarInput {
    SetLabels(LabelsSnapshot),
    Select(Mailbox),
}

pub struct Sidebar {
    tx: Tx,
    selected: Mailbox,
    snapshot: LabelsSnapshot,
}

impl Sidebar {
    pub fn new(tx: Tx, selected: Mailbox) -> Self {
        Self {
            tx,
            selected,
            snapshot: LabelsSnapshot::default(),
        }
    }

    pub fn emit(&mut self, input: SidebarInput) {
        match input {
            SidebarInput::SetLabels(snapshot) => self.snapshot = snapshot,
            SidebarInput::Select(mailbox) => self.selected = mailbox,
        }
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        let compose =
            egui::Button::new(RichText::new(format!("{}  Compose", icons::PENCIL_SIMPLE)).strong())
                .fill(theme::accent().gamma_multiply(0.25))
                .min_size(Vec2::new(130.0, 38.0))
                .corner_radius(16.0);
        if ui.add(compose).clicked() {
            self.tx.emit(WindowInput::ComposeRequested);
        }
        ui.add_space(8.0);

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for label in SystemLabel::SIDEBAR {
                    let count = self
                        .snapshot
                        .counts
                        .iter()
                        .find(|(l, _)| *l == label)
                        .map(|(_, n)| *n);
                    let mailbox = Mailbox::System(label);
                    let icon_color = icons::system_label_color(label);
                    if self.row(
                        ui,
                        icons::for_system_label(label),
                        icon_color,
                        label.title(),
                        count,
                        &mailbox,
                    ) {
                        self.choose(mailbox);
                    }
                }
                if !self.snapshot.user.is_empty() {
                    ui.add_space(10.0);
                    ui.label(RichText::new("Labels").small().weak());
                    for label in self.snapshot.user.clone() {
                        let mailbox = Mailbox::User(label.id.clone());
                        if self.row(
                            ui,
                            icons::TAG,
                            icons::label_color(),
                            &label.name,
                            Some(label.threads_unread),
                            &mailbox,
                        ) {
                            self.choose(mailbox);
                        }
                    }
                }
            });
    }

    fn choose(&mut self, mailbox: Mailbox) {
        if mailbox != self.selected {
            self.selected = mailbox.clone();
            self.tx.emit(WindowInput::MailboxSelected(mailbox));
        }
    }

    fn row(
        &self,
        ui: &mut Ui,
        icon: &str,
        icon_color: Color32,
        title: &str,
        count: Option<u32>,
        mailbox: &Mailbox,
    ) -> bool {
        let active = *mailbox == self.selected;
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
        let visuals = ui.visuals();
        if active {
            ui.painter()
                .rect_filled(rect, 16.0, theme::accent().gamma_multiply(0.22));
        } else if response.hovered() {
            ui.painter()
                .rect_filled(rect, 16.0, visuals.widgets.hovered.weak_bg_fill);
        }
        let color = if active {
            visuals.strong_text_color()
        } else {
            visuals.text_color()
        };
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(Vec2::new(12.0, 0.0)))
                .layout(Layout::left_to_right(egui::Align::Center)),
        );
        child.style_mut().interaction.selectable_labels = false;
        child.label(RichText::new(icon).size(17.0).color(icon_color));
        let text = RichText::new(title).color(color);
        child.add(egui::Label::new(if active { text.strong() } else { text }).truncate());
        if let Some(count) = count.filter(|n| *n > 0) {
            child.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(count.to_string()).small().weak());
            });
        }
        response.clicked()
    }
}
