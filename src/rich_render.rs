//! Optional "rich view" for HTML mail, powered by [Blitz](https://github.com/DioxusLabs/blitz)
//! (Stylo CSS engine, Taffy layout, Parley text) and rasterised by the Vello CPU renderer.
//! Compiled only with `--features blitz`.
//!
//! # Why a child process
//!
//! Blitz is young software and a CSS engine is a big attack surface, while this application is
//! built with `panic = "abort"`. So the engine never runs inside the mail client:
//!
//! * the window sanitizes the message with [`sanitize_for_rich_view`] (no scripts, no forms, no
//!   `<img>`, no `url(...)`, no external stylesheets) and pipes that HTML to a short-lived
//!   copy of this same executable started as `gmail-native --render-html <width> <scale>`;
//! * the child has no account, no keyring and no database access: it reads HTML from stdin,
//!   lays it out, draws it and writes raw pixels to stdout. Blitz is given no network provider,
//!   so it cannot fetch anything even if markup asked it to;
//! * the parent enforces hard limits (input size, output size, 15 s wall-clock) and kills the
//!   child on a timeout. A crash, hang or memory blow-up in the engine costs one message's rich
//!   view, never the application.
//!
//! The output is a picture, so links in it are not clickable; the window offers a one-click
//! switch back to the standard view, which is the default.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::mail::html::sanitize::sanitize_for_rich_view;
use crate::models::body::MAX_HTML_BYTES;

/// Command-line flag that makes the executable act as the rendering child.
pub const RENDER_FLAG: &str = "--render-html";

const MIN_WIDTH: u32 = 200;
const MAX_WIDTH: u32 = 4096;
const MAX_HEIGHT: u32 = 12_000;
/// Upper bound on width x height, so the pixel buffer stays below ~160 MB.
const MAX_PIXELS: u64 = 40_000_000;
const TIMEOUT: Duration = Duration::from_secs(15);

/// A finished picture: tightly packed RGBA8, already opaque (composited on white).
pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

// ---- parent side ----------------------------------------------------------------------------

/// Renders `html` (any HTML; it is sanitized here) `width` physical pixels wide at `scale`
/// device pixels per CSS pixel. Blocks for up to [`TIMEOUT`]; call it from a worker thread.
pub fn render(html: &str, width: u32, scale: f32) -> Result<Raster, String> {
    let safe = sanitize_for_rich_view(html);
    if safe.is_empty() {
        return Err("nothing to show".to_owned());
    }
    let width = width.clamp(MIN_WIDTH, MAX_WIDTH);
    let exe = std::env::current_exe().map_err(|e| format!("cannot locate the executable: {e}"))?;
    let mut child = Command::new(exe)
        .arg(RENDER_FLAG)
        .arg(width.to_string())
        .arg(format!("{scale:.3}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start the renderer: {e}"))?;

    let (Some(mut stdin), Some(mut stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("renderer pipes unavailable".to_owned());
    };

    // Feed and drain on their own threads so neither pipe can fill up and stall the child.
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(safe.as_bytes());
        // `stdin` is dropped here, which closes the pipe and lets the child start.
    });
    let limit = MAX_PIXELS * 4 + 8;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = (&mut stdout).take(limit + 1).read_to_end(&mut out);
        out
    });

    let deadline = Instant::now() + TIMEOUT;
    let success = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = writer.join();
                let _ = reader.join();
                return Err("the renderer took too long and was stopped".to_owned());
            }
        }
    };
    let _ = writer.join();
    let bytes = reader
        .join()
        .map_err(|_| "renderer output lost".to_owned())?;
    if !success {
        return Err("the renderer stopped unexpectedly".to_owned());
    }
    parse_output(&bytes)
}

fn parse_output(bytes: &[u8]) -> Result<Raster, String> {
    let header = bytes.get(..8).ok_or("renderer returned nothing")?;
    let width = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let height = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    let pixels = u64::from(width) * u64::from(height);
    if width == 0
        || height == 0
        || width > MAX_WIDTH
        || height > MAX_HEIGHT
        || pixels > MAX_PIXELS
        || (bytes.len() as u64) != 8 + pixels * 4
    {
        return Err("renderer returned an invalid picture".to_owned());
    }
    Ok(Raster {
        width,
        height,
        rgba: bytes[8..].to_vec(),
    })
}

// ---- child side -----------------------------------------------------------------------------

