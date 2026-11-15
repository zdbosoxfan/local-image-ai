//! Crash recovery. While the app runs, every document with unsaved work is kept in this session's
//! folder under the app state folder: its base by reference to the file it was opened from (or,
//! for an image with no file, as a TIFF), each layer's mask and candidates as files, and one
//! manifest per document, written last and atomically so it only ever names complete files. A
//! normal close deletes the folder. A session folder whose lock nobody holds belongs to a session
//! that ended without closing, and the next start offers its documents back.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use li_ai_doc::{JobKind, Mask};
use li_ui_kit::widgets::{primary_button, secondary_button};
use photocraft_codecs::{ChannelLayout, EncodeOptions, Format, Image, Limits, TiffCompression};
use serde_json::{Value, json};

use crate::app::{AppState, Finished, OpenDoc};

/// How often changed documents are written.
const INTERVAL: Duration = Duration::from_secs(10);
const LOCK: &str = "session.lock";

pub struct Autosave {
    session: PathBuf,
    /// Held while this session runs; the OS lets go of it if the app dies.
    _lock: File,
    /// Folders of sessions that ended without closing, until the user restores or discards them.
    found: Vec<PathBuf>,
    /// The manifest on disk for each document key.
    saved: HashMap<u64, Value>,
    /// The file each document's base lives in: its source while that file is unchanged, else a
    /// copy written here.
    bases: HashMap<u64, Base>,
    /// The file each patch and mask was written to. The `Weak` keeps the allocation, so a pointer
    /// is never reused for different pixels while its entry exists.
    patches: Vec<(Weak<Image>, String)>,
    masks: Vec<(Weak<Mask>, String)>,
    next_file: u64,
    last: Option<Instant>,
}

/// Where a document's base comes from on restore.
#[derive(Clone)]
enum Base {
    /// The file it was opened from, as it was then; a changed file is not restored onto.
    Source {
        path: PathBuf,
        len: u64,
        modified: u128,
    },
    Written(String),
}

impl Base {
    fn unchanged(&self) -> bool {
        match self {
            Base::Source { path, len, modified } => identity(path).is_ok_and(|now| now == (*len, *modified)),
            Base::Written(_) => true,
        }
    }
}

impl Autosave {
    /// In `$XDG_STATE_HOME/local-image-ai/autosave`.
    pub fn start() -> anyhow::Result<Self> {
        let state = dirs::state_dir().context("no state folder to keep unsaved work in")?;
        Self::start_in(&state.join("local-image-ai").join("autosave"))
    }

    /// Starts a session folder in `root` and finds the sessions there that ended without closing.
    pub fn start_in(root: &Path) -> anyhow::Result<Self> {
        std::fs::create_dir_all(root).with_context(|| format!("couldn't create {}", root.display()))?;
        let mut found = Vec::new();
        for entry in std::fs::read_dir(root)? {
            let dir = entry?.path();
            // A lock that can be taken has no living owner; it is let go again at once. A folder
            // with no lock file yet belongs to a session that is still starting.
            if !dir.is_dir() || !File::open(dir.join(LOCK)).is_ok_and(|lock| lock.try_lock().is_ok()) {
                continue;
            }
            if manifests(&dir).is_empty() {
                std::fs::remove_dir_all(&dir).with_context(|| format!("couldn't remove {}", dir.display()))?;
            } else {
                found.push(dir);
            }
        }
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let session = root.join(format!("{}-{nanos}", std::process::id()));
        std::fs::create_dir(&session)?;
        let lock = File::create(session.join(LOCK))?;
        lock.try_lock().context("couldn't lock this session's autosave folder")?;
        Ok(Self { session, _lock: lock, found, saved: HashMap::new(), bases: HashMap::new(), patches: Vec::new(), masks: Vec::new(), next_file: 0, last: None })
    }

    /// How many documents the sessions that ended without closing left.
    pub fn found(&self) -> usize {
        self.found.iter().map(|dir| manifests(dir).len()).sum()
    }

    /// Writes the documents that changed since the last write, at most every [`INTERVAL`].
    pub fn tick(&mut self, docs: &[OpenDoc]) -> anyhow::Result<()> {
        if self.last.is_some_and(|last| last.elapsed() < INTERVAL) {
            return Ok(());
        }
        self.last = Some(Instant::now());
        self.write(docs)
    }

