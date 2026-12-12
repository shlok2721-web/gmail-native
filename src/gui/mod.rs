//! The egui user interface: one window, immediate-mode, no toolkit libraries to install.

pub mod app;
pub mod compose;
pub mod conversation;
pub mod header;
pub mod html_view;
pub mod icons;
pub mod images;
pub mod inbox;
pub mod msg;
#[cfg(feature = "blitz")]
pub mod rich_view;
pub mod settings;
pub mod sidebar;
pub mod signin;
pub mod theme;
pub mod widgets;

use eframe::egui;

use crate::config::Config;

struct App {
    window: app::Window,
    closing_to_background: bool,
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.window.frame(ui);
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Closing the window: hand over to the headless notifier when background mode is on.
        if ctx.input(|i| i.viewport().close_requested()) && !self.closing_to_background {
            if self.window.wants_background() {
                self.closing_to_background = true;
                crate::ipc::spawn_daemon();
            }
        }
    }
}

/// A small generated window icon (a red rounded square with an envelope).
fn window_icon() -> egui::IconData {
    const N: usize = 64;
    let mut rgba = vec![0u8; N * N * 4];
    let put = |rgba: &mut Vec<u8>, x: usize, y: usize, c: [u8; 4]| {
        let i = (y * N + x) * 4;
        rgba[i..i + 4].copy_from_slice(&c);
    };
    for y in 0..N {
        for x in 0..N {
            // Rounded square.
            let (dx, dy) = (
                (x as f32 - 31.5).abs() - 24.0,
                (y as f32 - 31.5).abs() - 24.0,
            );
            let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() - 8.0;
            if outside <= 0.0 {
                put(&mut rgba, x, y, [0xc5, 0x22, 0x1f, 0xff]);
            }
        }
    }
    // Envelope: white body with a flap line.
    for y in 20..44 {
        for x in 14..50 {
            put(&mut rgba, x, y, [255, 255, 255, 255]);
        }
    }
    for x in 14..50usize {
        let t = (x as f32 - 14.0) / 36.0;
        let y = 20.0 + 12.0 * (1.0 - (2.0 * t - 1.0).abs());
        for dy in 0..3 {
            put(
                &mut rgba,
                x,
                (y as usize + dy).min(N - 1),
                [0xc5, 0x22, 0x1f, 0xff],
            );
        }
    }
    egui::IconData {
        rgba,
        width: N as u32,
        height: N as u32,
    }
}

pub fn run() {
    crate::init_logging();
    // Start the async runtime before the window so the first requests have somewhere to run.
    let _ = crate::platform::runtime();
    let config = Config::load();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(crate::APP_NAME)
            .with_app_id(crate::APP_ID)
            .with_inner_size([1180.0, 780.0])
            .with_min_inner_size([420.0, 420.0])
            .with_icon(std::sync::Arc::new(window_icon())),
        ..Default::default()
    };
    let result = eframe::run_native(
        crate::APP_NAME,
        options,
        Box::new(move |cc| {
            theme::install(&cc.egui_ctx);
            #[allow(unused_mut)]
            let mut window = app::Window::new(&cc.egui_ctx, config);
            #[cfg(feature = "demo")]
            window.load_demo();
            Ok(Box::new(App {
                window,
                closing_to_background: false,
            }))
        }),
    );
    if let Err(error) = result {
        eprintln!("could not start the window: {error}");
    }
}
