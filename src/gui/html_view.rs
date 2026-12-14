//! Draws a [`Doc`] (see `mail::html::doc`) with egui. HTML mail is always shown on a "paper"
//! surface, as most mail clients do, because messages carry their own colours and are designed
//! for a light background; plain-text messages follow the app theme instead.

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Color32, CursorIcon, FontFamily, FontId, Frame, Label, Layout, Margin, Pos2, Rect,
    Sense, Stroke, Ui, Vec2, WidgetText,
};

use crate::mail::html::doc::{
    Align as DocAlign, Block, BoxBlock, Doc, ImageBlock, ImageSrc, ListItem, Pad, Run, Table,
    TableWidth, TextBlock,
};

use super::images::{ImageCache, Loaded};
use super::theme;

pub const PAPER: Color32 = Color32::WHITE;
pub const PAPER_TEXT: Color32 = Color32::from_rgb(0x20, 0x21, 0x24);
const BODY_SIZE: f32 = 14.0;
const LINK_COLOR: Color32 = Color32::from_rgb(0x0b, 0x57, 0xd0);
/// A fixed-width table at least this wide is an email's outer container ("width=640"), and an
/// image at least this wide is a banner. Both fill the reading pane, as the message does on a
/// phone, instead of sitting in a narrow column with the page colour showing beside it.
const CONTAINER_MIN_WIDTH: f32 = 480.0;
/// Banners are never enlarged more than this, so a small photo is not blown up absurdly.
const MAX_BANNER_STRETCH: f32 = 3.0;

pub struct View<'a> {
    pub images: &'a mut ImageCache,
    pub message_id: &'a str,
    pub text_color: Color32,
    /// Set when a link is clicked.
    pub clicked: Option<String>,
}

/// Draws the whole document on a paper surface; returns a clicked link, if any.
pub fn show(ui: &mut Ui, doc: &Doc, images: &mut ImageCache, message_id: &str) -> Option<String> {
    let mut view = View {
        images,
        message_id,
        text_color: PAPER_TEXT,
        clicked: None,
    };
    let width = ui.available_width();
    Frame::new()
        .fill(PAPER)
        .corner_radius(6.0)
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(width - 20.0);
            // Keep egui's themed widget colours from leaking onto the paper.
            ui.visuals_mut().override_text_color = Some(PAPER_TEXT);
            blocks(ui, &doc.blocks, &mut view);
        });
    view.clicked
}

fn margin(pad: Pad) -> Margin {
    Margin {
        left: pad.left.min(120.0) as i8,
        right: pad.right.min(120.0) as i8,
        top: pad.top.min(120.0) as i8,
        bottom: pad.bottom.min(120.0) as i8,
    }
}

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn blocks(ui: &mut Ui, list: &[Block], view: &mut View<'_>) {
    ui.spacing_mut().item_spacing.y = 4.0;
    for block in list {
        match block {
            Block::Text(text) => text_block(ui, text, view),
            Block::Image(image) => image_block(ui, image, view),
            Block::Rule => {
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);
            }
            Block::Button { label, href } => {
                let button =
                    egui::Button::new(egui::RichText::new(label.as_str()).color(Color32::WHITE))
                        .fill(theme::accent())
                        .corner_radius(16.0);
                if ui.add(button).on_hover_text(href.as_str()).clicked() {
                    view.clicked = Some(href.clone());
                }
            }
            Block::Box(body) => box_block(ui, body, view),
            Block::List(items) => list_block(ui, items, view),
            Block::Table(table) => table_block(ui, table, view),
        }
    }
}

