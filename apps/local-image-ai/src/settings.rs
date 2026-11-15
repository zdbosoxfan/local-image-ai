//! This app's own settings, kept in `local-image-ai.json` beside Local Image's `preferences.json`.
//! Models, the model folder and the ComfyUI connection are Local Image's (`li_ai::AiSettings`, the
//! `ai` section of that file), shared by both apps and never copied into this one.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use egui::{Id, RichText};
use li_ai::settings::AiSettings;
use li_i18n::tl;
use li_ui_kit::theme::Tokens;
use li_ui_kit::widgets::{self, Profile, SelectionStyle};
use serde_json::{Value, json};

use crate::io::SaveMode;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    /// What Save does; the other mode has its own shortcut.
    pub save: SaveMode,
    /// Export marks AI edits with the IPTC Digital Source Type; off until the user turns it on.
    pub ai_disclosure: bool,
    /// Local Image's AI settings as last read; change them only through [`Settings::update_ai`].
    pub ai: AiSettings,
    /// Where [`Settings::save`] writes; `None` keeps changes in memory only.
    file: Option<PathBuf>,
}

impl Settings {
    pub fn load() -> Self {
        Self::load_from(&li_ai::settings::config_path().with_file_name("local-image-ai.json"))
    }

    /// A missing or unreadable file gives the defaults: it holds only two choices, and a damaged
    /// one must not keep the app from starting.
    pub fn load_from(path: &Path) -> Self {
        let own = std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()).unwrap_or(Value::Null);
        let save = if own["save"] == "overwrite" { SaveMode::Overwrite } else { SaveMode::Copy };
        let ai_disclosure = own["ai_disclosure"].as_bool().unwrap_or(false);
        Self { save, ai_disclosure, ai: AiSettings::load(), file: Some(path.to_owned()) }
    }

    /// Writes this app's own choices; the shared AI settings go through [`Settings::update_ai`].
    pub fn save(&self) -> anyhow::Result<()> {
        let Some(path) = &self.file else { return Ok(()) };
        let save = match self.save {
            SaveMode::Copy => "copy",
            SaveMode::Overwrite => "overwrite",
        };
        let text = serde_json::to_string_pretty(&json!({ "save": save, "ai_disclosure": self.ai_disclosure }))?;
        li_fs::atomic_write(path, text.as_bytes()).with_context(|| format!("Could not save the settings to {}", path.display()))
    }

    /// Re-reads Local Image's AI settings, applies `edit` and writes them back, so a change Local
    /// Image made since this app read them is kept.
    pub fn update_ai(&mut self, edit: impl FnOnce(&mut AiSettings)) -> anyhow::Result<()> {
        let mut ai = AiSettings::load();
        edit(&mut ai);
        ai.save().context("Could not save the AI settings shared with Local Image")?;
        self.ai = ai;
        Ok(())
    }
}

fn window_id() -> Id {
    Id::new("local-image-ai-settings")
}

/// Opens the settings window.
pub fn open(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(window_id(), true));
}

/// Draws the settings window while it is open. Every change is saved as it is made.
pub fn show(ctx: &egui::Context, settings: &mut Settings) {
    let mut open = ctx.data(|d| d.get_temp::<bool>(window_id())).unwrap_or(false);
    if !open {
        return;
    }
    egui::Window::new(tl!("Settings")).open(&mut open).collapsible(false).resizable(false).default_width(460.0).show(ctx, |ui| {
        let t = Tokens::get(ui.ctx());
        let mut result = None;
        ui.label(RichText::new(tl!("Saving")).strong());
        ui.label(RichText::new(tl!("Ctrl+S saves")).color(t.text_dim));
        ui.horizontal(|ui| {
            for (mode, label) in [(SaveMode::Copy, tl!("A copy")), (SaveMode::Overwrite, tl!("Over the original"))] {
                if widgets::selection(ui, label, settings.save == mode, SelectionStyle::Pill, None).clicked() && settings.save != mode {
                    settings.save = mode;
                    result = Some(settings.save());
                }
            }
        });
        ui.label(RichText::new(tl!("Ctrl+Shift+S does the other. Saving over sends the original to the desktop trash first.")).color(t.text_faint));
        ui.add_space(8.0);
        ui.label(RichText::new(tl!("Export")).strong());
        if widgets::checkbox(ui, &mut settings.ai_disclosure, tl!("Mark AI edits in exported files (IPTC Digital Source Type)"), Profile::Editor).changed() {
            result = Some(settings.save());
        }
        ui.add_space(8.0);
        ui.label(RichText::new(tl!("Shared with Local Image")).strong());
        if let Some(changed) = model_folder(ui, settings) {
            result = Some(changed);
        }
        if let Some(changed) = comfy_address(ui, window_id(), settings) {
            result = Some(changed);
        }
        problem(ui, window_id(), result);
    });
    ctx.data_mut(|d| d.insert_temp(window_id(), open));
}

