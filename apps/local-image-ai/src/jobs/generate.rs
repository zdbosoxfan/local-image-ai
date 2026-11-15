//! Generate: a new image from a prompt, with Draft & Refine and LoRAs.
//!
//! Draft renders a few quick images at half size, one seed apart, with the draft model. Refine
//! resamples the picked draft, or the open image, at full size with the refine model. Results stay
//! here until the user opens one as an image, adds it as a layer or sends it to Upscale.

mod picker;

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use egui::{Key, KeyboardShortcut, Modifiers, RichText};
use image::imageops::FilterType;
use image::{DynamicImage, RgbaImage};
use li_ai::family::Sizes;
use li_ai::ops::{Generated, new_seed};
use li_ai::workflows::LoraUse;
use li_ai::{GenerateMode, GenerateRequest, ModelId};
use li_i18n::{fmt, tl};
use li_ui_kit::theme::Tokens;
use li_ui_kit::widgets::{self, Profile, SelectionStyle, selection};
use photocraft_codecs::{ChannelLayout, Image};
use serde_json::Value;

use crate::app::{AppState, Finished, Outcome, Running};
use crate::jobs::{Job, JobKind};
use crate::tools::ToolKind;

pub use picker::models;

/// The most LoRAs one run takes.
const MAX_LORAS: usize = 3;
/// Requested sizes; each model renders the largest size of the same shape it supports.
const SIZES: [(&str, u32, u32); 3] = [("3:2", 2400, 1600), ("4:5", 1600, 2000), ("16:9", 2560, 1440)];
/// References are kept at this long side; the models work near 1 MP.
const REFERENCE_SIDE: u32 = 1536;

/// What Refine starts from.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Source {
    #[default]
    Prompt,
    OpenImage,
}

/// Which run the next [`Job::run`] starts.
#[derive(Clone, Copy, Default)]
enum Stage {
    #[default]
    Draft,
    Refine,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Compare {
    #[default]
    TwoPane,
    Draft,
    Refined,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Layer,
    Open,
    Upscale,
    Discard,
}

/// The refine pass's sampling, kept per refine model.
#[derive(Clone, Copy)]
struct RefineControls {
    steps: u32,
    guidance: f32,
    denoise: f32,
    /// Steps, guidance and denoise the user changed; the others follow li-ai's verified recipe.
    edited: [bool; 3],
}

impl RefineControls {
    fn defaults(model: ModelId) -> Self {
        if let Some(d) = li_ai::refine::model_defaults(model) {
            return Self { steps: d.steps, guidance: d.cfg, denoise: d.denoise, edited: [false; 3] };
        }
        let info = model.info();
        let denoise = li_ai::catalog::refine_default_denoise(model);
        Self { steps: info.steps.default as u32, guidance: info.guidance.default, denoise, edited: [false; 3] }
    }
}

/// An image with its texture, uploaded the first time it is drawn.
pub struct Picture {
    pub image: RgbaImage,
    texture: Option<egui::TextureHandle>,
}

impl Picture {
    fn new(image: RgbaImage) -> Self {
        Self { image, texture: None }
    }

