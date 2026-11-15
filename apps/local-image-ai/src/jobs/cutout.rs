//! Cutout: the subject on a transparent or new background, Fast (InSPyReNet) or Better (BiRefNet
//! lite) on the CPU. A colour or blur background lands as a result layer over the photo; a
//! transparent cutout or the mask opens as a new image.

mod pixels;

use std::path::Path;

use anyhow::Context as _;
use li_i18n::tl;
use li_ui_kit::theme::Tokens;
use li_ui_kit::widgets::{Profile, SelectionStyle, checkbox, choice_menu, disabled_reason_tooltip, primary_button, selection, separator};
use serde_json::json;

use crate::app::{AppState, Outcome, Running};
use crate::jobs::Job;
use crate::tools::ToolKind;

pub use pixels::cut_out;

/// The subject model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tier {
    #[default]
    Fast,
    Better,
}

impl Tier {
    const ALL: [Tier; 2] = [Tier::Fast, Tier::Better];

    fn label(self) -> &'static str {
        match self {
            Tier::Fast => tl!("Fast"),
            Tier::Better => tl!("Better Quality"),
        }
    }

    fn spec(self) -> &'static li_seg::ModelSpec {
        li_seg::tier_spec(self == Tier::Better)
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
        Self { tier: Tier::Fast, refine: true, decontaminate: false, output: Output::Transparent, colour: [1.0; 3], blur: 12.0 }
    }
}

impl Cutout {
    /// Why the selected model cannot run now, if it cannot.
    fn blocked(&self) -> Option<String> {
        let spec = self.tier.spec();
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
        for tier in Tier::ALL {
            if selection(ui, tier.label(), self.tier == tier, SelectionStyle::Segment, None).clicked() {
                self.tier = tier;
            }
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
                _ => self.blocked(),
            };
            let button = ui.add_enabled_ui(blocked.is_none(), |ui| primary_button(ui, tl!("Cut out"), 0.0)).inner;
            if disabled_reason_tooltip(button, blocked.as_deref().unwrap_or_default()).clicked() {
                state.run_requested = true;
            }
            licence(ui, self.tier.spec());
        });
    }

    fn inspector(&mut self, ui: &mut egui::Ui, _state: &mut AppState) {
        let faint = Tokens::get(ui.ctx()).text_faint;
        let spec = self.tier.spec();
        ui.label(tl!(spec.about));
        ui.label(egui::RichText::new(format!("{} - CPU - {}", spec.label, li_ai::download::human_bytes(spec.bytes))).color(faint));
        ui.label(egui::RichText::new(li_seg::estimate::estimate(spec.id, (spec.size * spec.size) as u64).label()).color(faint));
    }

    fn run(&mut self, ctx: &egui::Context, state: &mut AppState) -> anyhow::Result<Running> {
        if let Some(reason) = self.blocked() {
            anyhow::bail!(reason);
        }
        let open = state.doc_mut().context("open an image first")?;
        let base = open.doc.base().clone();
        let key = open.key;
        let from = open.source().map(Path::to_owned);
        let stem = Path::new(&open.name).file_stem().map_or_else(|| open.name.clone(), |s| s.to_string_lossy().into_owned());
        let layer = matches!(self.output, Output::Colour | Output::Blur).then(|| open.doc.start_whole_job(li_ai_doc::JobKind::Cutout));
        let settings = self.clone();
        let spec = settings.tier.spec();
        let models = li_ai::AiSettings::cached_model_dir();
        Ok(Running::spawn(ctx, format!("{} - {}", tl!("Cutout"), spec.label), move |control| {
            let matte = pixels::matte(&base, settings.tier, &models, control)?;
            let image = cut_out(&base, matte, &settings, control)?;
            Ok(match layer {
                Some(job) => {
                    let recipe = json!({
                        "model": spec.id,
                        "refine": settings.refine,
                        "decontaminate": settings.decontaminate,
                        "output": settings.output.label(),
                        "colour": settings.colour,
                        "blur": settings.blur,
                    });
                    Outcome::Patch { doc: key, job, patch: image, recipe }
                }
                None => Outcome::Image { name: format!("{stem} - {}", settings.output.label()), image, from },
            })
        }))
    }
}

/// Whether the model's results may go into paid client work, from `li_ai::licence`.
fn licence(ui: &mut egui::Ui, spec: &li_seg::ModelSpec) {
    use li_ai::licence::ClientUse;
    let verdict = li_ai::catalog::on_device_files(spec.id)
        .and_then(|files| files.installed.first())
        .map_or(ClientUse::Unreviewed, |file| li_ai::licence::client_use(file, None));
    let text = match verdict {
        ClientUse::Cleared => tl!("Licence: cleared for client work").to_owned(),
        ClientUse::ClearedUnder { revenue_usd } => format!("{} ${revenue_usd}", tl!("Licence: client work while yearly revenue stays under")),
        ClientUse::OwnerAccepted { .. } => tl!("Licence: accepted for client work").to_owned(),
        ClientUse::Unreviewed => tl!("Licence: not reviewed for client work").to_owned(),
        ClientUse::Barred => tl!("Licence: not for client work").to_owned(),
    };
    ui.label(egui::RichText::new(text).color(Tokens::get(ui.ctx()).text_faint).size(11.0));
}
