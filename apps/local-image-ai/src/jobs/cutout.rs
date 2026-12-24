//! Cutout: the subject on a transparent or new background, with Fast (InSPyReNet) or Better
//! (BiRefNet lite) on the CPU or Qwen Image 2.1 on ComfyUI. A colour or blur background lands as a
//! result layer over the photo; a transparent cutout or the mask opens as a new image.

mod pixels;

use std::path::Path;

use anyhow::Context as _;
use li_ai::ModelId;
use li_ai::family::FileSpec;
use li_i18n::tl;
use li_ui_kit::theme::Tokens;
use li_ui_kit::widgets::{Profile, checkbox, choice_menu, disabled_reason_tooltip, primary_button, segmented_bar, separator};
use serde_json::json;

use crate::app::{AppState, Outcome, Running};
use crate::jobs::{Job, edit};
use crate::status::{Notice, Status};
use crate::tools::ToolKind;

pub use pixels::cut_out;

/// The subject model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tier {
    #[default]
    Fast,
    Better,
    /// Qwen Image 2.1 on ComfyUI.
    Qwen,
}

impl Tier {
    const ALL: [Tier; 3] = [Tier::Fast, Tier::Better, Tier::Qwen];

    fn label(self) -> &'static str {
        match self {
            Tier::Fast => tl!("Fast"),
            Tier::Better => tl!("Better Quality"),
            Tier::Qwen => &ModelId::Qwen.info().label,
        }
    }

    /// The on-device model; `None` for the one on ComfyUI.
    fn spec(self) -> Option<&'static li_seg::ModelSpec> {
        (self != Tier::Qwen).then(|| li_seg::tier_spec(self == Tier::Better))
    }

    /// The model's key in a recipe and its name.
    fn model(self) -> (&'static str, &'static str) {
        self.spec().map_or_else(|| (ModelId::Qwen.key(), self.label()), |spec| (spec.id, spec.label))
    }

    fn files(self) -> Vec<FileSpec> {
        match self.spec() {
            Some(spec) => li_ai::catalog::on_device_files(spec.id).map(|f| f.installed.clone()).unwrap_or_default(),
            None => edit::files(ModelId::Qwen),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Output {
    /// The subject alone on transparency, as a new image.
    #[default]
    Transparent,
    /// The subject's coverage in grey, as a new image.
    Mask,
    Colour,
    Blur,
}

impl Output {
    const ALL: [Output; 4] = [Output::Transparent, Output::Mask, Output::Colour, Output::Blur];

    fn label(self) -> &'static str {
        match self {
            Output::Transparent => tl!("Transparent"),
            Output::Mask => tl!("Mask"),
            Output::Colour => tl!("Colour background"),
            Output::Blur => tl!("Blur background"),
        }
    }
}

/// The settings, with Local Image's Remove Background defaults except the output.
#[derive(Clone, Debug)]
pub struct Cutout {
    pub tier: Tier,
    /// The tier [`Cutout::follow`] chose, while nobody has picked one or run it.
    pub automatic: Option<Tier>,
    /// Closed-form matting along the edge, for hair and fur.
    pub refine: bool,
    /// Replace the old background's colour spill along the edge.
    pub decontaminate: bool,
    pub output: Output,
    /// Normalized RGB of a colour background.
    pub colour: [f32; 3],
    /// Blur background sigma in pixels.
    pub blur: f32,
}

impl Default for Cutout {
    fn default() -> Self {
        Self { tier: Tier::Fast, automatic: Some(Tier::Fast), refine: true, decontaminate: false, output: Output::Transparent, colour: [1.0; 3], blur: 12.0 }
    }
}

impl Cutout {
    /// Until a tier is picked or run, uses Qwen Image 2.1 while ComfyUI can run it and Fast otherwise.
    pub fn follow(&mut self, status: &Status) {
        if self.automatic == Some(self.tier) {
            self.tier = if status.qwen().is_ok() { Tier::Qwen } else { Tier::Fast };
            self.automatic = Some(self.tier);
        }
    }

    /// Why the selected model cannot run now, if it cannot.
    fn blocked(&self, status: &Status) -> Option<String> {
        let Some(spec) = self.tier.spec() else { return status.qwen().err().map(str::to_owned) };
        if li_seg::installed_bytes(&li_ai::AiSettings::cached_model_dir(), spec) != Some(spec.bytes) {
            return Some(format!("{} {}", tl!("Install this model in Models first:"), spec.label));
        }
        let estimate = li_seg::estimate::estimate(spec.id, (spec.size * spec.size) as u64);
        (!estimate.allowed()).then(|| estimate.label())
    }
}

impl Job for Cutout {
    fn tools(&self) -> &'static [ToolKind] {
        &[]
    }

    fn options_bar(&mut self, ui: &mut egui::Ui, state: &mut AppState) {
        let tiers = Tier::ALL.map(|tier| (tier.label(), ""));
        if let Some(i) = segmented_bar(ui, &tiers, Tier::ALL.iter().position(|&tier| tier == self.tier).unwrap_or(0)) {
            self.tier = Tier::ALL[i];
            self.automatic = None;
        }
        separator(ui, Profile::Editor, Some(22.0));
        checkbox(ui, &mut self.refine, tl!("Refine"), Profile::Editor)
            .on_hover_text(tl!("Resolve soft hair and fur edges against the original photo. Adds processing time."));
        checkbox(ui, &mut self.decontaminate, tl!("Color Decontaminate"), Profile::Editor)
            .on_hover_text(tl!("Replace background colour spill along the subject edge with nearby foreground colours."));
        ui.label(tl!("Output"));
        choice_menu(ui, "cutout-output", self.output.label(), 150.0, |ui| {
            for output in Output::ALL {
                ui.selectable_value(&mut self.output, output, output.label());
            }
        });
        match self.output {
            Output::Colour => {
                ui.color_edit_button_rgb(&mut self.colour).on_hover_text(tl!("Background colour"));
            }
            Output::Blur => {
                ui.label(tl!("Amount"));
                ui.add(egui::DragValue::new(&mut self.blur).range(0.0..=1000.0).suffix(" px"));
            }
            Output::Transparent | Output::Mask => {}
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let blocked = match (state.doc(), &state.running) {
                (None, _) => Some(tl!("Open an image first").to_owned()),
                (_, Some(running)) => Some(format!("{} {}", tl!("Wait for this job to end:"), running.label)),
                _ => self.blocked(&state.status),
            };
            let button = ui.add_enabled_ui(blocked.is_none(), |ui| primary_button(ui, tl!("Cut out"), 0.0)).inner;
            if disabled_reason_tooltip(button, blocked.as_deref().unwrap_or_default()).clicked() {
                state.run_requested = true;
            }
            // A run is as open as its strictest file.
            let files = self.tier.files();
            li_ai_ui::library::licence_chip(ui, &li_ai::licence::strictest(files.iter().map(|file| li_ai::licence::client_use(file, None))));
            if let Some(reason) = &blocked {
                // ComfyUI's reasons name files and can be longer than the bar.
                ui.add(egui::Label::new(egui::RichText::new(reason).color(Tokens::get(ui.ctx()).text_faint)).truncate());
            }
        });
    }

    fn inspector(&mut self, ui: &mut egui::Ui, state: &mut AppState) {
        let faint = Tokens::get(ui.ctx()).text_faint;
        let Some(spec) = self.tier.spec() else {
            let files = state.status.qwen().map_or_else(|_| self.files(), <[_]>::to_vec);
            let bytes = li_ai::download::human_bytes(files.iter().map(|f| f.bytes).sum());
            ui.label(tl!("Finds the subject with a large image model. The photo's own pixels are kept; only the outline comes from the model."));
            ui.label(egui::RichText::new(format!("{} - ComfyUI - {bytes}", self.tier.label())).color(faint));
            li_ai_ui::library::licence_notes(ui, &files);
            return;
        };
        ui.label(tl!(spec.about));
        ui.label(egui::RichText::new(format!("{} - CPU - {}", spec.label, li_ai::download::human_bytes(spec.bytes))).color(faint));
        ui.label(egui::RichText::new(li_seg::estimate::estimate(spec.id, (spec.size * spec.size) as u64).label()).color(faint));
    }

    fn files(&mut self) -> Vec<FileSpec> {
        self.tier.files()
    }

    fn run(&mut self, ctx: &egui::Context, state: &mut AppState) -> anyhow::Result<Running> {
        if let Some(reason) = self.blocked(&state.status) {
            anyhow::bail!(reason);
        }
        // If ComfyUI starts or stops after this, Try again must still run the same model.
        self.automatic = None;
        let open = state.doc_mut().context("open an image first")?;
        let base = open.doc.base().clone();
        let key = open.key;
        let from = open.source().map(Path::to_owned);
        let stem = Path::new(&open.name).file_stem().map_or_else(|| open.name.clone(), |s| s.to_string_lossy().into_owned());
        let layer = matches!(self.output, Output::Colour | Output::Blur).then(|| open.doc.start_whole_job(li_ai_doc::JobKind::Cutout));
        let settings = self.clone();
        let (model, name) = settings.tier.model();
        let models = li_ai::AiSettings::cached_model_dir();
        let seed = li_ai::ops::new_seed();
        Ok(Running::spawn(ctx, format!("{} - {name}", tl!("Cutout")), move |control| {
            let (matte, run) = pixels::matte(&base, settings.tier, &models, seed, control)?;
            let image = cut_out(&base, matte, &settings, control)?;
            let outcome = match layer {
                Some(job) => {
                    let mut recipe = json!({
                        "model": model,
                        "refine": settings.refine,
                        "decontaminate": settings.decontaminate,
                        "output": settings.output.label(),
                        "colour": settings.colour,
                        "blur": settings.blur,
                    });
                    if let Some(run) = &run {
                        recipe["variant"] = run.variant.into();
                        recipe["seed"] = run.seed.into();
                    }
                    Outcome::Patch { doc: key, job, patch: image, recipe }
                }
                None => Outcome::Image { name: format!("{stem} - {}", settings.output.label()), image, from },
            };
            Ok(if run.is_some_and(|run| run.see_through) {
                let notice = Notice {
                    title: tl!("Parts of the subject may be see-through."),
                    detail: tl!("That is right for glass, smoke or a veil. If it is wrong here, run the cutout again, or choose Fast or Better Quality."),
                };
                Outcome::Noticed { outcome: Box::new(outcome), notice }
            } else {
                outcome
            })
        }))
    }
}
