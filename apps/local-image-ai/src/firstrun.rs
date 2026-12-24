//! The start screen shown while no image is open: pick a task, see whether ComfyUI answers and how
//! to set it up, and what this machine has for the models (GPU memory, RAM, model folder).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once, OnceLock};

use egui::{Color32, Id, Rect, RichText, Sense, Stroke, StrokeKind, UiBuilder, pos2, vec2};
use li_ai::discovery::Scan;
use li_ai::family::{FileSpec, Role};
use li_ai::licence;
use li_ai::setup::Gpu;
use li_ai::{ModelId, catalog};
use li_i18n::tl;
use li_ui_kit::fonts;
use li_ui_kit::theme::Tokens;
use li_ui_kit::widgets;

use crate::app::AppState;
use crate::jobs::cutout::Tier;
use crate::jobs::{JobKind, Jobs};
use crate::settings::{self, Settings};
use crate::status::{Engine, Status};

/// `setup_mode` value Local Image already reserves for "set ComfyUI up later".
const WITHOUT_COMFY: &str = "later";
const INSTALL_STEPS: &str = "git clone https://github.com/Comfy-Org/ComfyUI.git\ncd ComfyUI\npython3 -m venv .venv && . .venv/bin/activate\npip install -r requirements.txt\npython main.py";
const INSTALL_GUIDE: &str = "https://github.com/Comfy-Org/ComfyUI#manual-install-windows-linux";
const ENGINE_WIDTH: f32 = 400.0;

fn screen_id() -> Id {
    Id::new("local-image-ai-firstrun")
}

/// What the start page asks of the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    Open,
    /// The model library on the picked task, to get its missing files.
    Models,
}

pub fn show(ui: &mut egui::Ui, state: &mut AppState, jobs: &mut Jobs) -> Option<Start> {
    let area = ui.max_rect().shrink2(vec2(28.0, 24.0));
    let engine = Rect::from_min_max(pos2(area.right() - ENGINE_WIDTH, area.top()), area.max);
    let tasks_area = Rect::from_min_max(area.min, pos2(engine.left() - 20.0, area.bottom()));
    let asked = ui.scope_builder(UiBuilder::new().max_rect(tasks_area), |ui| egui::ScrollArea::vertical().show(ui, |ui| tasks(ui, state, jobs)).inner).inner;
    ui.scope_builder(UiBuilder::new().max_rect(engine), |ui| {
        card_frame(ui).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            engine_panel(ui, state);
        })
    });
    asked
}

fn comfy_up(engine: Engine) -> bool {
    matches!(engine, Engine::Ready | Engine::Busy | Engine::BusyElsewhere)
}

fn tasks(ui: &mut egui::Ui, state: &mut AppState, jobs: &mut Jobs) -> Option<Start> {
    let t = Tokens::get(ui.ctx());
    let mut asked = None;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(tl!("What do you want to do?")).font(fonts::semibold(22.0)).color(t.text));
            ui.label(
                RichText::new(tl!("Pick a task. Each one lists the files it needs, their size and licence, before anything downloads.")).color(t.text_faint),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::primary_button(ui, tl!("Open image...  Ctrl+O"), 0.0).clicked() {
                asked = Some(Start::Open);
            }
        });
    });
    ui.add_space(16.0);
    let up = comfy_up(state.status.engine());
    let on_disk = on_disk(ui.ctx(), jobs, &state.status, &state.settings.ai.model_dir());
    let on_cpu = |kind| kind == JobKind::Cutout && jobs.cutout.tier != Tier::Qwen;
    let files = |kind| on_disk.iter().find(|(k, _)| *k == kind).map_or(&[][..], |(_, files)| files.as_slice());
    let gap = 12.0;
    let columns = if ui.available_width() > 640.0 { 3 } else { 2 };
    let width = (ui.available_width() - gap * (columns - 1) as f32) / columns as f32;
    for row in JobKind::ALL.chunks(columns) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for &kind in row {
                let missing = files(kind).iter().filter(|(_, present)| !present).count();
                if task_card(ui, kind, state.job == kind, task_status(kind, on_cpu(kind), up, missing, &t), width).clicked() {
                    state.job = kind;
                }
            }
        });
        ui.add_space(gap);
    }
    ui.label(RichText::new(tl!("Or drop a TIFF, JPEG or PNG anywhere in this window.")).color(t.text_faint));
    ui.add_space(16.0);
    if needs(ui, state.job, files(state.job)) {
        asked = Some(Start::Models);
    }
    asked
}