    /// Draws the image as large as fits in `size`, keeping its shape.
    fn show(&mut self, ui: &mut egui::Ui, size: egui::Vec2, alt: &str) -> egui::Response {
        let image = &self.image;
        let texture = self.texture.get_or_insert_with(|| {
            let pixels = egui::ColorImage::from_rgba_unmultiplied([image.width() as usize, image.height() as usize], image.as_raw());
            ui.ctx().load_texture("generate-picture", pixels, egui::TextureOptions::LINEAR)
        });
        ui.add(egui::Image::from_texture(&*texture).max_size(size).alt_text(alt))
    }
}

/// A draft or refined image.
pub struct Shot {
    pub picture: Picture,
    pub seed: u64,
    /// Model, steps, size and time, as the pane header shows them.
    caption: String,
    /// What recreates it: the parameters ComfyUI ran.
    recipe: Value,
}

impl Shot {
    fn new(generated: Generated, request: &GenerateRequest, elapsed: Duration) -> Self {
        let (width, height) = generated.image.dimensions();
        let steps = fmt(tl!("{n} steps"), &[("n", &request.steps.to_string())]);
        let caption = format!("{} - {steps} - {width} x {height} - {:.1} s", request.model.info().label, elapsed.as_secs_f32());
        Self { picture: Picture::new(generated.image), seed: request.seed, caption, recipe: generated.parameters }
    }
}

enum Delivery {
    Draft(Shot),
    Refined(Shot),
}

pub struct Generate {
    prompt: String,
    source: Source,
    draft_model: ModelId,
    refine_model: ModelId,
    draft_count: u32,
    refine: BTreeMap<ModelId, RefineControls>,
    references: Vec<Picture>,
    /// Only LoRAs made for the draft model's family.
    loras: Vec<LoraUse>,
    /// Index into [`SIZES`]; one past the end is the custom size.
    size: usize,
    custom: (u32, u32),
    seed: u64,
    keep_seed: bool,
    next: Stage,
    /// Results of the running job, as they finish.
    inbox: Option<Receiver<Delivery>>,
    drafts: Vec<Shot>,
    picked: usize,
    refined: Option<Shot>,
    compare: Compare,
    /// Names new documents "Untitled generate 1", "2", ...
    opened: u32,
}

impl Default for Generate {
    fn default() -> Self {
        Self {
            prompt: String::new(),
            source: Source::Prompt,
            draft_model: ModelId::Klein4B,
            refine_model: ModelId::Klein9B,
            draft_count: 4,
            refine: BTreeMap::new(),
            references: Vec::new(),
            loras: Vec::new(),
            size: 0,
            custom: (1024, 1024),
            seed: new_seed(),
            keep_seed: true,
            next: Stage::Draft,
            inbox: None,
            drafts: Vec::new(),
            picked: 0,
            refined: None,
            compare: Compare::TwoPane,
            opened: 0,
        }
    }
}

impl Generate {
    pub fn drafts(&self) -> &[Shot] {
        &self.drafts
    }

    /// Takes the results that arrived since the last frame.
    fn collect(&mut self) {
        let Some(inbox) = &self.inbox else { return };
        for delivery in inbox.try_iter() {
            match delivery {
                Delivery::Draft(shot) => self.drafts.push(shot),
                Delivery::Refined(shot) => self.refined = Some(shot),
            }
        }
    }

    /// The refine model's controls; unedited fields show the recipe's values once discovery finds it.
    fn controls(&mut self) -> &mut RefineControls {
        let model = self.refine_model;
        let defaults = RefineControls::defaults(model);
        let controls = self.refine.entry(model).or_insert(defaults);
        let [steps, guidance, denoise] = controls.edited;
        if !steps {
            controls.steps = defaults.steps;
        }
        if !guidance {
            controls.guidance = defaults.guidance;
        }
        if !denoise {
            controls.denoise = defaults.denoise;
        }
        controls
    }

    fn requested_size(&self) -> (u32, u32) {
        SIZES.get(self.size).map_or(self.custom, |&(_, w, h)| (w, h))
    }

    /// The prompt and the LoRAs that fit `model`; references go to drafts only.
    fn base_request(&self, model: ModelId) -> GenerateRequest {
        let mut request = GenerateRequest::new(model, self.prompt.trim());
        request.loras = self.loras.iter().filter(|l| picker::fits(model, &l.name)).cloned().collect();
        request
    }

    fn draft_requests(&self) -> Vec<GenerateRequest> {
        let (width, height) = self.requested_size();
        let (width, height) = fit((width / 2, height / 2), &self.draft_model.info().resolved.sizes);
        (0..u64::from(self.draft_count))
            .map(|i| {
                let mut request = self.base_request(self.draft_model);
                request.references = self.references.iter().map(|p| p.image.clone()).collect();
                (request.width, request.height, request.seed) = (width, height, self.seed.wrapping_add(i));
                request
            })
            .collect()
    }

    /// The refine pass for an image of `target`'s shape; the worker adds the source pixels.
    fn refine_request(&self, target: (u32, u32), seed: u64) -> GenerateRequest {
        let controls = self.refine.get(&self.refine_model).copied().unwrap_or_else(|| RefineControls::defaults(self.refine_model));
        let mut request = self.base_request(self.refine_model);
        request.mode = GenerateMode::Refine;
        (request.width, request.height) = fit(target, &self.refine_model.info().resolved.sizes);
        (request.seed, request.steps, request.guidance, request.denoise) = (seed, controls.steps, controls.guidance, controls.denoise);
        request.refine_defaults = controls.edited.map(|edited| !edited);
        request
    }

