//! The channel that carries results from background tasks (and from the widgets) back to the
//! window logic. Every sender also wakes the UI thread so a message is handled at once.

use std::sync::mpsc::{channel, Receiver, Sender};

use super::app::WindowInput;

/// A cloneable handle for posting [`WindowInput`]s from anywhere, any thread.
#[derive(Clone)]
pub struct Tx {
    sender: Sender<WindowInput>,
    ctx: egui::Context,
}

impl Tx {
    pub fn new(ctx: egui::Context) -> (Self, Receiver<WindowInput>) {
        let (sender, receiver) = channel();
        (Self { sender, ctx }, receiver)
    }

    /// Posts a message and wakes the UI.
    pub fn emit(&self, message: WindowInput) {
        let _ = self.sender.send(message);
        self.ctx.request_repaint();
    }

    /// Alias kept for call sites that read like the original component API.
    pub fn input(&self, message: WindowInput) {
        self.emit(message);
    }

    pub fn input_sender(&self) -> &Tx {
        self
    }

    pub fn ctx(&self) -> &egui::Context {
        &self.ctx
    }
}
