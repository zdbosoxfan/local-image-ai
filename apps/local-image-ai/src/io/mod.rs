//! Opening and saving images: TIFF (8 and 16 bit), JPEG, PNG and WebP, keeping ICC and EXIF, IPTC
//! and XMP metadata.
//!
//! A saved file is the document flattened: the base with its layers composited, at the base's
//! layout and bit depth, in the format it was opened from. Only masked pixels differ from the
//! opened image, except in JPEG, where re-encoding is lossy everywhere.

pub mod autosave;
mod metadata;

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Context;
use photocraft_codecs::{DecodeOptions, DetectedFormat, EncodeOptions, Format, Image, Limits};

use crate::app::OpenDoc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SaveMode {
    /// A new file beside the original, which is never touched.
    #[default]
    Copy,
    /// Replace the original, which goes to the desktop trash first.
    Overwrite,
}

/// Added to a saved copy's name: `photo.tif` is saved as `photo-ai.tif`.
const COPY_SUFFIX: &str = "-ai";

pub fn open(path: &Path) -> anyhow::Result<Image> {
    let bytes = std::fs::read(path).with_context(|| format!("couldn't read {}", path.display()))?;
    let raw_name = path.extension().and_then(OsStr::to_str).is_some_and(photocraft_codecs::raw_from_extension);
    let format = match photocraft_codecs::identify(&bytes) {
        Some(DetectedFormat::RawTiffLike | DetectedFormat::RawOther) => None,
        _ if raw_name => None,
        Some(DetectedFormat::Raster(format @ (Format::Tiff | Format::Jpeg | Format::Png | Format::WebP))) => Some(format),
        _ => anyhow::bail!("Local Image AI opens TIFF, JPEG, PNG and WebP files"),
    };
    let Some(format) = format else {
        anyhow::bail!("This is a raw file. Develop it in Capture One and export a 16-bit TIFF to open here.");
    };
    // The default limits stop at 32 MP; a 50 MP camera TIFF must open.
    let options = DecodeOptions { limits: Limits::desktop_photo(), ..Default::default() };
    let mut image = photocraft_codecs::decode_as_with(format, &bytes, &options)?;
    metadata::keep_iptc(format, &bytes, &mut image.meta);
    Ok(image)
}

/// Writes `open` flattened and returns the path written. `disclose_ai` records in the file's XMP
/// that generative AI made or changed it (IPTC DigitalSourceType).
pub fn save(open: &OpenDoc, mode: SaveMode, disclose_ai: bool) -> anyhow::Result<PathBuf> {
    save_with(open, mode, disclose_ai, li_ai::trash::copy_to_trash)
}

/// [`save`] with the trash that keeps an overwritten original, so tests leave the user's alone.
fn save_with(open: &OpenDoc, mode: SaveMode, disclose_ai: bool, trash: impl FnOnce(&Path) -> std::io::Result<PathBuf>) -> anyhow::Result<PathBuf> {
    let (format, target) = match (mode, &open.path) {
        (SaveMode::Copy, Some(path)) => (source_format(path)?, copy_path(path)?),
        (SaveMode::Copy, None) => new_file(&open.name, open.made_from.as_deref())?,
        (SaveMode::Overwrite, Some(path)) => {
            if !open.doc.base().warnings.is_empty() {
                anyhow::bail!("This file holds more than one image or is damaged; saving over it would lose the rest. Save a copy instead.");
            }
            (source_format(path)?, path.clone())
        }
        (SaveMode::Overwrite, None) => anyhow::bail!("This image was made here, so it has no original file to save over; save a copy"),
    };
    let bytes = encode(open, format, disclose_ai)?;
    if mode == SaveMode::Overwrite {
        // The trash gets a copy and the original stays in place until the new file replaces it
        // in one rename, so a crash leaves one version or the other, never neither.
        trash(&target).with_context(|| format!("couldn't put {} in the trash, so it was not replaced", target.display()))?;
    }
    write_atomic(&target, &bytes)?;
    Ok(target)
}

fn encode(open: &OpenDoc, format: Format, disclose_ai: bool) -> anyhow::Result<Vec<u8>> {
    let mut image = open.doc.flatten();
    // Thumbnails and Photoshop's layers would still show what was removed.
    if let Some(exif) = &mut image.meta.exif {
        lightcraft_tiff::exif::drop_thumbnail(exif);
    }
    image.meta.photoshop_layers = None;
    if let Some(resources) = &mut image.meta.photoshop_resources {
        *resources = lightcraft_meta::without_photoshop_previews(resources);
    }
    if disclose_ai && let Some(source) = metadata::ai_source(open) {
        image.meta.xmp = Some(metadata::disclose(image.meta.xmp.as_deref(), source)?);
    }
    let options = EncodeOptions { jpeg_quality: 95, jpeg_chroma_subsampling: false, ..Default::default() };
    let bytes = photocraft_codecs::encode(&image, format, &options)?;
    Ok(match (format, &image.meta.photoshop_resources) {
        (Format::Jpeg, Some(resources)) => metadata::jpeg_with_resources(&bytes, resources)?,
        _ => bytes,
    })
}

