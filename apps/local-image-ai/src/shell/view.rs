//! The canvas: each document on the GPU as its untouched original and its composited result, the
//! view's zoom and pan, and the Result | Split | Original compare.
//!
//! The original is uploaded once. The result texture appears with the first layer and from then on
//! only the area whose layers changed is composited on the CPU and uploaded; li-canvas tiles large
//! images and rebuilds the mipmaps of that area.

use std::collections::HashMap;
use std::sync::Arc;

use egui::{Align2, CursorIcon, Key, PointerButton, Rect, Sense, Stroke, Vec2, pos2};
use li_ai_doc::{Document, Layer};
use li_canvas::camera::Camera;
use li_canvas::{Canvas, ViewParams};
use li_i18n::tl;
use li_ui_kit::theme::Tokens;
use photocraft_codecs::{Image, SampleType};

use crate::app::OpenDoc;
use crate::tools::Tool;

/// Points between a fitted image and the canvas edge.
const FIT_MARGIN: f32 = 16.0;
const MIN_ZOOM: f32 = 1.0 / 64.0;
const MAX_ZOOM: f32 = 32.0;
/// Width of the split divider's grab area.
const DIVIDER_GRAB: f32 = 10.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Compare {
    #[default]
    Result,
    /// Original left of the divider, result right of it.
    Split,
    Original,
}

impl Compare {
    pub const ALL: [Compare; 3] = [Compare::Result, Compare::Split, Compare::Original];

