//! Upscale: Faithful (RealPLKSR), Rescue (BSRGAN) or Generative (SeedVR2) enlargement through
//! ComfyUI on the GPU, by li-ai's enhance service. The result always opens as a new document with
//! the source's bit depth, channels, ICC profile and metadata.

use std::path::Path;

use anyhow::Context as _;
use image::RgbaImage;
use li_ai::enhance::selection::{self, Choice};
use li_ai::enhance::{Backend, Method};
use li_ai::family::{FileSpec, Role};
use li_ai::licence::ClientUse;
use li_ai::{Ai, AiSettings, JobControl, ModelId};
use li_i18n::tl;
use li_ui_kit::theme::Tokens;
use li_ui_kit::widgets::{SelectionStyle, disabled_reason_tooltip, primary_button, selection};
use photocraft_codecs::{ChannelLayout, Image};

use crate::app::{AppState, Outcome, Running};
use crate::jobs::Job;
use crate::tools::ToolKind;

/// li-ai refuses a larger result (`enhance::native_scale`); checked here first so the warning shows
/// before the run instead of as a failed job.
const MAX_MEGAPIXELS: u64 = 400;
/// SeedVR2's limit in li-ai's enhance service.
const GENERATIVE_MAX_SIDE: u32 = 8192;
/// The curated models come in these native scales, so the model's output is the result.
const FACTORS: [u32; 2] = [2, 4];

pub struct Upscale {
    method: Method,
    factor: u32,
    /// The model the current method and scale run, with its client-work verdict. Looked up when
    /// they change rather than every frame: Generative reads Local Image's shared choice file.
    model: Option<(Choice, ClientUse)>,
}

impl Default for Upscale {
    fn default() -> Self {
        Self { method: Method::Faithful, factor: 2, model: None }
    }
}

impl Upscale {
    fn model(&mut self) -> &(Choice, ClientUse) {
        let (method, factor) = (self.method, self.factor);
        self.model.get_or_insert_with(|| {
            let choice = choice(method, factor, &AiSettings::cached_model_dir());
            let verdict = verdict(&choice);
            (choice, verdict)
        })
    }

    /// Why the run button is off, if it is.
    fn blocked(&self, state: &AppState) -> Option<String> {
        if state.running.is_some() {
            return Some(tl!("Wait for the running job to finish.").to_owned());
        }
        let open = state.doc()?;
        plan(self.method, self.factor, open.doc.base().dimensions()).err().map(|e| e.to_string())
    }
}

impl Job for Upscale {
    fn tools(&self) -> &'static [ToolKind] {
        &[]
    }

    fn options_bar(&mut self, ui: &mut egui::Ui, state: &mut AppState) {
        let t = Tokens::get(ui.ctx());
        ui.label(egui::RichText::new(tl!("Enlarge for print and crops")).color(t.text_dim));
        ui.separator();
        for method in Method::ALL {
            if selection(ui, tl!(method.label()), self.method == method, SelectionStyle::Segment, None).clicked() && self.method != method {
                self.method = method;
                self.model = None;
            }
        }
        ui.separator();
        for factor in FACTORS {
            if selection(ui, &format!("{factor}\u{d7}"), self.factor == factor, SelectionStyle::Segment, None).clicked() && self.factor != factor {
                self.factor = factor;
                self.model = None;
            }
        }
        ui.separator();
        let (text, cleared) = licence_label(&self.model().1);
        ui.label(egui::RichText::new(text).color(if cleared { t.text_dim } else { t.warning }));
        let blocked = self.blocked(state);
        let enabled = state.doc().is_some() && blocked.is_none();
        let button = ui.add_enabled_ui(enabled, |ui| primary_button(ui, tl!("Upscale"), 0.0)).inner;
        let button = disabled_reason_tooltip(button, blocked.as_deref().unwrap_or(tl!("Open an image first.")));
        if button.clicked() {
            state.run_requested = true;
        }
    }

    fn inspector(&mut self, ui: &mut egui::Ui, state: &mut AppState) {
        let t = Tokens::get(ui.ctx());
        ui.label(egui::RichText::new(tl!(self.method.label())).strong().color(t.text));
        ui.label(egui::RichText::new(tl!(self.method.about())).color(t.text_dim));
        let Some(open) = state.doc() else { return };
        let (width, height) = open.doc.base().dimensions();
        ui.add_space(8.0);
        ui.label(egui::RichText::new(li_i18n::fmt(tl!("Original: {size}"), &[("size", &size(width, height))])).color(t.text_dim));
        match plan(self.method, self.factor, (width, height)) {
            Ok(plan) => {
                ui.label(egui::RichText::new(li_i18n::fmt(tl!("Result: {size}"), &[("size", &size(plan.width, plan.height))])).color(t.text_dim));
                ui.label(egui::RichText::new(tl!("Opens as a new image.")).color(t.text_faint));
            }
            Err(why) => {
                ui.label(egui::RichText::new(why.to_string()).color(t.warning));
            }
        }
    }

    fn run(&mut self, ctx: &egui::Context, state: &mut AppState) -> anyhow::Result<Running> {
        let open = state.doc().context(tl!("Open an image first."))?;
        let plan = plan(self.method, self.factor, open.doc.base().dimensions())?;
        // Read the shared choice again in case it changed in Local Image since it was shown.
        self.model = None;
        let choice = self.model().0.clone();
        let source = open.doc.flatten();
        let name = result_name(&open.name, self.factor);
        let from = open.source().map(Path::to_owned);
        let label = format!("{} {}\u{d7}", tl!("Upscale"), self.factor);
        let (method, models_dir, ai) = (self.method, AiSettings::cached_model_dir(), li_ai::service());
        Ok(Running::spawn(ctx, label, move |ctl| {
            let image = upscale(&ai, &source, method, &choice, &plan, &models_dir, ctl)?;
            Ok(Outcome::Image { name, image, from })
        }))
    }
}

