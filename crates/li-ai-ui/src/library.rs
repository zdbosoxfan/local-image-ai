//! Local Image AI's model library: the models on this computer grouped by the job they do, each
//! with its licence line, disk size and GPU memory need, the downloads in progress, and the
//! shared model browser as a second tab. It reads the model folder and never goes online itself.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{RichText, Sense, vec2};
use li_ai::AiSettings;
use li_ai::catalog::{self, Origin};
use li_ai::licence::ClientUse;
use li_ui_kit::theme::Tokens;

use crate::model_browser::{self, DownloadState};
use crate::{Removal, widgets};

/// The model families Local Image AI shows; the others stay hidden.
pub const FAMILIES: &[&str] = &["flux2-klein", "flux3-klein", "flux2", "krea2", "moss-image", "qwen-image-21", "qwen-edit", "seedvr2", "realplksr", "bsrgan"];

/// The jobs a model can do, in the app's workspace order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    Remove,
    Cutout,
    Generate,
    Edit,
    Upscale,
}

impl Job {
    pub const ALL: [Job; 5] = [Job::Remove, Job::Cutout, Job::Generate, Job::Edit, Job::Upscale];

    fn label(self) -> &'static str {
        match self {
            Job::Remove => tl!("Remove"),
            Job::Cutout => tl!("Cutout"),
            Job::Generate => tl!("Generate"),
            Job::Edit => tl!("Edit"),
            Job::Upscale => tl!("Upscale"),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Job::Remove => "eraser",
            Job::Cutout => "scissors",
            Job::Generate => "sparkles",
            Job::Edit => "wand",
            Job::Upscale => "maximize-2",
        }
    }
}

/// One installed model.
#[derive(Clone, Debug)]
struct Entry {
    key: String,
    title: String,
    detail: String,
    /// The jobs it does, the one it is listed under first.
    jobs: Vec<Job>,
    verdict: ClientUse,
    licence_url: Option<String>,
    disk: u64,
    /// GPU memory it needs in GB; `None` runs on the CPU.
    vram: Option<u32>,
    folder: PathBuf,
    removal: Removal,
}

