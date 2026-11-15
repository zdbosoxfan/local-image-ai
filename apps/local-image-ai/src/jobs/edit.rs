//! Edit: an instruction edit with an edit-capable model; a selection, when there is one, limits
//! the change.

use crate::app::{AppState, Running};
use crate::jobs::Job;
use crate::tools::ToolKind;

#[derive(Default)]
pub struct Edit;

impl Job for Edit {
    fn tools(&self) -> &'static [ToolKind] {
        &[ToolKind::Brush, ToolKind::Lasso, ToolKind::Polygon, ToolKind::Rectangle, ToolKind::SmartSelect]
    }

    fn options_bar(&mut self, _ui: &mut egui::Ui, _state: &mut AppState) {}

    fn inspector(&mut self, _ui: &mut egui::Ui, _state: &mut AppState) {}

    fn run(&mut self, _ctx: &egui::Context, _state: &mut AppState) -> anyhow::Result<Running> {
        anyhow::bail!("Edit is not built yet")
    }
}
