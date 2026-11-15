//! Edit: an instruction edit with an edit-capable model; a selection, when there is one, limits
//! the change. Other open images can go as references. Each run adds one candidate; Try again adds
//! another with a new seed.

use anyhow::Context as _;
use image::{GrayImage, RgbaImage, imageops};
use li_ai::licence::{self, ClientUse};
use li_ai::{GenerateMode, GenerateRequest, JobControl, ModelId, catalog};
use li_ui_kit::widgets::{self, Profile, SelectionStyle};
use photocraft_codecs::{ChannelLayout, Image};
use serde_json::json;

use crate::app::{AppState, Outcome, Running};
use crate::jobs::Job;
use crate::tools::ToolKind;

/// The edit families among those allowed in this app (decision 5 on the editor plan): FLUX.2 Klein,
/// FLUX.3 Klein, Qwen Image Edit and FLUX.2 dev. FLUX.3 Klein shows only once its catalogue family
/// declares edit, which it does not yet.
const FAMILIES: [&str; 4] = ["flux2-klein", "flux3-klein", "qwen-edit", "flux2"];

#[derive(Default)]
pub struct Edit {
    /// `None` until picked: the first listed model.
    model: Option<ModelId>,
    instruction: String,
    /// Keys of the other open documents sent as references.
    references: Vec<u64>,
    /// The next run adds a candidate to the top Edit layer instead of starting a new layer.
    retry: bool,
}

impl Edit {
    fn model(&self) -> Option<ModelId> {
        let listed = models();
        self.model.filter(|m| listed.contains(m)).or_else(|| listed.first().copied())
    }
}

impl Job for Edit {
    fn tools(&self) -> &'static [ToolKind] {
        &[ToolKind::Brush, ToolKind::Lasso, ToolKind::Polygon, ToolKind::Rectangle, ToolKind::SmartSelect]
    }

    fn options_bar(&mut self, ui: &mut egui::Ui, state: &mut AppState) {
        state.tools.active_mut().options(ui);
        widgets::separator(ui, Profile::Editor, Some(ui.spacing().interact_size.y));
        ui.label(li_i18n::tl!("Model"));
        let current = self.model();
        let shown = current.map_or(li_i18n::tl!("No edit model available"), |m| m.info().label.as_str());
        widgets::choice_menu(ui, "edit-model", shown, 220.0, |ui| {
            for model in models() {
                if widgets::selection(ui, &model.info().label, current == Some(model), SelectionStyle::Text, None).clicked() {
                    self.model = Some(model);
                }
            }
        });
        if let Some(model) = current {
            let verdict = client_use(model);
            let tokens = li_ui_kit::theme::Tokens::get(ui.ctx());
            // Anything short of a plain clearance stands out. Warning, not danger: WhiteSur's
            // danger is under 4.5:1 as text on the chrome.
            let colour = match verdict {
                ClientUse::Cleared | ClientUse::OwnerAccepted { .. } => tokens.text_dim,
                ClientUse::ClearedUnder { .. } | ClientUse::Unreviewed | ClientUse::Barred => tokens.warning,
            };
            ui.label(egui::RichText::new(licence_text(&verdict)).color(colour));
        }
        let idle = state.running.is_none();
        if ui.add_enabled_ui(idle, |ui| widgets::primary_button(ui, li_i18n::tl!("Apply edit"), 0.0)).inner.clicked() {
            state.run_requested = true;
        }
    }

    fn inspector(&mut self, ui: &mut egui::Ui, state: &mut AppState) {
        let heading = widgets::heading(ui, li_i18n::tl!("Instruction"), Profile::Editor, true);
        let hint = li_i18n::tl!("Describe the change, such as \"make the driveway dry\"");
        ui.add(egui::TextEdit::multiline(&mut self.instruction).hint_text(hint).desired_rows(4)).labelled_by(heading.id);

        let active = state.doc().map(|d| d.key);
        let others: Vec<_> = state.docs.iter().filter(|d| Some(d.key) != active).collect();
        self.references.retain(|key| others.iter().any(|d| d.key == *key));
        widgets::heading(ui, li_i18n::tl!("References"), Profile::Editor, true);
        if others.is_empty() {
            ui.label(li_i18n::tl!("Open another image to use it as a reference."));
        }
        for doc in others {
            let mut on = self.references.contains(&doc.key);
            if widgets::checkbox(ui, &mut on, &doc.name, Profile::Editor).changed() {
                if on {
                    self.references.push(doc.key);
                } else {
                    self.references.retain(|key| *key != doc.key);
                }
            }
        }

        let Some(layer) = state.doc().and_then(|d| top_edit_layer(&d.doc)) else { return };
        widgets::heading(ui, li_i18n::tl!("Result"), Profile::Editor, true);
        let (n, total) = ((layer.picked + 1).to_string(), layer.candidates.len().to_string());
        ui.label(li_i18n::fmt(li_i18n::tl!("Candidate {n} of {total}"), &[("n", &n), ("total", &total)]));
        let idle = state.running.is_none();
        if ui.add_enabled_ui(idle, |ui| widgets::secondary_button(ui, li_i18n::tl!("Try again"), 0.0)).inner.clicked() {
            self.retry = true;
            state.run_requested = true;
        }
    }

    fn run(&mut self, ctx: &egui::Context, state: &mut AppState) -> anyhow::Result<Running> {
        let retry = std::mem::take(&mut self.retry);
        let model = self.model().context("Install an edit model in the model browser first.")?;
        let instruction = self.instruction.trim().to_owned();
        if instruction.is_empty() {
            anyhow::bail!("Describe the change first.");
        }
        let references = state.docs.iter().filter(|d| self.references.contains(&d.key)).map(|d| d.doc.flatten()).collect();
        let open = state.doc_mut().context("Open an image first.")?;
        let job = match top_edit_layer(&open.doc).filter(|_| retry).map(|l| l.id) {
            Some(layer) => open.doc.retry_job(layer)?,
            None => match open.doc.start_job(li_ai_doc::JobKind::Edit) {
                Err(li_ai_doc::Error::EmptyMask) => open.doc.start_whole_job(li_ai_doc::JobKind::Edit),
                job => job?,
            },
        };
        let image = open.doc.flatten_for(&job);
        let frozen = Frozen { doc: open.key, job, image, references, model, instruction, seed: li_ai::ops::new_seed() };
        let label = format!("{} - {}", li_i18n::tl!("Edit"), model.info().label);
        Ok(Running::spawn(ctx, label, move |control| frozen.run(control)))
    }
}