    /// Writes every document whose manifest changed and forgets closed ones.
    pub fn write(&mut self, docs: &[OpenDoc]) -> anyhow::Result<()> {
        for open in docs {
            let manifest = self.manifest(open)?;
            if self.saved.get(&open.key) == Some(&manifest) {
                continue;
            }
            let file = self.session.join(format!("doc-{}.json", open.key));
            if manifest.is_null() {
                remove(&file)?;
            } else {
                super::write_atomic(&file, manifest.to_string().as_bytes())?;
            }
            self.saved.insert(open.key, manifest);
        }
        let open: HashSet<u64> = docs.iter().map(|d| d.key).collect();
        for key in self.saved.keys().copied().filter(|k| !open.contains(k)).collect::<Vec<_>>() {
            remove(&self.session.join(format!("doc-{key}.json")))?;
            self.saved.remove(&key);
            if let Some(Base::Written(file)) = self.bases.remove(&key) {
                remove(&self.session.join(file))?;
            }
        }
        self.forget_unused()
    }

    /// Deletes this session's folder: the app closed normally.
    pub fn close(&mut self) -> anyhow::Result<()> {
        std::fs::remove_dir_all(&self.session).with_context(|| format!("couldn't remove {}", self.session.display()))
    }

    /// Opens the found documents. A session whose documents all came back is deleted; the error
    /// names the ones that could not be restored, whose session stays for the next start.
    pub fn restore(&mut self, state: &mut AppState) -> anyhow::Result<()> {
        let mut failed = Vec::new();
        for dir in std::mem::take(&mut self.found) {
            let before = failed.len();
            for manifest in manifests(&dir) {
                let restored = restore_doc(&dir, &manifest, state).and_then(|from_file| {
                    if from_file {
                        return Ok(());
                    }
                    // Its base is not what its file holds now, so this session keeps a copy.
                    let open = state.docs.last().context("no document")?;
                    let file = self.write_image(open.doc.base(), "base")?;
                    self.bases.insert(open.key, Base::Written(file));
                    Ok(())
                });
                if let Err(error) = restored {
                    failed.push(format!("{}: {error:#}", manifest.display()));
                }
            }
            if failed.len() == before {
                std::fs::remove_dir_all(&dir)?;
            }
        }
        if failed.is_empty() { Ok(()) } else { anyhow::bail!("couldn't restore {}", failed.join("; ")) }
    }

    /// Deletes the found sessions unrestored.
    pub fn discard(&mut self) -> anyhow::Result<()> {
        for dir in std::mem::take(&mut self.found) {
            std::fs::remove_dir_all(&dir).with_context(|| format!("couldn't remove {}", dir.display()))?;
        }
        Ok(())
    }

    /// The "Restore unsaved documents" prompt, while found documents wait for an answer.
    pub fn prompt(&mut self, ctx: &egui::Context, state: &mut AppState) {
        if self.found.is_empty() {
            return;
        }
        let count = self.found();
        let answer = egui::Modal::new(egui::Id::new("restore-unsaved"))
            .show(ctx, |ui| {
                ui.strong(li_i18n::tl!("Restore unsaved documents"));
                ui.label(format!("{} {count}", li_i18n::tl!("Local Image AI closed without saving. Documents with unsaved work:")));
                ui.horizontal(|ui| {
                    if primary_button(ui, li_i18n::tl!("Restore"), 96.0).clicked() {
                        Some(true)
                    } else if secondary_button(ui, li_i18n::tl!("Discard"), 96.0).clicked() {
                        Some(false)
                    } else {
                        None
                    }
                })
                .inner
            })
            .inner;
        let result = match answer {
            Some(true) => self.restore(state),
            Some(false) => self.discard(),
            None => return,
        };
        if let Err(error) = result {
            state.last = Some(Finished { label: li_i18n::tl!("Restore unsaved documents").to_owned(), elapsed: Duration::ZERO, error: Some(error) });
        }
    }

