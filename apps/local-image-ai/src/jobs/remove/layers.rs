//! The Layers section of the inspector: each result layer with its candidates, Try again,
//! visibility, opacity and discard, above the protected original.

use egui::{Rect, RichText, Stroke, Ui, Vec2};
use li_ai_doc::{Document, JobKind, Layer, LayerId};
use li_i18n::tl;
use li_ui_kit::slider::{self, Scale};
use li_ui_kit::theme::Tokens;
use li_ui_kit::widgets::{self, Profile};

/// Room for the opacity percentage after its slider.
const PERCENT_WIDTH: f32 = 36.0;

enum Action {
    Show(LayerId, bool),
    Discard(LayerId),
    Pick(LayerId, usize),
    Opacity(LayerId, f32),
    Retry(LayerId),
}

/// Draws the layers of `doc`, top first, and applies what was clicked. Returns the layer whose
/// Try again was pressed; only layers of a `retryable` kind offer it, and none while `busy`.
pub fn show(ui: &mut Ui, doc: &mut Document, retryable: &[JobKind], busy: bool) -> Result<Option<LayerId>, li_ai_doc::Error> {
    let t = Tokens::get(ui.ctx());
    ui.horizontal(|ui| {
        ui.label(RichText::new(tl!("Layers")).strong());
        let edits = li_i18n::trn(li_i18n::current(), doc.layers().len() as u64, "{n} edit", "{n} edits");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new(edits).color(t.text_dim)));
    });
    let mut actions = Vec::new();
    for (index, layer) in doc.layers().iter().enumerate().rev() {
        egui::Frame::new().fill(t.card).stroke(Stroke::new(1.0, t.card_border)).corner_radius(t.radius).inner_margin(10).show(ui, |ui| {
            card(ui, &t, layer, index + 1, retryable.contains(&layer.kind) && !busy, &mut actions);
        });
    }
    if doc.working_mask().data.iter().any(|&v| v != 0) {
        egui::Frame::new().stroke(Stroke::new(1.0, t.card_border)).corner_radius(t.radius).inner_margin(10).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(tl!("Selection"));
            ui.label(RichText::new(tl!("Not an edit until Remove")).small().color(t.text_dim));
        });
    }
    egui::Frame::new().inner_margin(10).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(tl!("Original"));
                ui.label(RichText::new(tl!("Protected - never changed")).small().color(t.text_dim));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(li_ui_kit::icons::image("lock", 14.0, t.text_dim));
            });
        });
    });
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
        ui.label(RichText::new(tl!("Original pixels kept outside the mask")).small().color(t.text_dim));
    });
    let mut retry = None;
    for action in actions {
        match action {
            Action::Show(id, visible) => doc.set_visible(id, visible)?,
            Action::Discard(id) => doc.discard_layer(id)?,
            Action::Pick(id, candidate) => doc.pick_candidate(id, candidate)?,
            Action::Opacity(id, opacity) => doc.set_opacity(id, opacity)?,
            Action::Retry(id) => retry = Some(id),
        }
    }
    Ok(retry)
}

fn card(ui: &mut Ui, t: &Tokens, layer: &Layer, number: usize, can_retry: bool, actions: &mut Vec<Action>) {
    let id = layer.id;
    ui.horizontal(|ui| {
        let (icon, hint) = if layer.visible { ("eye", tl!("Hide layer")) } else { ("eye-off", tl!("Show layer")) };
        if icon_button(ui, icon, hint).clicked() {
            actions.push(Action::Show(id, !layer.visible));
        }
        ui.vertical(|ui| {
            ui.label(format!("{} {number}", kind_label(layer.kind)));
            let recipe = &layer.picked_candidate().recipe;
            if let (Some(label), Some(seconds)) = (recipe["label"].as_str(), recipe["seconds"].as_f64()) {
                ui.label(RichText::new(format!("{label} - {seconds:.1} s")).small().color(t.text_dim));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_button(ui, "trash", tl!("Discard layer")).clicked() {
                actions.push(Action::Discard(id));
            }
        });
    });
    let count = layer.candidates.len();
    if count > 1 {
        ui.horizontal(|ui| {
            if ui.add_enabled_ui(layer.picked > 0, |ui| icon_button(ui, "chevron-left", tl!("Previous candidate"))).inner.clicked() {
                actions.push(Action::Pick(id, layer.picked - 1));
            }
            let (picked, total) = ((layer.picked + 1).to_string(), count.to_string());
            ui.label(li_i18n::fmt(tl!("Candidate {picked} of {total}"), &[("picked", &picked), ("total", &total)]));
            if ui.add_enabled_ui(layer.picked + 1 < count, |ui| icon_button(ui, "chevron-right", tl!("Next candidate"))).inner.clicked() {
                actions.push(Action::Pick(id, layer.picked + 1));
            }
        });
    }
    if can_retry && widgets::secondary_button(ui, tl!("Try again"), ui.available_width()).clicked() {
        actions.push(Action::Retry(id));
    }
    opacity(ui, layer, actions);
}

/// The document, and so the canvas, takes the new opacity only when the slider is let go, as one
/// undo step; while dragging, only the slider shows the value.
fn opacity(ui: &mut Ui, layer: &Layer, actions: &mut Vec<Action>) {
    let key = ui.id().with(("opacity", layer.id));
    let mut percent = ui.data(|d| d.get_temp::<f32>(key)).unwrap_or(layer.opacity * 100.0);
    let response = ui
        .horizontal(|ui| {
            ui.label(tl!("Opacity"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_sized([PERCENT_WIDTH, ui.available_height()], egui::Label::new(format!("{percent:.0}%")));
                slider::editor(ui, &mut percent, Scale { min: 0.0, max: 100.0, step: Some(1.0) }, None)
            })
            .inner
        })
        .inner;
    if response.dragged() {
        ui.data_mut(|d| d.insert_temp(key, percent));
    } else {
        ui.data_mut(|d| d.remove::<f32>(key));
        if response.changed() || response.drag_stopped() {
            actions.push(Action::Opacity(layer.id, percent / 100.0));
        }
    }
}

fn icon_button(ui: &mut Ui, icon: &str, label: &str) -> egui::Response {
    widgets::icon_button(ui, Vec2::splat(24.0), false, true, label, Profile::Editor, |ui, rect, colour| {
        li_ui_kit::icons::image(icon, 14.0, colour).paint_at(ui, Rect::from_center_size(rect.center(), Vec2::splat(14.0)));
    })
    .on_hover_text(label)
}

fn kind_label(kind: JobKind) -> &'static str {
    match kind {
        JobKind::Remove => tl!("Remove"),
        JobKind::QuickHeal => tl!("Quick Heal"),
        JobKind::Generate => tl!("Generate"),
        JobKind::Edit => tl!("Edit"),
        JobKind::Cutout => tl!("Cutout"),
    }
}