/// Each task's files, each with whether it is in the model folder. The files follow each task's
/// current choice (a Cutout tier, say), so they are listed every frame; whether one is on disk is
/// read once and kept until that can have changed: when the start page opens (back from the model
/// library, say), the model folder moves or a download installs files. The folder can be on a NAS,
/// so it is not read every frame.
fn on_disk(ctx: &egui::Context, jobs: &mut Jobs, status: &Status, model_dir: &Path) -> Vec<(JobKind, Vec<(FileSpec, bool)>)> {
    #[derive(Clone)]
    struct Read {
        frame: u64,
        model_dir: PathBuf,
        installs: u64,
        present: Arc<HashMap<PathBuf, bool>>,
    }
    let id = screen_id().with("on-disk");
    let (frame, installs) = (ctx.cumulative_frame_nr(), crate::models::installs());
    let kept = ctx.data(|d| d.get_temp::<Read>(id)).filter(|r| frame <= r.frame + 1 && r.model_dir == model_dir && r.installs == installs);
    let mut read = kept.unwrap_or_else(|| Read { frame, model_dir: model_dir.to_owned(), installs, present: Arc::default() });
    let mut present = |file: &FileSpec| {
        let path = li_ai::download::target_path(model_dir, file);
        match read.present.get(&path) {
            Some(&on_disk) => on_disk,
            None => *Arc::make_mut(&mut read.present).entry(path).or_insert_with_key(|path| path.exists()),
        }
    };
    let qwen = catalog::presets_for(ModelId::Qwen).next().map(|p| &p.files);
    let tasks = JobKind::ALL
        .iter()
        .map(|&kind| {
            let files = jobs.get_mut(kind).files();
            let files = if Some(&files) == qwen {
                qwen_files(status, &mut present)
            } else {
                files.into_iter().map(|file| (present(&file), file)).map(|(on_disk, file)| (file, on_disk)).collect()
            };
            (kind, files)
        })
        .collect();
    read.frame = frame;
    ctx.data_mut(|d| d.insert_temp(id, read));
    tasks
}

/// Qwen Image 2.1's files: the ones ComfyUI runs it with, else its first variant complete in the
/// model folder, else its default variant with what is missing.
fn qwen_files(status: &Status, present: &mut impl FnMut(&FileSpec) -> bool) -> Vec<(FileSpec, bool)> {
    if let Ok(files) = status.qwen() {
        return files.iter().map(|file| (file.clone(), true)).collect();
    }
    let mut variants: Vec<Vec<(FileSpec, bool)>> = Vec::new();
    for preset in catalog::presets_for(ModelId::Qwen) {
        let mut on_disk = |file: &FileSpec| {
            let found = catalog::usable(ModelId::Qwen, file, &mut *present);
            let on_disk = found.is_some();
            (found.unwrap_or_else(|| file.clone()), on_disk)
        };
        variants.push(preset.files.iter().map(&mut on_disk).collect());
    }
    let complete = variants.iter().position(|files| files.iter().all(|(_, on_disk)| *on_disk));
    if variants.is_empty() { Vec::new() } else { variants.swap_remove(complete.unwrap_or(0)) }
}