    /// The document as restore needs it, writing the files it names that are not on disk yet.
    /// `Value::Null` for a document with nothing unsaved: opened from a file, with no layers.
    fn manifest(&mut self, open: &OpenDoc) -> anyhow::Result<Value> {
        let known = self.bases.get(&open.key);
        let base = match known.filter(|base| base.unchanged()) {
            Some(base) => base.clone(),
            None => {
                // A source that changed, by a save over it or another app, no longer holds the
                // base the layers go on, so the base is written out.
                let base = match (&open.path, known) {
                    (Some(path), None) => {
                        let (len, modified) = identity(path)?;
                        Base::Source { path: path.clone(), len, modified }
                    }
                    _ => Base::Written(self.write_image(open.doc.base(), "base")?),
                };
                self.bases.insert(open.key, base.clone());
                base
            }
        };
        let layers = open.doc.layers();
        if layers.is_empty() && matches!(base, Base::Source { .. }) {
            return Ok(Value::Null);
        }
        let mut layer_values = Vec::with_capacity(layers.len());
        for layer in layers {
            let mut candidates = Vec::with_capacity(layer.candidates.len());
            for candidate in &layer.candidates {
                candidates.push(json!({ "patch": self.patch_file(&candidate.patch)?, "recipe": candidate.recipe }));
            }
            let r = layer.rect;
            layer_values.push(json!({
                "kind": kind_name(layer.kind),
                "rect": [r.x0, r.y0, r.x1, r.y1],
                "mask": self.mask_file(&layer.mask)?,
                "candidates": candidates,
                "picked": layer.picked,
                "visible": layer.visible,
                "opacity": layer.opacity,
            }));
        }
        let base = match base {
            Base::Source { path, len, modified } => json!({ "source": path, "len": len, "modified": modified.to_string() }),
            Base::Written(file) => json!({ "file": file }),
        };
        Ok(json!({ "name": open.name, "path": open.path, "made_from": open.made_from, "base": base, "layers": layer_values }))
    }

    fn patch_file(&mut self, patch: &Arc<Image>) -> anyhow::Result<String> {
        if let Some((_, file)) = self.patches.iter().find(|(w, _)| w.as_ptr() == Arc::as_ptr(patch)) {
            return Ok(file.clone());
        }
        let file = self.write_image(patch, "patch")?;
        self.patches.push((Arc::downgrade(patch), file.clone()));
        Ok(file)
    }

    fn mask_file(&mut self, mask: &Arc<Mask>) -> anyhow::Result<String> {
        if let Some((_, file)) = self.masks.iter().find(|(w, _)| w.as_ptr() == Arc::as_ptr(mask)) {
            return Ok(file.clone());
        }
        let (width, height) = (u32::try_from(mask.width)?, u32::try_from(mask.height)?);
        let file = self.write_image(&Image::from_u8(width, height, ChannelLayout::Gray, mask.data.clone())?, "mask")?;
        self.masks.push((Arc::downgrade(mask), file.clone()));
        Ok(file)
    }

    /// Writes `image` as an uncompressed TIFF (fast, any depth, ICC and metadata kept).
    fn write_image(&mut self, image: &Image, kind: &str) -> anyhow::Result<String> {
        let file = format!("{kind}-{}.tif", self.next_file);
        self.next_file += 1;
        let options = EncodeOptions { tiff_compression: TiffCompression::None, ..Default::default() };
        super::write_atomic(&self.session.join(&file), &photocraft_codecs::encode(image, Format::Tiff, &options)?)?;
        Ok(file)
    }

    /// Deletes the files of patches and masks nothing holds any more, not even undo.
    fn forget_unused(&mut self) -> anyhow::Result<()> {
        let mut gone = drop_dead(&mut self.patches);
        gone.extend(drop_dead(&mut self.masks));
        gone.iter().try_for_each(|file| remove(&self.session.join(file)))
    }
}

/// Removes the entries whose value is gone and returns their files.
fn drop_dead<T>(files: &mut Vec<(Weak<T>, String)>) -> Vec<String> {
    let (live, dead) = std::mem::take(files).into_iter().partition(|(w, _)| w.strong_count() > 0);
    *files = live;
    dead.into_iter().map(|(_, file)| file).collect()
}

/// A file's size and modification time, which tell whether it changed.
fn identity(path: &Path) -> anyhow::Result<(u64, u128)> {
    let meta = std::fs::metadata(path).with_context(|| format!("couldn't read {}", path.display()))?;
    let modified = meta.modified()?.duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    Ok((meta.len(), modified))
}

fn manifests(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut found: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
    found.sort();
    found
}

