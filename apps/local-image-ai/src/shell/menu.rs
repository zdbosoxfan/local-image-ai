//! The title row's menus and the Open dialog.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use li_i18n::tl;
use li_ui_kit::dialog_filter::{FileDialogExt as _, async_file_dialog};

use super::{Action, Compare};
use crate::app::AppState;
use crate::io::SaveMode;

#[derive(Default)]
pub(super) struct Menu {
    /// The Open dialog while it is up; a helper thread waits for it so the window keeps drawing.
    picking: Option<Receiver<Option<PathBuf>>>,
}

impl Menu {
    pub(super) fn ask_open(&mut self, ctx: &egui::Context) {
        if self.picking.is_some() {
            return;
        }
        let extensions: Vec<&str> =
            photocraft_codecs::PHOTO_EXTENSIONS.iter().copied().filter(|ext| photocraft_codecs::is_readable_extension(ext, false)).collect();
        // The dialog opens here, on the UI thread (macOS needs that); the future only waits for the answer.
        let picked = async_file_dialog().set_title(tl!("Open image")).add_filter_nocase(tl!("Images"), &extensions).pick_file();
        let (sender, answer) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            // A closed receiver means the app has quit.
            if sender.send(pollster::block_on(picked).map(|file| file.path().to_owned())).is_ok() {
                ctx.request_repaint();
            }
        });
        self.picking = Some(answer);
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

/// File, Edit, View and Help. Commands that need the whole app come back as an [`Action`].
pub(super) fn menus(ui: &mut egui::Ui, state: &AppState, compare: &mut Compare, action: &mut Option<Action>) {
    let doc = state.doc();
    let can_overwrite = doc.is_some_and(|d| d.path.is_some());
    // Save does what the settings say; the other mode has its own chord.
    let (copy_keys, overwrite_keys) = match state.default_save() {
        SaveMode::Copy => ("Ctrl+S", "Ctrl+Shift+S"),
        SaveMode::Overwrite => ("Ctrl+Shift+S", "Ctrl+S"),
    };
    let mut item = |ui: &mut egui::Ui, label: &str, keys: &str, enabled: bool, then: Action| {
        let button = if keys.is_empty() { egui::Button::new(label) } else { egui::Button::new(label).shortcut_text(keys) };
        if ui.add_enabled(enabled, button).clicked() {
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
        ui.separator();
        item(ui, tl!("Models..."), "", true, Action::Models);
    });
    ui.menu_button(tl!("Help"), |ui| {
        item(ui, tl!("Keyboard Shortcuts"), "?", true, Action::Shortcuts);
    });
}
