//! Small shared widgets: icon buttons, avatars, and the snooze / label dialogs.

use egui::{Align2, Color32, Context, Response, RichText, Sense, Stroke, Ui, Vec2};
use jiff::{Timestamp, ZonedDateTime};

use crate::models::label::{validate_label_name, CheckState, Label, LabelEdit, LabelId};
use crate::models::snooze;
use crate::models::thread::ThreadId;

use super::images::Avatars;
use super::theme;

/// Draws `add_contents` with the widget's "at rest" (inactive) background and border hidden,
/// so a button looks flat until hovered/pressed, at which point it shows the normal themed
/// highlight — rather than having no hover feedback at all.
pub fn flat_until_hovered<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    let inactive = ui.visuals().widgets.inactive;
    {
        let widgets = &mut ui.visuals_mut().widgets;
        widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        widgets.inactive.bg_stroke = Stroke::NONE;
    }
    let result = add_contents(ui);
    ui.visuals_mut().widgets.inactive = inactive;
    result
}

/// A flat, square-ish icon button with a tooltip. Shows a soft rounded highlight on hover so
/// it doesn't feel dead, while staying borderless at rest.
pub fn icon_button(ui: &mut Ui, icon: &str, tip: &str) -> Response {
    flat_until_hovered(ui, |ui| {
        ui.add(
            egui::Button::new(
                RichText::new(icon)
                    .size(17.0)
                    .color(super::icons::tint(icon)),
            )
            .frame(true),
        )
    })
    .on_hover_text(tip)
}

/// A flat icon button that can be shown as active (accent coloured).
pub fn icon_toggle(ui: &mut Ui, icon: RichText, active: bool, tip: &str) -> Response {
    let text = if active {
        icon.color(theme::star_color())
    } else {
        icon
    };
    flat_until_hovered(ui, |ui| {
        ui.add(egui::Button::new(text.size(17.0)).frame(true))
    })
    .on_hover_text(tip)
}

/// Round avatar: the photo when we have one, otherwise a coloured circle with an initial.
pub fn avatar(ui: &mut Ui, avatars: &Avatars, email: &str, name: &str, diameter: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(diameter), Sense::hover());
    let center = rect.center();
    let radius = diameter / 2.0;
    if let Some(texture) = avatars.get(email) {
        // A circular crop: draw the photo, then mask the corners with the panel colour is
        // fragile, so draw a rounded image instead.
        let image = egui::Image::new(texture)
            .fit_to_exact_size(Vec2::splat(diameter))
            .corner_radius(radius);
        image.paint_at(ui, rect);
    } else {
        ui.painter()
            .circle_filled(center, radius, theme::avatar_color(email));
        let initial = name
            .chars()
            .chain(email.chars())
            .find(|c| c.is_alphanumeric())
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "?".to_owned());
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            initial,
            egui::FontId::proportional(diameter * 0.46),
            Color32::WHITE,
        );
    }
    response
}

// ---- snooze dialog ----------------------------------------------------------------------------

pub struct SnoozeDialog {
    pub target: super::app::OverlayTarget,
    custom: bool,
    date: String,
    time: String,
    error: Option<&'static str>,
}

pub enum SnoozeResult {
    Open,
    Cancelled,
    Chosen(Timestamp),
}

impl SnoozeDialog {
    pub fn new(target: super::app::OverlayTarget) -> Self {
        let now = ZonedDateTime::now();
        let tomorrow = now.date().tomorrow().unwrap_or(now.date());
        Self {
            target,
            custom: false,
            date: format!(
                "{:04}-{:02}-{:02}",
                tomorrow.year(),
                tomorrow.month(),
                tomorrow.day()
            ),
            time: "08:00".to_owned(),
            error: None,
        }
    }

    pub fn show(&mut self, ctx: &Context) -> SnoozeResult {
        let mut result = SnoozeResult::Open;
        let mut open = true;
        egui::Window::new("Snooze until…")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_TOP, [0.0, 80.0])
            .open(&mut open)
            .show(ctx, |ui| {
                let now = ZonedDateTime::now();
                ui.set_min_width(240.0);
                for (label, at) in snooze::presets(&now) {
                    let text = format!("{label}    {}", snooze::describe_wake(&at, &now));
                    if ui
                        .add_sized([ui.available_width(), 28.0], egui::Button::new(text))
                        .clicked()
                    {
                        result = SnoozeResult::Chosen(at.timestamp());
                    }
                }
                ui.separator();
                if !self.custom {
                    if ui.button("Pick date & time…").clicked() {
                        self.custom = true;
                    }
                } else {
                    ui.horizontal(|ui| {
                        ui.label("Date");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.date)
                                .desired_width(96.0)
                                .hint_text("YYYY-MM-DD"),
                        );
                        ui.label("Time");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.time)
                                .desired_width(56.0)
                                .hint_text("HH:MM"),
                        );
                    });
                    if let Some(error) = self.error {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    if ui.button("Save").clicked() {
                        match parse_custom(&self.date, &self.time, &now) {
                            Ok(at) => result = SnoozeResult::Chosen(at.timestamp()),
                            Err(message) => self.error = Some(message),
                        }
                    }
                }
            });
        if !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return SnoozeResult::Cancelled;
        }
        result
    }
}