/// The result size for a source that passed the limits.
#[derive(Debug, PartialEq, Eq)]
struct Plan {
    width: u32,
    height: u32,
}

/// The result size, or the plain reason it cannot be made.
fn plan(method: Method, factor: u32, (width, height): (u32, u32)) -> anyhow::Result<Plan> {
    let (out_w, out_h) = (u64::from(width) * u64::from(factor), u64::from(height) * u64::from(factor));
    let megapixels = out_w * out_h / 1_000_000;
    if megapixels > MAX_MEGAPIXELS {
        anyhow::bail!(li_i18n::fmt(
            tl!("The result would be {mp} MP; Upscale makes up to {max} MP. Choose a smaller scale or crop first."),
            &[("mp", &megapixels.to_string()), ("max", &MAX_MEGAPIXELS.to_string())]
        ));
    }
    let (out_w, out_h) = (u32::try_from(out_w)?, u32::try_from(out_h)?);
    if method == Method::Generative && out_w.max(out_h) > GENERATIVE_MAX_SIDE {
        anyhow::bail!(li_i18n::fmt(
            tl!("Generative makes up to {max} pixels per side; this result would be {size}. Choose Faithful or Rescue, or a smaller scale."),
            &[("max", &GENERATIVE_MAX_SIDE.to_string()), ("size", &format!("{out_w} \u{d7} {out_h}"))]
        ));
    }
    li_ai::enhance::native_scale((width, height), (out_w, out_h))?;
    Ok(Plan { width: out_w, height: out_h })
}

/// Faithful and Rescue run the curated model of the chosen scale; Generative runs the SeedVR2
/// files chosen in Local Image's settings (shared model folder), or the default pair.
fn choice(method: Method, factor: u32, models_dir: &Path) -> Choice {
    match method.model(factor) {
        Some(spec) => Choice::Curated { id: spec.id.into() },
        None => selection::load(models_dir, method),
    }
}

/// The run's client-work verdict from its weights. Files that disagree show as not cleared unless
/// one is barred: li-ai does not export its strictest-of ordering.
fn verdict(choice: &Choice) -> ClientUse {
    let file = |role, name: &str| FileSpec { role, name: name.to_owned(), ..FileSpec::default() };
    let files = match choice {
        Choice::Curated { id } => li_ai::catalog::preset(ModelId::intern(id), "default").map(|p| p.files.clone()).unwrap_or_default(),
        Choice::Seed { unet, vae } => vec![file(Role::Unet, unet), file(Role::Vae, vae)],
        Choice::Custom { .. } => Vec::new(),
    };
    let verdicts: Vec<ClientUse> = files.iter().map(|f| li_ai::licence::client_use(f, None)).collect();
    match verdicts.as_slice() {
        [] => ClientUse::Unreviewed,
        all if all.contains(&ClientUse::Barred) => ClientUse::Barred,
        [first, rest @ ..] if rest.iter().all(|v| v == first) => first.clone(),
        _ => ClientUse::Unreviewed,
    }
}

/// The chip text, and whether it clears client work in some form.
fn licence_label(verdict: &ClientUse) -> (String, bool) {
    match verdict {
        ClientUse::Cleared => (tl!("Licence: cleared for client work").to_owned(), true),
        ClientUse::ClearedUnder { revenue_usd } => {
            (li_i18n::fmt(tl!("Licence: cleared under US${amount}M revenue"), &[("amount", &(revenue_usd / 1_000_000).to_string())]), true)
        }
        ClientUse::OwnerAccepted { .. } => (tl!("Licence: owner-accepted").to_owned(), true),
        ClientUse::Barred => (tl!("Licence: not for client work").to_owned(), false),
        ClientUse::Unreviewed => (tl!("Not cleared for client work").to_owned(), false),
    }
}