fn box_block(ui: &mut Ui, body: &BoxBlock, view: &mut View<'_>) {
    if body.children.is_empty() {
        return;
    }
    let outer = body.margin;
    let inner = body.padding;
    let width = ui.available_width();
    let content_width = (width - outer.left - outer.right - inner.left - inner.right).max(20.0);
    let mut frame = Frame::new()
        .inner_margin(margin(inner))
        .outer_margin(margin(outer));
    if let Some(bg) = body.background {
        frame = frame.fill(rgb(bg));
    }
    let response = frame.show(ui, |ui| {
        ui.set_width(content_width);
        blocks(ui, &body.children, view);
    });
    if body.quote {
        let rect = response.response.rect;
        let x = rect.left() + inner.left.min(120.0) * 0.4;
        ui.painter().line_segment(
            [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
            Stroke::new(2.5, Color32::from_gray(0xb0)),
        );
    }
}

fn list_block(ui: &mut Ui, items: &[ListItem], view: &mut View<'_>) {
    for item in items {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add_sized(
                [24.0, 16.0],
                Label::new(egui::RichText::new(item.marker.as_str()).color(view.text_color)),
            );
            let width = (ui.available_width() - 2.0).max(20.0);
            ui.vertical(|ui| {
                ui.set_width(width);
                box_block(ui, &item.body, view);
            });
        });
    }
}

/// Rough width a block would like, used only to share a table's spare width between its
/// auto-sized columns (text is guessed from its length; it can always wrap).
fn preferred_block(block: &Block) -> f32 {
    match block {
        Block::Text(text) => {
            let chars: usize = text.runs.iter().map(|run| run.text.chars().count()).sum();
            (chars as f32 * 7.0).min(640.0)
        }
        Block::Image(image) => image.width.unwrap_or(120.0),
        Block::Rule => 0.0,
        Block::Button { label, .. } => label.chars().count() as f32 * 8.0 + 32.0,
        Block::Box(body) => preferred_box(body),
        Block::List(items) => items
            .iter()
            .map(|item| 24.0 + preferred_box(&item.body))
            .fold(0.0, f32::max),
        Block::Table(table) => match table.width {
            TableWidth::Fixed(px) => px,
            _ => column_wants(table, table.columns.max(1)).iter().sum(),
        },
    }
}

/// An empty box wants nothing, so an empty spacer column does not take half of the table.
fn preferred_box(body: &BoxBlock) -> f32 {
    if body.children.is_empty() {
        return 0.0;
    }
    let padding = body.padding.left + body.padding.right + body.margin.left + body.margin.right;
    body.children
        .iter()
        .map(preferred_block)
        .fold(0.0, f32::max)
        + padding
}

/// What each column would like, from the cells that sit in exactly that column.
fn column_wants(table: &Table, columns: usize) -> Vec<f32> {
    let mut wants = vec![0.0_f32; columns];
    for row in &table.rows {
        for cell in &row.cells {
            if cell.colspan == 1 && cell.column < columns {
                let want = preferred_box(&cell.body);
                if want > wants[cell.column] {
                    wants[cell.column] = want;
                }
            }
        }
    }
    wants
}

