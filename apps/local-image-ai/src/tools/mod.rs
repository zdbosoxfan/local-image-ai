//! Selection tools. Every tool writes the document's one working mask, through
//! [`Document::paint_mask`] and [`Document::clear_mask`], one undo step per stroke or shape; a job
//! freezes the mask when it starts, so the tools keep working and undoing while it runs.

mod brush;
mod shape;
mod smart;
mod tint;

use egui::{Key, Modifiers};
use li_ai_doc::{Document, Mask};
use li_canvas::camera::Camera;
use li_ui_kit::widgets::{SelectionStyle, selection};

use brush::Brush;
use shape::{Lasso, Polygon, Rectangle};
use smart::SmartSelect;
use tint::MaskTint;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolKind {
    #[default]
    Brush,
    Lasso,
    Polygon,
    Rectangle,
    /// "Select subject" from the on-device cutout model.
    SmartSelect,
}

impl ToolKind {
    pub fn label(self) -> &'static str {
        match self {
            ToolKind::Brush => li_i18n::tl!("Brush"),
            ToolKind::Lasso => li_i18n::tl!("Lasso"),
            ToolKind::Polygon => li_i18n::tl!("Polygon lasso"),
            ToolKind::Rectangle => li_i18n::tl!("Rectangle"),
            ToolKind::SmartSelect => li_i18n::tl!("Smart select"),
        }
    }
}

pub trait Tool {
    /// The tool's settings (size, feather, add or subtract), placed by the job in its options bar.
    fn options(&mut self, ui: &mut egui::Ui);

    /// One frame of pointer input over the canvas. `camera` maps screen points to image pixels
    /// (`to_document`) and back.
    fn pointer(&mut self, response: &egui::Response, camera: Camera, doc: &mut Document);

    /// The mask tint, then the stroke or outline in progress, drawn over the image.
    fn overlay(&mut self, painter: &egui::Painter, camera: Camera, doc: &Document);
}

/// Whether a stroke or shape adds to the mask or takes away from it; Alt picks the other one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Add,
    Subtract,
}

#[derive(Default)]
pub struct Tools {
    pub active: ToolKind,
    mode: Mode,
    brush: Brush,
    lasso: Lasso,
    polygon: Polygon,
    rectangle: Rectangle,
    smart: SmartSelect,
    tint: MaskTint,
}

impl Tools {
    pub fn active_mut(&mut self) -> &mut dyn Tool {
        self
    }

    /// The selection keys of the shortcut sheet (Photoshop and Affinity): the tool keys of
    /// [`Self::pick`]; [ and ] resize the brush by 10%; Esc and Ctrl+D clear the selection;
    /// Ctrl+Shift+I inverts it. While a polygon is open, Enter closes it, Backspace takes back its
    /// last point and Esc drops it.
    pub fn keys(&mut self, ctx: &egui::Context, offered: &[ToolKind], doc: &mut Document) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let pressed = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        let polygon_open = self.active == ToolKind::Polygon && self.polygon.is_open();
        if polygon_open && pressed(Modifiers::NONE, Key::Enter) {
            self.polygon.close(doc);
        }
        if polygon_open && pressed(Modifiers::NONE, Key::Backspace) {
            self.polygon.undo_point();
        }
        if pressed(Modifiers::NONE, Key::Escape) {
            if polygon_open {
                self.polygon.cancel();
            } else {
                doc.clear_mask();
            }
        }
        if pressed(Modifiers::COMMAND, Key::D) {
            doc.clear_mask();
        }
        if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::I) {
            invert(doc);
        }
        if pressed(Modifiers::NONE, Key::OpenBracket) {
            self.brush.resize(false);
        }
        if pressed(Modifiers::NONE, Key::CloseBracket) {
            self.brush.resize(true);
        }
        self.pick(ctx, offered);
    }

    /// B, L, Shift+L, M and W pick a tool among `offered`, the active job's, with or without an
    /// image open.
    pub fn pick(&mut self, ctx: &egui::Context, offered: &[ToolKind]) {
        // Alt is held to subtract while painting, and a plain key also matches with Alt held.
        if ctx.input(|i| i.modifiers.alt) {
            return;
        }
        let pressed = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        // Shift+L flips between the two lasso modes, as in Photoshop.
        let other_lasso = if self.active == ToolKind::Lasso { ToolKind::Polygon } else { ToolKind::Lasso };
        for (modifiers, key, kind) in [
            (Modifiers::SHIFT, Key::L, other_lasso),
            (Modifiers::NONE, Key::B, ToolKind::Brush),
            (Modifiers::NONE, Key::L, ToolKind::Lasso),
            (Modifiers::NONE, Key::M, ToolKind::Rectangle),
            (Modifiers::NONE, Key::W, ToolKind::SmartSelect),
        ] {
            if pressed(modifiers, key) && offered.contains(&kind) {
                self.active = kind;
            }
        }
    }
}

