//! The working mask drawn as the red selection tint, through li-canvas's R8 mask texture. Each
//! frame sends the GPU only the rectangle that changed since the last frame, whatever changed it:
//! a stroke, undo, a job freezing the mask or another document coming to the front.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use egui::{Color32, Rect, vec2};
use li_ai_doc::Mask;
use li_canvas::camera::Camera;
use li_canvas::{Canvas, MaskUpload, ViewParams};
use li_ui_kit::theme::Tokens;

/// The mask's view key, apart from the image view's; both write their view's uniforms each frame.
const VIEW_KEY: u64 = u64::MAX;
/// Tint opacity of the approved mockup (danger red at 48%).
const ALPHA: u8 = 122;

#[derive(Default)]
pub(super) struct MaskTint {
    /// What the GPU texture holds once every upload has arrived.
    shown: Option<Mask>,
    /// The last upload's rectangle (x0, y0, x1, y1) until it is in the texture; a frame that was
    /// not drawn never delivers it, so it goes out again with the next one.
    unconfirmed: Option<([usize; 4], Arc<AtomicBool>)>,
}

/// A brush stroke not yet in the mask: its coverage over the whole image and painted bounds.
pub(super) struct Preview<'a> {
    pub(super) cover: &'a Mask,
    /// x0, y0, x1, y1 in image pixels.
    pub(super) bounds: [usize; 4],
    pub(super) subtract: bool,
}

impl MaskTint {
    pub(super) fn paint(&mut self, painter: &egui::Painter, camera: Camera, mask: &Mask, preview: Option<Preview<'_>>) {
        let upload = self.sync(mask, preview.as_ref());
        let rect = painter.clip_rect();
        // Mask sides fit u32: `Document::open` checks the base.
        let params = view_params(camera, rect, [mask.width as u32, mask.height as u32]);
        let red = Tokens::get(painter.ctx()).danger;
        Canvas::paint_mask(painter, rect, params, Color32::from_rgba_unmultiplied(red.r(), red.g(), red.b(), ALPHA), upload);
    }

    /// Brings `shown` up to the mask with the preview applied; returns what the GPU lacks.
    fn sync(&mut self, mask: &Mask, preview: Option<&Preview<'_>>) -> Option<MaskUpload> {
        let changed = self.update(mask, preview);
        let missing = self.unconfirmed.take().filter(|(_, written)| !written.load(Ordering::Acquire)).map(|(rect, _)| rect);
        let [x0, y0, x1, y1] = match (changed, missing) {
            (Some(a), Some(b)) => [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])],
            (rect, None) | (None, rect) => rect?,
        };
        let coverage = self.shown.as_ref()?.crop(x0, y0, x1 - x0, y1 - y0).data;
        let written = Arc::new(AtomicBool::new(false));
        self.unconfirmed = Some(([x0, y0, x1, y1], Arc::clone(&written)));
        // Mask sides fit u32: `Document::open` checks the base.
        Some(MaskUpload { origin: [x0 as u32, y0 as u32], size: [(x1 - x0) as u32, (y1 - y0) as u32], coverage, written })
    }

    /// Copies the changed pixels into `shown`; returns their bounds, all of it for a new size.
    fn update(&mut self, mask: &Mask, preview: Option<&Preview<'_>>) -> Option<[usize; 4]> {
        let (width, height) = mask.dimensions();
        let mut row = Vec::new();
        let Some(shown) = self.shown.as_mut().filter(|shown| shown.dimensions() == (width, height)) else {
            let mut full = Mask::new(width, height);
            for y in 0..height {
                full.row_mut(y).copy_from_slice(target_row(mask, preview, y, &mut row));
            }
            self.shown = Some(full);
            self.unconfirmed = None;
            return Some([0, 0, width, height]);
        };
        let mut changed: Option<[usize; 4]> = None;
        for y in 0..height {
            let target = target_row(mask, preview, y, &mut row);
            let old = shown.row_mut(y);
            let first = target.iter().zip(old.iter()).position(|(a, b)| a != b);
            let last = target.iter().zip(old.iter()).rposition(|(a, b)| a != b);
            if let (Some(first), Some(last)) = (first, last) {
                old.copy_from_slice(target);
                let [x0, y0, x1, _] = changed.unwrap_or([first, y, last + 1, y + 1]);
                changed = Some([x0.min(first), y0, x1.max(last + 1), y + 1]);
            }
        }
        changed
    }
}