fn table_block(ui: &mut Ui, table: &Table, view: &mut View<'_>) {
    if table.rows.is_empty() {
        return;
    }
    let outer = table.frame.margin;
    let avail = (ui.available_width() - outer.left - outer.right).max(40.0);
    let total = match table.width {
        TableWidth::Fixed(px) if px >= CONTAINER_MIN_WIDTH => avail,
        TableWidth::Fixed(px) => px.min(avail),
        TableWidth::Percent(p) => avail * p / 100.0,
        TableWidth::Auto => avail,
    }
    .max(40.0);
    let columns = table.columns.max(1);

    // Column widths: explicit cell widths first, the rest shared by what the columns hold.
    let mut widths: Vec<Option<f32>> = vec![None; columns];
    for row in &table.rows {
        for cell in &row.cells {
            if cell.colspan == 1 && cell.column < columns {
                let w = match cell.width {
                    TableWidth::Fixed(px) => Some(px),
                    TableWidth::Percent(p) => Some(total * p / 100.0),
                    TableWidth::Auto => None,
                };
                if let Some(w) = w {
                    let slot = &mut widths[cell.column];
                    *slot = Some(slot.map_or(w, |old| old.max(w)));
                }
            }
        }
    }
    let fixed_sum: f32 = widths.iter().flatten().sum();
    let free_cols = widths.iter().filter(|w| w.is_none()).count();
    let mut scale = if fixed_sum > total && fixed_sum > 0.0 {
        total / fixed_sum
    } else {
        1.0
    };
    // Every column has a width of its own and the table was given one: as in a browser, the
    // columns grow to fill it rather than leaving the rest of the table empty.
    if free_cols == 0 && fixed_sum > 0.0 && !matches!(table.width, TableWidth::Auto) {
        scale = total / fixed_sum;
    }
    let wants = column_wants(table, columns);
    let spare = (total - fixed_sum * scale).max(0.0);
    let weight_sum: f32 = (0..columns)
        .filter(|c| widths[*c].is_none())
        .map(|c| wants[c].max(1.0))
        .sum();
    let col_w: Vec<f32> = (0..columns)
        .map(|c| match widths[c] {
            Some(w) => w * scale,
            None => {
                let share = if weight_sum > 0.0 {
                    spare * wants[c].max(1.0) / weight_sum
                } else {
                    0.0
                };
                // A column with content keeps room to show it; an empty one may shrink away.
                if wants[c] > 0.0 {
                    share.max(24.0)
                } else {
                    share
                }
            }
        })
        .collect();

    // A table narrower than its surroundings is placed by its own `align`; it used to be
    // pinned to the left whatever it said.
    let offset = match table.align {
        DocAlign::Center => ((avail - total) / 2.0).max(0.0),
        DocAlign::Right => (avail - total).max(0.0),
        DocAlign::Left => 0.0,
    };

    let mut draw = |ui: &mut Ui| {
        let mut frame = Frame::new()
            .inner_margin(margin(table.frame.padding))
            .outer_margin(margin(outer));
        if let Some(bg) = table.frame.background {
            frame = frame.fill(rgb(bg));
        }
        frame.show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let mut occupied_until = vec![0usize; columns];
            for (row_index, row) in table.rows.iter().enumerate() {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    let mut column = 0usize;
                    while column < columns {
                        let starting = row.cells.iter().find(|c| c.column == column);
                        if let Some(cell) = starting {
                            let span_end = (column + cell.colspan).min(columns);
                            let width: f32 = col_w[column..span_end].iter().sum();
                            for slot in &mut occupied_until[column..span_end] {
                                *slot = row_index + cell.rowspan;
                            }
                            ui.allocate_ui_with_layout(
                                Vec2::new(width, 0.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.set_width(width);
                                    let mut body = cell.body.clone();
                                    if body.background.is_none() {
                                        body.background = row.background;
                                    }
                                    box_block(ui, &body, view);
                                },
                            );
                            column = span_end;
                        } else {
                            // Covered by a rowspan above, or simply empty.
                            ui.add_space(col_w[column]);
                            column += 1;
                        }
                    }
                });
            }
        });
    };
    if offset > 0.5 {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(offset);
            ui.vertical(|ui| draw(ui));
        });
    } else {
        draw(ui);
    }
}

