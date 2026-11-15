//! The window layout of the approved mockups, top to bottom: the title row with the menus, the
//! workspace row, the options bar, then the tool rail, canvas and inspector, and the status bar.
//! The shell owns the layout, the menus, the canvas view and the Layers section; every other
//! region's contents come from the active job, the tools, the status bar or the start screen.

mod layers;
mod menu;
mod view;

use std::time::Duration;

use egui::{Align, Layout, Rect, RichText, Vec2};
use li_i18n::tl;
use li_ui_kit::theme::Tokens;
use li_ui_kit::widgets::{self, Profile, SelectionStyle, selection};

use crate::app::{App, AppState, Finished};
use crate::io::SaveMode;
use crate::jobs::JobKind;
use crate::tools::ToolKind;
use crate::{firstrun, status};

use view::Compare;

const INSPECTOR_WIDTH: f32 = 280.0;
const OPTIONS_HEIGHT: f32 = 44.0;
const RAIL_WIDTH: f32 = 48.0;
const RAIL_BUTTON: f32 = 34.0;
const RAIL_ICON: f32 = 18.0;
const SMALL_BUTTON: f32 = 24.0;
const SMALL_ICON: f32 = 14.0;
/// One press of the zoom buttons.
const ZOOM_STEP: f32 = 1.25;
/// The zoom menu's presets, as fractions of actual pixels.
const ZOOM_PRESETS: [f32; 4] = [0.25, 0.5, 1.0, 2.0];

pub struct Shell {
    menu: menu::Menu,
    view: view::View,
    layers: layers::Layers,
    /// The Hand tool is picked on the rail instead of a selection tool.
    hand: bool,
    /// A workspace was picked in the workspace row; from then on its options, tools and inspector
    /// show with no image open, and Generate's workspace replaces the start page. Picking a task
    /// on the start page keeps the start page, which lists what the task needs.
    workspace_picked: bool,
}

impl Shell {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        li_ui_kit::fonts::install_editor(&cc.egui_ctx);
        li_ui_kit::theme::apply_tokens(&cc.egui_ctx, Tokens::whitesur());
        Self {
            menu: menu::Menu::default(),
            view: view::View::new(cc.wgpu_render_state.as_ref()),
            layers: layers::Layers::default(),
            hand: false,
            workspace_picked: false,
        }
    }
}

/// What a menu or button asks of the app this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Open,
    Save(SaveMode),
    Undo,
    Redo,
    Fit,
    ActualPixels,
    /// A fraction of actual pixels.
    ZoomTo(f32),
    ZoomBy(f32),
    /// The model library on the active job.
    Models,
    Shortcuts,
}