    pub fn label(self) -> &'static str {
        match self {
            Compare::Result => tl!("Result"),
            Compare::Split => tl!("Split"),
            Compare::Original => tl!("Original"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Framing {
    Fit,
    /// Screen points per image pixel, and the image point at the centre of the canvas.
    At {
        zoom: f32,
        center: [f32; 2],
    },
}

struct DocView {
    framing: Framing,
    /// The original went to the GPU (which drops it when it is over the texture budget).
    original_sent: bool,
    /// The layers the result texture shows; `None` until the first layer needs that texture.
    shown: Option<Vec<Layer>>,
}

pub(super) struct View {
    canvas: Option<Canvas>,
    docs: HashMap<u64, DocView>,
    pub(super) compare: Compare,
    /// The split divider, as a fraction of the canvas width.
    split: f32,
    /// Last frame's canvas area, for zoom commands from the menus and the status bar.
    area: Rect,
}

impl View {
    /// `render` is `None` without a GPU (tests): documents then lay out and take input but show no
    /// pixels.
    pub(super) fn new(render: Option<&eframe::egui_wgpu::RenderState>) -> Self {
        Self { canvas: render.map(Canvas::new), docs: HashMap::new(), compare: Compare::default(), split: 0.5, area: Rect::NOTHING }
    }

    /// Screen points per image pixel.
    pub(super) fn zoom(&self, open: &OpenDoc) -> f32 {
        self.placement(open).0
    }

    pub(super) fn fit(&mut self, open: &OpenDoc) {
        self.entry(open.key).framing = Framing::Fit;
    }

    pub(super) fn zoom_to(&mut self, open: &OpenDoc, zoom: f32) {
        let center = self.placement(open).1;
        self.entry(open.key).framing = Framing::At { zoom: zoom.clamp(MIN_ZOOM, MAX_ZOOM), center };
    }

    /// Draws `open` into the rest of `ui` and handles pan and zoom. Pointer input goes to `tool`
    /// unless the view is panning with `pan_tool` (Hand), Space or the middle button.
    pub(super) fn show(&mut self, ui: &mut egui::Ui, open: &mut OpenDoc, tool: Option<&mut dyn Tool>, pan_tool: bool) {
        let rect = ui.available_rect_before_wrap();
        self.area = rect;
        let (width, height) = open.doc.base().dimensions();
        let (mut zoom, mut center) = self.placement(open);
        let response = ui.allocate_rect(rect, Sense::click_and_drag());
        let keys_free = !ui.ctx().egui_wants_keyboard_input();
        let (space, backslash) = ui.input(|i| (i.key_down(Key::Space), i.key_down(Key::Backslash)));
        let pan_mode = tool.is_none() || pan_tool || (space && keys_free);
        let mut moved = false;
        if response.dragged_by(PointerButton::Middle) || (pan_mode && response.dragged_by(PointerButton::Primary)) {
            let delta = response.drag_delta() / zoom;
            center = [center[0] - delta.x, center[1] - delta.y];
            moved = true;
        }
        if response.hovered() {
            let (scroll, pinch, pointer) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.pointer.hover_pos()));
            if let (true, Some(pointer)) = (pinch != 1.0, pointer) {
                let next = (zoom * pinch).clamp(MIN_ZOOM, MAX_ZOOM);
                center = zoom_about(center, zoom, next, pointer - rect.center());
                zoom = next;
                moved = true;
            } else if scroll != Vec2::ZERO {
                center = [center[0] - scroll.x / zoom, center[1] - scroll.y / zoom];
                moved = true;
            }
            if pan_mode {
                ui.ctx().set_cursor_icon(if response.dragged() { CursorIcon::Grabbing } else { CursorIcon::Grab });
            }
        }
        if moved {
            center = [center[0].clamp(0.0, width as f32), center[1].clamp(0.0, height as f32)];
            self.entry(open.key).framing = Framing::At { zoom, center };
        }

        let compare = if backslash && keys_free { Compare::Original } else { self.compare };
        if let Some(canvas) = &self.canvas {
            let view = self.docs.entry(open.key).or_insert_with(DocView::new);
            sync(canvas, open.key, &open.doc, view);
            let result = if view.shown.is_some() { result_key(open.key) } else { original_key(open.key) };
            let params = |doc, view_key| ViewParams {
                doc,
                doc_size: [width, height],
                zoom,
                center,
                shadow: true,
                pixel_grid: true,
                view_key,
                display: 0,
                output: 0,
                hdr: None,
                flip: false,
                rotation: 0.0,
            };
            let painter = ui.painter();
            let shown = match compare {
                Compare::Result => [Some(result), None],
                Compare::Original => [Some(original_key(open.key)), None],
                Compare::Split => [Some(original_key(open.key)), Some(result)],
            };
            let divider = rect.left() + self.split * rect.width();
            for (view_key, doc) in shown.into_iter().enumerate().filter_map(|(i, doc)| Some((i as u64, doc?))) {
                let clip = match (compare, view_key) {
                    (Compare::Split, 0) => Rect::from_min_max(rect.min, pos2(divider, rect.max.y)),
                    (Compare::Split, _) => Rect::from_min_max(pos2(divider, rect.min.y), rect.max),
                    _ => rect,
                };
                Canvas::paint(&painter.with_clip_rect(clip), rect, params(doc, view_key));
            }
            let missing = if canvas.fault().is_some() {
                Some(tl!("The graphics device stopped; restart Local Image AI to see the image again"))
            } else if shown.iter().flatten().any(|doc| !canvas.has(*doc, [width, height])) {
                Some(tl!("This image is too large for the graphics memory"))
            } else {
                None
            };
            if let Some(message) = missing {
                let t = Tokens::get(ui.ctx());
                painter.text(rect.center(), Align2::CENTER_CENTER, message, egui::TextStyle::Body.resolve(ui.style()), t.text_faint);
            }
        }

        let camera = Camera::new(rect, zoom, center, false, 0.0);
        if let Some(tool) = tool {
            if !pan_mode {
                tool.pointer(&response, camera, &mut open.doc);
            }
            // Clipped to the canvas, so the brush ring hides over the compare control and panels.
            tool.overlay(&ui.painter_at(rect), camera, &open.doc);
        }
        if compare == Compare::Split {
            self.split_divider(ui, rect);
        }
    }

    fn split_divider(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let x = rect.left() + self.split * rect.width();
        let grab = Rect::from_center_size(pos2(x, rect.center().y), egui::vec2(DIVIDER_GRAB, rect.height()));
        let response = ui.interact(grab, ui.id().with("split"), Sense::drag());
        if let Some(pointer) = response.interact_pointer_pos().filter(|_| response.dragged()) {
            self.split = ((pointer.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        }
        if response.hovered() || response.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        let t = Tokens::get(ui.ctx());
        ui.painter().vline(rect.left() + self.split * rect.width(), rect.y_range(), Stroke::new(li_ui_kit::widget_style::FOCUS_STROKE, t.text));
    }

    fn entry(&mut self, key: u64) -> &mut DocView {
        self.docs.entry(key).or_insert_with(DocView::new)
    }

    fn placement(&self, open: &OpenDoc) -> (f32, [f32; 2]) {
        let (width, height) = open.doc.base().dimensions();
        match self.docs.get(&open.key).map_or(Framing::Fit, |d| d.framing) {
            Framing::At { zoom, center } => (zoom, center),
            Framing::Fit => (fit_zoom(self.area, width, height), [width as f32 / 2.0, height as f32 / 2.0]),
        }
    }
}

impl DocView {
    fn new() -> Self {
        Self { framing: Framing::Fit, original_sent: false, shown: None }
    }
}

fn original_key(doc: u64) -> u64 {
    doc * 2
}

fn result_key(doc: u64) -> u64 {
    doc * 2 + 1
}

/// Brings the GPU textures of `doc` up to date with its layers.
fn sync(canvas: &Canvas, key: u64, doc: &Document, view: &mut DocView) {
    let (width, height) = doc.base().dimensions();
    let whole = [0, 0, width, height];
    if !view.original_sent {
        canvas.upload_full(original_key(key), [width, height], &rgba8(doc.base(), whole));
        view.original_sent = true;
    }
    let layers = doc.layers();
    match &view.shown {
        None if layers.is_empty() => return,
        None => canvas.upload_full(result_key(key), [width, height], &rgba8(&doc.flatten(), whole)),
        Some(shown) => {
            let Some(area) = changed_area(shown, layers) else { return };
            // False when the texture was over budget; the canvas then says the image is too large.
            canvas.upload_rect(result_key(key), [area[0], area[1]], [area[2] - area[0], area[3] - area[1]], &rgba8(&doc.flatten(), area));
        }
    }
    view.shown = Some(layers.to_vec());
}

/// The area `[x0, y0, x1, y1]` whose composite differs between two layer stacks: the rectangles
/// of every layer added, removed or changed.
fn changed_area(before: &[Layer], after: &[Layer]) -> Option<[u32; 4]> {
    let same = |a: &Layer, b: &Layer| {
        a.id == b.id
            && a.visible == b.visible
            && a.opacity == b.opacity
            && a.rect == b.rect
            && Arc::ptr_eq(&a.mask, &b.mask)
            && Arc::ptr_eq(&a.picked_candidate().patch, &b.picked_candidate().patch)
    };
    let gone = before.iter().filter(|a| !after.iter().any(|b| same(a, b)));
    let new = after.iter().filter(|b| !before.iter().any(|a| same(a, b)));
    // Layer rectangles lie inside the image, so their corners are not negative.
    gone.chain(new)
        .map(|l| [l.rect.x0, l.rect.y0, l.rect.x1, l.rect.y1].map(|v| v.max(0) as u32))
        .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
}

/// Premultiplied RGBA8 of the area `[x0, y0, x1, y1]` of an 8- or 16-bit RGB or RGBA image, the
/// only kinds a document holds.
fn rgba8(image: &Image, area: [u32; 4]) -> Vec<u8> {
    let channels = image.layout().channels();
    let wide = image.sample_type() == SampleType::U16;
    let (data, stride) = (image.data(), image.width() as usize);
    let sample = |index: usize| {
        if wide {
            let v = u32::from(u16::from_ne_bytes([data[index * 2], data[index * 2 + 1]]));
            ((v * 255 + 32_767) / 65_535) as u8
        } else {
            data[index]
        }
    };
    let [x0, y0, x1, y1] = area.map(|v| v as usize);
    let mut out = Vec::with_capacity((x1 - x0) * (y1 - y0) * 4);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * stride + x) * channels;
            let alpha = if channels == 4 { sample(i + 3) } else { u8::MAX };
            for c in 0..3 {
                out.push(((u32::from(sample(i + c)) * u32::from(alpha) + 127) / 255) as u8);
            }
            out.push(alpha);
        }
    }
    out
}