fn image_block(ui: &mut Ui, image: &ImageBlock, view: &mut View<'_>) {
    let ctx = ui.ctx().clone();
    let state = match &image.src {
        ImageSrc::Inline { key, data } => Some(view.images.inline(&ctx, key, data)),
        ImageSrc::Remote { url } => view.images.remote(&ctx, url, view.message_id),
    };
    let alt = if image.alt.trim().is_empty() {
        String::new()
    } else {
        format!(": {}", image.alt)
    };
    let placeholder = |ui: &mut Ui, text: String| {
        ui.label(
            egui::RichText::new(text)
                .small()
                .italics()
                .color(Color32::from_gray(0x70)),
        );
    };
    match state {
        None => placeholder(ui, format!("Remote image blocked for privacy{alt}")),
        Some(Loaded::Loading) => placeholder(ui, format!("Loading image{alt}")),
        Some(Loaded::Failed) => placeholder(ui, format!("Image could not be loaded{alt}")),
        Some(Loaded::Ready(texture)) => {
            let natural = texture.resolution_vec2();
            let mut size = match (image.width, image.height) {
                (Some(w), Some(h)) => Vec2::new(w, h),
                (Some(w), None) => Vec2::new(w, w * natural.y / natural.x.max(1.0)),
                (None, Some(h)) => Vec2::new(h * natural.x / natural.y.max(1.0), h),
                (None, None) => natural,
            };
            let max_w = ui.available_width().max(20.0);
            if size.x > max_w {
                size *= max_w / size.x;
            } else if size.x >= CONTAINER_MIN_WIDTH && size.x < max_w {
                // A banner narrower than its container would leave the container's colour
                // showing beside it; stretch it across, keeping its proportions.
                size *= (max_w / size.x).min(MAX_BANNER_STRETCH);
            }
            let sense = if image.link.is_some() {
                Sense::click()
            } else {
                Sense::hover()
            };
            let place = |ui: &mut Ui| {
                let (rect, response) = ui.allocate_exact_size(size, sense);
                if ui.is_rect_visible(rect) {
                    ui.painter().image(
                        texture.id(),
                        rect,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                response
            };
            let response = if image.center {
                ui.with_layout(Layout::top_down(Align::Center), place).inner
            } else {
                place(ui)
            };
            if let Some(link) = &image.link {
                if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    view.clicked = Some(link.clone());
                }
            }
        }
    }
}

fn text_block(ui: &mut Ui, text: &TextBlock, view: &mut View<'_>) {
    let mut job = LayoutJob::default();
    let mut ranges: Vec<(usize, usize, &str)> = Vec::new();
    let mut chars = 0usize;
    for run in &text.runs {
        let len = run.text.chars().count();
        if let Some(link) = &run.link {
            ranges.push((chars, chars + len, link.as_str()));
        }
        chars += len;
        job.append(&run.text, 0.0, format_of(run, view.text_color));
    }
    if job.is_empty() {
        return;
    }
    job.wrap.max_width = ui.available_width();

    let align = match text.align {
        DocAlign::Left => None,
        DocAlign::Center => Some(Align::Center),
        DocAlign::Right => Some(Align::Max),
    };
    let mut add = |ui: &mut Ui| {
        let mut label = Label::new(WidgetText::from(job.clone()))
            .selectable(true)
            .sense(Sense::click());
        if let Some(a) = align {
            label = label.halign(a);
        }
        let (pos, galley, response) = label.layout_in_ui(ui);
        let hit = response
            .hover_pos()
            .map(|p| galley.cursor_from_pos(p - pos).index.0)
            .and_then(|index| {
                ranges
                    .iter()
                    .find(|(start, end, _)| index >= *start && index < *end)
                    .map(|(_, _, link)| (*link).to_owned())
            });
        if ui.is_rect_visible(response.rect) {
            egui::text_selection::LabelSelectionState::label_text_selection(
                ui,
                &response,
                pos,
                galley,
                view.text_color,
                Stroke::NONE,
            );
        }
        if let Some(link) = hit {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            response.clone().on_hover_text(link.as_str());
            if response.clicked() {
                view.clicked = Some(link);
            }
        }
    };
    if align.is_some() {
        ui.with_layout(Layout::top_down(Align::Center), add);
    } else {
        add(ui);
    }
}

fn format_of(run: &Run, default_color: Color32) -> TextFormat {
    let size = (BODY_SIZE * run.scale).clamp(8.0, 40.0);
    let family = if run.mono {
        FontFamily::Monospace
    } else if run.bold {
        theme::bold_family()
    } else {
        FontFamily::Proportional
    };
    let color = if run.link.is_some() {
        LINK_COLOR
    } else {
        run.color.map(rgb).unwrap_or(default_color)
    };
    let underline = if run.link.is_some() || run.underline {
        Stroke::new(1.0, color)
    } else {
        Stroke::NONE
    };
    TextFormat {
        font_id: FontId::new(size, family),
        color,
        background: run.background.map(rgb).unwrap_or(Color32::TRANSPARENT),
        italics: run.italic,
        underline,
        strikethrough: if run.strike {
            Stroke::new(1.0, color)
        } else {
            Stroke::NONE
        },
        ..Default::default()
    }
}