/// The models installed in `model_dir` (ComfyUI's folders) and `on_device_dir` (CPU models).
fn scan(model_dir: &Path, on_device_dir: &Path) -> Vec<Entry> {
    let mut out = Vec::new();
    for m in catalog::catalog().models.iter().filter(|m| FAMILIES.contains(&m.family.as_str())) {
        let jobs: Vec<Job> = [
            (m.inpaint, Job::Remove),
            (m.id == catalog::ModelId::Qwen, Job::Cutout),
            (m.text_to_image, Job::Generate),
            (m.edit, Job::Edit),
            (m.upscale, Job::Upscale),
        ]
        .into_iter()
        .filter_map(|(on, job)| on.then_some(job))
        .collect();
        let entry = |files: Vec<(PathBuf, li_ai::family::FileSpec)>, removal: Removal, detail: String| {
            let verdict = files.iter().map(|(_, f)| li_ai::licence::client_use(f, None)).max_by_key(|v| v.strictness()).unwrap_or(ClientUse::Unreviewed);
            Entry {
                key: m.id.key().to_owned(),
                title: m.label.clone(),
                detail,
                jobs: jobs.clone(),
                verdict,
                licence_url: Some(m.license_url.clone()).filter(|u| !u.is_empty()),
                disk: files.iter().filter_map(|(p, _)| std::fs::metadata(p).ok()).map(|meta| meta.len()).sum(),
                vram: Some(m.vram_gb).filter(|v| *v > 0),
                folder: files.first().and_then(|(p, _)| p.parent()).unwrap_or(model_dir).to_owned(),
                removal,
            }
        };
        match m.origin {
            Origin::Profile => {
                let mut files: Vec<(PathBuf, li_ai::family::FileSpec)> = Vec::new();
                for f in catalog::presets_for(m.id).filter_map(|p| li_ai::download::installed_files(model_dir, p)).flatten() {
                    let path = li_ai::download::target_path(model_dir, &f);
                    if !files.iter().any(|(p, _)| *p == path) {
                        files.push((path, f));
                    }
                }
                if files.is_empty() {
                    continue;
                }
                let used = |p: &&catalog::Preset| p.files.iter().any(|f| files.iter().any(|(_, on_disk)| on_disk.name == f.name));
                let presets = catalog::presets_for(m.id).filter(used).map(|p| p.id()).collect();
                out.push(entry(files, Removal::Presets(presets), m.best_for.clone()));
            }
            Origin::Installed => {
                let Some((folders, name)) = (match m.id.key().split_once(':') {
                    Some(("ckpt", n)) => Some((vec!["checkpoints"], n)),
                    Some(("unet", n)) => Some((vec!["diffusion_models", "unet", "unet_gguf"], n)),
                    _ => None,
                }) else {
                    continue;
                };
                let Some(path) = li_ai::download::listed_file(model_dir, &folders, name) else { continue };
                let spec = li_ai::family::FileSpec { name: name.to_owned(), ..Default::default() };
                let removal = Removal::Listed { folders, name: name.to_owned() };
                let mut e = entry(vec![(path, spec)], removal, tl!("added by you").to_owned());
                e.title = name.rsplit('/').next().unwrap_or(name).to_owned();
                out.push(e);
            }
        }
    }
    for spec in li_seg::MODELS {
        let job = match spec.task {
            li_seg::Task::Subject => Job::Cutout,
            li_seg::Task::Inpaint => Job::Remove,
            li_seg::Task::Upscale => Job::Upscale,
            _ => continue,
        };
        let Some(disk) = li_seg::installed_bytes(on_device_dir, spec) else { continue };
        let verdict =
            catalog::on_device_files(spec.id).and_then(|f| f.installed.first()).map_or(ClientUse::Unreviewed, |f| li_ai::licence::client_use(f, None));
        out.push(Entry {
            key: format!("seg:{}", spec.id),
            title: spec.label.to_owned(),
            detail: tl!("runs on the CPU").to_owned(),
            jobs: vec![job],
            verdict,
            licence_url: None,
            disk,
            vram: None,
            folder: on_device_dir.to_owned(),
            removal: Removal::Seg(spec),
        });
    }
    out
}

fn cleared(v: &ClientUse) -> bool {
    matches!(v, ClientUse::Cleared | ClientUse::ClearedUnder { .. } | ClientUse::OwnerAccepted { .. })
}

fn revenue(usd: u64) -> String {
    if usd >= 1_000_000 && usd.is_multiple_of(1_000_000) { format!("US${}M", usd / 1_000_000) } else { format!("US${usd}") }
}

/// The licence line a model carries everywhere: its words, its dot's colour and what it means.
fn licence_line(v: &ClientUse, t: &Tokens) -> (String, egui::Color32, &'static str) {
    match v {
        ClientUse::Cleared => (tl!("Licence: cleared for client work").into(), t.success, tl!("Outputs may go to paying clients")),
        ClientUse::ClearedUnder { revenue_usd } => (
            li_i18n::fmt(tl!("Licence: cleared under {revenue} revenue"), &[("revenue", &revenue(*revenue_usd))]),
            t.warning,
            tl!("Client work OK below the revenue limit"),
        ),
        ClientUse::OwnerAccepted { .. } => (tl!("Licence: owner-accepted").into(), t.text_faint, tl!("Your recorded reading of the licence")),
        ClientUse::Unreviewed => (tl!("Licence: not cleared for client work").into(), t.danger, tl!("Runs, but keep outputs to personal use")),
        ClientUse::Barred => (tl!("Licence: barred for client work").into(), t.danger, tl!("Its licence bars client use of outputs")),
    }
}

/// The licence chip every list and picker shows for a model: a coloured dot and the licence line
/// in quiet text, so the words carry the meaning and the colour only marks it.
pub fn licence_chip(ui: &mut egui::Ui, verdict: &ClientUse) -> egui::Response {
    let t = Tokens::get(ui.ctx());
    let (text, dot, meaning) = licence_line(verdict, &t);
    let galley = ui.painter().layout_no_wrap(text.clone(), li_ui_kit::fonts::medium(10.5), t.text_faint);
    let (rect, response) = ui.allocate_exact_size(vec2(11.0 + galley.size().x, galley.size().y.max(12.0)), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().circle_filled(egui::pos2(rect.left() + 3.0, rect.center().y), 3.0, dot);
        ui.painter().galley(egui::pos2(rect.left() + 11.0, rect.center().y - galley.size().y / 2.0), galley, t.text_faint);
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, ui.is_enabled(), &text));
    response.on_hover_text(meaning)
}

