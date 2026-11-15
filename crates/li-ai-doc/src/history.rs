//! Undo as a stack of inverse operations. Patches and masks are shared by `Arc` between layers and
//! history, so the byte cap counts each buffer once and ignores those the live layers still use.

use std::collections::{HashSet, VecDeque};
use std::iter;
use std::sync::Arc;

use crate::{Layer, Mask};

pub(crate) enum Op {
    Mask { x: usize, y: usize, pixels: Mask },
    Insert { index: usize, layer: Layer },
    Remove { index: usize },
    Replace { index: usize, layer: Layer },
}

pub(crate) struct History {
    undo: VecDeque<Op>,
    redo: Vec<Op>,
    cap: usize,
    trimmed: bool,
}

impl History {
    pub(crate) fn new(cap: usize) -> Self {
        Self { undo: VecDeque::new(), redo: Vec::new(), cap, trimmed: false }
    }

    /// A new step: clears redo, then drops the oldest steps while over the cap (never the newest).
    pub(crate) fn record(&mut self, inverse: Op, live: &[Layer]) {
        self.redo.clear();
        self.undo.push_back(inverse);
        while self.undo.len() > 1 && self.bytes(live) > self.cap {
            self.undo.pop_front();
            self.trimmed = true;
        }
    }

    pub(crate) fn take_undo(&mut self) -> Option<Op> {
        self.undo.pop_back()
    }

    pub(crate) fn push_redo(&mut self, op: Op) {
        self.redo.push(op);
    }

    pub(crate) fn take_redo(&mut self) -> Option<Op> {
        self.redo.pop()
    }

    pub(crate) fn push_undo(&mut self, op: Op) {
        self.undo.push_back(op);
    }

    pub(crate) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(crate) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub(crate) fn trimmed(&self) -> bool {
        self.trimmed
    }

    fn bytes(&self, live: &[Layer]) -> usize {
        let mut seen: HashSet<usize> = live.iter().flat_map(buffers).map(|(addr, _)| addr).collect();
        let mut total = 0;
        for op in &self.undo {
            match op {
                Op::Mask { pixels, .. } => total += pixels.data.len(),
                Op::Insert { layer, .. } | Op::Replace { layer, .. } => {
                    total += buffers(layer).filter(|(addr, _)| seen.insert(*addr)).map(|(_, len)| len).sum::<usize>();
                }
                Op::Remove { .. } => {}
            }
        }
        total
    }
}

/// `(address, bytes)` of each shared buffer a layer holds.
fn buffers(layer: &Layer) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mask = (Arc::as_ptr(&layer.mask).addr(), layer.mask.data.len());
    iter::once(mask).chain(layer.candidates.iter().map(|c| (Arc::as_ptr(&c.patch).addr(), c.patch.data().len())))
}
