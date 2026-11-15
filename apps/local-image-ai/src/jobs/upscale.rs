//! Upscale: Faithful, Rescue or Generative enlargement into a new document.

use crate::app::{AppState, Running};
use crate::jobs::Job;
use crate::tools::ToolKind;

#[derive(Default)]
pub struct Upscale;

impl Job for Upscale {
    fn tools(&self) -> &'static [ToolKind] {
        &[]
    }

    fn options_bar(&mut self, _ui: &mut egui::Ui, _state: &mut AppState) {}

    fn inspector(&mut self, _ui: &mut egui::Ui, _state: &mut AppState) {}

    fn run(&mut self, _ctx: &egui::Context, _state: &mut AppState) -> anyhow::Result<Running> {
        anyhow::bail!("Upscale is not built yet")
    }
}
