//! This app's own settings. Models, the model folder and the ComfyUI connection are Local Image's
//! (`li_ai::AiSettings`), shared by both apps.

use crate::io::SaveMode;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    /// What Save does; the other mode has its own shortcut.
    pub save: SaveMode,
}

impl Settings {
    pub fn load() -> Self {
        Self::default()
    }
}
