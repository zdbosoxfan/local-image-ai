//! Generate: a new image from a prompt, with Draft & Refine and LoRAs.

use crate::app::{AppState, Running};
use crate::jobs::Job;
use crate::tools::ToolKind;

#[derive(Default)]
pub struct Generate;

impl Job for Generate {
    fn tools(&self) -> &'static [ToolKind] {
        &[]
    }

    fn options_bar(&mut self, _ui: &mut egui::Ui, _state: &mut AppState) {}

    fn inspector(&mut self, _ui: &mut egui::Ui, _state: &mut AppState) {}

    fn run(&mut self, _ctx: &egui::Context, _state: &mut AppState) -> anyhow::Result<Running> {
        anyhow::bail!("Generate is not built yet")
    }
}