/// Row `y` of the mask as the tint shows it: with the stroke in progress applied.
fn target_row<'a>(mask: &'a Mask, preview: Option<&Preview<'_>>, y: usize, buffer: &'a mut Vec<u8>) -> &'a [u8] {
    let Some(preview) = preview.filter(|p| (p.bounds[1]..p.bounds[3]).contains(&y)) else { return mask.row(y) };
    let [x0, _, x1, _] = preview.bounds;
    buffer.clear();
    buffer.extend_from_slice(mask.row(y));
    for (pixel, &cover) in buffer[x0..x1].iter_mut().zip(&preview.cover.row(y)[x0..x1]) {
        *pixel = super::combine(*pixel, cover, preview.subtract);
    }
    buffer
}

/// The canvas view that `camera` draws into `rect`, for the mask texture.
fn view_params(camera: Camera, rect: Rect, doc_size: [u32; 2]) -> ViewParams {
    // The camera keeps its flip and angle private; read them back from where it sends the axes.
    let (x_axis, y_axis) = (camera.screen_delta(vec2(1.0, 0.0)), camera.screen_delta(vec2(0.0, 1.0)));
    let center = camera.to_document(rect.center());
    ViewParams {
        doc: VIEW_KEY,
        doc_size,
        zoom: camera.scale(),
        center: [center.x, center.y],
        shadow: false,
        pixel_grid: false,
        view_key: VIEW_KEY,
        display: 0,
        output: 0,
        hdr: None,
        flip: x_axis.x * y_axis.y - x_axis.y * y_axis.x < 0.0,
        rotation: (-y_axis.x).atan2(y_axis.y),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(width: usize, height: usize, data: &[u8]) -> Mask {
        Mask { width, height, data: data.to_vec() }
    }

    /// The upload's rectangle and coverage, marked as in the texture.
    fn deliver(upload: Option<MaskUpload>) -> Option<([u32; 2], [u32; 2], Vec<u8>)> {
        let upload = upload?;
        upload.written.store(true, Ordering::Release);
        Some((upload.origin, upload.size, upload.coverage))
    }

    #[test]
    fn only_the_changed_rectangle_is_sent_after_the_first_frame() {
        let mut tint = MaskTint::default();
        let mut current = mask(4, 3, &[0; 12]);
        assert_eq!(deliver(tint.sync(&current, None)), Some(([0, 0], [4, 3], vec![0; 12])), "the first frame sends the whole mask");
        assert_eq!(deliver(tint.sync(&current, None)), None, "nothing changed");

        current.set(1, 1, 200);
        current.set(2, 2, 90);
        assert_eq!(deliver(tint.sync(&current, None)), Some(([1, 1], [2, 2], vec![200, 0, 0, 90])));

        let resized = deliver(tint.sync(&mask(2, 2, &[7; 4]), None));
        assert_eq!(resized, Some(([0, 0], [2, 2], vec![7; 4])), "another document");
    }

    #[test]
    fn an_upload_that_never_reached_the_texture_goes_out_again() {
        let mut tint = MaskTint::default();
        let mut current = mask(4, 3, &[0; 12]);
        let lost = tint.sync(&current, None).expect("the whole mask");
        assert_eq!((lost.origin, lost.size), ([0, 0], [4, 3]));
        current.set(3, 2, 255);
        assert_eq!(deliver(tint.sync(&current, None)), Some(([0, 0], [4, 3], current.data.clone())), "the lost frame is merged in");
        current.set(0, 0, 255);
        assert_eq!(deliver(tint.sync(&current, None)), Some(([0, 0], [1, 1], vec![255])));
    }

    #[test]
    fn a_stroke_in_progress_shows_in_the_tint_before_it_reaches_the_mask() {
        let mut tint = MaskTint::default();
        let current = mask(3, 2, &[0, 0, 0, 255, 255, 255]);
        deliver(tint.sync(&current, None));
        let cover = mask(3, 2, &[0, 0, 0, 0, 255, 255]);
        let erase = Preview { cover: &cover, bounds: [1, 1, 3, 2], subtract: true };
        assert_eq!(deliver(tint.sync(&current, Some(&erase))), Some(([1, 1], [2, 1], vec![0, 0])), "the stroke erases two pixels");
        assert_eq!(deliver(tint.sync(&current, None)), Some(([1, 1], [2, 1], vec![255, 255])), "a dropped stroke leaves the tint");
    }

    #[test]
    fn the_mask_view_follows_a_flipped_turned_camera() {
        let rect = Rect::from_min_size(egui::pos2(10.0, 20.0), vec2(300.0, 200.0));
        let camera = Camera::new(rect, 2.0, [40.0, 30.0], true, 0.5);
        let params = view_params(camera, rect, [80, 60]);
        assert!(params.flip);
        assert!((params.rotation - 0.5).abs() < 1e-5, "{}", params.rotation);
        assert_eq!(params.zoom, 2.0);
        assert!((params.center[0] - 40.0).abs() < 1e-4 && (params.center[1] - 30.0).abs() < 1e-4, "{:?}", params.center);
    }
}