/// What the licences of `files` leave to the person's own reading, each under the licence's name,
/// which opens its text. A prompt enhancer without a record shows its model's licence.
pub fn licence_notes(ui: &mut egui::Ui, files: &[li_ai::family::FileSpec]) {
    let mut shown: Vec<&str> = Vec::new();
    let mut licences = Vec::new();
    for file in files {
        licences.extend(li_ai::licence::licences(file, None));
        if let Some(model) = li_ai::licence::enhanced_model(file) {
            let text = tl!("{file}: its own licence is not recorded. Its model's licence is {licence}.");
            ui.label(li_i18n::fmt(text, &[("file", &file.name), ("licence", &model.name)]));
            licences.push(model);
        }
    }
    for licence in licences {
        let Some(caveat) = licence.caveat.as_deref().filter(|_| !shown.contains(&licence.name.as_str())) else { continue };
        shown.push(&licence.name);
        if ui.link(&licence.name).on_hover_text(tl!("Read the licence")).clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(&licence.url));
        }
        ui.label(egui::RichText::new(tl!(caveat)).color(Tokens::get(ui.ctx()).text_dim));
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Installed,
    Browse,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum GroupBy {
    #[default]
    Job,
    Licence,
    Size,
}

type Slot<T> = Arc<Mutex<Option<T>>>;

/// A removal asked for outside the library (the browser's installed cards), waiting for it.
static REQUESTED: Mutex<Option<(String, Removal)>> = Mutex::new(None);

/// Moves `target`'s files to the desktop trash the next time the library draws, showing the
/// outcome there; the trash keeps them restorable.
pub fn request_delete(what: String, target: Removal) {
    if let Ok(mut r) = REQUESTED.lock() {
        *r = Some((what, target));
    }
}

/// The library window's state; the app keeps one and calls [`Library::show`] every frame.
#[derive(Default)]
pub struct Library {
    open: bool,
    tab: Tab,
    group: GroupBy,
    /// Only this job's models; `None` lists every job.
    job: Option<Job>,
    show_uncleared: bool,
    show_twice: bool,
    /// Lists only models whose name holds this text.
    search: String,
    expanded: Option<String>,
    entries: Vec<Entry>,
    scanned: Option<Instant>,
    /// The settings read with the last scan.
    settings: AiSettings,
    /// The bytes deleting the expanded row frees, by model key, until the next scan.
    freed: Option<(String, u64)>,
    deleting: Option<Slot<String>>,
    note: Option<String>,
}

impl Library {
    /// Opens the library on `job`'s models, or on every job.
    pub fn open(&mut self, job: Option<Job>) {
        self.open = true;
        self.tab = Tab::Installed;
        self.job = job;
        self.scanned = None;
        self.note = None;
    }

