//! The window layout of the approved mockups: workspace row, options bar, tool rail, canvas,
//! inspector and status bar. The shell owns the layout and the canvas view; every region's
//! contents come from the active job, the tools, the status bar or the start screen.

use li_canvas::camera::Camera;
use li_ui_kit::theme::Tokens;
use li_ui_kit::widgets::{SelectionStyle, selection};

use crate::app::AppState;
use crate::jobs::{JobKind, Jobs};
use crate::tools::ToolKind;
use crate::{firstrun, status};

pub struct Shell;

impl Shell {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        li_ui_kit::fonts::install_editor(&cc.egui_ctx);
        li_ui_kit::theme::apply_tokens(&cc.egui_ctx, Tokens::whitesur());
        Self
    }
}

pub fn show(ui: &mut egui::Ui, state: &mut AppState, jobs: &mut Jobs, _shell: &mut Shell) {
    egui::Panel::top("workspaces").show(ui, |ui| {
        ui.horizontal(|ui| {
            for kind in JobKind::ALL {
                if selection(ui, kind.label(), state.job == kind, SelectionStyle::Pill, None).clicked() {
                    state.job = kind;
                }
            }
        });
    });
    let job = jobs.get_mut(state.job);
    egui::Panel::top("options").show(ui, |ui| ui.horizontal(|ui| job.options_bar(ui, state)));
    egui::Panel::bottom("status").show(ui, |ui| ui.horizontal(|ui| status::bar(ui, state)));
    let tools = job.tools();
    egui::Panel::left("tools").show(ui, |ui| {
        for &kind in tools {
            if selection(ui, kind.label(), state.tools.active == kind, SelectionStyle::Pill, None).clicked() {
                state.tools.active = kind;
            }
        }
    });
    egui::Panel::right("inspector").show(ui, |ui| job.inspector(ui, state));
    let canvas_fill = Tokens::get(ui.ctx()).canvas;
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(canvas_fill)).show(ui, |ui| match state.job {
        JobKind::Generate => jobs.generate.workspace(ui, state),
        _ => canvas(ui, state, tools),
    });
    state.models.show(ui.ctx());
}

/// The image area: the start screen with no image, else the document fitted to the area with
/// pointer input going to the active selection tool when this job offers it.
fn canvas(ui: &mut egui::Ui, state: &mut AppState, tools: &[ToolKind]) {
    if state.doc().is_none() {
        firstrun::show(ui, state);
        return;
    }
    let AppState { docs, active, tools: selection_tools, .. } = state;
    let Some(open) = docs.get_mut(*active) else { return };
    let rect = ui.max_rect();
    let (width, height) = open.doc.base().dimensions();
    let zoom = (rect.width() / width as f32).min(rect.height() / height as f32);
    let camera = Camera::new(rect, zoom, [width as f32 / 2.0, height as f32 / 2.0], false, 0.0);
    let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
    if tools.contains(&selection_tools.active) {
        let tool = selection_tools.active_mut();
        tool.pointer(&response, camera, &mut open.doc);
        tool.overlay(ui.painter(), camera, &open.doc);
    }
}
