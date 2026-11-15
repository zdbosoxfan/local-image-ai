//! Lasso, polygon lasso and rectangle: an outline drawn over the image, filled into the mask as
//! one undo step when it closes. A pixel is inside when its centre is.

use egui::{Pos2, pos2, vec2};
use li_ai_doc::{Document, Mask};
use li_canvas::camera::Camera;

/// How near the first point, in screen points, a click closes the polygon.
const CLOSE_DISTANCE: f32 = 6.0;

#[derive(Default)]
pub(super) struct Lasso {
    /// Image pixels; empty when no outline is being drawn.
    points: Vec<Pos2>,
    subtract: bool,
}

impl Lasso {
    pub(super) fn pointer(&mut self, response: &egui::Response, camera: Camera, doc: &mut Document, subtract: bool) {
        if let (true, Some(pos)) = (response.is_pointer_button_down_on(), response.interact_pointer_pos()) {
            let p = camera.to_document(pos);
            if self.points.is_empty() {
                self.subtract = subtract;
            }
            // One point per screen point moved keeps long outlines small.
            if self.points.last().is_none_or(|last| last.distance(p) * camera.scale() >= 1.0) {
                self.points.push(p);
            }
        } else if !self.points.is_empty() {
            fill(doc, &std::mem::take(&mut self.points), self.subtract);
        }
    }

    pub(super) fn overlay(&self, painter: &egui::Painter, camera: Camera) {
        super::outline(painter, camera, &self.points, false);
    }
}

#[derive(Default)]
pub(super) struct Polygon {
    points: Vec<Pos2>,
    subtract: bool,
}

impl Polygon {
    pub(super) fn pointer(&mut self, response: &egui::Response, camera: Camera, doc: &mut Document, subtract: bool) {
        let Some(pos) = response.interact_pointer_pos() else { return };
        let near_first = self.points.first().is_some_and(|&first| camera.to_screen(first).distance(pos) <= CLOSE_DISTANCE);
        if self.points.len() >= 3 && (response.double_clicked() || response.clicked() && near_first) {
            self.close(doc);
        } else if response.clicked() {
            if self.points.is_empty() {
                self.subtract = subtract;
            }
            self.points.push(camera.to_document(pos));
        }
    }

    pub(super) fn is_open(&self) -> bool {
        !self.points.is_empty()
    }

    /// Fills the outline when it has an area; a closed polygon of under three points is dropped.
    pub(super) fn close(&mut self, doc: &mut Document) {
        let points = std::mem::take(&mut self.points);
        if points.len() >= 3 {
            fill(doc, &points, self.subtract);
        }
    }

    pub(super) fn undo_point(&mut self) {
        self.points.pop();
    }

    pub(super) fn cancel(&mut self) {
        self.points.clear();
    }

    /// The points so far and the edge following the pointer.
    pub(super) fn overlay(&self, painter: &egui::Painter, camera: Camera) {
        let mut points = self.points.clone();
        if let Some(hover) = painter.ctx().pointer_hover_pos().filter(|_| self.is_open()) {
            points.push(camera.to_document(hover));
        }
        super::outline(painter, camera, &points, false);
    }
}

#[derive(Default)]
pub(super) struct Rectangle {
    /// Corners in image pixels while dragging.
    drag: Option<(Pos2, Pos2)>,
    subtract: bool,
}

impl Rectangle {
    pub(super) fn pointer(&mut self, response: &egui::Response, camera: Camera, doc: &mut Document, subtract: bool) {
        if let (true, Some(pos)) = (response.is_pointer_button_down_on(), response.interact_pointer_pos()) {
            let p = camera.to_document(pos);
            let start = match self.drag {
                Some((start, _)) => start,
                None => {
                    self.subtract = subtract;
                    p
                }
            };
            let end = if response.ctx.input(|i| i.modifiers.shift) { square(start, p) } else { p };
            self.drag = Some((start, end));
        } else if let Some((start, end)) = self.drag.take() {
            fill(doc, &corners(start, end), self.subtract);
        }
    }

    pub(super) fn overlay(&self, painter: &egui::Painter, camera: Camera) {
        if let Some((start, end)) = self.drag {
            super::outline(painter, camera, &corners(start, end), true);
        }
    }
}

/// Shift: the corner opposite `start` on the square whose side is the drag's longer side.
fn square(start: Pos2, end: Pos2) -> Pos2 {
    let delta = end - start;
    let side = delta.x.abs().max(delta.y.abs());
    start + vec2(side.copysign(delta.x), side.copysign(delta.y))
}

fn corners(a: Pos2, b: Pos2) -> [Pos2; 4] {
    [a, pos2(b.x, a.y), b, pos2(a.x, b.y)]
}

fn fill(doc: &mut Document, points: &[Pos2], subtract: bool) {
    let (width, height) = doc.working_mask().dimensions();
    if let Some((x, y, shape)) = rasterize(points, width, height) {
        super::apply(doc, x, y, &shape, subtract);
    }
}

/// The pixels inside the closed outline `points` (even-odd rule) that lie in a `width` x `height`
/// image, as a mask over their bounding box with its top-left corner; `None` when there are none.
fn rasterize(points: &[Pos2], width: usize, height: usize) -> Option<(usize, usize, Mask)> {
    let (min, max) = points.iter().fold((pos2(f32::MAX, f32::MAX), pos2(f32::MIN, f32::MIN)), |(lo, hi), &p| (lo.min(p), hi.max(p)));
    // Pixel x is inside a span [a, b) when its centre x + 0.5 is.
    let first = |v: f32, limit: usize| ((v - 0.5).ceil().max(0.0) as usize).min(limit);
    let (x0, x1, y0, y1) = (first(min.x, width), first(max.x, width), first(min.y, height), first(max.y, height));
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    let mut shape = Mask::new(x1 - x0, y1 - y0);
    let mut crossings = Vec::new();
    for y in y0..y1 {
        let centre = y as f32 + 0.5;
        crossings.clear();
        for (a, b) in points.iter().zip(points.iter().cycle().skip(1)) {
            if (a.y <= centre) != (b.y <= centre) {
                crossings.push(a.x + (centre - a.y) / (b.y - a.y) * (b.x - a.x));
            }
        }
        crossings.sort_by(f32::total_cmp);
        let row = shape.row_mut(y - y0);
        for [a, b] in crossings.as_chunks::<2>().0 {
            let (start, end) = (first(*a, width).max(x0), first(*b, width).min(x1));
            if start < end {
                row[start - x0..end - x0].fill(255);
            }
        }
    }
    Some((x0, y0, shape))
}