    fn start_drafts(&mut self, ctx: &egui::Context) -> anyhow::Result<Running> {
        if self.source == Source::OpenImage {
            anyhow::bail!(tl!("Drafts start from a prompt: choose From prompt"));
        }
        let requests = self.draft_requests();
        if let Some(first) = requests.first() {
            first.validate()?;
        }
        let label = fmt(tl!("Generate - {model}"), &[("model", &self.draft_model.info().label)]);
        let (sender, inbox) = mpsc::channel();
        (self.inbox, self.picked, self.refined) = (Some(inbox), 0, None);
        self.drafts.clear();
        let repaint = ctx.clone();
        Ok(Running::spawn(ctx, label, move |control| {
            let ai = li_ai::service();
            for request in requests {
                let started = Instant::now();
                let shot = Shot::new(ai.generate_detailed(&request, control)?, &request, started.elapsed());
                // A closed inbox means the app has quit.
                if sender.send(Delivery::Draft(shot)).is_err() {
                    break;
                }
                repaint.request_repaint();
            }
            Ok(Outcome::Kept)
        }))
    }

    /// The image Refine starts from, the size to render it at and the seed.
    fn refine_input(&self, state: &AppState) -> anyhow::Result<(RgbaImage, (u32, u32), u64)> {
        match self.source {
            Source::Prompt => {
                let shot = self.drafts.get(self.picked).context(tl!("Draft first, then pick the draft to refine"))?;
                Ok((shot.picture.image.clone(), self.requested_size(), if self.keep_seed { shot.seed } else { self.seed }))
            }
            Source::OpenImage => {
                let flat = state.doc().context(tl!("Open an image to refine"))?.doc.flatten();
                let (width, height) = flat.dimensions();
                let image = RgbaImage::from_raw(width, height, flat.to_rgba8()).context("the flattened image has the wrong size")?;
                Ok((image, (width, height), self.seed))
            }
        }
    }

    fn start_refine(&mut self, ctx: &egui::Context, state: &AppState) -> anyhow::Result<Running> {
        let (source, target, seed) = self.refine_input(state)?;
        let mut request = self.refine_request(target, seed);
        let label = fmt(tl!("Refine - {model}"), &[("model", &self.refine_model.info().label)]);
        let (sender, inbox) = mpsc::channel();
        (self.inbox, self.refined) = (Some(inbox), None);
        Ok(Running::spawn(ctx, label, move |control| {
            request.source = Some(fill(&source, request.width, request.height));
            request.validate()?;
            let started = Instant::now();
            let shot = Shot::new(li_ai::service().generate_detailed(&request, control)?, &request, started.elapsed());
            // A closed inbox means the app has quit and nobody is waiting.
            let _sent = sender.send(Delivery::Refined(shot));
            Ok(Outcome::Kept)
        }))
    }

    fn request_run(&mut self, stage: Stage, state: &mut AppState) {
        self.next = stage;
        state.run_requested = true;
    }

