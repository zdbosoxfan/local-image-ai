//! Keyboard shortcuts (Photoshop and Affinity conventions) and the shortcut sheet.

use std::time::Duration;

use egui::{Id, Key, KeyboardShortcut, Modifiers, RichText, Sense, Stroke, StrokeKind, vec2};
use li_i18n::tl;
use li_ui_kit::fonts;
use li_ui_kit::theme::Tokens;
use li_ui_kit::widgets::{self, SelectionStyle};

use crate::app::{App, Finished};
use crate::io::SaveMode;
use crate::tools::ToolKind;

const SHEET: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Slash);
const SAVE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);
const SAVE_OTHER: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::S);
const UNDO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
const REDO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Z);
const DESELECT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::D);

fn sheet_id() -> Id {
    Id::new("local-image-ai-shortcuts")
}

/// Opens the shortcut sheet (Help > Keyboard Shortcuts, `?` or Ctrl+/).
pub fn open_sheet(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(sheet_id(), true));
}

fn sheet_open(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(sheet_id())).unwrap_or(false)
}

/// Acts on this frame's key presses and draws the shortcut sheet while it is open; runs before
/// the shell draws.
pub fn handle(ctx: &egui::Context, app: &mut App) {
    let pressed = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
    let chord = |shortcut| ctx.input_mut(|i| i.consume_shortcut(&shortcut));
    // The more specific chords first: a plain chord also matches with Shift held.
    if chord(SAVE_OTHER) {
        save(app, other(app.state.settings.save));
    } else if chord(SAVE) {
        save(app, app.state.settings.save);
    }
    if sheet_open(ctx) {
        sheet(ctx, app.state.settings.save);
        return;
    }
    // While a widget has focus, letters, Enter and undo belong to it. Enter runs a job from that
    // job's own options bar, which knows whether it can run.
    if ctx.egui_wants_keyboard_input() {
        return;
    }
    if chord(SHEET) || pressed(Modifiers::NONE, Key::Questionmark) {
        open_sheet(ctx);
    }
    if let Some(open) = app.state.doc_mut() {
        if chord(REDO) {
            open.doc.redo();
        } else if chord(UNDO) {
            open.doc.undo();
        }
        if chord(DESELECT) || pressed(Modifiers::NONE, Key::Escape) {
            open.doc.clear_mask();
        }
    }
    let offered = app.jobs.get_mut(app.state.job).tools();
    let lasso_mode = if app.state.tools.active == ToolKind::Lasso { ToolKind::Polygon } else { ToolKind::Lasso };
    // Alt is held to subtract while painting, and a plain key also matches with Alt held.
    let picked = if ctx.input(|i| i.modifiers.alt) {
        None
    } else if pressed(Modifiers::SHIFT, Key::L) {
        Some(lasso_mode)
    } else {
        [(Key::B, ToolKind::Brush), (Key::L, ToolKind::Lasso), (Key::M, ToolKind::Rectangle), (Key::W, ToolKind::SmartSelect)]
            .into_iter()
            .find_map(|(key, tool)| pressed(Modifiers::NONE, key).then_some(tool))
    };
    if let Some(tool) = picked.filter(|tool| offered.contains(tool)) {
        app.state.tools.active = tool;
    }
}

fn other(mode: SaveMode) -> SaveMode {
    match mode {
        SaveMode::Copy => SaveMode::Overwrite,
        SaveMode::Overwrite => SaveMode::Copy,
    }
}

fn save(app: &mut App, mode: SaveMode) {
    if let Err(error) = app.save(mode) {
        app.state.last = Some(Finished { label: tl!("Save").to_owned(), elapsed: Duration::ZERO, error: Some(error) });
    }
}

