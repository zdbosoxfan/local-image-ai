//! The document behind Local Image AI: the opened image as an untouched base, AI results stacked on
//! it as masked layers with candidates, one working mask the selection tools paint, and undo.
//!
//! Only masked pixels may change. [`Document::flatten`] starts from a copy of the base and rewrites
//! a pixel only where a visible layer's mask, patch alpha and opacity are all non-zero, so every
//! other pixel, the ICC profile and the metadata leave byte for byte as they came in.
#![forbid(unsafe_code)]

mod composite;
mod history;

use std::sync::Arc;

use li_raster::{Frame, Region};
use photocraft_codecs::{ChannelLayout, Image, SampleType};
use serde_json::Value;

use history::{History, Op};

/// 8-bit coverage: 0 keeps the base, 255 takes the result.
pub type Mask = Frame<u8>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayerId(u64);

/// The job that made a layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    Remove,
    /// Non-AI texture and dust removal on the CPU.
    QuickHeal,
    Generate,
    Edit,
    /// The subject kept, its background replaced; covers the whole image.
    Cutout,
}

#[derive(Clone, Debug)]
pub struct Candidate {
    /// RGBA, 8 or 16 bit, the size of its layer's `rect`.
    pub patch: Arc<Image>,
    /// What recreates this result: model, prompt, seed and settings.
    pub recipe: Value,
}

/// A result layer. Only [`Document`] changes one, so every change can be undone.
#[derive(Clone, Debug)]
pub struct Layer {
    pub id: LayerId,
    pub kind: JobKind,
    /// Where the patch and mask sit, in base pixels.
    pub rect: Region,
    /// Feathered coverage, the size of `rect`.
    pub mask: Arc<Mask>,
    /// Never empty; "Try again" appends.
    pub candidates: Vec<Candidate>,
    pub picked: usize,
    pub visible: bool,
    /// 0..=1.
    pub opacity: f32,
    /// When its first job started; layers stack in this order.
    rank: u64,
}

impl Layer {
    pub fn picked_candidate(&self) -> &Candidate {
        &self.candidates[self.picked]
    }
}

/// A job's inputs, frozen when it starts so mask edits made while it runs cannot change it.
#[derive(Clone, Debug)]
pub struct Job {
    kind: JobKind,
    rect: Region,
    mask: Arc<Mask>,
    target: Option<LayerId>,
    rank: u64,
}

impl Job {
    pub fn kind(&self) -> JobKind {
        self.kind
    }
    /// The area the result patch must cover, in base pixels.
    pub fn rect(&self) -> Region {
        self.rect
    }
    pub fn mask(&self) -> &Mask {
        &self.mask
    }
}

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("Local Image AI edits 8- or 16-bit RGB or RGBA images; convert this {layout:?} {sample:?} image first")]
    UnsupportedBase { layout: ChannelLayout, sample: SampleType },
    #[error("the image is too large to edit ({width} x {height} pixels)")]
    TooLarge { width: u32, height: u32 },
    #[error("the region is empty or reaches outside the image")]
    OutOfBounds,
    #[error("paint a mask over the area to change first")]
    EmptyMask,
    #[error("the result must be an 8- or 16-bit RGBA patch of {width} x {height} pixels")]
    PatchMismatch { width: u32, height: u32 },
    #[error("that layer no longer exists")]
    NoLayer,
    #[error("that candidate no longer exists")]
    NoCandidate,
}

pub struct Document {
    base: Image,
    layers: Vec<Layer>,
    mask: Mask,
    history: History,
    next_id: u64,
}

impl Document {
    /// `history_cap` bounds the bytes undo keeps alive beyond what the layers themselves hold.
    pub fn open(base: Image, history_cap: usize) -> Result<Self, Error> {
        let (layout, sample) = (base.layout(), base.sample_type());
        if !matches!(layout, ChannelLayout::Rgb | ChannelLayout::Rgba) || !matches!(sample, SampleType::U8 | SampleType::U16) {
            return Err(Error::UnsupportedBase { layout, sample });
        }
        let (width, height) = base.dimensions();
        if i32::try_from(width).is_err() || i32::try_from(height).is_err() {
            return Err(Error::TooLarge { width, height });
        }
        let mask = Mask::new(width as usize, height as usize);
        Ok(Self { base, layers: Vec::new(), mask, history: History::new(history_cap), next_id: 0 })
    }

    pub fn base(&self) -> &Image {
        &self.base
    }