    /// Ctrl+Enter drafts and Ctrl+Shift+Enter refines, even while typing the prompt.
    fn shortcuts(&mut self, ui: &egui::Ui, state: &mut AppState) {
        let (draft, refine) = ui.input_mut(|i| {
            // Shift first: the plain shortcut also matches with Shift held.
            let refine = i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::Enter));
            (i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Enter)), refine)
        });
        if refine {
            self.request_run(Stage::Refine, state);
        } else if draft {
            self.request_run(Stage::Draft, state);
        }
    }

    /// The prompt, under the panes.
    fn prompt(&mut self, ui: &mut egui::Ui) {
        let label = ui.label(RichText::new(tl!("Prompt")).color(Tokens::get(ui.ctx()).text_dim));
        let edit = egui::TextEdit::multiline(&mut self.prompt).desired_rows(3).desired_width(f32::INFINITY).hint_text(tl!("Describe the image"));
        ui.add(edit).labelled_by(label.id);
    }

    fn run_buttons(&mut self, ui: &mut egui::Ui, state: &mut AppState) {
        ui.horizontal(|ui| {
            let draft = fmt(tl!("Draft {n}"), &[("n", &self.draft_count.to_string())]);
            if ui.add_enabled_ui(self.source == Source::Prompt, |ui| widgets::primary_button(ui, &draft, 0.0)).inner.clicked() {
                self.request_run(Stage::Draft, state);
            }
            let (refine, can_refine) = match self.source {
                Source::Prompt => (fmt(tl!("Refine draft {n}"), &[("n", &(self.picked + 1).to_string())]), !self.drafts.is_empty()),
                Source::OpenImage => (tl!("Refine open image").to_owned(), state.doc().is_some()),
            };
            if ui.add_enabled_ui(can_refine, |ui| widgets::secondary_button(ui, &refine, 0.0)).inner.clicked() {
                self.request_run(Stage::Refine, state);
            }
        });
    }

    /// The Draft and Refined panes over the prompt, drawn in place of the canvas.
    pub fn workspace(&mut self, ui: &mut egui::Ui, state: &mut AppState) {
        self.collect();
        egui::Frame::new().inner_margin(12.0).show(ui, |ui| self.workspace_inside(ui, state));
    }

    fn workspace_inside(&mut self, ui: &mut egui::Ui, state: &mut AppState) {
        ui.horizontal(|ui| {
            let modes = [Compare::TwoPane, Compare::Draft, Compare::Refined];
            let items = [(tl!("Two-pane"), ""), (tl!("Draft"), ""), (tl!("Refined"), "")];
            if let Some(i) = widgets::segmented_bar(ui, &items, modes.iter().position(|&m| m == self.compare).unwrap_or(0)) {
                self.compare = modes[i];
            }
        });
        // Leaves room for the prompt and the facts row under the panes.
        let height = (ui.available_height() - 170.0).max(120.0);
        match self.compare {
            Compare::TwoPane => ui.columns(2, |columns| {
                pane(&mut columns[0], height, |ui, height| self.draft_pane(ui, height));
                pane(&mut columns[1], height, |ui, height| self.refined_pane(ui, height, state));
            }),
            Compare::Draft => pane(ui, height, |ui, height| self.draft_pane(ui, height)),
            Compare::Refined => pane(ui, height, |ui, height| self.refined_pane(ui, height, state)),
        }
        ui.add_space(8.0);
        self.prompt(ui);
        self.run_buttons(ui, state);
        let t = Tokens::get(ui.ctx());
        let (width, height) = fit(self.requested_size(), &self.refine_model.info().resolved.sizes);
        let mut facts = vec![fmt(tl!("{n} references"), &[("n", &self.references.len().to_string())])];
        facts.extend(self.loras.iter().map(|l| {
            let strength = format!("{:.2}", l.strength);
            fmt(tl!("LoRA: {name} {strength}"), &[("name", &li_ai::inventory::label_for(&l.name)), ("strength", &strength)])
        }));
        facts.push(fmt(tl!("Seed {seed}"), &[("seed", &self.seed.to_string())]));
        facts.push(format!("{width} x {height}"));
        facts.push(tl!("Ctrl+Enter drafts, Ctrl+Shift+Enter refines").to_owned());
        ui.horizontal_wrapped(|ui| {
            for fact in facts {
                ui.label(RichText::new(fact).font(li_ui_kit::fonts::medium(11.0)).color(t.text_dim));
            }
        });
    }

    fn draft_pane(&mut self, ui: &mut egui::Ui, height: f32) {
        let t = Tokens::get(ui.ctx());
        let count = self.drafts.len();
        let Some(shot) = self.drafts.get_mut(self.picked) else {
            let start = fmt(tl!("Describe the image below, then Draft {n} to start"), &[("n", &self.draft_count.to_string())]);
            empty_state(ui, tl!("Draft"), &start, height);
            return;
        };
        let title = fmt(tl!("Draft {n} of {count}"), &[("n", &(self.picked + 1).to_string()), ("count", &count.to_string())]);
        ui.label(RichText::new(title).color(t.text));
        ui.label(RichText::new(&shot.caption).font(li_ui_kit::fonts::medium(11.0)).color(t.text_dim));
        shot.picture.show(ui, egui::vec2(ui.available_width(), height), tl!("Draft"));
        ui.horizontal(|ui| {
            for (i, draft) in self.drafts.iter().enumerate() {
                let hover = fmt(tl!("Draft {n}, seed {seed}"), &[("n", &(i + 1).to_string()), ("seed", &draft.seed.to_string())]);
                if selection(ui, &(i + 1).to_string(), i == self.picked, SelectionStyle::Pill, None).on_hover_text(hover).clicked() {
                    self.picked = i;
                }
            }
            ui.label(RichText::new(tl!("Pick a draft, then Refine")).color(t.text_dim));
        });
    }

    fn refined_pane(&mut self, ui: &mut egui::Ui, height: f32, state: &mut AppState) {
        let t = Tokens::get(ui.ctx());
        let Some(shot) = &mut self.refined else {
            empty_state(ui, tl!("Refined"), tl!("Pick a draft, then Refine"), height);
            return;
        };
        ui.label(RichText::new(tl!("Refined")).color(t.text));
        ui.label(RichText::new(&shot.caption).font(li_ui_kit::fonts::medium(11.0)).color(t.text_dim));
        shot.picture.show(ui, egui::vec2(ui.available_width(), height), tl!("Refined"));
        let actions = [
            (tl!("Add as layer"), Action::Layer),
            (tl!("Open as image"), Action::Open),
            (tl!("Send to Upscale"), Action::Upscale),
            (tl!("Discard"), Action::Discard),
        ];
        let mut chosen = None;
        ui.horizontal(|ui| {
            for (label, action) in actions {
                if widgets::secondary_button(ui, label, 0.0).clicked() {
                    chosen = Some(action);
                }
            }
        });
        if let Some(action) = chosen
            && let Err(error) = self.act(action, state)
        {
            state.last = Some(Finished { label: tl!("Generate").to_owned(), elapsed: Duration::ZERO, error: Some(error) });
        }
    }

    fn act(&mut self, action: Action, state: &mut AppState) -> anyhow::Result<()> {
        let Some(shot) = &self.refined else { return Ok(()) };
        match action {
            Action::Layer => add_layer(state, &shot.picture.image, shot.recipe.clone())?,
            Action::Open | Action::Upscale => {
                self.opened += 1;
                let name = fmt(tl!("Untitled generate {n}"), &[("n", &self.opened.to_string())]);
                let rgb = DynamicImage::ImageRgba8(shot.picture.image.clone()).into_rgb8();
                state.add_doc(name, None, Image::from_u8(rgb.width(), rgb.height(), ChannelLayout::Rgb, rgb.into_raw())?)?;
                if action == Action::Upscale {
                    state.job = JobKind::Upscale;
                }
            }
            Action::Discard => self.refined = None,
        }
        Ok(())
    }

    /// A model picker with its licence chip; true when the choice changed.
    fn model_row(ui: &mut egui::Ui, label: &str, model: &mut ModelId) -> bool {
        let before = *model;
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).color(Tokens::get(ui.ctx()).text_dim));
            widgets::choice_menu(ui, label, &model.info().label, 180.0, |ui| {
                for choice in models() {
                    ui.selectable_value(&mut *model, choice, &choice.info().label);
                }
            });
        });
        li_ai_ui::library::licence_chip(ui, &picker::verdict(*model));
        *model != before
    }

    fn references(&mut self, ui: &mut egui::Ui, state: &AppState) {
        let max = self.draft_model.info().max_references;
        section(ui, tl!("References"), &fmt(tl!("{n} of {max}"), &[("n", &self.references.len().to_string()), ("max", &max.to_string())]));
        let mut remove = None;
        ui.horizontal_wrapped(|ui| {
            for (i, reference) in self.references.iter_mut().enumerate() {
                let alt = fmt(tl!("Reference {n}"), &[("n", &(i + 1).to_string())]);
                if reference.show(ui, egui::vec2(56.0, 56.0), &alt).interact(egui::Sense::click()).on_hover_text(tl!("Click to remove")).clicked() {
                    remove = Some(i);
                }
            }
            let can_add = self.references.len() < max && state.doc().is_some();
            let add = ui.add_enabled_ui(can_add, |ui| widgets::secondary_button(ui, tl!("Add the open image"), 0.0)).inner;
            if add.clicked()
                && let Some(open) = state.doc()
            {
                let flat = open.doc.flatten();
                let (width, height) = flat.dimensions();
                if let Some(image) = RgbaImage::from_raw(width, height, flat.to_rgba8()) {
                    self.references.push(Picture::new(DynamicImage::ImageRgba8(image).thumbnail(REFERENCE_SIDE, REFERENCE_SIDE).into_rgba8()));
                }
            }
        });
        if let Some(i) = remove {
            self.references.remove(i);
        }
        if max == 0 {
            ui.label(RichText::new(tl!("This model takes no references")).color(Tokens::get(ui.ctx()).text_dim));
        }
    }

    fn loras(&mut self, ui: &mut egui::Ui) {
        let family = &self.draft_model.info().family_label;
        section(ui, tl!("LoRAs"), &fmt(tl!("{family} family only"), &[("family", family)]));
        let installed = picker::loras_for(self.draft_model);
        let mut remove = None;
        for (i, lora) in self.loras.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                let name = ui.label(li_ai::inventory::label_for(&lora.name));
                ui.add(egui::DragValue::new(&mut lora.strength).range(-2.0..=2.0).speed(0.01).fixed_decimals(2)).labelled_by(name.id);
                if widgets::secondary_button(ui, tl!("Remove"), 0.0).clicked() {
                    remove = Some(i);
                }
            });
            if let Some(file) = installed.iter().find(|l| l.name == lora.name) {
                li_ai_ui::library::licence_chip(ui, &picker::lora_verdict(file));
            }
        }
        if let Some(i) = remove {
            self.loras.remove(i);
        }
        let available: Vec<_> = installed.iter().filter(|l| !self.loras.iter().any(|used| used.name == l.name)).collect();
        let label = fmt(tl!("Add LoRA - {n} of {max}"), &[("n", &self.loras.len().to_string()), ("max", &MAX_LORAS.to_string())]);
        ui.add_enabled_ui(self.loras.len() < MAX_LORAS && !available.is_empty(), |ui| {
            widgets::choice_menu(ui, "generate-add-lora", &label, 220.0, |ui| {
                for lora in available {
                    if ui.button(li_ai::inventory::label_for(&lora.name)).clicked() {
                        self.loras.push(LoraUse { name: lora.name.clone(), strength: 0.8 });
                    }
                }
            });
        });
        if installed.is_empty() {
            ui.label(RichText::new(tl!("No LoRAs for this family are installed")).color(Tokens::get(ui.ctx()).text_dim));
        }
    }

    fn size_and_seed(&mut self, ui: &mut egui::Ui) {
        let t = Tokens::get(ui.ctx());
        let sizes = &self.refine_model.info().resolved.sizes;
        let label = |i: usize| match SIZES.get(i) {
            Some(&(shape, w, h)) => {
                let (w, h) = fit((w, h), sizes);
                format!("{shape} - {w} x {h}")
            }
            None => tl!("Custom").to_owned(),
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(tl!("Size")).color(t.text_dim));
            widgets::choice_menu(ui, "generate-size", &label(self.size), 180.0, |ui| {
                for i in 0..=SIZES.len() {
                    ui.selectable_value(&mut self.size, i, label(i));
                }
            });
        });
        if self.size == SIZES.len() {
            ui.horizontal(|ui| {
                let width = ui.label(RichText::new(tl!("Width")).color(t.text_dim));
                ui.add(egui::DragValue::new(&mut self.custom.0).range(256..=4096).suffix(" px")).labelled_by(width.id);
                let height = ui.label(RichText::new(tl!("Height")).color(t.text_dim));
                ui.add(egui::DragValue::new(&mut self.custom.1).range(256..=4096).suffix(" px")).labelled_by(height.id);
            });
        }
        ui.horizontal(|ui| {
            let label = ui.label(RichText::new(tl!("Seed")).color(t.text_dim));
            ui.add(egui::DragValue::new(&mut self.seed)).labelled_by(label.id);
            if widgets::secondary_button(ui, tl!("New seed"), 0.0).clicked() {
                self.seed = new_seed();
            }
        });
        widgets::checkbox(ui, &mut self.keep_seed, tl!("Refine keeps the draft's seed"), Profile::Editor);
    }
}

