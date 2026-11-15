//! Selection tools. Every tool writes the document's one working mask, through
//! [`Document::paint_mask`] and [`Document::clear_mask`], one undo step per stroke or shape; a job
//! freezes the mask when it starts.

use li_ai_doc::Document;
use li_canvas::camera::Camera;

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

    /// The stroke or outline in progress, and the mask tint, drawn over the image.
    fn overlay(&self, painter: &egui::Painter, camera: Camera, doc: &Document);
}

#[derive(Default)]
pub struct Tools {
    pub active: ToolKind,
}

impl Tools {
    pub fn active_mut(&mut self) -> &mut dyn Tool {
        self
    }
}

impl Tool for Tools {
    fn options(&mut self, _ui: &mut egui::Ui) {}

    fn pointer(&mut self, _response: &egui::Response, _camera: Camera, _doc: &mut Document) {}

    fn overlay(&self, _painter: &egui::Painter, _camera: Camera, _doc: &Document) {}
}