/// The picked task's files: part, name, size, licence and whether it is on disk, under the
/// strictest licence, which is the task's. `true` when Get them in Models was pressed.
fn needs(ui: &mut egui::Ui, kind: JobKind, files: &[(FileSpec, bool)]) -> bool {
    let t = Tokens::get(ui.ctx());
    let mut asked = false;
    card_frame(ui).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let title = li_i18n::fmt(tl!("{task} - what it needs"), &[("task", task_text(kind).0)]);
            ui.label(RichText::new(title).font(fonts::semibold(13.0)).color(t.text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                li_ai_ui::library::licence_chip(ui, &licence::strictest(files.iter().map(|(f, _)| licence::client_use(f, None))));
            });
        });
        ui.label(RichText::new(tl!("The strictest file sets the task's licence.")).color(t.text_faint));
        if files.is_empty() {
            ui.label(RichText::new(tl!("No model files: this task runs on what is already here.")).color(t.text_faint));
            return;
        }
        ui.add_space(6.0);
        let missing: Vec<&FileSpec> = files.iter().filter(|(_, present)| !present).map(|(f, _)| f).collect();
        egui::Grid::new("start-needs").num_columns(5).spacing(vec2(16.0, 6.0)).striped(false).show(ui, |ui| {
            for title in [tl!("Part"), tl!("File"), tl!("Size"), tl!("Licence"), tl!("Check")] {
                ui.label(RichText::new(title).font(fonts::semibold(11.0)).color(t.text_faint));
            }
            ui.end_row();
            for (file, present) in files {
                ui.label(RichText::new(part(file.role)).color(t.text_dim));
                ui.label(RichText::new(&file.name).font(fonts::mono(11.0)).color(t.text));
                let size = if file.bytes == 0 { tl!("n/a").to_owned() } else { li_ai::download::human_bytes(file.bytes) };
                ui.label(RichText::new(size).color(t.text_dim));
                li_ai_ui::library::licence_chip(ui, &licence::client_use(file, None));
                let (dot, text) = if *present { (t.success, tl!("Present")) } else { (t.warning, tl!("Not downloaded")) };
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                    ui.painter().circle_filled(rect.center(), 3.5, dot);
                    ui.label(RichText::new(text).color(t.text_dim));
                });
                ui.end_row();
            }
        });
        ui.add_space(8.0);
        li_ai_ui::library::licence_notes(ui, &files.iter().map(|(file, _)| file.clone()).collect::<Vec<_>>());
        if !missing.is_empty() {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let bytes: u64 = missing.iter().map(|f| f.bytes).sum();
                let to_get =
                    li_i18n::fmt(tl!("To download: {n} files, {size}"), &[("n", &missing.len().to_string()), ("size", &li_ai::download::human_bytes(bytes))]);
                ui.label(RichText::new(to_get).color(t.text_faint));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    asked = widgets::primary_button(ui, tl!("Get them in Models"), 0.0).clicked();
                });
            });
        }
    });
    asked
}

fn part(role: Role) -> &'static str {
    match role {
        Role::Unet | Role::Checkpoint => tl!("Model"),
        Role::Clip | Role::Clip2 | Role::Clip3 | Role::Clip4 => tl!("Text encoder"),
        Role::Vae => tl!("VAE"),
        Role::Lora => tl!("LoRA"),
        Role::Upscaler => tl!("Upscaler"),
    }
}

/// Title, description and what the task needs before it can run.
fn task_text(kind: JobKind) -> (&'static str, &'static str) {
    match kind {
        JobKind::Remove => (tl!("Remove an object"), tl!("Paint over a grill, a sign or a car and fill the gap.")),
        JobKind::Cutout => (tl!("Cut out a subject"), tl!("Separate the house or a product from its background.")),
        JobKind::Generate => (tl!("Generate an image"), tl!("Describe a picture and get a new image from text.")),
        JobKind::Edit => (tl!("Edit with a prompt"), tl!("Type a change, like \"dusk sky\", and review the result.")),
        JobKind::Upscale => (tl!("Upscale an image"), tl!("Enlarge 2x or 4x for print while keeping fine detail.")),
    }
}

/// The status line: (dot, state, detail). Remove is always ready through Quick Heal; the others
/// need their files, and all but a Cutout on the CPU need ComfyUI.
fn task_status(kind: JobKind, on_cpu: bool, comfy_up: bool, missing: usize, t: &Tokens) -> (Color32, &'static str, String) {
    match kind {
        JobKind::Remove => (t.success, tl!("Ready"), tl!("- Quick Heal and LaMa on CPU").to_owned()),
        _ if missing > 0 => (t.warning, tl!("Needs setup"), li_i18n::trn(li_i18n::current(), missing as u64, "- {n} file", "- {n} files")),
        _ if on_cpu => (t.success, tl!("Ready"), tl!("- runs without ComfyUI").to_owned()),
        _ if comfy_up => (t.success, tl!("Ready"), String::new()),
        _ => (t.warning, tl!("Needs ComfyUI"), tl!("- see Engine").to_owned()),
    }
}

fn task_card(ui: &mut egui::Ui, kind: JobKind, selected: bool, (dot, status, detail): (Color32, &'static str, String), width: f32) -> egui::Response {
    let t = Tokens::get(ui.ctx());
    let (title, description) = task_text(kind);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 124.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, title));
    let painter = ui.painter();
    let fill = if response.hovered() { t.hover } else { t.card };
    let border = if selected || response.has_focus() { Stroke::new(2.0, t.accent_border) } else { Stroke::new(1.0, t.field_border) };
    painter.rect(rect, t.radius_lg, fill, border, StrokeKind::Inside);
    let inner = rect.shrink(14.0);
    painter.text(inner.left_top(), egui::Align2::LEFT_TOP, title, fonts::semibold(13.0), t.text);
    let wrapped = painter.layout(description.to_owned(), fonts::medium(12.0), t.text_faint, inner.width());
    painter.galley(inner.left_top() + vec2(0.0, 24.0), wrapped, t.text_faint);
    let line = inner.left_bottom() - vec2(0.0, 7.0);
    painter.circle_filled(line + vec2(3.5, 0.0), 3.5, dot);
    let status = painter.text(line + vec2(13.0, 0.0), egui::Align2::LEFT_CENTER, status, fonts::medium(11.0), t.text);
    painter.text(pos2(status.right() + 6.0, line.y), egui::Align2::LEFT_CENTER, detail, fonts::medium(11.0), t.text_faint);
    response
}

