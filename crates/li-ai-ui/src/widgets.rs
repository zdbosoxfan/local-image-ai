//! The kit's widgets as these panels use them: labels are translated here.

use egui::{Response, Ui};
pub(crate) use li_ui_kit::widgets::{ButtonRole, DialogButton, Tone, nav_row, overlay_chip, tag_chip};

pub(crate) fn primary_button(ui: &mut Ui, label: &str, min_width: f32) -> Response {
    li_ui_kit::widgets::primary_button(ui, tl!(label), min_width)
}

pub(crate) fn secondary_button(ui: &mut Ui, label: &str, min_width: f32) -> Response {
    li_ui_kit::widgets::secondary_button(ui, tl!(label), min_width)
}

pub(crate) fn pill_tab(ui: &mut Ui, label: &str, selected: bool) -> Response {
    li_ui_kit::widgets::selection(ui, tl!(label), selected, li_ui_kit::widgets::SelectionStyle::Pill, None)
}

pub(crate) fn section_label(ui: &mut Ui, text: &str) {
    li_ui_kit::widgets::heading(ui, tl!(text), li_ui_kit::widgets::Profile::Editor, false);
}

pub(crate) fn checkbox(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    li_ui_kit::widgets::checkbox(ui, on, tl!(label), li_ui_kit::widgets::Profile::Editor)
}

pub(crate) fn dropdown<T: PartialEq + Clone>(ui: &mut Ui, id: &str, current: &mut T, options: &[(T, &str)], width: f32) -> bool {
    li_ui_kit::widgets::dropdown(ui, id, current, options, width, li_i18n::t)
}

pub(crate) fn dialog_buttons(ui: &mut Ui, buttons: &[DialogButton]) -> Option<ButtonRole> {
    li_ui_kit::widgets::dialog_buttons(ui, buttons, li_i18n::t)
}

/// A square icon button named by its translated tooltip.
pub(crate) fn icon_button(ui: &mut Ui, name: &str, box_size: f32, tooltip: &str) -> Response {
    li_ui_kit::icons::button(ui, name, box_size, false, tl!(tooltip))
}