pub fn show(ui: &mut egui::Ui, app: &mut App) {
    let ctx = ui.ctx().clone();
    let t = Tokens::get(&ctx);
    let mut action = None;
    let App { state, jobs, shell, .. } = app;

    egui::Panel::top("title").show(ui, |ui| {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.label(RichText::new("Local Image AI").font(li_ui_kit::fonts::semibold(li_ui_kit::widget_style::EDITOR_BUTTON_FONT)));
            menu::menus(ui, state, &mut shell.view.compare, &mut action);
            let title = state.doc().map_or(tl!("No image open"), |open| open.name.as_str());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(RichText::new(title).color(t.text_faint)));
        });
    });
    if state.models.is_open() {
        egui::Panel::bottom("status").show(ui, |ui| status::bar(ui, state));
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.canvas)).show(ui, |ui| state.models.show(ui));
        finish(app, &ctx, action);
        return;
    }
    egui::Panel::top("workspaces").show(ui, |ui| {
        ui.horizontal(|ui| {
            for kind in JobKind::ALL {
                if selection(ui, kind.label(), state.job == kind, SelectionStyle::Pill, None).clicked() {
                    state.job = kind;
                    shell.workspace_picked = true;
                }
            }
            let Some(doc) = state.doc() else { return };
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::primary_button(ui, tl!("Save a copy"), 0.0).clicked() {
                    action = Some(Action::Save(SaveMode::Copy));
                }
                ui.add_enabled_ui(doc.path.is_some(), |ui| {
                    ui.label(RichText::new(tl!("(original to Trash)")).color(t.text_faint));
                    if widgets::secondary_button(ui, tl!("Save over original"), 0.0).clicked() {
                        action = Some(Action::Save(SaveMode::Overwrite));
                    }
                });
            });
        });
    });
    if state.doc().is_none() && !shell.workspace_picked {
        egui::Panel::bottom("status").show(ui, |ui| status::bar(ui, state));
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.canvas)).show(ui, |ui| match firstrun::show(ui, state, jobs) {
            Some(firstrun::Start::Open) => action = Some(Action::Open),
            Some(firstrun::Start::Models) => action = Some(Action::Models),
            None => {}
        });
        finish(app, &ctx, action);
        return;
    }
    let job = jobs.get_mut(state.job);
    // One height for every job, so the canvas stays put when the workspace changes.
    egui::Panel::top("options").exact_size(OPTIONS_HEIGHT).show(ui, |ui| ui.horizontal_centered(|ui| job.options_bar(ui, state)));
    egui::Panel::bottom("status").show(ui, |ui| {
        // Both fill from the right edge: zoom outermost, the status bar's readings after it.
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(open) = state.doc() {
                zoom_controls(ui, shell.view.zoom(open), &mut action);
            }
            status::bar(ui, state);
        });
    });
    let tools = job.tools();
    egui::Panel::left("tools").exact_size(RAIL_WIDTH).show(ui, |ui| {
        ui.vertical_centered(|ui| {
            for &kind in tools {
                if icon_button(ui, tool_icon(kind), RAIL_BUTTON, RAIL_ICON, !shell.hand && state.tools.active == kind, true, kind.label()).clicked() {
                    state.tools.active = kind;
                    shell.hand = false;
                }
            }
            ui.separator();
            if icon_button(ui, "hand", RAIL_BUTTON, RAIL_ICON, shell.hand, true, tl!("Hand")).clicked() {
                shell.hand = true;
            }
        });
    });
    egui::Panel::right("inspector").exact_size(INSPECTOR_WIDTH).show(ui, |ui| {
        job.inspector(ui, state);
        // Remove draws its own Layers card, which adds Try again.
        if state.job != JobKind::Remove
            && let Some(open) = state.doc_mut()
            && let Err(error) = shell.layers.show(ui, &mut open.doc)
        {
            report(state, tl!("Layers"), error.into());
        }
    });
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.canvas)).show(ui, |ui| {
        if state.job == JobKind::Generate {
            jobs.generate.workspace(ui, state);
            return;
        }
        if state.doc().is_none() {
            match firstrun::show(ui, state, jobs) {
                Some(firstrun::Start::Open) => action = Some(Action::Open),
                Some(firstrun::Start::Models) => action = Some(Action::Models),
                None => {}
            }
            return;
        }
        egui::Panel::top("documents").frame(egui::Frame::NONE.fill(t.chrome)).show(ui, |ui| {
            ui.horizontal(|ui| {
                document_tabs(ui, state);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let items = Compare::ALL.map(|mode| (mode.label(), ""));
                    if let Some(i) = widgets::segmented_bar(ui, &items, Compare::ALL.iter().position(|&mode| mode == shell.view.compare).unwrap_or(0)) {
                        shell.view.compare = Compare::ALL[i];
                    }
                });
            });
        });
        let AppState { docs, active, tools: selection_tools, .. } = state;
        let Some(open) = docs.get_mut(*active) else { return };
        if !tools.is_empty() {
            selection_tools.keys(ui.ctx(), tools, &mut open.doc);
        }
        // Hand only stops the tool's pointer input: the selection stays drawn while the user pans.
        let tool = tools.contains(&selection_tools.active).then(|| selection_tools.active_mut());
        shell.view.show(ui, open, tool, shell.hand);
    });
    finish(app, &ctx, action);
}

