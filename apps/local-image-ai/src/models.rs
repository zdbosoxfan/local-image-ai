//! The model library and browser, shared with Local Image through `li-ai-ui`.

use std::sync::atomic::{AtomicU64, Ordering};

use li_ai_ui::library::{Job, Library};

use crate::jobs::JobKind;

/// What the shared panels ask of this app.
struct Services;

impl li_ai_ui::Services for Services {
    /// No engine poller reports to the panels yet, so they show the engine as not running.
    fn status(&self) -> li_ai_ui::EngineStatus {
        li_ai_ui::EngineStatus::default()
    }

    fn refresh(&self) {}

    /// The library reads the model folder again on its own every two seconds; the start page
    /// reads it when [`installs`] changes.
    fn models_installed(&self) {
        INSTALLS.fetch_add(1, Ordering::Relaxed);
    }

    fn ask_remove(&self, what: String, target: li_ai_ui::Removal) {
        li_ai_ui::library::request_delete(what, target);
    }

    /// The browser offers setup only for template models, which this app's families never are.
    fn set_up(&self, key: &str) {
        log::warn!("model setup for {key} is not part of Local Image AI");
    }
}

static INSTALLS: AtomicU64 = AtomicU64::new(0);

/// How many downloads have installed model files since the app started.
pub fn installs() -> u64 {
    INSTALLS.load(Ordering::Relaxed)
}

pub struct Models {
    library: Library,
}

impl Default for Models {
    fn default() -> Self {
        li_ai_ui::set_services(&Services);
        Self { library: Library::default() }
    }
}

impl Models {
    /// Opens the library on the models for `job`.
    pub fn open(&mut self, job: JobKind) {
        self.library.open(Some(match job {
            JobKind::Remove => Job::Remove,
            JobKind::Cutout => Job::Cutout,
            JobKind::Generate => Job::Generate,
            JobKind::Edit => Job::Edit,
            JobKind::Upscale => Job::Upscale,
        }));
    }

    /// Opens the LoRAs that fit `family`, the base model the Generate or Edit panel has selected.
    pub fn open_loras(&mut self, family: &str) {
        self.library.open_loras(family);
    }

    pub fn is_open(&self) -> bool {
        self.library.is_open()
    }

    /// The library page, in place of the editor while it is open.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.library.show(ui);
    }
}
