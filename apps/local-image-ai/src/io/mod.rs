//! Opening and saving images: TIFF (8 and 16 bit), JPEG, PNG and WebP, keeping ICC and EXIF, IPTC
//! and XMP metadata.

use std::path::{Path, PathBuf};

use photocraft_codecs::Image;

use crate::app::OpenDoc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SaveMode {
    /// A new file beside the original, which is never touched.
    #[default]
    Copy,
    /// Replace the original, which goes to the desktop trash first.
    Overwrite,
}

pub fn open(path: &Path) -> anyhow::Result<Image> {
    Ok(photocraft_codecs::decode(&std::fs::read(path)?)?)
}

/// Writes `open` flattened and returns the path written.
pub fn save(_open: &OpenDoc, _mode: SaveMode) -> anyhow::Result<PathBuf> {
    anyhow::bail!("saving is not built yet")
}