/// The zoom that shows the whole image in `area` with a margin.
fn fit_zoom(area: Rect, width: u32, height: u32) -> f32 {
    let room = area.size() - Vec2::splat(2.0 * FIT_MARGIN);
    let zoom = (room.x / width as f32).min(room.y / height as f32);
    if zoom.is_finite() && zoom > 0.0 { zoom.clamp(MIN_ZOOM, MAX_ZOOM) } else { 1.0 }
}

/// The centre that keeps the image point under `offset` (from the canvas centre) in place while
/// the zoom changes from `from` to `to`.
fn zoom_about(center: [f32; 2], from: f32, to: f32, offset: Vec2) -> [f32; 2] {
    let shift = offset / from - offset / to;
    [center[0] + shift.x, center[1] + shift.y]
}

#[cfg(test)]
mod tests {
    use super::*;
    use li_ai_doc::{JobKind, Mask};
    use photocraft_codecs::ChannelLayout;

    #[test]
    fn sixteen_bit_pixels_round_and_premultiply_for_the_gpu() {
        // Two RGBA pixels: opaque full white and a half-transparent mid grey.
        let image = Image::from_u16(2, 1, ChannelLayout::Rgba, &[65_535, 65_535, 65_535, 65_535, 32_896, 32_896, 32_896, 32_896]).unwrap();
        assert_eq!(rgba8(&image, [0, 0, 2, 1]), [255, 255, 255, 255, 64, 64, 64, 128]);
        assert_eq!(rgba8(&image, [1, 0, 2, 1]), [64, 64, 64, 128], "only the asked area");
        let rgb = Image::from_u8(1, 1, ChannelLayout::Rgb, vec![10, 20, 30]).unwrap();
        assert_eq!(rgba8(&rgb, [0, 0, 1, 1]), [10, 20, 30, 255]);
    }