    /// Opens the browser's LoRA list for `family`, the base model a panel has selected.
    pub fn open_loras(&mut self, family: &str) {
        self.open = true;
        self.tab = Tab::Browse;
        model_browser::open_loras(family);
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The page, drawn in place of the editor while open; call once per frame. The Editor button
    /// and Esc close it.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        if !self.open {
            return;
        }
        let ctx = ui.ctx().clone();
        if self.deleting.is_none()
            && let Some((what, target)) = REQUESTED.lock().ok().and_then(|mut r| r.take())
        {
            self.deleting = Some(delete(what, target));
        }
        if let Some(note) = self.deleting.as_ref().and_then(|d| d.lock().ok()?.take()) {
            self.deleting = None;
            self.note = Some(note);
            self.scanned = None;
            crate::services().refresh();
        }
        if self.scanned.is_none_or(|at| at.elapsed() > Duration::from_secs(2)) {
            self.settings = AiSettings::load();
            self.entries = if self.settings.is_remote() { Vec::new() } else { scan(&self.settings.model_dir(), &AiSettings::cached_model_dir()) };
            self.freed = None;
            self.scanned = Some(Instant::now());
        }
        let settings = self.settings.clone();
        let t = Tokens::get(&ctx);
        egui::Frame::new().fill(t.chrome).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                if widgets::secondary_button(ui, tl!("Editor"), 0.0).on_hover_text(tl!("Back to the editor (Esc)")).clicked() {
                    self.open = false;
                }
                ui.label(RichText::new(tl!("Models")).font(li_ui_kit::fonts::semibold(14.0)).color(t.text));
            });
        });
        li_ui_kit::widgets::separator(ui, li_ui_kit::widgets::Profile::Editor, None);
        self.content(ui, &t, &settings);
        if !ctx.egui_wants_keyboard_input() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.open = false;
        }
        if self.deleting.is_some() || !model_browser::downloads().is_empty() {
            ctx.request_repaint_after(Duration::from_millis(300));
        }
    }

    fn content(&mut self, ui: &mut egui::Ui, t: &Tokens, settings: &AiSettings) {
        egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let installed = li_i18n::fmt(tl!("Installed {n}"), &[("n", &self.entries.len().to_string())]);
                let tabs = [Tab::Installed, Tab::Browse];
                if let Some(i) = li_ui_kit::widgets::segmented_bar(ui, &[(&installed, ""), (tl!("Browse"), "")], usize::from(self.tab == Tab::Browse)) {
                    self.tab = tabs[i];
                }
                if self.tab == Tab::Installed {
                    let hint = tl!("Search installed models");
                    ui.add(egui::TextEdit::singleline(&mut self.search).hint_text(hint).desired_width(220.0)).on_hover_text(hint);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::secondary_button(ui, "Open models folder", 0.0).clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(format!("file://{}", settings.model_dir().display())));
                        }
                        let groups = [GroupBy::Job, GroupBy::Licence, GroupBy::Size];
                        let items = [(tl!("Job"), ""), (tl!("Licence"), ""), (tl!("Size"), "")];
                        if let Some(i) = li_ui_kit::widgets::segmented_bar(ui, &items, groups.iter().position(|&g| g == self.group).unwrap_or(0)) {
                            self.group = groups[i];
                        }
                        ui.label(RichText::new(tl!("Group by")).color(t.text_dim));
                    });
                }
            });
        });
        if self.tab == Tab::Browse {
            model_browser::browse(ui, FAMILIES);
            return;
        }
        let full = ui.available_size();
        let footer = 30.0;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            // Wide enough for its longest checkbox, which does not wrap.
            let side = 240.0;
            let right = 300.0;
            let h = full.y - footer;
            ui.allocate_ui_with_layout(vec2(side, h), egui::Layout::top_down(egui::Align::LEFT), |ui| {
                ui.painter().rect_filled(ui.max_rect(), 0.0, t.dock);
                egui::Frame::new().inner_margin(egui::Margin::same(12)).show(ui, |ui| {
                    ui.set_width(side - 24.0);
                    self.filters(ui, t);
                });
            });
            ui.allocate_ui_with_layout(vec2(full.x - side - right, h), egui::Layout::top_down(egui::Align::LEFT), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                egui::ScrollArea::vertical().id_salt("library-models").auto_shrink([false, false]).show(ui, |ui| {
                    egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| self.table(ui, t, settings));
                });
            });
            ui.allocate_ui_with_layout(vec2(right, h), egui::Layout::top_down(egui::Align::LEFT), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.painter().rect_filled(ui.max_rect(), 0.0, t.dock);
                egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 12)).show(ui, |ui| {
                    ui.set_width(right - 24.0);
                    downloads(ui, t);
                    ui.add_space(14.0);
                    widgets::section_label(ui, "LICENCE LINES");
                    for v in [
                        ClientUse::Cleared,
                        ClientUse::ClearedUnder { revenue_usd: 1_000_000 },
                        ClientUse::OwnerAccepted { adr: String::new() },
                        ClientUse::Unreviewed,
                    ] {
                        licence_chip(ui, &v);
                        ui.label(RichText::new(licence_line(&v, t).2).size(11.0).color(t.text_dim));
                        ui.add_space(4.0);
                    }
                });
            });
        });
        let line =
            if settings.is_remote() { tl!("The model folder is on the ComfyUI computer; manage its models there.").into() } else { self.folder_line(settings) };
        egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 6)).show(ui, |ui| {
            ui.label(RichText::new(line).size(11.0).color(t.text_dim));
        });
    }

    /// The footer: how many models, their size, the folder and its free space.
    fn folder_line(&self, settings: &AiSettings) -> String {
        let total: u64 = self.entries.iter().map(|e| e.disk).sum();
        let dir = settings.model_dir();
        let line = li_i18n::fmt(
            &li_i18n::trn(
                li_i18n::current(),
                self.entries.len() as u64,
                "{n} model installed - {size} in {folder} (shared with Local Image)",
                "{n} models installed - {size} in {folder} (shared with Local Image)",
            ),
            &[("n", &self.entries.len().to_string()), ("size", &li_ai::download::human_bytes(total)), ("folder", &dir.display().to_string())],
        );
        match li_ai::download::free_space(&dir) {
            Some(free) => li_i18n::fmt(tl!("{line} - {free} free"), &[("line", &line), ("free", &li_ai::download::human_bytes(free))]),
            None => line,
        }
    }

    fn filters(&mut self, ui: &mut egui::Ui, t: &Tokens) {
        widgets::section_label(ui, "JOBS");
        let count = |job: Option<Job>| self.entries.iter().filter(|e| job.is_none_or(|j| e.jobs.contains(&j))).count().to_string();
        if widgets::nav_row(ui, "layers", None, tl!("All jobs"), &count(None), self.job.is_none()).clicked() {
            self.job = None;
        }
        for job in Job::ALL {
            if widgets::nav_row(ui, job.icon(), None, job.label(), &count(Some(job)), self.job == Some(job)).clicked() {
                self.job = Some(job);
            }
        }
        ui.add_space(12.0);
        widgets::section_label(ui, "SHOW");
        widgets::checkbox(ui, &mut self.show_uncleared, "Not cleared models");
        widgets::checkbox(ui, &mut self.show_twice, "Show models listed under two jobs");
        ui.add_space(8.0);
        for note in [
            tl!("Job counts include a model under each job it serves. All jobs counts each model once."),
            tl!("LoRAs live with their base model. Open them from the Generate or Edit panel."),
        ] {
            ui.add(egui::Label::new(RichText::new(note).size(11.0).color(t.text_dim)).wrap());
        }
    }

    fn table(&mut self, ui: &mut egui::Ui, t: &Tokens, settings: &AiSettings) {
        if let Some(note) = &self.note {
            ui.label(RichText::new(note).color(t.text_dim));
        }
        let shown: Vec<Entry> = self
            .entries
            .iter()
            .filter(|e| self.show_uncleared || cleared(&e.verdict))
            .filter(|e| self.job.is_none_or(|j| e.jobs.contains(&j)))
            .filter(|e| self.search.trim().is_empty() || e.title.to_lowercase().contains(&self.search.trim().to_lowercase()))
            .cloned()
            .collect();
        if shown.is_empty() {
            let msg = match (settings.is_remote(), self.job) {
                (true, _) => "",
                (false, Some(_)) => tl!("No models for this job yet. Find one in Browse."),
                (false, None) => tl!("No models yet. Find one in Browse."),
            };
            ui.label(RichText::new(msg).color(t.text_dim));
            return;
        }
        let groups: Vec<(String, Vec<(Entry, Option<Job>)>)> = match self.group {
            GroupBy::Job => Job::ALL
                .into_iter()
                .filter(|j| self.job.is_none_or(|only| only == *j))
                .map(|job| {
                    let rows = shown
                        .iter()
                        .filter(|e| e.jobs.first() == Some(&job) || ((self.show_twice || self.job == Some(job)) && e.jobs.contains(&job)))
                        .map(|e| (e.clone(), e.jobs.first().filter(|first| **first != job).copied()))
                        .collect();
                    (job.label().to_owned(), rows)
                })
                .collect(),
            GroupBy::Licence => [
                ClientUse::Cleared,
                ClientUse::ClearedUnder { revenue_usd: 0 },
                ClientUse::OwnerAccepted { adr: String::new() },
                ClientUse::Unreviewed,
                ClientUse::Barred,
            ]
            .iter()
            .map(|v| {
                let rows = shown.iter().filter(|e| std::mem::discriminant(&e.verdict) == std::mem::discriminant(v)).map(|e| (e.clone(), None)).collect();
                let title =
                    if matches!(v, ClientUse::ClearedUnder { .. }) { tl!("Licence: cleared under a revenue limit").to_owned() } else { licence_line(v, t).0 };
                (title, rows)
            })
            .collect(),
            GroupBy::Size => {
                let mut rows: Vec<(Entry, Option<Job>)> = shown.iter().map(|e| (e.clone(), None)).collect();
                rows.sort_by_key(|(e, _)| std::cmp::Reverse(e.disk));
                vec![(tl!("Largest first").to_owned(), rows)]
            }
        };
        let gpu = crate::services().status().gpu.map(|g| g.vram_total as f64 / 1e9);
        column_titles(ui, t);
        for (title, rows) in groups.into_iter().filter(|(_, rows)| !rows.is_empty()) {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(&title).size(14.0).strong().color(t.text));
                ui.label(RichText::new(li_i18n::trn(li_i18n::current(), rows.len() as u64, "{n} model", "{n} models")).color(t.text_dim));
            });
            li_ui_kit::widgets::separator(ui, li_ui_kit::widgets::Profile::Editor, None);
            for (e, also) in rows {
                self.row(ui, t, &e, also, gpu);
            }
        }
    }

    fn row(&mut self, ui: &mut egui::Ui, t: &Tokens, e: &Entry, also: Option<Job>, gpu: Option<f64>) {
        let id = format!("{}:{}", e.key, also.map_or("", Job::label));
        let open = self.expanded.as_deref() == Some(id.as_str());
        let disk = if also.is_some() { tl!("shared").to_owned() } else { li_ai::download::human_bytes(e.disk) };
        let vram = e.vram.map_or_else(|| tl!("CPU").to_owned(), |v| format!("{v} GB"));
        let detail = match also {
            Some(first) => li_i18n::fmt(tl!("same files as {job}"), &[("job", first.label())]),
            None => e.detail.clone(),
        };
        let [licence_x, disk_x, vram_x] = column_x(ui);
        let r = ui
            .horizontal(|ui| {
                let (chevron, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                li_ui_kit::icons::paint(ui, chevron, if open { "chevron-down" } else { "chevron-right" }, 13.0, t.text_faint);
                ui.vertical(|ui| {
                    ui.set_width((licence_x - ui.cursor().left() - ui.spacing().item_spacing.x).max(80.0));
                    ui.add(egui::Label::new(RichText::new(&e.title).strong().color(t.text)).truncate());
                    ui.add(egui::Label::new(RichText::new(&detail).size(11.0).color(t.text_dim)).truncate());
                });
                skip_to(ui, licence_x);
                licence_chip(ui, &e.verdict);
                skip_to(ui, disk_x);
                ui.label(RichText::new(disk).color(t.text_dim));
                skip_to(ui, vram_x);
                ui.label(RichText::new(vram).color(t.text_dim));
            })
            .response
            .interact(Sense::click());
        let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
        r.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, open, &e.title));
        if r.clicked() {
            self.expanded = if open { None } else { Some(id) };
        }
        if open {
            egui::Frame::new().fill(t.field).corner_radius(t.radius_sm).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.details(ui, t, e, gpu);
            });
        }
        ui.add_space(4.0);
    }

    fn details(&mut self, ui: &mut egui::Ui, t: &Tokens, e: &Entry, gpu: Option<f64>) {
        let (_, _, meaning) = licence_line(&e.verdict, t);
        let label = |ui: &mut egui::Ui, name: &str| {
            ui.add_sized(vec2(90.0, 16.0), egui::Label::new(RichText::new(tl!(name)).size(11.0).color(t.text_dim)));
        };
        ui.horizontal(|ui| {
            label(ui, "Licence");
            ui.label(RichText::new(meaning).color(t.text));
            if let Some(url) = &e.licence_url
                && ui.link(tl!("Read licence")).clicked()
            {
                ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            }
        });
        ui.horizontal(|ui| {
            label(ui, "Disk");
            ui.label(RichText::new(li_ai::download::human_bytes(e.disk)).color(t.text));
        });
        ui.horizontal(|ui| {
            label(ui, "VRAM need");
            let need = match (e.vram, gpu) {
                (None, _) => tl!("Runs on the CPU").to_owned(),
                (Some(v), Some(g)) if f64::from(v) <= g => {
                    li_i18n::fmt(tl!("{need} GB, fits your {gpu} GB GPU"), &[("need", &v.to_string()), ("gpu", &format!("{g:.0}"))])
                }
                (Some(v), Some(g)) => li_i18n::fmt(tl!("{need} GB, more than your {gpu} GB GPU"), &[("need", &v.to_string()), ("gpu", &format!("{g:.0}"))]),
                (Some(v), None) => format!("{v} GB"),
            };
            ui.label(RichText::new(need).color(t.text));
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if widgets::secondary_button(ui, "Show in folder", 0.0).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(format!("file://{}", e.folder.display())));
            }
            let busy = self.deleting.is_some();
            let trash = li_ai::trash::available();
            let reason = if busy {
                Some(tl!("Wait for the current deletion to finish."))
            } else if !trash {
                Some(tl!("There is no desktop trash here; delete the files in the model folder yourself."))
            } else {
                None
            };
            let r = ui.add_enabled_ui(reason.is_none(), |ui| widgets::secondary_button(ui, "Delete", 0.0)).inner;
            let r = if let Some(reason) = reason { li_ui_kit::widgets::disabled_reason_tooltip(r, reason) } else { r };
            let bytes = match &self.freed {
                Some((key, bytes)) if *key == e.key => *bytes,
                _ => {
                    let (bytes, _) = crate::removal::plan(&e.removal);
                    self.freed = Some((e.key.clone(), bytes));
                    bytes
                }
            };
            ui.label(
                RichText::new(li_i18n::fmt(tl!("Moves {size} to the desktop trash"), &[("size", &li_ai::download::human_bytes(bytes))]))
                    .size(11.0)
                    .color(t.text_dim),
            );
            if r.clicked() {
                self.deleting = Some(delete(e.title.clone(), e.removal.clone()));
            }
        });
    }
}

