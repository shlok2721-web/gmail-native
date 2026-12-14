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
pub mod palette;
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
        if ctx.input(|i| i.viewport().close_requested())
            && !self.closing_to_background
            && self.window.wants_background()
        {
            self.closing_to_background = true;
            crate::ipc::spawn_daemon();
        }
    }
}

/// The window icon: the same generated red envelope the application entry uses.
fn window_icon() -> egui::IconData {
    const N: u32 = 128;
    egui::IconData {
        rgba: crate::integration::icon_rgba(N),
        width: N,
        height: N,
    }
}

pub fn run() {
    crate::init_logging();
    // Give the app its own menu entry and icon on this desktop (see `integration`).
    crate::integration::ensure_registered();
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