    #[test]
    fn only_the_layer_that_changed_is_recomposited() {
        let image = Image::from_u8(32, 32, ChannelLayout::Rgb, vec![0; 32 * 32 * 3]).unwrap();
        let mut doc = Document::open(image, 1 << 20).unwrap();
        let add = |doc: &mut Document, x: u32, y: u32| {
            doc.clear_mask();
            doc.paint_mask(x, y, Mask { width: 4, height: 4, data: vec![255; 16] }).unwrap();
            let job = doc.start_job(JobKind::Remove).unwrap();
            let patch = Image::from_u8(4, 4, ChannelLayout::Rgba, vec![200; 64]).unwrap();
            doc.attach_result(job, patch, serde_json::Value::Null).unwrap()
        };
        add(&mut doc, 2, 2);
        let second = add(&mut doc, 20, 10);
        let before = doc.layers().to_vec();
        assert_eq!(changed_area(&before, doc.layers()), None);
        doc.set_visible(second, false).unwrap();
        assert_eq!(changed_area(&before, doc.layers()), Some([20, 10, 24, 14]));
        assert_eq!(changed_area(&[], &before), Some([2, 2, 24, 14]), "a new texture covers every layer");
    }

    #[test]
    fn zooming_keeps_the_point_under_the_pointer() {
        let (center, offset) = ([100.0, 50.0], Vec2::new(40.0, -20.0));
        let under = |center: [f32; 2], zoom: f32| [center[0] + offset.x / zoom, center[1] + offset.y / zoom];
        let zoomed = zoom_about(center, 0.5, 2.0, offset);
        assert_eq!(under(zoomed, 2.0), under(center, 0.5));
    }

    #[test]
    fn hand_stops_the_tools_input_but_keeps_its_overlay() {
        #[derive(Default)]
        struct Recording {
            pointer: usize,
            overlay: std::cell::Cell<usize>,
        }
        impl Tool for Recording {
            fn options(&mut self, _ui: &mut egui::Ui) {}
            fn pointer(&mut self, _response: &egui::Response, _camera: Camera, _doc: &mut Document) {
                self.pointer += 1;
            }
            fn overlay(&mut self, _painter: &egui::Painter, _camera: Camera, _doc: &Document) {
                self.overlay.set(self.overlay.get() + 1);
            }
        }
        let image = Image::from_u8(8, 8, ChannelLayout::Rgb, vec![0; 8 * 8 * 3]).unwrap();
        let mut open = OpenDoc { key: 0, path: None, made_from: None, name: "synthetic".into(), doc: Document::open(image, 1 << 20).unwrap() };
        let (mut view, mut tool) = (View::new(None), Recording::default());
        let ctx = egui::Context::default();
        for hand in [true, false] {
            ctx.run_ui(egui::RawInput::default(), |ui| view.show(ui, &mut open, Some(&mut tool), hand)).textures_delta.clear();
        }
        assert_eq!((tool.pointer, tool.overlay.get()), (1, 2), "Hand skips pointer input only");
    }

    #[test]
    fn fit_leaves_a_margin_and_survives_an_empty_area() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(1032.0, 532.0));
        assert_eq!(fit_zoom(area, 2000, 1000), 0.5);
        assert_eq!(fit_zoom(Rect::NOTHING, 2000, 1000), 1.0);
    }
}