impl Tool for Tools {
    fn options(&mut self, ui: &mut egui::Ui) {
        match self.active {
            ToolKind::Brush => self.brush.options(ui),
            ToolKind::Polygon => {
                ui.label(li_i18n::tl!("Click to add points, double-click or Enter to close"));
            }
            ToolKind::SmartSelect => self.smart.options(ui),
            ToolKind::Lasso | ToolKind::Rectangle => {}
        }
        for (mode, label) in [(Mode::Add, li_i18n::tl!("Add")), (Mode::Subtract, li_i18n::tl!("Subtract"))] {
            if selection(ui, label, self.mode == mode, SelectionStyle::Segment, None).clicked() {
                self.mode = mode;
            }
        }
    }

    fn pointer(&mut self, response: &egui::Response, camera: Camera, doc: &mut Document) {
        self.smart.poll(doc);
        let subtract = (self.mode == Mode::Subtract) != response.ctx.input(|i| i.modifiers.alt);
        match self.active {
            ToolKind::Brush => self.brush.pointer(response, camera, doc, subtract),
            ToolKind::Lasso => self.lasso.pointer(response, camera, doc, subtract),
            ToolKind::Polygon => self.polygon.pointer(response, camera, doc, subtract),
            ToolKind::Rectangle => self.rectangle.pointer(response, camera, doc, subtract),
            ToolKind::SmartSelect => self.smart.pointer(response, doc, subtract),
        }
    }

    fn overlay(&mut self, painter: &egui::Painter, camera: Camera, doc: &Document) {
        let preview = if self.active == ToolKind::Brush { self.brush.preview() } else { None };
        self.tint.paint(painter, camera, doc.working_mask(), preview);
        match self.active {
            ToolKind::Brush => self.brush.overlay(painter, camera),
            ToolKind::Lasso => self.lasso.overlay(painter, camera),
            ToolKind::Polygon => self.polygon.overlay(painter, camera),
            ToolKind::Rectangle => self.rectangle.overlay(painter, camera),
            ToolKind::SmartSelect => {}
        }
    }
}

/// One mask pixel after a stroke or shape of coverage `shape` lands on it.
fn combine(mask: u8, shape: u8, subtract: bool) -> u8 {
    if subtract { mask.min(255 - shape) } else { mask.max(shape) }
}

/// Adds `shape`, coverage whose top-left corner sits at image pixel (`x`, `y`), to the working
/// mask, or takes it away, as one undo step. A shape that changes nothing adds no step.
fn apply(doc: &mut Document, x: usize, y: usize, shape: &Mask, subtract: bool) {
    let old = doc.working_mask().crop(x, y, shape.width, shape.height);
    let new = old.zip_map(shape, |m, s| combine(m, s, subtract));
    if new != old {
        // Mask sides fit u32: `Document::open` checks the base.
        doc.paint_mask(x as u32, y as u32, new).expect("tools clip their shapes to the image");
    }
}

/// Selects every pixel the selection leaves out, and the reverse, as one undo step.
fn invert(doc: &mut Document) {
    let inverted = doc.working_mask().map(|v| 255 - v);
    doc.paint_mask(0, 0, inverted).expect("the inverted mask is the image's size");
}

/// Draws a selection outline given in image pixels, visible on any photo: white over a dark edge.
fn outline(painter: &egui::Painter, camera: Camera, points: &[egui::Pos2], closed: bool) {
    let screen: Vec<_> = points.iter().map(|&p| camera.to_screen(p)).collect();
    for stroke in [egui::Stroke::new(3.0, egui::Color32::from_black_alpha(150)), egui::Stroke::new(1.0, egui::Color32::WHITE)] {
        let shape = if closed { egui::Shape::closed_line(screen.clone(), stroke) } else { egui::Shape::line(screen.clone(), stroke) };
        painter.add(shape);
    }
}

#[cfg(test)]
mod tests;