/// Where the licence, disk and VRAM columns start, measured from the list's right edge so the
/// titles and every row put them at the same x.
fn column_x(ui: &egui::Ui) -> [f32; 3] {
    let vram = ui.max_rect().right() - 76.0;
    let disk = vram - 74.0;
    [disk - 240.0, disk, vram]
}

/// Moves a horizontal layout's cursor to `x`, unless it is already past it.
fn skip_to(ui: &mut egui::Ui, x: f32) {
    ui.add_space((x - ui.cursor().left()).max(0.0));
}

/// The row of column titles above the groups, at the widths each row's columns take.
fn column_titles(ui: &mut egui::Ui, t: &Tokens) {
    let title = |s: &str| RichText::new(s).size(11.0).strong().color(t.text_dim);
    let [licence_x, disk_x, vram_x] = column_x(ui);
    ui.horizontal(|ui| {
        // Past the rows' chevron.
        ui.add_space(16.0 + ui.spacing().item_spacing.x);
        ui.label(title(tl!("Model")));
        skip_to(ui, licence_x);
        ui.label(title(tl!("Licence")));
        skip_to(ui, disk_x);
        ui.label(title(tl!("Disk")));
        skip_to(ui, vram_x);
        ui.label(title(tl!("VRAM need")));
    });
}

