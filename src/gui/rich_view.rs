//! egui side of the optional Blitz "rich view" (feature `blitz`): a per-message toggle, a
//! background worker that asks `rich_render` for a picture, and the picture drawn as textures.
//!
//! A tall picture is cut into bands no taller than the GPU's maximum texture size.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use egui::{ColorImage, TextureHandle, TextureOptions, Ui, Vec2};

use crate::rich_render::Raster;

struct Shown {
    bands: Vec<TextureHandle>,
    /// Size of the whole picture in pixels.
    pixels: Vec2,
}

#[derive(Default)]
struct Entry {
    shown: Option<Shown>,
    /// Width (pixels) of the last request that was started.
    requested: Option<u32>,
    in_flight: bool,
    error: Option<String>,
}

type Finished = Arc<Mutex<HashMap<String, Result<Raster, String>>>>;

/// Messages currently in rich view, with their pictures.
#[derive(Default)]
pub struct RichViews {
    entries: HashMap<String, Entry>,
    finished: Finished,
}

impl RichViews {
    /// Drops every picture (conversation closed or account changed).
    pub fn forget_all(&mut self) {
        self.entries.clear();
        if let Ok(mut done) = self.finished.lock() {
            done.clear();
        }
    }

    /// Draws the toggle for `message_id` and, when rich view is on and has something to show,
    /// the picture. Returns `true` when the rich view is taking the place of the standard one
    /// (so the caller must not draw it); `false` means "draw the standard view".
    pub fn show(&mut self, ui: &mut Ui, message_id: &str, html: &str) -> bool {
        let on = self.entries.contains_key(message_id);
        let mut toggle = false;
        ui.horizontal(|ui| {
            let label = if on { "Standard view" } else { "Rich view" };
            let hint = if on {
                "Back to the standard view, where links are clickable"
            } else {
                "Render this message with the Blitz engine in an isolated helper process. \
                 Images are not shown and links are not clickable in this view."
            };
            toggle = ui.small_button(label).on_hover_text(hint).clicked();
            if on {
                ui.label(
                    egui::RichText::new("Links are not clickable in rich view.")
                        .small()
                        .weak(),
                );
            }
        });
        if toggle {
            if on {
                self.entries.remove(message_id);
                return false;
            }
            self.entries.insert(message_id.to_owned(), Entry::default());
        }
        if !self.entries.contains_key(message_id) {
            return false;
        }

        let ctx = ui.ctx().clone();
        let ppp = ctx.pixels_per_point();
        let max_side = ctx.input(|i| i.max_texture_side).clamp(512, 8192) as u32;
        let width_pts = ui.available_width().max(100.0);
        // Round to 32 px so a resize drag does not start a render per frame.
        let want = ((((width_pts * ppp) as u32) + 16) / 32 * 32)
            .clamp(256, 4096)
            .min(max_side);

        // 1. Collect a finished render, if any.
        let finished = self
            .finished
            .lock()
            .ok()
            .and_then(|mut done| done.remove(message_id));
        let Some(entry) = self.entries.get_mut(message_id) else {
            return false;
        };
        if let Some(result) = finished {
            entry.in_flight = false;
            match result {
                Ok(raster) => {
                    entry.shown = Some(upload(&ctx, message_id, &raster, max_side));
                    entry.error = None;
                }
                Err(error) => entry.error = Some(error),
            }
        }

        // 2. Start a render when none is running and the width changed (or on first use).
        if !entry.in_flight && entry.requested != Some(want) && entry.error.is_none() {
            entry.requested = Some(want);
            entry.in_flight = true;
            let finished = Arc::clone(&self.finished);
            let id = message_id.to_owned();
            let html = html.to_owned();
            let repaint = ctx.clone();
            let started = std::thread::Builder::new()
                .name("gmail-native-rich".into())
                .spawn(move || {
                    let result = crate::rich_render::render(&html, want, ppp);
                    if let Ok(mut done) = finished.lock() {
                        done.insert(id, result);
                    }
                    repaint.request_repaint();
                });
            if started.is_err() {
                entry.in_flight = false;
                entry.error = Some("could not start the renderer".to_owned());
            }
        }

        // 3. Draw.
        if let Some(error) = &entry.error {
            if entry.shown.is_none() {
                ui.label(
                    egui::RichText::new(format!("Rich view unavailable: {error}"))
                        .small()
                        .weak(),
                );
                return false;
            }
        }
        match &entry.shown {
            Some(shown) => {
                let scale = width_pts / shown.pixels.x.max(1.0);
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for band in &shown.bands {
                        let size = band.resolution_vec2() * scale;
                        ui.image((band.id(), size));
                    }
                });
                if entry.in_flight {
                    ctx.request_repaint_after(Duration::from_millis(100));
                }
            }
            None => {
                ui.spinner();
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        true
    }
}

fn upload(ctx: &egui::Context, message_id: &str, raster: &Raster, max_side: u32) -> Shown {
    let width = raster.width as usize;
    let band_rows = max_side.max(1) as usize;
    let mut bands = Vec::new();
    let mut top = 0usize;
    let total = raster.height as usize;
    while top < total {
        let rows = band_rows.min(total - top);
        let slice = &raster.rgba[top * width * 4..(top + rows) * width * 4];
        let image = ColorImage::from_rgba_premultiplied([width, rows], slice);
        bands.push(ctx.load_texture(
            format!("rich:{message_id}:{top}"),
            image,
            TextureOptions::LINEAR,
        ));
        top += rows;
    }
    Shown {
        bands,
        pixels: Vec2::new(raster.width as f32, raster.height as f32),
    }
}
