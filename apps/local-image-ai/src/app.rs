//! The app's state and the contract between the shell, the jobs, the tools and the panels.
//!
//! A job's `run` freezes its inputs, hands the work to [`Running::spawn`] and returns at once. The
//! app polls the running job every frame and applies its [`Outcome`] when it arrives, however late
//! and whatever the user did meanwhile: a patch always lands on the selection its job froze.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use li_ai::JobControl;
use li_ai_doc::Document;
use photocraft_codecs::Image;
use serde_json::Value;

use crate::io::autosave::Autosave;
use crate::io::{self, SaveMode};
use crate::jobs::{JobKind, Jobs};
use crate::models::Models;
use crate::settings::Settings;
use crate::shell::{self, Shell};
use crate::shortcuts;
use crate::status::{Notice, Status};
use crate::tools::Tools;

/// Undo memory per document beyond what its layers hold: Local Image's default Memory Usage.
const HISTORY_BYTES: usize = 8 << 30;

/// One open image.
pub struct OpenDoc {
    /// Names this document's canvas textures and the results meant for it; never reused.
    pub key: u64,
    /// The file it was opened from, which Save over replaces; saving a copy never changes it.
    /// `None` for an image a job made.
    pub path: Option<PathBuf>,
    /// For an image a job made from a photo, such as an upscale: that photo. Copies are saved
    /// beside it, and the AI disclosure calls the image a composite rather than generated.
    pub made_from: Option<PathBuf>,
    /// The tab title.
    pub name: String,
    pub doc: Document,
}

impl OpenDoc {
    /// The photo on disk this image is, or was made from.
    pub fn source(&self) -> Option<&Path> {
        self.path.as_deref().or(self.made_from.as_deref())
    }
}

pub struct AppState {
    pub docs: Vec<OpenDoc>,
    /// Index into `docs` of the document on the canvas.
    pub active: usize,
    /// The workspace: which job's options bar, inspector and tools are showing.
    pub job: JobKind,
    pub tools: Tools,
    pub settings: Settings,
    pub status: Status,
    pub models: Models,
    pub running: Option<Running>,
    pub last: Option<Finished>,
    /// Set by a run button; the app starts the active job once the frame is drawn.
    pub run_requested: bool,
    next_key: u64,
}

impl AppState {
    pub fn new(settings: Settings) -> Self {
        Self {
            docs: Vec::new(),
            active: 0,
            job: JobKind::Remove,
            tools: Tools::default(),
            settings,
            status: Status::default(),
            models: Models::default(),
            running: None,
            last: None,
            run_requested: false,
            next_key: 0,
        }
    }

    pub fn doc(&self) -> Option<&OpenDoc> {
        self.docs.get(self.active)
    }

    pub fn doc_mut(&mut self) -> Option<&mut OpenDoc> {
        self.docs.get_mut(self.active)
    }

    /// What Save (Ctrl+S) does: the settings' mode, except a copy for an image made here, which
    /// has no original to save over.
    pub fn default_save(&self) -> SaveMode {
        if self.doc().is_some_and(|d| d.path.is_none()) { SaveMode::Copy } else { self.settings.save }
    }

    /// Opens `image` as a new document and makes it active.
    pub fn add_doc(&mut self, name: String, path: Option<PathBuf>, image: Image) -> Result<(), li_ai_doc::Error> {
        let doc = Document::open(image, HISTORY_BYTES)?;
        let key = self.next_key;
        self.next_key += 1;
        self.docs.push(OpenDoc { key, path, made_from: None, name, doc });
        self.active = self.docs.len() - 1;
        Ok(())
    }

    /// Takes the running job's result if it has ended and applies it.
    fn poll(&mut self) {
        let Some(running) = &self.running else { return };
        let result = match running.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(anyhow::anyhow!("the job stopped unexpectedly; run it again")),
        };
        let Some(running) = self.running.take() else { return };
        let error = result.and_then(|outcome| self.apply(outcome)).err();
        self.last = Some(Finished { label: running.label, elapsed: running.started.elapsed(), error });
    }

    fn apply(&mut self, outcome: Outcome) -> anyhow::Result<()> {
        match outcome {
            Outcome::Patch { doc, job, patch, recipe } => {
                // A closed document drops its late results.
                if let Some(open) = self.docs.iter_mut().find(|d| d.key == doc) {
                    // A removal's selection stays painted while it runs and after it fails, and
                    // goes when its result lands, unless the user changed it meanwhile.
                    let selection = matches!(job.kind(), li_ai_doc::JobKind::Remove | li_ai_doc::JobKind::QuickHeal).then(|| job.clone());
                    open.doc.attach_result(job, patch, recipe)?;
                    if let Some(job) = selection {
                        open.doc.clear_job_selection(&job);
                    }
                }
            }
            Outcome::Image { name, image, from } => {
                self.add_doc(name, None, image)?;
                if let Some(open) = self.doc_mut() {
                    open.made_from = from;
                }
            }
            Outcome::Kept => {}
            Outcome::Noticed { outcome, notice } => {
                let dropped = matches!(&*outcome, Outcome::Patch { doc, .. } if self.docs.iter().all(|d| d.key != *doc));
                self.apply(*outcome)?;
                self.status.notice = (!dropped).then_some(notice);
            }
        }
        Ok(())
    }
}