/// Moves the model's files to the desktop trash on a worker; the slot gets the outcome to show.
fn delete(title: String, target: Removal) -> Slot<String> {
    let slot: Slot<String> = Arc::new(Mutex::new(None));
    let out = slot.clone();
    let lang = li_i18n::current();
    let name = title.clone();
    let work = move || {
        li_i18n::set_current(lang);
        let note = outcome(&name, crate::removal::remove(&target, &|p| li_ai::trash::move_to_trash(p).map(|_| ())));
        if let Ok(mut o) = out.lock() {
            *o = Some(note);
        }
    };
    if let Err(e) = std::thread::Builder::new().name("model-delete".into()).spawn(work)
        && let Ok(mut o) = slot.lock()
    {
        *o = Some(outcome(&title, Err(e.into())));
    }
    slot
}

/// The note a deletion leaves.
fn outcome(title: &str, removed: anyhow::Result<(u64, Vec<String>)>) -> String {
    match removed {
        Ok((freed, kept)) => {
            let note = li_i18n::fmt(tl!("Moved {name} to the trash ({size} freed)"), &[("name", title), ("size", &li_ai::download::human_bytes(freed))]);
            if kept.is_empty() { note } else { format!("{note} · {}", li_i18n::fmt(tl!("kept {files}"), &[("files", &kept.join(", "))])) }
        }
        Err(e) => li_i18n::fmt(tl!("Couldn't delete {name}: {error}"), &[("name", title), ("error", &format!("{e:#}"))]),
    }
}

