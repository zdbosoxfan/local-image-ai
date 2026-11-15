//! The AI panels Local Image and Local Image AI share: the Model Browser (models and LoRAs from
//! Hugging Face, Civitai and ComfyUI's templates, installed verified).
//!
//! An app registers its [`Services`] once at start-up (the panels' worker threads use them too)
//! and passes a [`Host`] to each window every frame.
#![forbid(unsafe_code)]

#[macro_use]
extern crate li_i18n;

pub mod model_browser;
mod widgets;

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use li_ai::catalog::ModelId;

/// What we know about the AI engine (ComfyUI), refreshed by the app's background poller.
#[derive(Clone, Debug, Default)]
pub struct EngineStatus {
    /// A check has completed at least once.
    pub checked: bool,
    pub connected: bool,
    pub host: String,
    pub gpu: Option<li_ai::setup::Gpu>,
    /// Per preset id (`model:variant`): ready, or why not.
    pub presets: BTreeMap<String, Result<(), String>>,
    pub error: String,
    /// ComfyUI was started by us and is still loading.
    pub starting: bool,
    /// The sampler limits the connected ComfyUI reports (steps, guidance, denoise).
    pub limits: Option<li_ai::comfy::SamplerLimits>,
    pub object_info: Option<Arc<li_ai::comfy::ObjectInfo>>,
    /// The version ComfyUI reports (`0.42.5`; empty when it doesn't say).
    pub comfyui_version: String,
    /// Model setup for this server: new models, models to re-check, each model's status.
    pub setup: li_ai::modelsetup::summary::Summary,
}

impl EngineStatus {
    pub fn ready(&self, model: ModelId, variant: &str) -> Result<(), String> {
        if !self.connected {
            return Err(if self.starting { tl!("The AI engine is starting…").into() } else { tl!("The AI engine (ComfyUI) is not running.").into() });
        }
        self.presets.get(&format!("{}:{variant}", model.key())).cloned().unwrap_or_else(|| Err(tl!("Checking models…").into()))
    }
    pub fn any_ready(&self) -> bool {
        self.connected && self.presets.values().any(Result::is_ok)
    }
}

/// What removing an installed model takes out of the model folder.
#[derive(Clone, Debug, PartialEq)]
pub enum Removal {
    /// Curated presets' verified files, by preset id (files other installed presets use stay).
    Presets(Vec<String>),
    /// One file ComfyUI lists (a model or a LoRA), looked up in these folders.
    Listed { folders: Vec<&'static str>, name: String },
}

/// What the panels need from the app that runs them, from the UI thread and from workers.
pub trait Services: Send + Sync {
    fn status(&self) -> EngineStatus;
    /// Check the engine again now.
    fn refresh(&self);
    /// Model files were added: re-read the person's own models and check the engine again.
    fn models_installed(&self);
    /// Ask the person to confirm removing `target`, shown as `what`.
    fn ask_remove(&self, what: String, target: Removal);
    /// Open model setup on `key`, a model just set up to run through its template.
    fn set_up(&self, key: &str);
}

/// What a window needs from the app while it draws.
pub trait Host {
    /// The browser opens inside another modal dialog, so it must be modal too.
    fn browser_is_modal(&self) -> bool;
    /// "Bring your own model…" on the restoration family: the app's own import takes over.
    fn bring_your_own_model(&mut self);
}

static SERVICES: OnceLock<&'static dyn Services> = OnceLock::new();

/// Registers the app's services; the first registration stays.
pub fn set_services(services: &'static dyn Services) {
    SERVICES.get_or_init(|| services);
}

fn services() -> &'static dyn Services {
    *SERVICES.get().expect("the app calls li_ai_ui::set_services before showing a panel")
}

/// An issue's sentence in the UI language.
pub fn sentence(issue: &li_ai::modelsetup::issue::Issue) -> String {
    li_ai::modelsetup::issue::fill(li_i18n::t(issue.template()), &issue.args)
}

#[cfg(test)]
pub(crate) mod testing;