fn card_frame(ui: &egui::Ui) -> egui::Frame {
    let t = Tokens::get(ui.ctx());
    egui::Frame::new().fill(t.card).stroke(Stroke::new(1.0, t.field_border)).corner_radius(t.radius_lg).inner_margin(14.0)
}

fn engine_panel(ui: &mut egui::Ui, state: &mut AppState) {
    let t = Tokens::get(ui.ctx());
    let engine = state.status.engine();
    let host = state.settings.ai.host();
    ui.label(RichText::new(tl!("Engine")).font(fonts::semibold(13.0)));
    ui.separator();
    ui.label(RichText::new("ComfyUI").font(fonts::semibold(13.0)));
    let (dot, label, detail) = match engine {
        Engine::Ready | Engine::Busy | Engine::BusyElsewhere => (Some(t.success), tl!("ComfyUI ready"), host.clone()),
        Engine::Starting => (Some(t.warning), tl!("Starting ComfyUI"), host.clone()),
        Engine::Unreachable => (Some(t.danger), tl!("ComfyUI stopped answering"), host.clone()),
        Engine::Off => (None, tl!("ComfyUI is off"), li_i18n::fmt(tl!("nothing answered at {host}"), &[("host", &host)])),
    };
    ui.horizontal_wrapped(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(9.0, 9.0), Sense::hover());
        match dot {
            Some(color) => ui.painter().circle_filled(rect.center(), 4.5, color),
            None => ui.painter().circle_stroke(rect.center(), 3.5, Stroke::new(2.0, t.text_faint)),
        };
        ui.label(RichText::new(label).color(t.text));
        ui.label(RichText::new(format!("- {detail}")).color(t.text_faint));
    });
    let mut result = None;
    if comfy_up(engine) {
        result = settings::comfy_address(ui, screen_id(), &mut state.settings);
    } else if state.settings.ai.setup_mode == WITHOUT_COMFY {
        ui.label(RichText::new(tl!("Without ComfyUI, Remove (Quick Heal and LaMa) and Cut out work. Generate, Edit and Upscale need it.")).color(t.text_faint));
        if ui.link(RichText::new(tl!("Set up ComfyUI")).color(t.accent_text)).clicked() {
            result = Some(state.settings.update_ai(|ai| ai.setup_mode = "discover".into()));
        }
    } else {
        result = setup_steps(ui, &mut state.settings);
    }
    settings::problem(ui, screen_id(), result);
    ui.separator();
    machine(ui, &state.settings);
}

/// The official install steps, the address and the LAN search; `Some` once a setting changed.
fn setup_steps(ui: &mut egui::Ui, settings: &mut Settings) -> Option<anyhow::Result<()>> {
    let t = Tokens::get(ui.ctx());
    ui.label(
        RichText::new(tl!(
            "Generate, Edit, Upscale and the FLUX.2 Klein remover need it. This app never installs ComfyUI or asks for sudo. To install it, run the official steps in a terminal; this panel updates once ComfyUI answers."
        ))
        .color(t.text_faint),
    );
    egui::Frame::new().fill(t.field).stroke(Stroke::new(1.0, t.field_border)).corner_radius(t.radius).inner_margin(8.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new(tl!("Terminal - official manual install")).color(t.text_faint));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::secondary_button(ui, tl!("Copy"), 0.0).clicked() {
                    ui.ctx().copy_text(INSTALL_STEPS.to_owned());
                }
            });
        });
        ui.label(RichText::new(INSTALL_STEPS).font(fonts::mono(11.0)).color(t.text));
    });
    if ui.link(RichText::new(tl!("Full guide, with the NVIDIA PyTorch step")).color(t.accent_text)).clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(INSTALL_GUIDE));
    }
    let mut result = settings::comfy_address(ui, screen_id(), settings);
    if let Some(chosen) = lan_search(ui, settings) {
        result = Some(chosen);
    }
    if ui.link(RichText::new(tl!("Continue without ComfyUI (Remove and Cut out only)")).color(t.accent_text)).clicked() {
        result = Some(settings.update_ai(|ai| ai.setup_mode = WITHOUT_COMFY.into()));
    }
    result
}