/// One line of the sheet. `keys` lists alternatives, each a chord written with Linux names.
struct Row {
    keys: &'static [&'static [&'static str]],
    /// Held down rather than pressed.
    hold: bool,
    action: &'static str,
    note: &'static str,
    /// Which app the key comes from.
    from: &'static str,
}

const fn row(keys: &'static [&'static [&'static str]], action: &'static str, note: &'static str, from: &'static str) -> Row {
    Row { keys, hold: false, action, note, from }
}

const PS_AFFINITY: &str = "PS, Affinity";

fn sections(save: SaveMode) -> [(&'static str, Vec<Row>); 4] {
    let save_copy = (tl!("Save a copy"), tl!("The original is never touched"));
    let save_over = (tl!("Save over original"), tl!("The original goes to the desktop trash first"));
    let (main, second) = match save {
        SaveMode::Copy => (save_copy, save_over),
        SaveMode::Overwrite => (save_over, save_copy),
    };
    [
        (
            tl!("Select what to remove"),
            vec![
                row(&[&["B"]], tl!("Brush"), tl!("Paint the area to remove"), PS_AFFINITY),
                row(&[&["L"]], tl!("Lasso"), tl!("Draw freehand around it"), PS_AFFINITY),
                row(&[&["Shift", "L"]], tl!("Polygon lasso"), tl!("Cycles the lasso modes"), "PS"),
                row(&[&["M"]], tl!("Rectangle marquee"), tl!("Shift draws a square"), PS_AFFINITY),
                row(&[&["W"]], tl!("Smart select"), tl!("Click an object to pick its edges"), PS_AFFINITY),
                row(&[&["["], &["]"]], tl!("Brush size"), tl!("Smaller / larger, 10% per press"), PS_AFFINITY),
                Row { hold: true, ..row(&[&["Alt"]], tl!("Subtract from selection"), tl!("While painting or drawing"), PS_AFFINITY) },
            ],
        ),
        (
            tl!("Remove"),
            vec![
                row(&[&["J"]], tl!("Quick Heal brush"), tl!("Texture fill, no AI, runs on the CPU"), PS_AFFINITY),
                row(&[&["Enter"]], tl!("Confirm Remove"), tl!("Runs the chosen engine on the selection"), "Local Image"),
                row(&[&["Esc"]], tl!("Clear selection"), tl!("Changes nothing. Ctrl + D also works, as in PS"), "Local Image"),
            ],
        ),
        (
            tl!("View"),
            vec![
                row(&[&["\\"]], tl!("Before / after"), tl!("Toggles the original; press again for the result"), "Lightroom"),
                Row { hold: true, ..row(&[&["Space"]], tl!("Pan"), tl!("Drag the image with any tool"), PS_AFFINITY) },
                row(&[&["Ctrl", "0"]], tl!("Fit to window"), tl!("Same as Fit in the status bar"), PS_AFFINITY),
                row(&[&["Ctrl", "1"]], tl!("Actual pixels"), tl!("100%, to check the repair edges"), PS_AFFINITY),
                row(&[&["Ctrl", "="], &["-"]], tl!("Zoom in / out"), tl!("One step per press"), PS_AFFINITY),
            ],
        ),
        (
            tl!("File and history"),
            vec![
                row(&[&["Ctrl", "O"]], tl!("Open image"), tl!("TIFF, JPEG, PNG or a raw file"), PS_AFFINITY),
                row(&[&["Ctrl", "Z"]], tl!("Undo"), tl!("Ctrl + Shift + Z redoes"), PS_AFFINITY),
                row(&[&["Ctrl", "S"]], main.0, main.1, tl!("PS Save")),
                row(&[&["Ctrl", "Shift", "S"]], second.0, second.1, tl!("Differs from PS")),
            ],
        ),
    ]
}

/// The key name on this layout: Mac keyboards say Cmd and Option.
fn key_name(key: &'static str, mac: bool) -> &'static str {
    match (key, mac) {
        ("Ctrl", true) => "Cmd",
        ("Alt", true) => "Option",
        _ => key,
    }
}

fn sheet(ctx: &egui::Context, save: SaveMode) {
    let t = Tokens::get(ctx);
    let filter_id = sheet_id().with("filter");
    let mac_id = sheet_id().with("mac");
    let mut filter = ctx.data(|d| d.get_temp::<String>(filter_id)).unwrap_or_default();
    let mut mac = ctx.data(|d| d.get_temp::<bool>(mac_id)).unwrap_or(cfg!(target_os = "macos"));
    let frame = egui::Frame::new().fill(t.card).stroke(Stroke::new(1.0, t.field_border)).corner_radius(t.radius_lg).inner_margin(20.0);
    let modal = egui::Modal::new(sheet_id()).frame(frame).show(ctx, |ui| {
        ui.set_width(880.0);
        let mut done = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new(tl!("Keyboard shortcuts")).font(fonts::semibold(15.0)).color(t.text));
            ui.label(RichText::new(tl!("The right column says where each key comes from")).color(t.text_faint));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for (is_mac, label) in [(true, "Mac"), (false, "Linux")] {
                    if widgets::selection(ui, label, mac == is_mac, SelectionStyle::Pill, None).clicked() {
                        mac = is_mac;
                    }
                }
                let field = egui::TextEdit::singleline(&mut filter).hint_text(tl!("Find a shortcut")).desired_width(220.0);
                ui.add(field).on_hover_text(tl!("Find a shortcut"));
            });
        });
        ui.separator();
        let needle = filter.trim().to_lowercase();
        let sections = sections(save);
        ui.columns(2, |columns| {
            for (i, (title, rows)) in sections.iter().enumerate() {
                let ui = &mut columns[i / 2];
                let rows: Vec<&Row> =
                    rows.iter().filter(|r| needle.is_empty() || format!("{} {}", r.action, r.note).to_lowercase().contains(&needle)).collect();
                if rows.is_empty() {
                    continue;
                }
                ui.add_space(8.0);
                ui.label(RichText::new(title.to_uppercase()).font(fonts::semibold(11.0)).color(t.text_dim));
                for row in rows {
                    sheet_row(ui, row, mac, &t);
                }
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(RichText::new(tl!("Open this sheet any time with ? or Ctrl+/ or Help > Keyboard Shortcuts")).color(t.text_faint));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                done = widgets::primary_button(ui, tl!("Done"), 72.0).clicked();
            });
        });
        done
    });
    let close = modal.inner || modal.should_close();
    ctx.data_mut(|d| {
        d.insert_temp(filter_id, filter);
        d.insert_temp(mac_id, mac);
        d.insert_temp(sheet_id(), !close);
    });
}