impl Job for Generate {
    fn tools(&self) -> &'static [ToolKind] {
        &[]
    }

    fn options_bar(&mut self, ui: &mut egui::Ui, state: &mut AppState) {
        self.collect();
        self.shortcuts(ui, state);
        let t = Tokens::get(ui.ctx());
        ui.label(RichText::new(tl!("Make a new image from a prompt and references")).color(t.text_dim));
        widgets::separator(ui, Profile::Editor, Some(18.0));
        let items = [(tl!("From prompt"), ""), (tl!("From open image"), "")];
        if let Some(i) = widgets::segmented_bar(ui, &items, usize::from(self.source == Source::OpenImage)) {
            self.source = [Source::Prompt, Source::OpenImage][i];
        }
        widgets::separator(ui, Profile::Editor, Some(18.0));
        let label = ui.label(RichText::new(tl!("Drafts")).color(t.text_dim));
        ui.add(egui::DragValue::new(&mut self.draft_count).range(1..=8)).labelled_by(label.id);
        let controls = self.controls();
        let label = ui.label(RichText::new(tl!("Refine steps")).color(t.text_dim));
        controls.edited[0] |= ui.add(egui::DragValue::new(&mut controls.steps).range(1..=150)).labelled_by(label.id).changed();
        let label = ui.label(RichText::new(tl!("Guidance")).color(t.text_dim));
        let guidance = egui::DragValue::new(&mut controls.guidance).range(0.0..=30.0).speed(0.1).fixed_decimals(1);
        controls.edited[1] |= ui.add(guidance).labelled_by(label.id).changed();
        let label = ui.label(RichText::new(tl!("Denoise")).color(t.text_dim));
        let scale = li_ui_kit::slider::Scale { min: 0.05, max: 1.0, step: Some(0.01) };
        let denoise = ui.allocate_ui(egui::vec2(120.0, ui.available_height()), |ui| {
            li_ui_kit::slider::editor(ui, &mut controls.denoise, scale, None).labelled_by(label.id)
        });
        controls.edited[2] |= denoise.inner.changed();
        ui.label(RichText::new(format!("{:.2}", controls.denoise)).color(t.text));
    }

    fn inspector(&mut self, ui: &mut egui::Ui, state: &mut AppState) {
        self.collect();
        let t = Tokens::get(ui.ctx());
        ui.horizontal(|ui| {
            ui.label(RichText::new(tl!("Generate")).font(li_ui_kit::fonts::semibold(13.0)).color(t.text));
            ui.label(RichText::new(tl!("Draft and Refine")).color(t.text_dim));
        });
        section(ui, tl!("Models"), "");
        if Self::model_row(ui, tl!("Draft"), &mut self.draft_model) {
            let model = self.draft_model;
            self.loras.retain(|l| picker::fits(model, &l.name));
            self.references.truncate(model.info().max_references);
        }
        Self::model_row(ui, tl!("Refine"), &mut self.refine_model);
        self.references(ui, state);
        self.loras(ui);
        section(ui, tl!("Size"), "");
        self.size_and_seed(ui);
    }

    /// Draft and Refine's files, each once.
    fn files(&mut self) -> Vec<li_ai::family::FileSpec> {
        let mut files: Vec<li_ai::family::FileSpec> = Vec::new();
        for model in [self.draft_model, self.refine_model] {
            for file in li_ai::catalog::preset(model, li_ai::catalog::default_variant(model)).into_iter().flat_map(|p| &p.files) {
                if !files.iter().any(|f| f.name == file.name) {
                    files.push(file.clone());
                }
            }
        }
        files
    }

    fn run(&mut self, ctx: &egui::Context, state: &mut AppState) -> anyhow::Result<Running> {
        self.collect();
        match std::mem::take(&mut self.next) {
            Stage::Draft => self.start_drafts(ctx),
            Stage::Refine => self.start_refine(ctx, state),
        }
    }
}