/// Opens what the Open dialog picked and carries out this frame's menu or button action.
fn finish(app: &mut App, ctx: &egui::Context, action: Option<Action>) {
    if let Some(path) = app.shell.menu.picked()
        && let Err(error) = app.open(&path)
    {
        report(&mut app.state, &path.display().to_string(), error);
    }
    let ppp = ctx.pixels_per_point();
    match action {
        None => {}
        Some(Action::Open) => app.shell.menu.ask_open(ctx),
        Some(Action::Models) => app.state.models.open(app.state.job),
        Some(Action::Shortcuts) => crate::shortcuts::open_sheet(ctx),
        Some(Action::Save(mode)) => {
            if let Err(error) = app.save(mode) {
                report(&mut app.state, tl!("Save"), error);
            }
        }
        Some(Action::Undo) => {
            if let Some(open) = app.state.doc_mut() {
                open.doc.undo();
            }
        }
        Some(Action::Redo) => {
            if let Some(open) = app.state.doc_mut() {
                open.doc.redo();
            }
        }
        Some(Action::Fit) => {
            if let Some(open) = app.state.doc() {
                app.shell.view.fit(open);
            }
        }
        Some(zoom @ (Action::ActualPixels | Action::ZoomTo(_) | Action::ZoomBy(_))) => {
            if let Some(open) = app.state.doc() {
                let zoom = match zoom {
                    Action::ZoomTo(fraction) => fraction / ppp,
                    Action::ZoomBy(factor) => app.shell.view.zoom(open) * factor,
                    _ => 1.0 / ppp,
                };
                app.shell.view.zoom_to(open, zoom);
            }
        }
    }
}

/// The status bar's right end, laid out right to left: Fit, zoom in, the zoom menu, zoom out.
fn zoom_controls(ui: &mut egui::Ui, zoom: f32, action: &mut Option<Action>) {
    let actual = zoom * ui.ctx().pixels_per_point();
    if widgets::secondary_button(ui, tl!("Fit"), 0.0).clicked() {
        *action = Some(Action::Fit);
    }
    if icon_button(ui, "plus", SMALL_BUTTON, SMALL_ICON, false, true, tl!("Zoom in")).clicked() {
        *action = Some(Action::ZoomBy(ZOOM_STEP));
    }
    widgets::choice_menu(ui, "zoom", &format!("{:.0}%", actual * 100.0), 64.0, |ui| {
        for preset in ZOOM_PRESETS {
            if ui.selectable_label((actual - preset).abs() < 1e-3, format!("{:.0}%", preset * 100.0)).clicked() {
                *action = Some(Action::ZoomTo(preset));
            }
        }
    });
    if icon_button(ui, "minus", SMALL_BUTTON, SMALL_ICON, false, true, tl!("Zoom out")).clicked() {
        *action = Some(Action::ZoomBy(1.0 / ZOOM_STEP));
    }
}

/// One tab per open document; the active one also shows its size and bit depth.
fn document_tabs(ui: &mut egui::Ui, state: &mut AppState) {
    let t = Tokens::get(ui.ctx());
    for (index, open) in state.docs.iter().enumerate() {
        if selection(ui, &open.name, index == state.active, SelectionStyle::Pill, None).clicked() {
            state.active = index;
        }
    }
    if let Some(open) = state.doc() {
        let base = open.doc.base();
        let bits = base.sample_type().bytes() * 8;
        ui.label(RichText::new(format!("{} x {} - {bits}-bit", base.width(), base.height())).color(t.text_faint));
    }
}

/// A kit icon button showing a Lucide icon; a selected one fills with the accent.
fn icon_button(ui: &mut egui::Ui, icon: &str, size: f32, icon_size: f32, selected: bool, enabled: bool, label: &str) -> egui::Response {
    let t = Tokens::get(ui.ctx());
    widgets::icon_button(ui, Vec2::splat(size), selected, enabled, label, Profile::Editor, |ui, rect, color| {
        if selected {
            ui.painter().rect_filled(rect, t.radius_sm, t.accent);
        }
        let tint = if selected { t.primary_text } else { color };
        li_ui_kit::icons::image(icon, icon_size, tint).paint_at(ui, Rect::from_center_size(rect.center(), Vec2::splat(icon_size)));
    })
    .on_hover_text(label)
}

fn tool_icon(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Brush => "brush",
        ToolKind::Lasso => "lasso",
        ToolKind::Polygon => "pentagon",
        ToolKind::Rectangle => "square-dashed",
        ToolKind::SmartSelect => "wand-sparkles",
    }
}

/// Puts a failure where the status bar reports the last job.
fn report(state: &mut AppState, label: &str, error: anyhow::Error) {
    state.last = Some(Finished { label: label.to_owned(), elapsed: Duration::ZERO, error: Some(error) });
}