fn sheet_row(ui: &mut egui::Ui, row: &Row, mac: bool, t: &Tokens) {
    ui.horizontal(|ui| {
        ui.set_min_height(36.0);
        ui.horizontal(|ui| {
            ui.set_width(176.0);
            ui.spacing_mut().item_spacing.x = 4.0;
            for (i, chord) in row.keys.iter().enumerate() {
                if i > 0 {
                    ui.label(RichText::new("/").color(t.text_faint));
                }
                for (j, key) in chord.iter().enumerate() {
                    if j > 0 {
                        ui.label(RichText::new("+").color(t.text_faint));
                    }
                    key_cap(ui, key_name(key, mac), t);
                }
            }
            if row.hold {
                ui.label(RichText::new(tl!("hold")).color(t.text_faint));
            }
        });
        ui.vertical(|ui| {
            ui.label(RichText::new(row.action).color(t.text));
            ui.label(RichText::new(row.note).font(fonts::medium(11.0)).color(t.text_faint));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(row.from).font(fonts::medium(11.0)).color(t.text_faint));
        });
    });
}

fn key_cap(ui: &mut egui::Ui, key: &str, t: &Tokens) {
    let galley = ui.painter().layout_no_wrap(key.to_owned(), fonts::medium(11.0), t.text);
    let size = vec2((galley.size().x + 12.0).max(22.0), 22.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, key));
    ui.painter().rect(rect, t.radius_sm, t.field, Stroke::new(1.0, t.field_border), StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, t.text);
}