/// Entry point of `gmail-native --render-html <width> <scale>`. Returns the process exit code.
pub fn run_child() -> i32 {
    let mut args = std::env::args().skip_while(|a| a != RENDER_FLAG).skip(1);
    let width = args
        .next()
        .and_then(|a| a.parse::<u32>().ok())
        .unwrap_or(800)
        .clamp(MIN_WIDTH, MAX_WIDTH);
    let scale = args
        .next()
        .and_then(|a| a.parse::<f32>().ok())
        .filter(|s| s.is_finite())
        .unwrap_or(1.0)
        .clamp(0.5, 4.0);

    let mut html = String::new();
    let max_input = (MAX_HTML_BYTES as u64) * 2;
    let read = std::io::stdin()
        .take(max_input + 1)
        .read_to_string(&mut html);
    if read.is_err() || (html.len() as u64) > max_input {
        return 2;
    }

    let Some(raster) = rasterize(&html, width, scale) else {
        return 3;
    };
    let mut out = std::io::stdout().lock();
    let written = out
        .write_all(&raster.width.to_le_bytes())
        .and_then(|()| out.write_all(&raster.height.to_le_bytes()))
        .and_then(|()| out.write_all(&raster.rgba))
        .and_then(|()| out.flush());
    if written.is_ok() {
        0
    } else {
        4
    }
}

/// Lays `html` out at `width` physical pixels and draws it.
fn rasterize(html: &str, width: u32, scale: f32) -> Option<Raster> {
    use anyrender::ImageRenderer;
    use anyrender_vello_cpu::VelloCpuImageRenderer;
    use blitz_dom::DocumentConfig;
    use blitz_html::HtmlDocument;
    use blitz_traits::shell::{ColorScheme, Viewport};

    // Our own wrapper (not mail content): paper look, no margins, long words and wide tables
    // are kept inside the column.
    let page = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><style>\
         html,body{{margin:0;padding:0;background:#ffffff;color:#202124;}}\
         body{{font-family:sans-serif;font-size:14px;line-height:1.45;overflow-wrap:anywhere;}}\
         table{{max-width:100%;}}\
         </style></head><body>{html}</body></html>"
    );

    // No `net_provider` is set: the document cannot load any resource.
    let config = DocumentConfig {
        viewport: Some(Viewport::new(width, 1024, scale, ColorScheme::Light)),
        ..Default::default()
    };
    let mut doc = HtmlDocument::from_html(&page, config);
    doc.resolve_at_time_origin();

    let css_height = doc.root_element().final_layout().size.height;
    if !css_height.is_finite() || css_height <= 0.0 {
        return None;
    }
    let mut height = ((css_height * scale).ceil() as u32).clamp(1, MAX_HEIGHT);
    let max_rows = (MAX_PIXELS / u64::from(width)).max(1) as u32;
    height = height.min(max_rows);

    let mut renderer = VelloCpuImageRenderer::new(width, height);
    let mut rgba: Vec<u8> = Vec::new();
    renderer.render_to_vec(
        |scene| {
            blitz_paint::paint_scene(scene, &mut doc, f64::from(scale), width, height, 0, 0);
        },
        &mut rgba,
    );
    if rgba.len() as u64 != u64::from(width) * u64::from(height) * 4 {
        return None;
    }
    over_white(&mut rgba);
    Some(Raster {
        width,
        height,
        rgba,
    })
}

/// Composites premultiplied RGBA onto white, leaving opaque pixels.
fn over_white(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let missing = 255 - px[3];
        px[0] = px[0].saturating_add(missing);
        px[1] = px[1].saturating_add(missing);
        px[2] = px[2].saturating_add(missing);
        px[3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transparent_pixels_become_white_and_opaque_ones_are_kept() {
        let mut px = [0, 0, 0, 0, 10, 20, 30, 255];
        over_white(&mut px);
        assert_eq!(px, [255, 255, 255, 255, 10, 20, 30, 255]);
    }

    #[test]
    fn rejects_malformed_renderer_output() {
        assert!(parse_output(&[]).is_err());
        let mut short = Vec::new();
        short.extend_from_slice(&2u32.to_le_bytes());
        short.extend_from_slice(&2u32.to_le_bytes());
        short.extend_from_slice(&[0; 15]); // needs 16
        assert!(parse_output(&short).is_err());
        short.push(0);
        let ok = parse_output(&short).expect("2x2 picture");
        assert_eq!((ok.width, ok.height, ok.rgba.len()), (2, 2, 16));
        let mut huge = Vec::new();
        huge.extend_from_slice(&u32::MAX.to_le_bytes());
        huge.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_output(&huge).is_err());
    }

    /// Smoke test of the real engine; runs only with `--features blitz` in CI.
    #[test]
    fn blitz_lays_out_and_paints_a_small_document() {
        let raster = rasterize("<h1>Hello</h1><p>World</p>", 400, 1.0).expect("raster");
        assert_eq!(raster.width, 400);
        assert!(raster.height > 10);
        assert!(raster.rgba.chunks_exact(4).all(|px| px[3] == 255));
        // Something other than pure white was drawn (the text).
        assert!(raster.rgba.chunks_exact(4).any(|px| px[0] < 200));
    }
}
