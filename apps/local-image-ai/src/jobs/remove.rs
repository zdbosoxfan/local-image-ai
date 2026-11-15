//! Remove: exactly the selected pixels, by Quick Heal (CPU, no AI) or AI Remove (FLUX.2 Klein 4B
//! with the object-remove LoRA; LaMa on the CPU as the fallback). Each run adds one result; Try
//! again runs the same selection with a new seed and adds the result as another candidate.

mod layers;
mod repair;

use std::time::{Duration, Instant};

use anyhow::Context;
use egui::{Align, Key, Layout, Modifiers, RichText};
use li_ai::licence::{self, ClientUse};
use li_ai::{ModelId, RemoveEngine};
use li_ai_doc::{JobKind as DocJob, LayerId};
use li_i18n::tl;
use li_ui_kit::theme::Tokens;
use li_ui_kit::widgets::{self, Profile, SelectionStyle};
use serde_json::json;

use crate::app::{AppState, Finished, Outcome, Running};
use crate::jobs::Job;
use crate::tools::ToolKind;
use repair::Repair;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Method {
    QuickHeal,
    #[default]
    Ai,
}

/// The AI Remove engines this app offers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Model {
    #[default]
    Klein,
    Lama,
    /// Klein while ComfyUI answers, else LaMa.
    Auto,
}

impl Model {
    const ALL: [Model; 3] = [Model::Klein, Model::Lama, Model::Auto];

    fn label(self) -> &'static str {
        match self {
            Model::Klein => tl!("FLUX.2 Klein 4B - object remove"),
            Model::Lama => tl!("LaMa (CPU)"),
            Model::Auto => tl!("Auto"),
        }
    }

    /// The name the status bar and the layer show.
    fn short(self) -> &'static str {
        match self {
            Model::Klein => "FLUX.2 Klein 4B",
            Model::Lama => tl!("LaMa (CPU)"),
            Model::Auto => tl!("Auto"),
        }
    }

    fn key(self) -> &'static str {
        match self {
            Model::Klein => "klein",
            Model::Lama => "lama",
            Model::Auto => "auto",
        }
    }

    fn engine(self) -> RemoveEngine {
        let models_dir = li_ai::AiSettings::cached_model_dir();
        match self {
            Model::Klein => RemoveEngine::Klein,
            Model::Lama => RemoveEngine::Lama { models_dir },
            Model::Auto => RemoveEngine::Auto { models_dir },
        }
    }

    /// The strictest verdict over every file the engine may run.
    fn client_use(self) -> ClientUse {
        let klein = li_ai::catalog::preset(ModelId::KleinRemove, "bf16").map(|p| p.files.as_slice()).unwrap_or_default();
        let lama = li_ai::catalog::on_device_files(li_seg::Group::Remove.official().id).map(|f| f.installed.as_slice()).unwrap_or_default();
        let files: Vec<_> = match self {
            Model::Klein => klein.iter().collect(),
            Model::Lama => lama.iter().collect(),
            Model::Auto => klein.iter().chain(lama).collect(),
        };
        files.into_iter().map(|f| licence::client_use(f, None)).max_by_key(strictness).unwrap_or(ClientUse::Unreviewed)
    }
}

/// li-ai's own order, which it keeps private: a lower revenue threshold is stricter.
fn strictness(verdict: &ClientUse) -> (u8, u64) {
    match verdict {
        ClientUse::Cleared => (0, 0),
        ClientUse::ClearedUnder { revenue_usd } => (1, u64::MAX - revenue_usd),
        ClientUse::OwnerAccepted { .. } => (2, 0),
        ClientUse::Unreviewed => (3, 0),
        ClientUse::Barred => (4, 0),
    }
}

fn licence_line(verdict: &ClientUse) -> String {
    match verdict {
        ClientUse::Cleared => tl!("Licence: cleared for client work").to_owned(),
        ClientUse::ClearedUnder { revenue_usd } => {
            li_i18n::fmt(tl!("Licence: client work while yearly revenue is under US${amount}"), &[("amount", &revenue_usd.to_string())])
        }
        ClientUse::OwnerAccepted { .. } => tl!("Licence: owner-accepted for client work").to_owned(),
        ClientUse::Unreviewed => tl!("Licence: not reviewed for client work").to_owned(),
        ClientUse::Barred => tl!("Licence: not for client work").to_owned(),
    }
}

#[derive(Default)]
pub struct Remove {
    method: Method,
    model: Model,
    /// The layer whose Try again starts the next run.
    retry: Option<LayerId>,
}

