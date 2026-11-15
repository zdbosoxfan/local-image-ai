//! The Layers section of the inspector: the result layers, top first, over the protected original.
//! The selected layer shows its candidates and opacity.

use egui::{Align, Color32, Layout, RichText, Sense, Stroke};
use li_ai_doc::{Document, JobKind, LayerId};
use li_i18n::tl;
use li_ui_kit::slider::{self, Scale};
use li_ui_kit::theme::Tokens;

use super::{SMALL_BUTTON, SMALL_ICON, icon_button};

/// Room for the opacity percentage after its slider.
const PERCENT_WIDTH: f32 = 36.0;

#[derive(Default)]
pub(super) struct Layers {
    /// The layer whose candidates and opacity show; the top one when unset or gone.
    selected: Option<LayerId>,
    /// Opacity in percent while its slider is dragged, committed on release as one undo step.
    dragging: Option<(LayerId, f32)>,
}

enum Change {
    Select(LayerId),
    Visible(LayerId, bool),
    Discard(LayerId),
    Pick(LayerId, usize),
    Opacity(LayerId, f32),
}

impl Layers {
    pub(super) fn show(&mut self, ui: &mut egui::Ui, doc: &mut Document) -> Result<(), li_ai_doc::Error> {
        let t = Tokens::get(ui.ctx());
        let layers = doc.layers();
        let selected = self.selected.filter(|id| layers.iter().any(|l| l.id == *id)).or(layers.last().map(|l| l.id));
        let mut change = None;
        ui.horizontal(|ui| {
            ui.strong(tl!("Layers"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let edits = li_i18n::trn(li_i18n::current(), layers.len() as u64, "{n} edit", "{n} edits");
                ui.label(RichText::new(edits).color(t.text_faint));
            });
        });
        for (index, layer) in layers.iter().enumerate().rev() {
            let number = layers[..=index].iter().filter(|l| l.kind == layer.kind).count();
            let open = selected == Some(layer.id);
            let (fill, stroke) = if open { (t.row_selected, Stroke::new(1.0, t.accent_border)) } else { (Color32::TRANSPARENT, Stroke::NONE) };
            egui::Frame::new().fill(fill).stroke(stroke).corner_radius(t.radius).inner_margin(8).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (icon, label) = if layer.visible { ("eye", tl!("Hide layer")) } else { ("eye-off", tl!("Show layer")) };
                    if icon_button(ui, icon, SMALL_BUTTON, SMALL_ICON, false, true, label).clicked() {
                        change = Some(Change::Visible(layer.id, !layer.visible));
                    }
                    if ui.add(egui::Label::new(format!("{} {number}", kind_label(layer.kind))).sense(Sense::click())).clicked() {
                        change = Some(Change::Select(layer.id));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icon_button(ui, "x", SMALL_BUTTON, SMALL_ICON, false, true, tl!("Discard layer")).clicked() {
                            change = Some(Change::Discard(layer.id));
                        }
                    });
                });
                if !open {
                    return;
                }
                let count = layer.candidates.len();
                ui.horizontal(|ui| {
                    if icon_button(ui, "chevron-left", SMALL_BUTTON, SMALL_ICON, false, layer.picked > 0, tl!("Previous candidate")).clicked() {
                        change = Some(Change::Pick(layer.id, layer.picked - 1));
                    }
                    let (i, n) = ((layer.picked + 1).to_string(), count.to_string());
                    ui.label(li_i18n::fmt(tl!("Candidate {i} of {n}"), &[("i", &i), ("n", &n)]));
                    if icon_button(ui, "chevron-right", SMALL_BUTTON, SMALL_ICON, false, layer.picked + 1 < count, tl!("Next candidate")).clicked() {
                        change = Some(Change::Pick(layer.id, layer.picked + 1));
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(tl!("Opacity"));
                    let mut value = match self.dragging {
                        Some((id, value)) if id == layer.id => value,
                        _ => layer.opacity * 100.0,
                    };
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_sized([PERCENT_WIDTH, ui.available_height()], egui::Label::new(format!("{value:.0}%")));
                        let response = slider::editor(ui, &mut value, Scale { min: 0.0, max: 100.0, step: Some(1.0) }, None);
                        if response.dragged() {
                            self.dragging = Some((layer.id, value));
                        } else if response.changed() || response.drag_stopped() {
                            self.dragging = None;
                            change = Some(Change::Opacity(layer.id, value / 100.0));
                        }
                    });
                });
            });
        }
        egui::Frame::new().inner_margin(8).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(li_ui_kit::icons::image("lock", SMALL_ICON, t.text_faint));
                ui.vertical(|ui| {
                    ui.label(tl!("Original"));
                    ui.label(RichText::new(tl!("Protected - never changed")).small().color(t.text_faint));
                });
            });
        });
        // Only a masked result keeps the original around it; a whole-image cutout has no mask.
        if doc.layers().iter().any(|l| l.kind != li_ai_doc::JobKind::Cutout) {
            ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                ui.label(RichText::new(tl!("Original pixels kept outside the mask")).small().color(t.text_faint));
            });
        }

        match change {
            None => {}
            Some(Change::Select(id)) => self.selected = Some(id),
            Some(Change::Visible(id, visible)) => doc.set_visible(id, visible)?,
            Some(Change::Discard(id)) => doc.discard_layer(id)?,
            Some(Change::Pick(id, candidate)) => doc.pick_candidate(id, candidate)?,
            Some(Change::Opacity(id, opacity)) => doc.set_opacity(id, opacity)?,
        }
        Ok(())
    }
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
