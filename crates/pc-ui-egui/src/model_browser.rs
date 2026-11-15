//! local-image: the Model Browser window (`li_ai_ui::model_browser`, shared with Local Image AI)
//! in the editor.

#[cfg(feature = "snapshot-fixtures")]
pub(crate) use li_ai_ui::model_browser::snapshot_scene;
#[cfg(test)]
pub(crate) use li_ai_ui::model_browser::test_install_plan;
pub use li_ai_ui::model_browser::{close, is_open, open, open_loras, open_loras_any, showing};
pub(crate) use li_ai_ui::model_browser::{config, open_restoration};

use crate::PhotocraftApp;

/// The editor around the shared AI panels.
pub(crate) struct Editor<'a>(pub(crate) &'a mut PhotocraftApp);

impl li_ai_ui::Host for Editor<'_> {
    fn browser_is_modal(&self) -> bool {
        crate::restoration_ui::model_browser_is_modal(self.0) || self.0.ui.dialogs.iter().any(|dialog| crate::prefs_ui::is_preferences(&dialog.fields))
    }

    fn bring_your_own_model(&mut self) {
        crate::restoration_ui::open(self.0);
    }
}

/// The editor's engine status, model refresh and confirmations for the shared AI panels.
pub(crate) struct AiServices;

impl li_ai_ui::Services for AiServices {
    fn status(&self) -> li_ai_ui::EngineStatus {
        crate::ai_ui::status()
    }

    fn refresh(&self) {
        crate::ai_ui::refresh();
    }

    fn models_installed(&self) {
        crate::generate_ui::reload_customs();
        crate::ai_ui::refresh();
    }

    fn ask_remove(&self, what: String, target: li_ai_ui::Removal) {
        let target = match target {
            li_ai_ui::Removal::Presets(ids) => crate::ai_ui::RemoveTarget::Presets(ids),
            li_ai_ui::Removal::Listed { folders, name } => crate::ai_ui::RemoveTarget::Listed { folders, name },
        };
        crate::ai_ui::ask_remove(what, target);
    }

    fn set_up(&self, key: &str) {
        crate::model_setup::open(Some(key));
    }
}

/// The window (call every frame).
pub fn window(app: &mut PhotocraftApp, ctx: &egui::Context) {
    li_ai_ui::model_browser::window(&mut Editor(app), ctx);
}