/// Everything a run needs, taken from the documents when it starts.
struct Frozen {
    doc: u64,
    job: li_ai_doc::Job,
    /// The visible image without the layer the result joins.
    image: Image,
    references: Vec<Image>,
    model: ModelId,
    instruction: String,
    seed: u64,
}

impl Frozen {
    fn run(self, control: &JobControl) -> anyhow::Result<Outcome> {
        let (width, height) = self.image.dimensions();
        let rect = self.job.rect();
        // The job's area lies inside the image, so its corner is not negative.
        let (x, y, w, h) = (rect.x0 as u32, rect.y0 as u32, rect.width(), rect.height());
        let mut selection = GrayImage::new(width, height);
        let painted = GrayImage::from_raw(w, h, self.job.mask().data.clone()).context("the selection does not match its area")?;
        imageops::replace(&mut selection, &painted, i64::from(x), i64::from(y));
        // The model sees the selection with the inpaint plan's surroundings, so light, scale and
        // perspective match, at a size it works at rather than the whole photo shrunk.
        let area = li_ai::inpaint::plan(&selection).context("the edit area is empty")?.context;
        let source = imageops::crop_imm(&rgba8(&self.image)?, area.x0, area.y0, area.width(), area.height()).to_image();

        let mut request = GenerateRequest::new(self.model, self.instruction.clone());
        request.mode = GenerateMode::Edit;
        (request.width, request.height) = source.dimensions();
        request.source = Some(source);
        request.references = self.references.iter().map(rgba8).collect::<anyhow::Result<_>>()?;
        request.seed = self.seed;
        let generated = li_ai::service().generate_detailed(&request, control)?;
        let patch = imageops::crop_imm(&generated.image, x - area.x0, y - area.y0, w, h).to_image();
        let patch = Image::from_u8(w, h, ChannelLayout::Rgba, patch.into_raw())?;
        let recipe = json!({
            "job": "edit",
            "model": self.model.key(),
            "variant": request.variant,
            "prompt": self.instruction,
            "seed": self.seed,
            "references": self.references.len(),
            "parameters": generated.parameters,
        });
        Ok(Outcome::Patch { doc: self.doc, job: self.job, patch, recipe })
    }
}

fn rgba8(image: &Image) -> anyhow::Result<RgbaImage> {
    let (width, height) = image.dimensions();
    RgbaImage::from_raw(width, height, image.to_rgba8()).context("the image could not be converted to 8-bit RGBA")
}

fn top_edit_layer(doc: &li_ai_doc::Document) -> Option<&li_ai_doc::Layer> {
    doc.layers().iter().rev().find(|l| l.kind == li_ai_doc::JobKind::Edit)
}

/// The catalogue's models that edit, from the allowed families, minus any whose licence bars
/// client use of outputs.
fn models() -> Vec<ModelId> {
    catalog::catalog()
        .models
        .iter()
        .filter(|m| m.edit && !m.tool && FAMILIES.contains(&m.family.as_str()))
        .map(|m| m.id)
        .filter(|&m| client_use(m) != ClientUse::Barred)
        .collect()
}

/// A run is as open as its strictest file.
fn client_use(model: ModelId) -> ClientUse {
    let Some(preset) = catalog::preset(model, catalog::default_variant(model)) else { return ClientUse::Unreviewed };
    let strictness = |verdict: &ClientUse| match verdict {
        ClientUse::Cleared => (0, 0),
        ClientUse::ClearedUnder { revenue_usd } => (1, u64::MAX - revenue_usd),
        ClientUse::OwnerAccepted { .. } => (2, 0),
        ClientUse::Unreviewed => (3, 0),
        ClientUse::Barred => (4, 0),
    };
    preset.files.iter().map(|file| licence::client_use(file, None)).max_by_key(strictness).unwrap_or(ClientUse::Unreviewed)
}

fn licence_text(verdict: &ClientUse) -> String {
    match verdict {
        ClientUse::Cleared => li_i18n::tl!("Licence: cleared for client work").to_owned(),
        ClientUse::ClearedUnder { revenue_usd } => {
            let millions = (revenue_usd / 1_000_000).to_string();
            li_i18n::fmt(li_i18n::tl!("Licence: cleared under US${millions}M revenue"), &[("millions", &millions)])
        }
        ClientUse::OwnerAccepted { .. } => li_i18n::tl!("Licence: owner-accepted").to_owned(),
        ClientUse::Unreviewed | ClientUse::Barred => li_i18n::tl!("Not cleared for client work").to_owned(),
    }
}