/// The browser's installs that are running, paused or failed, with their controls.
fn downloads(ui: &mut egui::Ui, t: &Tokens) {
    let list = model_browser::downloads();
    ui.horizontal(|ui| {
        widgets::section_label(ui, "Downloads");
        let active = list.iter().filter(|d| matches!(d.state, DownloadState::Running { .. })).count();
        ui.label(RichText::new(li_i18n::fmt(tl!("{n} active"), &[("n", &active.to_string())])).size(11.0).color(t.text_dim));
    });
    if list.is_empty() {
        ui.label(RichText::new(tl!("Nothing downloading. Install models from Browse.")).size(11.0).color(t.text_dim));
    }
    for d in list {
        ui.add_space(6.0);
        ui.label(RichText::new(&d.title).strong().color(t.text));
        licence_chip(ui, &d.verdict);
        let human = li_ai::download::human_bytes;
        let fraction = d.done as f32 / d.total.max(1) as f32;
        match &d.state {
            DownloadState::Running { rate, resumed_at } => {
                ui.add(egui::ProgressBar::new(fraction).desired_width(ui.available_width()).text(li_i18n::fmt(
                    tl!("{done} of {total} - {percent}%"),
                    &[("done", &human(d.done)), ("total", &human(d.total)), ("percent", &format!("{:.0}", fraction * 100.0))],
                )));
                if let Some(rate) = rate.filter(|r| *r > 0.0) {
                    let left = d.total.saturating_sub(d.done) as f64 / rate;
                    let line = li_i18n::fmt(
                        tl!("{speed}/s - {minutes} min left"),
                        &[("speed", &human(rate as u64)), ("minutes", &format!("{:.0}", (left / 60.0).ceil()))],
                    );
                    ui.label(RichText::new(line).size(11.0).color(t.text_dim));
                }
                if *resumed_at > 0 {
                    ui.label(RichText::new(li_i18n::fmt(tl!("Resumed at {size}"), &[("size", &human(*resumed_at))])).size(11.0).color(t.text_dim));
                }
                ui.horizontal(|ui| {
                    if widgets::secondary_button(ui, "Pause", 0.0).clicked() {
                        model_browser::pause(&d.id);
                    }
                    if widgets::secondary_button(ui, "Cancel", 0.0).clicked() {
                        model_browser::cancel(&d.id);
                    }
                });
            }
            DownloadState::Paused => {
                let line = li_i18n::fmt(tl!("Paused at {done} of {total}"), &[("done", &human(d.done)), ("total", &human(d.total))]);
                ui.label(RichText::new(line).size(11.0).color(t.text_dim));
                ui.horizontal(|ui| {
                    if widgets::secondary_button(ui, "Resume", 0.0).clicked() {
                        model_browser::resume(&d.id);
                    }
                    if widgets::secondary_button(ui, "Cancel", 0.0).clicked() {
                        model_browser::cancel(&d.id);
                    }
                });
            }
            DownloadState::Failed(error) => {
                ui.add(egui::Label::new(RichText::new(error).size(11.0).color(t.warning)).wrap());
                ui.horizontal(|ui| {
                    if widgets::secondary_button(ui, "Retry", 0.0).clicked() {
                        model_browser::resume(&d.id);
                    }
                    if widgets::secondary_button(ui, "Cancel", 0.0).clicked() {
                        model_browser::cancel(&d.id);
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests;