/// What a finished job hands back.
pub enum Outcome {
    /// A result for the selection `job` froze: it becomes a candidate on that selection's layer in
    /// the document whose [`OpenDoc::key`] is `doc`.
    Patch { doc: u64, job: li_ai_doc::Job, patch: Image, recipe: Value },
    /// A new image, opened as its own document; `from` is the photo it was made from, if any.
    Image { name: String, image: Image, from: Option<PathBuf> },
    /// The job kept its results to show them itself, as Generate keeps drafts for the user to pick.
    Kept,
    /// A result that is worth a second look; `notice` says why.
    Noticed { outcome: Box<Outcome>, notice: Notice },
}

/// A job working on its own thread.
pub struct Running {
    /// What the status bar names, such as "AI Remove - FLUX.2 Klein 4B".
    pub label: String,
    /// Progress out, Stop in.
    pub control: JobControl,
    pub started: Instant,
    result: Receiver<anyhow::Result<Outcome>>,
}

impl Running {
    /// Starts `work` on a new thread; `ctx` repaints when it ends so the result shows at once.
    pub fn spawn(ctx: &egui::Context, label: String, work: impl FnOnce(&JobControl) -> anyhow::Result<Outcome> + Send + 'static) -> Self {
        let control = JobControl::new();
        let (sender, result) = mpsc::channel();
        let (job_control, ctx) = (control.clone(), ctx.clone());
        std::thread::spawn(move || {
            // A closed receiver means the app has quit and nobody is waiting.
            if sender.send(work(&job_control)).is_ok() {
                ctx.request_repaint();
            }
        });
        Self { label, control, started: Instant::now(), result }
    }
}

/// The last job that ended.
pub struct Finished {
    pub label: String,
    pub elapsed: Duration,
    /// Why it failed or stopped; `None` when its result was added.
    pub error: Option<anyhow::Error>,
}