/// A bordered pane `height` tall, as the panes stand side by side in the workspace.
fn pane(ui: &mut egui::Ui, height: f32, content: impl FnOnce(&mut egui::Ui, f32)) {
    let t = Tokens::get(ui.ctx());
    egui::Frame::new().fill(t.dock).stroke(egui::Stroke::new(1.0, t.card_border)).corner_radius(t.radius).inner_margin(12.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_min_height(height);
        content(ui, height - 80.0);
    });
}

/// A pane with nothing in it yet: its name and what to do, centred.
fn empty_state(ui: &mut egui::Ui, title: &str, hint: &str, height: f32) {
    let t = Tokens::get(ui.ctx());
    ui.label(RichText::new(title).color(t.text));
    ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), height), egui::Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
        ui.label(RichText::new(hint).color(t.text_dim));
    });
}

/// An inspector section title with its dim note.
fn section(ui: &mut egui::Ui, title: &str, note: &str) {
    let t = Tokens::get(ui.ctx());
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).font(li_ui_kit::fonts::semibold(12.0)).color(t.text));
        ui.label(RichText::new(note).font(li_ui_kit::fonts::medium(11.0)).color(t.text_dim));
    });
}

/// The largest size of `w` x `h`'s shape the model renders: within its longest side, on its grid.
fn fit((w, h): (u32, u32), sizes: &Sizes) -> (u32, u32) {
    let scale = (sizes.max as f32 / w.max(h).max(1) as f32).min(1.0);
    li_ai::imaging::snap_size((w as f32 * scale) as u32, (h as f32 * scale) as u32, sizes.multiple.max(8))
}