    /// Bottom to top.
    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }

    pub fn working_mask(&self) -> &Mask {
        &self.mask
    }

    /// Writes `values` into the working mask at `(x, y)` as one undo step (one stroke or selection).
    pub fn paint_mask(&mut self, x: u32, y: u32, values: Mask) -> Result<(), Error> {
        let (width, height) = (u32::try_from(values.width), u32::try_from(values.height));
        let (Ok(width), Ok(height)) = (width, height) else { return Err(Error::OutOfBounds) };
        let (image_w, image_h) = self.base.dimensions();
        let fits = |start: u32, len: u32, limit: u32| len > 0 && start.checked_add(len).is_some_and(|end| end <= limit);
        if !fits(x, width, image_w) || !fits(y, height, image_h) {
            return Err(Error::OutOfBounds);
        }
        self.commit(Op::Mask { x: x as usize, y: y as usize, pixels: values });
        Ok(())
    }

    pub fn clear_mask(&mut self) {
        if self.mask.data.iter().any(|&v| v != 0) {
            let pixels = Mask::new(self.mask.width, self.mask.height);
            self.commit(Op::Mask { x: 0, y: 0, pixels });
        }
    }

    /// Clears the working mask as one undo step if it is still exactly the selection `job` froze,
    /// so a selection can stay painted until its result lands; one changed meanwhile is kept.
    pub fn clear_job_selection(&mut self, job: &Job) {
        let r = job.rect;
        let (x, y, w, h) = (r.x0 as usize, r.y0 as usize, r.width() as usize, r.height() as usize);
        if painted_bounds(&self.mask) == Some(r) && self.mask.crop(x, y, w, h) == *job.mask {
            self.clear_mask();
        }
    }

    /// Freezes the working mask's painted area for a new job.
    pub fn start_job(&mut self, kind: JobKind) -> Result<Job, Error> {
        let rect = painted_bounds(&self.mask).ok_or(Error::EmptyMask)?;
        let mask = self.mask.crop(rect.x0 as usize, rect.y0 as usize, rect.width() as usize, rect.height() as usize);
        let rank = self.next_id;
        self.next_id += 1;
        Ok(Job { kind, rect, mask: Arc::new(mask), target: None, rank })
    }

    /// Freezes the whole image for a job whose patch alpha decides which pixels change, so it needs
    /// no painted mask and leaves the working mask alone.
    pub fn start_whole_job(&mut self, kind: JobKind) -> Job {
        let (width, height) = (self.mask.width, self.mask.height);
        let rank = self.next_id;
        self.next_id += 1;
        // Mask dimensions fit i32: `Document::open` checks the base.
        let rect = Region::new(0, 0, width as i32, height as i32);
        Job { kind, rect, mask: Arc::new(Mask::filled(width, height, 255)), target: None, rank }
    }

    /// "Try again": the same job on the same mask, whose result becomes another candidate.
    pub fn retry_job(&self, layer: LayerId) -> Result<Job, Error> {
        let layer = &self.layers[self.index_of(layer)?];
        Ok(Job { kind: layer.kind, rect: layer.rect, mask: Arc::clone(&layer.mask), target: Some(layer.id), rank: layer.rank })
    }

    /// Adds a finished job's patch as one undo step at the end of history, however late it
    /// arrives. It becomes the picked candidate of the layer for its selection: its retry layer,
    /// or the layer of the same kind on the same mask. With no such layer (none yet, or discarded
    /// meanwhile) it becomes a new layer where its job started: above the layers whose jobs started
    /// earlier, below the later ones.
    pub fn attach_result(&mut self, job: Job, patch: Image, recipe: Value) -> Result<LayerId, Error> {
        let (width, height) = (job.rect.width(), job.rect.height());
        let is_rgba = patch.layout() == ChannelLayout::Rgba && matches!(patch.sample_type(), SampleType::U8 | SampleType::U16);
        if !is_rgba || patch.dimensions() != (width, height) {
            return Err(Error::PatchMismatch { width, height });
        }
        let candidate = Candidate { patch: Arc::new(patch), recipe };
        if let Some(index) = self.result_layer(&job) {
            let mut layer = self.layers[index].clone();
            layer.candidates.push(candidate);
            layer.picked = layer.candidates.len() - 1;
            layer.visible = true;
            let id = layer.id;
            self.commit(Op::Replace { index, layer });
            return Ok(id);
        }
        let id = LayerId(self.next_id);
        self.next_id += 1;
        let index = self.layers.iter().position(|l| l.rank > job.rank).unwrap_or(self.layers.len());
        let layer =
            Layer { id, kind: job.kind, rect: job.rect, mask: job.mask, candidates: vec![candidate], picked: 0, visible: true, opacity: 1.0, rank: job.rank };
        self.commit(Op::Insert { index, layer });
        Ok(id)
    }

    pub fn pick_candidate(&mut self, layer: LayerId, candidate: usize) -> Result<(), Error> {
        let index = self.index_of(layer)?;
        let current = &self.layers[index];
        if candidate >= current.candidates.len() {
            return Err(Error::NoCandidate);
        }
        if current.picked != candidate {
            let layer = Layer { picked: candidate, ..current.clone() };
            self.commit(Op::Replace { index, layer });
        }
        Ok(())
    }

    pub fn set_visible(&mut self, layer: LayerId, visible: bool) -> Result<(), Error> {
        let index = self.index_of(layer)?;
        if self.layers[index].visible != visible {
            let layer = Layer { visible, ..self.layers[index].clone() };
            self.commit(Op::Replace { index, layer });
        }
        Ok(())
    }

    /// Clamped to 0..=1; NaN counts as 0.
    pub fn set_opacity(&mut self, layer: LayerId, opacity: f32) -> Result<(), Error> {
        let index = self.index_of(layer)?;
        let opacity = if opacity.is_nan() { 0.0 } else { opacity.clamp(0.0, 1.0) };
        if self.layers[index].opacity != opacity {
            let layer = Layer { opacity, ..self.layers[index].clone() };
            self.commit(Op::Replace { index, layer });
        }
        Ok(())
    }

    /// Discarding a layer's only candidate discards the layer.
    pub fn discard_candidate(&mut self, layer: LayerId, candidate: usize) -> Result<(), Error> {
        let index = self.index_of(layer)?;
        let mut layer = self.layers[index].clone();
        if candidate >= layer.candidates.len() {
            return Err(Error::NoCandidate);
        }
        if layer.candidates.len() == 1 {
            self.commit(Op::Remove { index });
            return Ok(());
        }
        layer.candidates.remove(candidate);
        if layer.picked > candidate || layer.picked == layer.candidates.len() {
            layer.picked -= 1;
        }
        self.commit(Op::Replace { index, layer });
        Ok(())
    }

    pub fn discard_layer(&mut self, layer: LayerId) -> Result<(), Error> {
        let index = self.index_of(layer)?;
        self.commit(Op::Remove { index });
        Ok(())
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    pub fn undo(&mut self) -> bool {
        let Some(op) = self.history.take_undo() else { return false };
        let inverse = self.apply(op);
        self.history.push_redo(inverse);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(op) = self.history.take_redo() else { return false };
        let inverse = self.apply(op);
        self.history.push_undo(inverse);
        true
    }

    /// The byte cap has dropped the oldest undo steps; the UI says so.
    pub fn history_trimmed(&self) -> bool {
        self.history.trimmed()
    }

    /// The base with every visible layer composited over it (normal blend), at the base's layout
    /// and bit depth, with its ICC profile and metadata. Saving it, even over the original, is not
    /// a document change and leaves undo as it was.
    pub fn flatten(&self) -> Image {
        composite::flatten(&self.base, &self.layers)
    }

    /// [`Self::flatten`] with only the visible layers under `layer`: what "Try again" repairs.
    pub fn flatten_below(&self, layer: LayerId) -> Result<Image, Error> {
        Ok(composite::flatten(&self.base, &self.layers[..self.index_of(layer)?]))
    }

    /// The base with every visible layer except the one `job`'s result will join, so "Try again"
    /// samples the same edit afresh instead of editing the result it adds a candidate to.
    pub fn flatten_for(&self, job: &Job) -> Image {
        let Some(skip) = self.result_layer(job) else { return self.flatten() };
        let others: Vec<Layer> = self.layers.iter().enumerate().filter(|&(i, _)| i != skip).map(|(_, l)| l.clone()).collect();
        composite::flatten(&self.base, &others)
    }

    /// The layer `job`'s result joins: its retry layer, or the layer of the same kind on the same mask.
    fn result_layer(&self, job: &Job) -> Option<usize> {
        let selection = |l: &Layer| l.kind == job.kind && l.rect == job.rect && l.mask == job.mask;
        job.target.and_then(|id| self.index_of(id).ok()).or_else(|| self.layers.iter().rposition(selection))
    }

    fn index_of(&self, id: LayerId) -> Result<usize, Error> {
        self.layers.iter().position(|l| l.id == id).ok_or(Error::NoLayer)
    }

    fn commit(&mut self, op: Op) {
        let inverse = self.apply(op);
        self.history.record(inverse, &self.layers);
    }

    /// Applies `op` and returns the op that reverses it.
    fn apply(&mut self, op: Op) -> Op {
        match op {
            Op::Mask { x, y, pixels } => {
                let previous = self.mask.crop(x, y, pixels.width, pixels.height);
                self.mask.paste(&pixels, x, y);
                Op::Mask { x, y, pixels: previous }
            }
            Op::Insert { index, layer } => {
                self.layers.insert(index, layer);
                Op::Remove { index }
            }
            Op::Remove { index } => Op::Insert { index, layer: self.layers.remove(index) },
            Op::Replace { index, layer } => Op::Replace { index, layer: std::mem::replace(&mut self.layers[index], layer) },
        }
    }
}

/// Bounding box of the non-zero pixels.
fn painted_bounds(mask: &Mask) -> Option<Region> {
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for y in 0..mask.height {
        let row = mask.row(y);
        if let (Some(first), Some(last)) = (row.iter().position(|&v| v != 0), row.iter().rposition(|&v| v != 0)) {
            x0 = x0.min(first);
            x1 = x1.max(last + 1);
            y0 = y0.min(y);
            y1 = y + 1;
        }
    }
    // Mask dimensions fit i32: `Document::open` checks the base.
    (x1 > 0).then(|| Region::new(x0 as i32, y0 as i32, x1 as i32, y1 as i32))
}