/// Shows why the last change under `scope` failed until the next change there succeeds.
pub(crate) fn problem(ui: &mut egui::Ui, scope: Id, result: Option<anyhow::Result<()>>) {
    let id = scope.with("problem");
    if let Some(result) = result {
        ui.data_mut(|d| d.insert_temp(id, result.err().map(|e| format!("{e:#}"))));
    }
    if let Some(problem) = ui.data(|d| d.get_temp::<Option<String>>(id)).flatten() {
        ui.label(RichText::new(problem).color(Tokens::get(ui.ctx()).warning));
    }
}

/// The shared model folder; `Some` once an edit was applied or failed to save.
fn model_folder(ui: &mut egui::Ui, settings: &mut Settings) -> Option<anyhow::Result<()>> {
    let current = settings.ai.model_dir().display().to_string();
    let folder = edited_text(ui, window_id().with("model-folder"), tl!("Model folder"), &current, "/home/you/models")?;
    let folder = folder.trim().to_owned();
    if folder.is_empty() || folder == current {
        return None;
    }
    // Both apps download into and read from this folder; a relative path (or `~`, which is not
    // expanded) would point somewhere under whatever directory the app started in.
    if !Path::new(&folder).is_absolute() {
        return Some(Err(anyhow::anyhow!("{}", tl!("Enter the full path of the folder, starting with /"))));
    }
    Some(settings.update_ai(|ai| ai.model_directory = folder))
}

/// The shared ComfyUI address, shown as `http://host:port`; `Some` once an edit was applied or
/// rejected. `scope` keeps this field apart from the same field drawn elsewhere at the same time.
pub(crate) fn comfy_address(ui: &mut egui::Ui, scope: Id, settings: &mut Settings) -> Option<anyhow::Result<()>> {
    let current = format!("http://{}", settings.ai.host());
    let edited = edited_text(ui, scope.with("comfy-address"), tl!("Address"), &current, "http://127.0.0.1:8188")?;
    if edited.trim() == current {
        return None;
    }
    let Some((host, port)) = parse_address(&edited, settings.ai.comfy_port) else {
        return Some(Err(anyhow::anyhow!("{}", tl!("Enter the address as host:port, like 127.0.0.1:8188"))));
    };
    Some(settings.update_ai(|ai| {
        ai.comfy_host = host;
        ai.comfy_port = port;
    }))
}

/// A labelled one-line field that shows `current` until edited and returns the text when the
/// user presses Enter or leaves the field.
fn edited_text(ui: &mut egui::Ui, id: Id, label: &str, current: &str, hint: &str) -> Option<String> {
    let t = Tokens::get(ui.ctx());
    ui.horizontal(|ui| {
        let label = ui.label(RichText::new(label).color(t.text_faint));
        let mut text = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| current.to_owned());
        let field = egui::TextEdit::singleline(&mut text).id(id.with("field")).hint_text(hint).desired_width(f32::INFINITY);
        let response = ui.add(field).labelled_by(label.id);
        if response.lost_focus() {
            ui.data_mut(|d| d.remove::<String>(id));
            Some(text)
        } else {
            if response.has_focus() {
                ui.data_mut(|d| d.insert_temp(id, text));
            }
            None
        }
    })
    .inner
}

/// `http://host:port`, `host:port`, `host` or `[ipv6]:port`; a missing port keeps `port`.
fn parse_address(text: &str, port: u16) -> Option<(String, u16)> {
    let rest = text.trim();
    let rest = rest.strip_prefix("http://").unwrap_or(rest).trim_end_matches('/');
    let (host, port_text) = match rest.strip_prefix('[') {
        Some(bracketed) => {
            let (host, after) = bracketed.split_once(']')?;
            (host, after.strip_prefix(':'))
        }
        None => match rest.split_once(':') {
            Some((_, port)) if port.contains(':') => return None,
            Some((host, port)) => (host, Some(port)),
            None => (rest, None),
        },
    };
    let port = match port_text {
        Some(text) => text.parse::<u16>().ok().filter(|&p| p != 0)?,
        None => port,
    };
    let valid = !host.is_empty() && !host.contains(['/', ' ', '@']);
    valid.then(|| (host.to_owned(), port))
}
