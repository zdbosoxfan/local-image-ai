//! The brush: round dabs with a feathered edge, painted while the button is down and added to the
//! mask, or taken from it, as one undo step when it is released.

use egui::{Color32, Pos2, Stroke as Line};
use li_ai_doc::{Document, Mask};
use li_canvas::camera::Camera;

use super::tint::Preview;

/// Brush diameters in image pixels, as on the mockup's size slider.
const SIZES: std::ops::RangeInclusive<f32> = 1.0..=500.0;

pub(super) struct Brush {
    /// Diameter in image pixels.
    pub(super) size: f32,
    /// Width of the soft edge in image pixels, inside the diameter.
    pub(super) feather: f32,
    stroke: Option<Stroke>,
}

impl Default for Brush {
    fn default() -> Self {
        Self { size: 65.0, feather: 12.0, stroke: None }
    }
}

/// The coverage of the stroke being painted, over the whole image.
struct Stroke {
    subtract: bool,
    last: Pos2,
    cover: Mask,
    /// Painted area: x0, y0, x1, y1 in image pixels.
    bounds: Option<[usize; 4]>,
}

impl Brush {
    pub(super) fn options(&mut self, ui: &mut egui::Ui) {
        ui.label(li_i18n::tl!("Size"));
        let scale = li_ui_kit::slider::Scale { min: *SIZES.start() as f64, max: *SIZES.end() as f64, step: Some(1.0) };
        ui.allocate_ui(egui::vec2(90.0, ui.available_height()), |ui| li_ui_kit::slider::editor(ui, &mut self.size, scale, None));
        ui.add(egui::DragValue::new(&mut self.size).range(SIZES).max_decimals(0).suffix(" px"));
        ui.label(li_i18n::tl!("Feather"));
        ui.add(egui::DragValue::new(&mut self.feather).range(0.0..=*SIZES.end() / 2.0).max_decimals(0).suffix(" px"));
    }

    /// One step of [ or ]: 10% smaller or larger.
    pub(super) fn resize(&mut self, larger: bool) {
        let size = if larger { self.size * 1.1 } else { self.size / 1.1 };
        self.size = size.clamp(*SIZES.start(), *SIZES.end());
    }

    pub(super) fn pointer(&mut self, response: &egui::Response, camera: Camera, doc: &mut Document, subtract: bool) {
        if let (true, Some(pos)) = (response.is_pointer_button_down_on(), response.interact_pointer_pos()) {
            let (radius, feather) = (self.size / 2.0, self.feather);
            let to = camera.to_document(pos);
            match &mut self.stroke {
                Some(stroke) => stroke.line_to(to, radius, feather),
                None => {
                    let (width, height) = doc.working_mask().dimensions();
                    let mut stroke = Stroke { subtract, last: to, cover: Mask::new(width, height), bounds: None };
                    stroke.dab(to, radius, feather);
                    self.stroke = Some(stroke);
                }
            }
        } else if let Some(stroke) = self.stroke.take()
            && let Some([x0, y0, x1, y1]) = stroke.bounds
        {
            let shape = stroke.cover.crop(x0, y0, x1 - x0, y1 - y0);
            super::apply(doc, x0, y0, &shape, stroke.subtract);
        }
    }

    /// The stroke in progress, for the tint to show before it reaches the mask.
    pub(super) fn preview(&self) -> Option<Preview<'_>> {
        let stroke = self.stroke.as_ref()?;
        Some(Preview { cover: &stroke.cover, bounds: stroke.bounds?, subtract: stroke.subtract })
    }

    /// The brush outline under the pointer, white over a dark edge so it shows on any photo.
    pub(super) fn overlay(&self, painter: &egui::Painter, camera: Camera) {
        let Some(pos) = painter.ctx().pointer_hover_pos().filter(|p| painter.clip_rect().contains(*p)) else { return };
        let radius = self.size / 2.0 * camera.scale();
        painter.circle_stroke(pos, radius + 1.0, Line::new(1.0, Color32::from_black_alpha(150)));
        painter.circle_stroke(pos, radius, Line::new(1.5, Color32::WHITE));
    }
}

impl Stroke {
    /// Dabs from the last point to `to`, a quarter of the radius apart so the edge stays smooth.
    fn line_to(&mut self, to: Pos2, radius: f32, feather: f32) {
        let spacing = (radius / 4.0).max(0.5);
        let steps = (self.last.distance(to) / spacing).ceil().max(1.0) as usize;
        let from = self.last;
        for step in 1..=steps {
            self.dab(from.lerp(to, step as f32 / steps as f32), radius, feather);
        }
        self.last = to;
    }

    fn dab(&mut self, center: Pos2, radius: f32, feather: f32) {
        let (width, height) = self.cover.dimensions();
        let span = |c: f32, limit: usize| ((c - radius).floor().max(0.0) as usize, ((c + radius).ceil().max(0.0) as usize).min(limit));
        let ((x0, x1), (y0, y1)) = (span(center.x, width), span(center.y, height));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for y in y0..y1 {
            let row = self.cover.row_mut(y);
            for x in x0..x1 {
                let distance = Pos2::new(x as f32 + 0.5, y as f32 + 0.5).distance(center);
                row[x] = row[x].max(coverage(distance, radius, feather));
            }
        }
        let [bx0, by0, bx1, by1] = self.bounds.unwrap_or([x0, y0, x1, y1]);
        self.bounds = Some([bx0.min(x0), by0.min(y0), bx1.max(x1), by1.max(y1)]);
    }
}

/// Coverage of a pixel whose centre is `distance` from the dab's: full inside the feather, falling
/// to none at the radius. With no feather the edge is still smoothed over one pixel.
fn coverage(distance: f32, radius: f32, feather: f32) -> u8 {
    let feather = feather.min(radius);
    let v = if feather < 1.0 { radius - distance + 0.5 } else { (radius - distance) / feather };
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}
