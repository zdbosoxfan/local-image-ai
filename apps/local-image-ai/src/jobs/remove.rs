//! Remove: exactly the selected pixels, by Quick Heal (CPU, no AI) or AI Remove (FLUX.2 Klein 4B
//! with the object-remove LoRA; LaMa on the CPU as the fallback).

use crate::app::{AppState, Running};
use crate::jobs::Job;
use crate::tools::ToolKind;

#[derive(Default)]
pub struct Remove;

impl Job for Remove {
    fn tools(&self) -> &'static [ToolKind] {
        &[ToolKind::Brush, ToolKind::Lasso, ToolKind::Polygon, ToolKind::Rectangle, ToolKind::SmartSelect]
    }

    fn options_bar(&mut self, _ui: &mut egui::Ui, _state: &mut AppState) {}

    fn inspector(&mut self, _ui: &mut egui::Ui, _state: &mut AppState) {}

    fn run(&mut self, _ctx: &egui::Context, _state: &mut AppState) -> anyhow::Result<Running> {
        anyhow::bail!("Remove is not built yet")
    }
}