/// `image` covering `width` x `height`, cropped from the centre when the shapes differ.
fn fill(image: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    if image.dimensions() == (width, height) {
        return image.clone();
    }
    DynamicImage::ImageRgba8(image.clone()).resize_to_fill(width, height, FilterType::Lanczos3).into_rgba8()
}

/// Puts `image`, covering the active document, on a new layer masked by the working selection.
fn add_layer(state: &mut AppState, image: &RgbaImage, recipe: Value) -> anyhow::Result<()> {
    let open = state.doc_mut().context(tl!("Open an image to add the result to"))?;
    let job = match open.doc.start_job(li_ai_doc::JobKind::Generate) {
        Err(li_ai_doc::Error::EmptyMask) => anyhow::bail!(tl!("Select where the layer goes in Remove or Edit, then add it")),
        job => job?,
    };
    let (width, height) = open.doc.base().dimensions();
    let rect = job.rect();
    let (x, y) = (u32::try_from(rect.x0)?, u32::try_from(rect.y0)?);
    let patch = image::imageops::crop_imm(&fill(image, width, height), x, y, rect.width(), rect.height()).to_image();
    let patch = Image::from_u8(patch.width(), patch.height(), ChannelLayout::Rgba, patch.into_raw())?;
    open.doc.attach_result(job, patch, recipe)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    #[test]
    fn refine_keeps_the_picked_seed_renders_the_full_size_and_drops_other_family_loras() {
        let mut generate = Generate::default();
        generate.refine.insert(ModelId::Klein9B, RefineControls { steps: 28, guidance: 3.5, denoise: 0.45, edited: [true; 3] });
        generate.loras = vec![LoraUse { name: "not-installed.safetensors".into(), strength: 0.8 }];
        let request = generate.refine_request((2400, 1600), 418_207_552);
        assert_eq!(request.mode, GenerateMode::Refine);
        assert_eq!(request.model, ModelId::Klein9B);
        assert_eq!((request.width, request.height), (2048, 1360), "Klein's 2048 px limit, same shape, on its 16 px grid");
        assert_eq!((request.seed, request.steps, request.guidance, request.denoise), (418_207_552, 28, 3.5, 0.45));
        assert!(request.loras.is_empty(), "a LoRA the refine family cannot load stays out of the request");
    }

    #[test]
    fn refine_starts_from_the_picked_draft_with_its_seed_unless_told_otherwise() {
        let shot = |seed, shade| Shot {
            picture: Picture::new(RgbaImage::from_pixel(4, 2, image::Rgba([shade, shade, shade, 255]))),
            seed,
            caption: String::new(),
            recipe: Value::Null,
        };
        let state = AppState::new(Settings::default());
        let mut generate = Generate { drafts: vec![shot(100, 10), shot(101, 20)], picked: 1, seed: 7, ..Generate::default() };
        let (source, target, seed) = generate.refine_input(&state).unwrap();
        assert_eq!((source.get_pixel(0, 0)[0], target, seed), (20, (2400, 1600), 101));
        generate.keep_seed = false;
        assert_eq!(generate.refine_input(&state).unwrap().2, 7, "the seed field wins when Refine does not keep the draft's seed");
    }

    #[test]
    fn refine_leaves_unedited_sampling_to_the_verified_recipe() {
        let mut generate = Generate::default();
        // The options bar fills the controls on its first frame, before any discovery.
        generate.controls();
        assert_eq!(generate.refine_request((2400, 1600), 1).refine_defaults, [true; 3]);
        let controls = generate.controls();
        (controls.denoise, controls.edited[2]) = (0.6, true);
        let request = generate.refine_request((2400, 1600), 1);
        assert_eq!((request.refine_defaults, request.denoise), ([true, true, false], 0.6));
    }

    #[test]
    fn a_result_added_as_a_layer_changes_only_the_selection() {
        let mut state = AppState::new(Settings::default());
        let base = Image::from_u8(8, 6, ChannelLayout::Rgb, vec![10; 8 * 6 * 3]).unwrap();
        state.add_doc("photo.tif".into(), None, base).unwrap();
        let result = RgbaImage::from_fn(8, 6, |x, y| image::Rgba([x as u8 * 20, y as u8 * 30, 50, 255]));
        let error = add_layer(&mut state, &result, Value::Null).unwrap_err();
        assert!(error.to_string().contains("Select where the layer goes"), "{error}");
        let open = state.doc_mut().unwrap();
        open.doc.paint_mask(2, 1, li_ai_doc::Mask { width: 3, height: 2, data: vec![255; 6] }).unwrap();
        add_layer(&mut state, &result, Value::Null).unwrap();
        let open = state.doc().unwrap();
        assert_eq!(open.doc.layers().len(), 1);
        for (i, pixel) in open.doc.flatten().to_rgba8().as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (i % 8, i / 8);
            let selected = (2..5).contains(&x) && (1..3).contains(&y);
            let expected = if selected { [x as u8 * 20, y as u8 * 30, 50] } else { [10, 10, 10] };
            assert_eq!(pixel[..3], expected, "pixel {x},{y}");
        }
    }
}