/// Opens the document `manifest` describes; `true` when its base came from its file rather than
/// from the autosave.
fn restore_doc(dir: &Path, manifest: &Path, state: &mut AppState) -> anyhow::Result<bool> {
    let m: Value = serde_json::from_slice(&std::fs::read(manifest)?)?;
    let text = |v: &Value| v.as_str().map(str::to_owned).context("the autosave is damaged");
    let base = &m["base"];
    let from_file = base["file"].is_null();
    let image = if let Some(file) = base["file"].as_str() {
        read_image(dir, file)?
    } else {
        let path = PathBuf::from(text(&base["source"])?);
        let (len, modified) = identity(&path)?;
        if base["len"].as_u64() != Some(len) || text(&base["modified"])? != modified.to_string() {
            anyhow::bail!("{} changed after it was opened, so its layers can't go back on it", path.display());
        }
        super::open(&path)?
    };
    let path = m["path"].as_str().map(PathBuf::from);
    state.add_doc(text(&m["name"])?, path, image)?;
    let open = state.docs.last_mut().context("no document")?;
    open.made_from = m["made_from"].as_str().map(PathBuf::from);
    let rebuilt = rebuild_layers(dir, &m["layers"], &mut open.doc);
    if rebuilt.is_err() {
        state.docs.pop();
        state.active = state.docs.len().saturating_sub(1);
    }
    rebuilt.map(|()| from_file)
}

/// Recreates the layers bottom to top through the document's own operations, so they stack,
/// pick and blend as they did. Those operations are undo steps, so undo can step back through
/// the restore.
fn rebuild_layers(dir: &Path, layers: &Value, doc: &mut li_ai_doc::Document) -> anyhow::Result<()> {
    let damaged = || anyhow::anyhow!("the autosave is damaged");
    for layer in layers.as_array().ok_or_else(damaged)? {
        let mask_image = read_image(dir, layer["mask"].as_str().ok_or_else(damaged)?)?;
        let rect: Vec<i64> = layer["rect"].as_array().ok_or_else(damaged)?.iter().filter_map(Value::as_i64).collect();
        let [x0, y0, _, _] = rect[..] else { return Err(damaged()) };
        let (width, height) = mask_image.dimensions();
        let mask = Mask { width: width as usize, height: height as usize, data: mask_image.into_data() };
        doc.clear_mask();
        doc.paint_mask(u32::try_from(x0)?, u32::try_from(y0)?, mask)?;
        let job = doc.start_job(kind_from(layer["kind"].as_str().ok_or_else(damaged)?).ok_or_else(damaged)?)?;
        let r = job.rect();
        if [r.x0, r.y0, r.x1, r.y1].map(i64::from)[..] != rect[..] {
            return Err(damaged());
        }
        let mut id = None;
        for candidate in layer["candidates"].as_array().ok_or_else(damaged)? {
            let patch = read_image(dir, candidate["patch"].as_str().ok_or_else(damaged)?)?;
            id = Some(doc.attach_result(job.clone(), patch, candidate["recipe"].clone())?);
        }
        let id = id.ok_or_else(damaged)?;
        doc.pick_candidate(id, layer["picked"].as_u64().ok_or_else(damaged)? as usize)?;
        doc.set_visible(id, layer["visible"].as_bool().ok_or_else(damaged)?)?;
        doc.set_opacity(id, layer["opacity"].as_f64().ok_or_else(damaged)? as f32)?;
    }
    doc.clear_mask();
    Ok(())
}

fn read_image(dir: &Path, file: &str) -> anyhow::Result<Image> {
    // Only names this module wrote: no path separators or parent steps.
    if file.contains(['/', '\\']) || file.starts_with('.') {
        anyhow::bail!("the autosave is damaged");
    }
    let options = photocraft_codecs::DecodeOptions { limits: Limits::desktop_photo(), keep_orientation: true };
    Ok(photocraft_codecs::decode_as_with(Format::Tiff, &std::fs::read(dir.join(file))?, &options)?)
}

fn kind_name(kind: JobKind) -> &'static str {
    match kind {
        JobKind::Remove => "remove",
        JobKind::QuickHeal => "quick-heal",
        JobKind::Generate => "generate",
        JobKind::Edit => "edit",
        JobKind::Cutout => "cutout",
    }
}

fn kind_from(name: &str) -> Option<JobKind> {
    [JobKind::Remove, JobKind::QuickHeal, JobKind::Generate, JobKind::Edit, JobKind::Cutout].into_iter().find(|&k| kind_name(k) == name)
}

fn remove(path: &Path) -> anyhow::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error).with_context(|| format!("couldn't remove {}", path.display())),
        _ => Ok(()),
    }
}