fn size(width: u32, height: u32) -> String {
    let megapixels = f64::from(width) * f64::from(height) / 1e6;
    format!("{width} \u{d7} {height} ({megapixels:.1} MP)")
}

/// "patio.tif" upscaled 2x is "patio-upscaled-2x.tif", so a saved copy keeps the format.
fn result_name(name: &str, factor: u32) -> String {
    let path = Path::new(name);
    let stem = path.file_stem().map_or_else(|| name.into(), |s| s.to_string_lossy());
    match path.extension() {
        Some(ext) => format!("{stem}-upscaled-{factor}x.{}", ext.to_string_lossy()),
        None => format!("{stem}-upscaled-{factor}x"),
    }
}

/// Enlarges `source` and hands it back in the source's channels, bit depth, ICC profile and
/// metadata. The models see 8-bit samples in the source's own encoding, so the profile still
/// describes the result; a 16-bit source comes back 16-bit with 8-bit tonal steps.
fn upscale(ai: &Ai, source: &Image, method: Method, choice: &Choice, plan: &Plan, models_dir: &Path, ctl: &JobControl) -> anyhow::Result<Image> {
    let (width, height) = source.dimensions();
    let input = RgbaImage::from_raw(width, height, source.to_rgba8()).context("the image's pixels do not match its size")?;
    let output = ai.enhance_with_choice(&input, plan.width, plan.height, method, Backend::Gpu, models_dir, 0, ctl, choice)?;
    let rgba = Image::from_u8(plan.width, plan.height, ChannelLayout::Rgba, output.into_raw())?;
    let mut result = rgba.convert(source.layout(), source.sample_type());
    result.icc = source.icc.clone();
    result.meta = source.meta.clone();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use photocraft_codecs::SampleType;

    #[test]
    fn faithful_through_comfy_keeps_bit_depth_channels_profile_and_metadata() {
        let server = li_ai::mock::MockComfy::start().unwrap();
        let ai = Ai::new(server.host());
        let samples: Vec<u16> = (0..12 * 7 * 3).map(|i| (i * 211 % 65536) as u16).collect();
        let mut source = Image::from_u16(12, 7, ChannelLayout::Rgb, &samples).unwrap().with_icc(Some(b"synthetic icc".to_vec()));
        source.meta.xmp = Some("<x:xmpmeta/>".into());
        source.meta.exif = Some(b"II*\0synthetic".to_vec());
        let plan = plan(Method::Faithful, 2, source.dimensions()).unwrap();
        let choice = choice(Method::Faithful, 2, Path::new("unused"));
        let result = upscale(&ai, &source, Method::Faithful, &choice, &plan, Path::new("unused"), &JobControl::new()).unwrap();
        assert_eq!(result.dimensions(), (24, 14));
        assert_eq!((result.layout(), result.sample_type()), (ChannelLayout::Rgb, SampleType::U16));
        assert_eq!(result.icc, source.icc);
        assert_eq!(result.meta, source.meta);
        let graphs = server.prompts();
        assert_eq!(graphs.len(), 1);
        assert!(graphs[0].to_string().contains("ImageUpscaleWithModel"), "the curated model runs, not a sampler: {}", graphs[0]);
    }

    #[test]
    fn a_result_over_the_megapixel_cap_is_refused_with_a_plain_reason() {
        // 6000 x 5000 = 30 MP: 2x is 120 MP, 4x would be 480 MP.
        assert_eq!(plan(Method::Faithful, 2, (6000, 5000)).unwrap(), Plan { width: 12000, height: 10000 });
        let why = plan(Method::Faithful, 4, (6000, 5000)).unwrap_err().to_string();
        assert!(why.contains("480 MP") && why.contains("smaller scale"), "{why}");
    }

    #[test]
    fn generative_is_refused_past_seedvr2s_side_limit_but_faithful_is_not() {
        let why = plan(Method::Generative, 2, (4200, 2800)).unwrap_err().to_string();
        assert!(why.contains("8192") && why.contains("Faithful"), "{why}");
        assert!(plan(Method::Faithful, 2, (4200, 2800)).is_ok());
        assert!(plan(Method::Generative, 2, (4096, 2730)).is_ok());
    }

    #[test]
    fn each_method_runs_a_model_cleared_for_client_work() {
        for method in Method::ALL {
            for factor in FACTORS {
                let choice = choice(method, factor, Path::new("no-saved-choice"));
                assert_eq!(verdict(&choice), ClientUse::Cleared, "{method:?} {factor}x runs {choice:?}");
            }
        }
    }

    #[test]
    fn the_result_keeps_the_source_format_in_its_name() {
        assert_eq!(result_name("patio-pergola.tif", 2), "patio-pergola-upscaled-2x.tif");
        assert_eq!(result_name("untitled", 4), "untitled-upscaled-4x");
    }
}
