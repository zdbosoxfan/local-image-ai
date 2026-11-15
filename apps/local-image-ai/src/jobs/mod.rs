//! The five jobs. Each owns its settings and draws its own options bar and inspector sections; the
//! shell picks the active one with [`Jobs::get_mut`].

pub mod cutout;
pub mod edit;
pub mod generate;
pub mod remove;
pub mod upscale;

use crate::app::{AppState, Running};
use crate::tools::ToolKind;

/// The workspaces, in the order of the workspace row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    Remove,
    Cutout,
    Generate,
    Edit,
    Upscale,
}

impl JobKind {
    pub const ALL: [JobKind; 5] = [JobKind::Remove, JobKind::Cutout, JobKind::Generate, JobKind::Edit, JobKind::Upscale];

    pub fn label(self) -> &'static str {
        match self {
            JobKind::Remove => li_i18n::tl!("Remove"),
            JobKind::Cutout => li_i18n::tl!("Cutout"),
            JobKind::Generate => li_i18n::tl!("Generate"),
            JobKind::Edit => li_i18n::tl!("Edit"),
            JobKind::Upscale => li_i18n::tl!("Upscale"),
        }
    }
}

pub trait Job {
    /// The selection tools on the rail while this job is active (the shell adds Hand).
    fn tools(&self) -> &'static [ToolKind];

    /// The row under the workspace row: engine, model, licence chip, settings and the run button,
    /// which sets [`AppState::run_requested`]. Tool settings go here too, through
    /// `state.tools.active_mut().options(ui)`.
    fn options_bar(&mut self, ui: &mut egui::Ui, state: &mut AppState);

    /// The job's sections in the right inspector.
    fn inspector(&mut self, ui: &mut egui::Ui, state: &mut AppState);

    /// The model files the job's current choice runs, which the start page lists.
    fn files(&mut self) -> Vec<li_ai::family::FileSpec>;

    /// Freezes the inputs and starts the work with [`Running::spawn`]; the error says why the job
    /// cannot start now (no image, empty selection, engine off).
    fn run(&mut self, ctx: &egui::Context, state: &mut AppState) -> anyhow::Result<Running>;
}

#[derive(Default)]
pub struct Jobs {
    pub remove: remove::Remove,
    pub cutout: cutout::Cutout,
    pub generate: generate::Generate,
    pub edit: edit::Edit,
    pub upscale: upscale::Upscale,
}

impl Jobs {
    pub fn get_mut(&mut self, kind: JobKind) -> &mut dyn Job {
        match kind {
            JobKind::Remove => &mut self.remove,
            JobKind::Cutout => &mut self.cutout,
            JobKind::Generate => &mut self.generate,
            JobKind::Edit => &mut self.edit,
            JobKind::Upscale => &mut self.upscale,
        }
    }
}
