//! Cutout: the subject on a transparent or new background, Fast (InSPyReNet) or Better (BiRefNet lite) on the CPU.

use crate::app::{AppState, Running};
use crate::jobs::Job;
use crate::tools::ToolKind;

#[derive(Default)]
pub struct Cutout;

impl Job for Cutout {
    fn tools(&self) -> &'static [ToolKind] {
        &[]
    }

    fn options_bar(&mut self, _ui: &mut egui::Ui, _state: &mut AppState) {}

    fn inspector(&mut self, _ui: &mut egui::Ui, _state: &mut AppState) {}

    fn run(&mut self, _ctx: &egui::Context, _state: &mut AppState) -> anyhow::Result<Running> {
        anyhow::bail!("Cutout is not built yet")
    }
}
