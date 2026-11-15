//! The status bar: Stop, Eject, the engine state and the GPU, memory and RAM readings, the same in
//! every workspace. A missing reading shows "n/a", never a guess.

use crate::app::AppState;

/// ComfyUI as the status bar reports it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Engine {
    /// Nothing answers at the configured address.
    #[default]
    Off,
    Starting,
    Ready,
    /// Running one of our jobs.
    Busy,
    /// Running another app's job (Local Image shares the server).
    BusyElsewhere,
    /// It answered before and has stopped answering.
    Unreachable,
}

#[derive(Default)]
pub struct Status {
    engine: Engine,
}

impl Status {
    pub fn engine(&self) -> Engine {
        self.engine
    }
}

/// Draws the bar's left and middle (the shell adds the zoom controls on the right).
pub fn bar(_ui: &mut egui::Ui, _state: &mut AppState) {}