impl Job for Remove {
    fn tools(&self) -> &'static [ToolKind] {
        &[ToolKind::Brush, ToolKind::Lasso, ToolKind::Polygon, ToolKind::Rectangle, ToolKind::SmartSelect]
    }

    fn options_bar(&mut self, ui: &mut egui::Ui, state: &mut AppState) {
        for (method, label) in [(Method::QuickHeal, tl!("Quick Heal")), (Method::Ai, tl!("AI Remove"))] {
            let response = widgets::selection(ui, label, self.method == method, SelectionStyle::Pill, None);
            let response = if method == Method::QuickHeal { response.on_hover_text(tl!("No AI: fills from the surroundings on the CPU")) } else { response };
            if response.clicked() {
                self.method = method;
            }
        }
        widgets::separator(ui, Profile::Editor, Some(22.0));
        state.tools.active_mut().options(ui);
        let painted = state.doc().is_some_and(|open| open.doc.working_mask().data.iter().any(|&v| v != 0));
        let removed_before = state.doc().is_some_and(|open| !open.doc.layers().is_empty());
        let can_run = painted && state.running.is_none();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let run = ui.add_enabled_ui(can_run, |ui| widgets::primary_button(ui, tl!("Remove"), 0.0)).inner;
            let reason = if painted {
                tl!("Wait for the running job to finish")
            } else if removed_before {
                tl!("Paint a new mask to remove again")
            } else {
                tl!("Paint over what to remove first")
            };
            if widgets::disabled_reason_tooltip(run, reason).clicked() {
                state.run_requested = true;
            }
            if ui.add_enabled_ui(painted, |ui| widgets::secondary_button(ui, tl!("Clear"), 0.0)).inner.clicked()
                && let Some(open) = state.doc_mut()
            {
                open.doc.clear_mask();
            }
            if self.method == Method::Ai {
                widgets::separator(ui, Profile::Editor, Some(22.0));
                ui.vertical(|ui| {
                    widgets::choice_menu(ui, "remove-model", self.model.label(), 220.0, |ui| {
                        for model in Model::ALL {
                            ui.selectable_value(&mut self.model, model, model.label());
                        }
                    });
                    let verdict = self.model.client_use();
                    let t = Tokens::get(ui.ctx());
                    let colour = if verdict == ClientUse::Cleared { t.text_dim } else { t.warning };
                    ui.label(RichText::new(licence_line(&verdict)).small().color(colour));
                });
            }
        });
        if can_run && !ui.ctx().text_edit_focused() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            state.run_requested = true;
        }
    }

    fn inspector(&mut self, ui: &mut egui::Ui, state: &mut AppState) {
        let busy = state.running.is_some();
        let Some(open) = state.doc_mut() else { return };
        match layers::show(ui, &mut open.doc, &[DocJob::Remove, DocJob::QuickHeal], busy) {
            Ok(Some(layer)) => {
                self.retry = Some(layer);
                state.run_requested = true;
            }
            Ok(None) => {}
            Err(error) => state.last = Some(Finished { label: tl!("Layers").to_owned(), elapsed: Duration::ZERO, error: Some(error.into()) }),
        }
    }

    fn run(&mut self, ctx: &egui::Context, state: &mut AppState) -> anyhow::Result<Running> {
        let retry = self.retry.take();
        let open = state.doc_mut().context(tl!("Open an image first"))?;
        let (job, image) = match retry {
            Some(layer) => (open.doc.retry_job(layer)?, open.doc.flatten_below(layer)?),
            None => {
                let kind = if self.method == Method::QuickHeal { DocJob::QuickHeal } else { DocJob::Remove };
                let job = open.doc.start_job(kind)?;
                let image = open.doc.flatten();
                // The job holds the selection now; undo brings the mask back.
                open.doc.clear_mask();
                (job, image)
            }
        };
        let (repair, label, mut recipe) = if job.kind() == DocJob::QuickHeal {
            (Repair::QuickHeal, tl!("Quick Heal").to_owned(), json!({ "method": "quick_heal" }))
        } else {
            let label = format!("{} - {}", tl!("AI Remove"), self.model.short());
            (Repair::Ai(self.model.engine()), label, json!({ "method": "ai_remove", "model": self.model.key() }))
        };
        let (doc, seed) = (open.key, li_ai::ops::new_seed());
        recipe["seed"] = seed.into();
        recipe["label"] = label.clone().into();
        Ok(Running::spawn(ctx, label, move |ctl| {
            let started = Instant::now();
            let patch = repair::run(&repair, &image, &job, seed, ctl)?;
            recipe["seconds"] = started.elapsed().as_secs_f64().into();
            Ok(Outcome::Patch { doc, job, patch, recipe })
        }))
    }
}