pub struct App {
    pub state: AppState,
    pub jobs: Jobs,
    /// Crash recovery; `None` until [`App::start_autosave`], so tests keep out of the user's
    /// state folder.
    pub autosave: Option<Autosave>,
    pub(crate) shell: Shell,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        Self { state: AppState::new(Settings::load()), jobs: Jobs::default(), autosave: None, shell: Shell::new(cc) }
    }

    /// Starts crash recovery in the user's state folder; the restore prompt shows on the next frame
    /// if an earlier session ended without closing.
    pub fn start_autosave(&mut self) {
        match Autosave::start() {
            Ok(autosave) => self.autosave = Some(autosave),
            Err(error) => self.state.last = Some(Finished { label: li_i18n::tl!("Autosave").to_owned(), elapsed: Duration::ZERO, error: Some(error) }),
        }
    }

    pub fn open(&mut self, path: &Path) -> anyhow::Result<()> {
        let image = io::open(path)?;
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        self.state.add_doc(name, Some(path.to_owned()), image)?;
        Ok(())
    }

    /// Writes the active document flattened; returns where it went.
    pub fn save(&self, mode: SaveMode) -> anyhow::Result<PathBuf> {
        let open = self.state.doc().ok_or_else(|| anyhow::anyhow!("open an image first"))?;
        io::save(open, mode, self.state.settings.ai_disclosure)
    }

    /// Starts the active job unless one is running; a job that cannot start says why in `last`.
    pub fn run_job(&mut self, ctx: &egui::Context) {
        if self.state.running.is_some() {
            return;
        }
        let kind = self.state.job;
        match self.jobs.get_mut(kind).run(ctx, &mut self.state) {
            Ok(running) => {
                self.state.status.notice = None;
                self.state.running = Some(running);
            }
            Err(error) => self.state.last = Some(Finished { label: kind.label().to_owned(), elapsed: Duration::ZERO, error: Some(error) }),
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.state.poll();
        let ctx = ui.ctx().clone();
        if let Some(autosave) = &mut self.autosave {
            autosave.prompt(&ctx, &mut self.state);
            if let Err(error) = autosave.tick(&self.state.docs) {
                self.state.last = Some(Finished { label: li_i18n::tl!("Autosave").to_owned(), elapsed: Duration::ZERO, error: Some(error) });
            }
        }
        self.jobs.cutout.follow(&self.state.status);
        shortcuts::handle(&ctx, self);
        shell::show(ui, self);
        crate::settings::show(&ctx, &mut self.state.settings);
        for path in ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_owned()).collect::<Vec<_>>()) {
            if let Err(error) = self.open(&path) {
                self.state.last = Some(Finished { label: path.display().to_string(), elapsed: Duration::ZERO, error: Some(error) });
            }
        }
        if std::mem::take(&mut self.state.run_requested) {
            self.run_job(&ctx);
        }
    }

    fn on_exit(&mut self) {
        if let Some(autosave) = &mut self.autosave {
            // A folder that stays is offered back at the next start, which loses nothing.
            autosave.close().unwrap_or(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use photocraft_codecs::ChannelLayout;

    fn rgb(width: u32, height: u32) -> Image {
        Image::from_u8(width, height, ChannelLayout::Rgb, vec![10; (width * height * 3) as usize]).unwrap()
    }

    fn wait(state: &mut AppState) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while state.running.is_some() && Instant::now() < deadline {
            state.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(state.running.is_none(), "the job never ended");
    }

    #[test]
    fn a_late_patch_lands_on_its_own_document_after_another_opens() {
        let mut state = AppState::new(Settings::default());
        state.add_doc("first.tif".into(), None, rgb(8, 8)).unwrap();
        let first = state.docs[0].key;
        let open = state.doc_mut().unwrap();
        open.doc.paint_mask(2, 2, li_ai_doc::Mask { width: 2, height: 2, data: vec![255; 4] }).unwrap();
        let job = open.doc.start_job(li_ai_doc::JobKind::Remove).unwrap();
        let (go, wait_for_go) = mpsc::channel::<()>();
        state.running = Some(Running::spawn(&egui::Context::default(), "AI Remove".into(), move |_| {
            wait_for_go.recv()?;
            let patch = Image::from_u8(2, 2, ChannelLayout::Rgba, vec![200; 16])?;
            Ok(Outcome::Patch { doc: first, job, patch, recipe: Value::Null })
        }));
        state.add_doc("second.tif".into(), None, rgb(4, 4)).unwrap();
        go.send(()).unwrap();
        wait(&mut state);
        assert!(state.last.as_ref().is_some_and(|f| f.error.is_none()));
        assert_eq!(state.docs[0].doc.layers().len(), 1);
        assert!(state.docs[1].doc.layers().is_empty());
        assert_eq!(state.active, 1, "a result does not switch documents");
    }

    #[test]
    fn a_removal_whose_patch_cannot_attach_keeps_its_selection() {
        let mut state = AppState::new(Settings::default());
        state.add_doc("photo.tif".into(), None, rgb(8, 8)).unwrap();
        let open = state.doc_mut().unwrap();
        open.doc.paint_mask(2, 2, li_ai_doc::Mask { width: 2, height: 2, data: vec![255; 4] }).unwrap();
        let (doc, job) = (open.key, open.doc.start_job(li_ai_doc::JobKind::Remove).unwrap());
        let patch = Image::from_u8(3, 3, ChannelLayout::Rgba, vec![200; 36]).unwrap();
        assert!(state.apply(Outcome::Patch { doc, job, patch, recipe: Value::Null }).is_err());
        let open = state.doc().unwrap();
        assert!(open.doc.layers().is_empty());
        assert!(open.doc.working_mask().data.iter().any(|&v| v != 0), "the selection stays to run again");
    }

    #[test]
    fn a_notice_shows_only_when_its_result_was_added() {
        let notice = Notice { title: "look again", detail: "" };
        for closed in [false, true] {
            let mut state = AppState::new(Settings::default());
            state.add_doc("photo.tif".into(), None, rgb(8, 8)).unwrap();
            let open = state.doc_mut().unwrap();
            let (doc, job) = (open.key, open.doc.start_whole_job(li_ai_doc::JobKind::Cutout));
            let patch = Image::from_u8(8, 8, ChannelLayout::Rgba, vec![200; 256]).unwrap();
            if closed {
                state.docs.clear();
            }
            state.apply(Outcome::Noticed { outcome: Box::new(Outcome::Patch { doc, job, patch, recipe: Value::Null }), notice }).unwrap();
            assert_eq!(state.status.notice.is_some(), !closed);
        }
    }

    #[test]
    fn a_job_that_dies_is_reported_as_failed() {
        let mut state = AppState::new(Settings::default());
        state.running = Some(Running::spawn(&egui::Context::default(), "Upscale".into(), |_| panic!("worker crashed")));
        wait(&mut state);
        let last = state.last.expect("the failure is kept for the status bar");
        assert_eq!(last.label, "Upscale");
        assert!(last.error.is_some());
    }
}