/// The format to save as, from the file's current contents, or from its extension when it is
/// gone or unreadable.
fn source_format(path: &Path) -> anyhow::Result<Format> {
    let detected = std::fs::read(path).ok().and_then(|bytes| photocraft_codecs::detect(&bytes));
    let named = || path.extension().and_then(OsStr::to_str).and_then(photocraft_codecs::from_extension);
    match detected.or_else(named) {
        Some(format @ (Format::Tiff | Format::Jpeg | Format::Png | Format::WebP)) => Ok(format),
        _ => anyhow::bail!("can't tell which format to save {} in", path.display()),
    }
}

/// The first free `<stem>-ai[-n].<ext>` beside `original`.
fn copy_path(original: &Path) -> anyhow::Result<PathBuf> {
    let dir = original.parent().context("the original has no folder")?;
    let stem = original.file_stem().context("the original has no name")?.to_string_lossy();
    let ext = original.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    free_path(dir, copy_stem(&stem), &ext)
}

/// `name` without the suffix [`copy_path`] added, so a copy of a copy is numbered rather than
/// suffixed again.
fn copy_stem(name: &str) -> &str {
    let unnumbered = name.rsplit_once('-').filter(|(_, n)| n.parse::<u32>().is_ok()).map_or(name, |(stem, _)| stem);
    unnumbered.strip_suffix(COPY_SUFFIX).unwrap_or(name)
}

/// The format and path of a copy of an image with no original: beside the photo it was made from,
/// else in the Pictures folder, in the format its name ends with, else PNG.
fn new_file(name: &str, made_from: Option<&Path>) -> anyhow::Result<(Format, PathBuf)> {
    let dir = match made_from.and_then(Path::parent) {
        Some(dir) => dir.to_owned(),
        None => dirs::picture_dir().or_else(dirs::home_dir).context("no Pictures or home folder to save in")?,
    };
    let name = Path::new(name);
    let stem = name.file_stem().map_or_else(|| "image".into(), |s| s.to_string_lossy());
    let named = name.extension().and_then(OsStr::to_str).and_then(|ext| match photocraft_codecs::from_extension(ext) {
        Some(format @ (Format::Tiff | Format::Jpeg | Format::Png | Format::WebP)) => Some((format, format!(".{ext}"))),
        _ => None,
    });
    let (format, ext) = named.unwrap_or((Format::Png, ".png".into()));
    Ok((format, free_path(&dir, &stem, &ext)?))
}

fn free_path(dir: &Path, stem: &str, ext: &str) -> anyhow::Result<PathBuf> {
    (1..10_000)
        .map(|n| if n == 1 { dir.join(format!("{stem}{COPY_SUFFIX}{ext}")) } else { dir.join(format!("{stem}{COPY_SUFFIX}-{n}{ext}")) })
        .find(|path| std::fs::symlink_metadata(path).is_err())
        .with_context(|| format!("no free name for a copy of {stem} in {}", dir.display()))
}

/// Writes beside `path` and renames over it, so nobody sees a half-written file.
fn write_atomic(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let name = path.file_name().context("no file name")?.to_string_lossy();
    let temp = path.with_file_name(format!(".{name}.{}.part", std::process::id()));
    let written = std::fs::File::create(&temp).and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all())).and_then(|()| std::fs::rename(&temp, path));
    if let Err(error) = written {
        // The temp file may not exist; the write error is the one worth reporting.
        std::fs::remove_file(&temp).unwrap_or(());
        return Err(error).with_context(|| format!("couldn't write {}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use photocraft_codecs::ChannelLayout;

    use super::*;
    use crate::app::AppState;
    use crate::settings::Settings;

    #[test]
    fn saving_over_puts_the_original_in_the_trash_and_the_result_in_its_place() {
        let dir = std::env::temp_dir().join(format!("li-ai-io-overwrite-{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("deck.png");
        let base = Image::from_u8(8, 8, ChannelLayout::Rgb, vec![30; 192]).unwrap();
        let original = photocraft_codecs::encode(&base, Format::Png, &EncodeOptions::default()).unwrap();
        std::fs::write(&path, &original).unwrap();
        let mut state = AppState::new(Settings::default());
        state.add_doc("deck.png".into(), Some(path.clone()), open(&path).unwrap()).unwrap();
        let doc = &mut state.doc_mut().unwrap().doc;
        doc.paint_mask(2, 2, li_ai_doc::Mask { width: 2, height: 2, data: vec![255; 4] }).unwrap();
        let job = doc.start_job(li_ai_doc::JobKind::Remove).unwrap();
        doc.attach_result(job, Image::from_u8(2, 2, ChannelLayout::Rgba, vec![250; 16]).unwrap(), serde_json::Value::Null).unwrap();

        let trash = dir.join("Trash");
        let saved = save_with(state.doc().unwrap(), SaveMode::Overwrite, false, |p| li_ai::trash::copy_to_trash_in(p, &trash)).unwrap();
        assert_eq!(saved, path);
        assert_eq!(std::fs::read(trash.join("files/deck.png")).unwrap(), original);
        assert_eq!(open(&path).unwrap().data(), state.doc().unwrap().doc.flatten().data());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "only the photo and the trash are left");

        state.doc_mut().unwrap().path = None;
        assert!(save_with(state.doc().unwrap(), SaveMode::Overwrite, false, |_| unreachable!()).is_err(), "an image with no original has nothing to save over");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