/// Find on LAN: lists the ComfyUI servers nearby; picking one makes it the shared server the way
/// Local Image does (remote mode, that host and port).
fn lan_search(ui: &mut egui::Ui, settings: &mut Settings) -> Option<anyhow::Result<()>> {
    let t = Tokens::get(ui.ctx());
    let id = screen_id().with("lan");
    let scan = ui.data(|d| d.get_temp::<Arc<Scan>>(id));
    let snapshot = scan.as_ref().map(|scan| scan.snapshot());
    let running = snapshot.as_ref().is_some_and(|s| s.running);
    let mut result = None;
    ui.horizontal(|ui| {
        if ui.add_enabled_ui(!running, |ui| widgets::secondary_button(ui, tl!("Find on LAN"), 0.0)).inner.clicked() {
            match Scan::start(settings.ai.comfy_port) {
                Ok(scan) => {
                    ui.data_mut(|d| d.insert_temp(id, Arc::new(scan)));
                }
                Err(error) => result = Some(Err(anyhow::Error::from(error).context(tl!("Could not search the LAN")))),
            }
        }
        if running {
            ui.spinner();
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
        }
    });
    let snapshot = snapshot?;
    for server in &snapshot.servers {
        let label = format!("{}:{} - {}", server.address, server.port, server.device.chars().take(60).collect::<String>());
        if widgets::secondary_button(ui, &label, 0.0).clicked() {
            result = Some(settings.update_ai(|ai| {
                ai.setup_mode = "remote".into();
                ai.comfy_host = server.address.to_string();
                ai.comfy_port = server.port;
            }));
            ui.data_mut(|d| d.remove::<Arc<Scan>>(id));
        }
    }
    if let Some(error) = &snapshot.error {
        ui.label(RichText::new(error).color(t.warning));
    } else if !running && snapshot.servers.is_empty() {
        ui.label(
            RichText::new(tl!("No ComfyUI server answered on the LAN. Start it with --listen 0.0.0.0 on the server, then search again.")).color(t.text_faint),
        );
    }
    result
}

/// GPU memory, installed RAM and the model folder. A reading this machine does not give shows
/// "n/a".
fn machine(ui: &mut egui::Ui, settings: &Settings) {
    let t = Tokens::get(ui.ctx());
    let row = |ui: &mut egui::Ui, name: &str, value: &str, detail: &str| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(name).color(t.text_faint));
            ui.label(RichText::new(value).color(t.text));
            ui.label(RichText::new(detail).color(t.text_faint));
        });
    };
    match gpus(ui.ctx()) {
        None => row(ui, tl!("GPU memory"), tl!("checking"), ""),
        Some([gpu, ..]) => row(ui, tl!("GPU memory"), &gigabytes(gpu.vram_total), &format!("- {}, {}", gpu.name, tl!("via nvidia-smi"))),
        Some([]) => row(ui, tl!("GPU memory"), tl!("n/a"), tl!("- nvidia-smi found no NVIDIA GPU")),
    }
    let ram = li_canvas::physical_memory().map_or_else(|| tl!("n/a").to_owned(), gigabytes);
    row(ui, tl!("System memory"), &ram, "");
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(tl!("Model folder")).color(t.text_faint));
        let dir = settings.ai.model_dir();
        let shown = dirs::home_dir().and_then(|home| dir.strip_prefix(home).ok().map(|rest| format!("~/{}", rest.display())));
        ui.label(RichText::new(shown.unwrap_or_else(|| dir.display().to_string())).color(t.text));
        if widgets::secondary_button(ui, tl!("Change"), 0.0).clicked() {
            settings::open(ui.ctx());
        }
    });
}

/// The NVIDIA GPUs, read once on a worker thread; `None` until `nvidia-smi` has answered.
fn gpus(ctx: &egui::Context) -> Option<&'static [Gpu]> {
    static GPUS: OnceLock<Vec<Gpu>> = OnceLock::new();
    static ASKED: Once = Once::new();
    ASKED.call_once(|| {
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            GPUS.get_or_init(li_ai::setup::gpus_from_nvidia_smi);
            ctx.request_repaint();
        });
    });
    GPUS.get().map(Vec::as_slice)
}

fn gigabytes(bytes: u64) -> String {
    format!("{:.0} GB", bytes as f64 / f64::from(1u32 << 30))
}
