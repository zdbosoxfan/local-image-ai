//! Smart select: a click finds the photo's subject with the on-device cutout model (the fast tier
//! of `li_ai::ops::cpu_cutout`, on its own thread) and adds it to the mask, or takes it away.

use std::sync::mpsc::{self, Receiver, TryRecvError};

use anyhow::Context as _;
use li_ai::JobControl;
use li_ai_doc::{Document, Mask};

#[derive(Default)]
pub(super) struct SmartSelect {
    pending: Option<Pending>,
    /// Why the last search found nothing.
    error: Option<String>,
}

struct Pending {
    subtract: bool,
    image: ImageId,
    result: Receiver<anyhow::Result<Mask>>,
}

/// Which document a search was for: the base pixels never move or change while it is open.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ImageId {
    address: usize,
    size: (u32, u32),
}

impl ImageId {
    fn of(doc: &Document) -> Self {
        Self { address: doc.base().data().as_ptr().addr(), size: doc.base().dimensions() }
    }
}

impl SmartSelect {
    pub(super) fn options(&mut self, ui: &mut egui::Ui) {
        if self.pending.is_some() {
            ui.spinner();
            ui.label(li_i18n::tl!("Finding the subject..."));
        } else if let Some(error) = &self.error {
            ui.label(error);
        } else {
            ui.label(li_i18n::tl!("Click the image to select its subject"));
        }
    }

    /// Applies a finished search; runs every frame the canvas passes pointer input to the tools.
    pub(super) fn poll(&mut self, doc: &mut Document) {
        let Some(pending) = &self.pending else { return };
        match pending.result.try_recv() {
            Ok(result) => self.finish(result, doc),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                self.error = Some(li_i18n::tl!("Smart select stopped unexpectedly; click again").to_owned());
            }
        }
    }

    pub(super) fn pointer(&mut self, response: &egui::Response, doc: &Document, subtract: bool) {
        if response.clicked() && self.pending.is_none() {
            self.start(&response.ctx, doc, subtract);
        }
    }

    fn start(&mut self, ctx: &egui::Context, doc: &Document, subtract: bool) {
        let base = doc.base();
        let (width, height) = base.dimensions();
        let rgba = base.to_rgba8();
        let dir = li_ai::AiSettings::cached_model_dir();
        let (sender, result) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let subject = image::RgbaImage::from_raw(width, height, rgba)
                .context("the image could not be prepared for the cutout model")
                .and_then(|image| li_ai::ops::cpu_cutout(&image, false, &dir, &JobControl::new()))
                .map(|matte| Mask { width: width as usize, height: height as usize, data: matte.into_raw() });
            // A closed receiver means the document or the app is gone and nobody is waiting.
            if sender.send(subject).is_ok() {
                ctx.request_repaint();
            }
        });
        self.pending = Some(Pending { subtract, image: ImageId::of(doc), result });
        self.error = None;
    }

    /// Applies a search's result to `doc` if it is still the document the search was for.
    fn finish(&mut self, result: anyhow::Result<Mask>, doc: &mut Document) {
        let Some(pending) = self.pending.take() else { return };
        match result {
            Ok(_) if pending.image != ImageId::of(doc) => {
                self.error = Some(li_i18n::tl!("Another image is open now; click again").to_owned());
            }
            Ok(subject) => super::apply(doc, 0, 0, &subject, pending.subtract),
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use photocraft_codecs::{ChannelLayout, Image};

    use super::*;

    fn doc() -> Document {
        Document::open(Image::from_u8(4, 2, ChannelLayout::Rgb, vec![60; 24]).unwrap(), 1 << 20).unwrap()
    }

    fn searching(smart: &mut SmartSelect, doc: &Document, subtract: bool) -> mpsc::Sender<anyhow::Result<Mask>> {
        let (sender, result) = mpsc::channel();
        // As `start` does.
        smart.pending = Some(Pending { subtract, image: ImageId::of(doc), result });
        smart.error = None;
        sender
    }

    #[test]
    fn a_found_subject_lands_only_on_the_document_it_was_found_for() {
        let subject = || Mask { width: 4, height: 2, data: vec![0, 255, 255, 0, 0, 128, 255, 0] };
        let (mut first, mut second) = (doc(), doc());
        let mut smart = SmartSelect::default();

        searching(&mut smart, &first, false).send(Ok(subject())).unwrap();
        smart.poll(&mut second);
        assert!(smart.pending.is_none() && smart.error.is_some(), "a result for another image is dropped and said so");
        assert!(!second.can_undo());

        searching(&mut smart, &first, false).send(Ok(subject())).unwrap();
        smart.poll(&mut first);
        assert_eq!(first.working_mask(), &subject());
        assert!(smart.error.is_none());
        assert!(first.undo() && !first.can_undo(), "the subject is one undo step");

        searching(&mut smart, &first, false).send(Err(anyhow::anyhow!("Install the model"))).unwrap();
        smart.poll(&mut first);
        assert_eq!(smart.error.as_deref(), Some("Install the model"));
        assert!(!first.can_undo());

        drop(searching(&mut smart, &first, false));
        smart.poll(&mut first);
        assert!(smart.pending.is_none() && smart.error.is_some(), "a worker that died is reported");
    }

    #[test]
    fn a_subject_found_with_subtract_is_taken_from_the_mask() {
        let mut doc = doc();
        doc.paint_mask(0, 0, Mask { width: 4, height: 2, data: vec![255; 8] }).unwrap();
        let mut smart = SmartSelect::default();
        let subject = Mask { width: 4, height: 2, data: vec![0, 255, 255, 0, 0, 0, 55, 0] };
        searching(&mut smart, &doc, true).send(Ok(subject)).unwrap();
        smart.poll(&mut doc);
        assert_eq!(doc.working_mask().data, vec![255, 0, 0, 255, 255, 255, 200, 255]);
    }
}
