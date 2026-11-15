//! The title row's menus and the Open dialog.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use li_i18n::tl;

use super::{Action, Compare};
use crate::app::AppState;
use crate::io::SaveMode;

pub(super) struct Menu {
    /// Open's dialog, parented to the window.
    dialog: rfd::FileDialog,
    /// The Open dialog while it is up; it runs on its own thread so the window keeps drawing.
    picking: Option<Receiver<Option<PathBuf>>>,
}

impl Menu {
    pub(super) fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Linux file portals match extensions case-sensitively, and cameras write IMG_0001.TIF.
        let extensions: Vec<String> = photocraft_codecs::PHOTO_EXTENSIONS
            .iter()
            .filter(|ext| photocraft_codecs::is_readable_extension(ext, false))
            .flat_map(|ext| [ext.to_string(), ext.to_ascii_uppercase()])
            .collect();
        let dialog = rfd::FileDialog::new().set_parent(cc).set_title(tl!("Open image")).add_filter(tl!("Images"), &extensions);
        Self { dialog, picking: None }
    }

    pub(super) fn ask_open(&mut self, ctx: &egui::Context) {
        if self.picking.is_some() {
            return;
        }
        let (sender, picked) = mpsc::channel();
        let (dialog, ctx) = (self.dialog.clone(), ctx.clone());
        std::thread::spawn(move || {
            // A closed receiver means the app has quit.
            if sender.send(dialog.pick_file()).is_ok() {
                ctx.request_repaint();
            }
        });
        self.picking = Some(picked);
    }

    /// The file chosen in the Open dialog, once, when the user has picked one.
    pub(super) fn picked(&mut self) -> Option<PathBuf> {
        let picked = match self.picking.as_ref()?.try_recv() {
            Err(TryRecvError::Empty) => return None,
            Ok(picked) => picked,
            // The dialog thread died without answering: the same as Cancel.
            Err(TryRecvError::Disconnected) => None,
        };
        self.picking = None;
        picked
    }
}

/// File, Edit and View. Commands that need the whole app come back as an [`Action`].
pub(super) fn menus(ui: &mut egui::Ui, state: &AppState, compare: &mut Compare, action: &mut Option<Action>) {
    let doc = state.doc();
    let can_overwrite = doc.is_some_and(|d| d.path.is_some());
    // Save does what the settings say; the other mode has its own chord.
    let (copy_keys, overwrite_keys) = match state.settings.save {
        SaveMode::Copy => ("Ctrl+S", "Ctrl+Shift+S"),
        SaveMode::Overwrite => ("Ctrl+Shift+S", "Ctrl+S"),
    };
    let mut item = |ui: &mut egui::Ui, label: &str, keys: &str, enabled: bool, then: Action| {
        if ui.add_enabled(enabled, egui::Button::new(label).shortcut_text(keys)).clicked() {
            *action = Some(then);
        }
    };
    ui.menu_button(tl!("File"), |ui| {
        item(ui, tl!("Open..."), "Ctrl+O", true, Action::Open);
        ui.separator();
        item(ui, tl!("Save a copy"), copy_keys, doc.is_some(), Action::Save(SaveMode::Copy));
        item(ui, tl!("Save over original"), overwrite_keys, can_overwrite, Action::Save(SaveMode::Overwrite));
    });
    ui.menu_button(tl!("Edit"), |ui| {
        item(ui, tl!("Undo"), "Ctrl+Z", doc.is_some_and(|d| d.doc.can_undo()), Action::Undo);
        item(ui, tl!("Redo"), "Ctrl+Shift+Z", doc.is_some_and(|d| d.doc.can_redo()), Action::Redo);
    });
    ui.menu_button(tl!("View"), |ui| {
        item(ui, tl!("Fit to window"), "Ctrl+0", doc.is_some(), Action::Fit);
        item(ui, tl!("Actual pixels"), "Ctrl+1", doc.is_some(), Action::ActualPixels);
        ui.separator();
        for mode in Compare::ALL {
            ui.radio_value(compare, mode, mode.label());
        }
    });
}