fn parse_custom(
    date: &str,
    time: &str,
    now: &ZonedDateTime,
) -> Result<ZonedDateTime, &'static str> {
    let mut d = date.trim().split('-');
    let (y, m, dd) = (
        d.next().and_then(|v| v.parse::<i32>().ok()),
        d.next().and_then(|v| v.parse::<u32>().ok()),
        d.next().and_then(|v| v.parse::<u32>().ok()),
    );
    let mut t = time.trim().split(':');
    let (h, min) = (
        t.next().and_then(|v| v.parse::<u32>().ok()),
        t.next().and_then(|v| v.parse::<u32>().ok()),
    );
    match (y, m, dd, h, min) {
        (Some(y), Some(m), Some(dd), Some(h), Some(min)) => {
            snooze::custom_time(y, m, dd, h, min, now)
        }
        _ => Err("Enter the date as YYYY-MM-DD and the time as HH:MM."),
    }
}

// ---- label dialog -----------------------------------------------------------------------------

pub struct LabelDialog {
    pub target: super::app::OverlayTarget,
    pub ids: Vec<ThreadId>,
    choices: Vec<(Label, CheckState, Option<bool>)>,
    new_name: String,
    error: Option<&'static str>,
}

pub enum LabelResult {
    Open,
    Cancelled,
    Apply(LabelEdit),
    Create(String),
}

impl LabelDialog {
    pub fn new(
        target: super::app::OverlayTarget,
        ids: Vec<ThreadId>,
        choices: Vec<(Label, CheckState)>,
    ) -> Self {
        Self {
            target,
            ids,
            choices: choices.into_iter().map(|(l, s)| (l, s, None)).collect(),
            new_name: String::new(),
            error: None,
        }
    }

    pub fn show(&mut self, ctx: &Context) -> LabelResult {
        let mut result = LabelResult::Open;
        let mut open = true;
        egui::Window::new("Label as…")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_TOP, [0.0, 80.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_min_width(260.0);
                if self.choices.is_empty() {
                    ui.weak("You have no labels yet. Create one below.");
                }
                egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .show(ui, |ui| {
                        for (label, state, wish) in &mut self.choices {
                            let mut checked = match wish {
                                Some(w) => *w,
                                None => matches!(state, CheckState::All),
                            };
                            let text = if wish.is_none() && matches!(state, CheckState::Some) {
                                format!("{}  (some)", label.name)
                            } else {
                                label.name.clone()
                            };
                            if ui.checkbox(&mut checked, text).changed() {
                                *wish = Some(checked);
                            }
                        }
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut self.new_name)
                            .hint_text("Create new label")
                            .desired_width(170.0),
                    );
                    if response.changed() {
                        self.error = None;
                    }
                    let submit =
                        response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.button("Create").clicked() || submit {
                        match validate_label_name(&self.new_name) {
                            Ok(name) => result = LabelResult::Create(name),
                            Err(message) => self.error = Some(message),
                        }
                    }
                });
                if let Some(error) = self.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                ui.add_space(4.0);
                if ui
                    .add(egui::Button::new("Apply").fill(theme::accent()))
                    .clicked()
                {
                    let picked: Vec<(LabelId, CheckState, Option<bool>)> = self
                        .choices
                        .iter()
                        .map(|(l, s, w)| (l.id.clone(), *s, *w))
                        .collect();
                    result = LabelResult::Apply(LabelEdit::from_choices(&picked));
                }
            });
        if !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return LabelResult::Cancelled;
        }
        result
    }
}

// ---- shortcuts help -----------------------------------------------------------------------------

pub fn shortcuts_help(ctx: &Context, open: &mut bool) {
    use crate::models::shortcuts::{Section, SHORTCUTS};
    egui::Window::new("Keyboard shortcuts")
        .open(open)
        .collapsible(false)
        .default_width(420.0)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .max_height(420.0)
                .show(ui, |ui| {
                    for section in Section::ALL {
                        ui.add_space(4.0);
                        ui.label(RichText::new(section.title()).strong());
                        egui::Grid::new(("shortcuts", section.title()))
                            .num_columns(2)
                            .show(ui, |ui| {
                                for shortcut in SHORTCUTS.iter().filter(|s| s.section == section) {
                                    ui.label(RichText::new(shortcut.display_keys()).monospace());
                                    ui.label(shortcut.description);
                                    ui.end_row();
                                }
                            });
                    }
                });
        });
}
