//! The start screen, the settings and the keyboard shortcuts, with Local Image's AI settings held
//! in memory so no test touches the user's `preferences.json`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use li_ai::settings::{StoreBackend, with_store_backend};
use local_image_ai::App;
use local_image_ai::io::SaveMode;
use local_image_ai::jobs::cutout::{Cutout, Tier};
use local_image_ai::jobs::{Job, JobKind};
use local_image_ai::settings::{self, Settings};
use local_image_ai::tools::ToolKind;
use photocraft_codecs::{ChannelLayout, Image};
use serde_json::{Value, json};

/// Local Image's `ai` section, as its preferences store would hold it.
fn local_image_store(ai: Value) -> (StoreBackend, Arc<Mutex<Value>>) {
    let held = Arc::new(Mutex::new(ai));
    let (load, save) = (held.clone(), held.clone());
    let store = StoreBackend {
        load: Arc::new(move || Ok(Some(load.lock().unwrap().clone()))),
        save: Arc::new(move |ai| {
            *save.lock().unwrap() = ai;
            Ok(())
        }),
    };
    (store, held)
}

fn scratch_file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("local-image-ai-it-{}-{name}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("local-image-ai.json")
}

#[test]
fn this_apps_choices_round_trip_in_their_own_file_and_default_to_a_copy_without_disclosure() {
    let (store, _) = local_image_store(json!({}));
    with_store_backend(store, || {
        let path = scratch_file("own");
        let mut settings = Settings::load_from(&path);
        assert_eq!((settings.save, settings.ai_disclosure), (SaveMode::Copy, false));
        settings.save = SaveMode::Overwrite;
        settings.ai_disclosure = true;
        settings.save().unwrap();
        let again = Settings::load_from(&path);
        assert_eq!((again.save, again.ai_disclosure), (SaveMode::Overwrite, true));
        let written: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let keys: Vec<&String> = written.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["ai_disclosure", "save"], "the shared AI settings are never copied into this file");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    });
}

#[test]
fn a_shared_setting_change_keeps_what_local_image_wrote_meanwhile() {
    let (store, held) = local_image_store(json!({"comfy_host": "10.0.0.5", "comfy_port": 8190, "unknown_to_this_app": "kept"}));
    with_store_backend(store, || {
        let mut settings = Settings::load_from(&scratch_file("shared"));
        assert_eq!(settings.ai.host(), "10.0.0.5:8190");
        held.lock().unwrap()["model_directory"] = json!("/srv/models");
        settings.update_ai(|ai| ai.comfy_port = 9000).unwrap();
        let saved = held.lock().unwrap().clone();
        assert_eq!(saved["comfy_host"], "10.0.0.5");
        assert_eq!(saved["comfy_port"], 9000);
        assert_eq!(saved["model_directory"], "/srv/models");
        assert_eq!(saved["unknown_to_this_app"], "kept");
        assert_eq!(settings.ai.model_directory, "/srv/models");
    });
}

#[test]
fn the_settings_window_saves_each_change_and_rejects_an_address_it_cannot_read() {
    let (store, held) = local_image_store(json!({}));
    with_store_backend(store, || {
        let path = scratch_file("window");
        let mut h = Harness::new_ui_state(|ui, s: &mut Settings| settings::show(ui.ctx(), s), Settings::load_from(&path));
        li_ui_kit::fonts::install_editor(&h.ctx);
        settings::open(&h.ctx);
        h.run();
        h.get_by_label("Over the original").click();
        h.run();
        assert_eq!(h.state().save, SaveMode::Overwrite);
        assert_eq!(Settings::load_from(&path).save, SaveMode::Overwrite);

        h.get_by_label("Address").focus();
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.get_by_label("Address").type_text("[::1]:9000");
        h.key_press(Key::Enter);
        h.run();
        let saved = held.lock().unwrap().clone();
        assert_eq!((&saved["comfy_host"], &saved["comfy_port"]), (&json!("::1"), &json!(9000)));

        h.get_by_label("Address").focus();
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.get_by_label("Address").type_text("::1");
        h.key_press(Key::Enter);
        h.run();
        assert!(h.query_by_label("Enter the address as host:port, like 127.0.0.1:8188").is_some());
        assert_eq!(held.lock().unwrap()["comfy_port"], 9000, "a rejected address changes nothing");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    });
}

#[test]
fn the_model_folder_must_be_an_absolute_path() {
    let (store, held) = local_image_store(json!({"model_directory": "/srv/models"}));
    with_store_backend(store, || {
        let mut h = Harness::new_ui_state(|ui, s: &mut Settings| settings::show(ui.ctx(), s), Settings::load_from(&scratch_file("folder")));
        li_ui_kit::fonts::install_editor(&h.ctx);
        settings::open(&h.ctx);
        h.run();
        for typed in ["~/models", "models"] {
            h.get_by_label("Model folder").focus();
            h.run();
            h.key_press_modifiers(Modifiers::COMMAND, Key::A);
            h.get_by_label("Model folder").type_text(typed);
            h.key_press(Key::Enter);
            h.run();
            assert_eq!(held.lock().unwrap()["model_directory"], "/srv/models", "{typed} is refused");
        }
        assert!(h.query_by_label("Enter the full path of the folder, starting with /").is_some());
    });
}

fn app() -> Harness<'static, App> {
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
    h.run();
    h
}

#[test]
fn the_start_screen_picks_a_task_and_can_continue_without_comfyui() {
    let _service = crate::status::Service::point_at(&crate::status::free_address());
    let (store, held) = local_image_store(json!({}));
    with_store_backend(store, || {
        let mut h = app();
        h.get_by_label("Generate an image").click();
        h.run();
        assert_eq!(h.state().state.job, JobKind::Generate);
        h.get_by_label("Continue without ComfyUI (Remove and Cut out only)").click();
        h.run();
        assert_eq!(held.lock().unwrap()["setup_mode"], "later");
        h.get_by_label("Set up ComfyUI").click();
        h.run();
        assert_eq!(held.lock().unwrap()["setup_mode"], "discover");
        assert!(h.query_by_label("Terminal - official manual install").is_some());
    });
}

#[test]
fn the_address_on_the_start_screen_and_in_settings_are_separate_fields() {
    let (store, _) = local_image_store(json!({}));
    with_store_backend(store, || {
        let mut h = app();
        h.get_by_label("Change").click();
        h.run();
        assert_eq!(h.get_all_by_label("Address").count(), 2);
        h.get_all_by_label("Address").nth(1).unwrap().focus();
        h.run();
        h.get_all_by_label("Address").nth(1).unwrap().type_text("10.1.2.3:9");
        h.run();
        assert_eq!(h.get_all_by_label("Address").next().unwrap().value().as_deref(), Some("http://127.0.0.1:8188"));
    });
}

#[test]
fn typing_in_a_field_does_not_switch_tools() {
    let (store, _) = local_image_store(json!({}));
    with_store_backend(store, || {
        let mut h = app();
        h.get_by_label("Address").focus();
        h.run();
        h.key_press(Key::L);
        h.run();
        assert_eq!(h.state().state.tools.active, ToolKind::Brush);
    });
}

#[test]
fn tool_keys_pick_only_the_tools_the_job_offers() {
    let (store, _) = local_image_store(json!({}));
    with_store_backend(store, || {
        let mut h = app();
        let press = |h: &mut Harness<'_, App>, modifiers, key| {
            h.key_press_modifiers(modifiers, key);
            h.run();
            h.state().state.tools.active
        };
        assert_eq!(press(&mut h, Modifiers::NONE, Key::L), ToolKind::Lasso);
        assert_eq!(press(&mut h, Modifiers::SHIFT, Key::L), ToolKind::Polygon);
        assert_eq!(press(&mut h, Modifiers::SHIFT, Key::L), ToolKind::Lasso, "Shift+L cycles the lasso modes");
        assert_eq!(press(&mut h, Modifiers::NONE, Key::M), ToolKind::Rectangle);
        assert_eq!(press(&mut h, Modifiers::NONE, Key::W), ToolKind::SmartSelect);
        assert_eq!(press(&mut h, Modifiers::NONE, Key::B), ToolKind::Brush);
        assert_eq!(press(&mut h, Modifiers::ALT, Key::L), ToolKind::Brush, "Alt is held to subtract, not to switch tools");
        h.state_mut().state.job = JobKind::Cutout;
        assert_eq!(press(&mut h, Modifiers::NONE, Key::L), ToolKind::Brush, "Cutout has no selection tools");
    });
}

#[test]
fn escape_clears_the_selection_and_undo_restores_it() {
    let (store, _) = local_image_store(json!({}));
    with_store_backend(store, || {
        let mut h = app();
        let image = Image::from_u8(8, 8, ChannelLayout::Rgb, vec![10; 8 * 8 * 3]).unwrap();
        let state = &mut h.state_mut().state;
        state.add_doc("synthetic.tif".into(), None, image).unwrap();
        state.doc_mut().unwrap().doc.paint_mask(2, 2, li_ai_doc::Mask { width: 2, height: 2, data: vec![255; 4] }).unwrap();
        h.run();
        let painted = |h: &Harness<'_, App>| h.state().state.doc().unwrap().doc.working_mask().data.iter().any(|&v| v != 0);
        h.key_press(Key::Escape);
        h.run();
        assert!(!painted(&h));
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert!(painted(&h));
    });
}

#[test]
fn question_mark_opens_the_sheet_which_holds_the_keys_until_closed() {
    let (store, _) = local_image_store(json!({}));
    with_store_backend(store, || {
        let mut h = app();
        h.key_press(Key::Questionmark);
        h.run();
        assert!(h.query_by_label("Keyboard shortcuts").is_some());
        h.key_press(Key::L);
        h.run();
        assert_eq!(h.state().state.tools.active, ToolKind::Brush, "keys do not reach the canvas behind the sheet");
        h.key_press(Key::Escape);
        h.run();
        assert!(h.query_by_label("Keyboard shortcuts").is_none());
        h.key_press_modifiers(Modifiers::COMMAND, Key::Slash);
        h.run();
        assert!(h.query_by_label("Keyboard shortcuts").is_some());
    });
}

#[test]
fn the_first_run_shows_the_start_page_without_the_editor_chrome() {
    let (store, _) = local_image_store(json!({}));
    with_store_backend(store, || {
        let mut h = app();
        assert!(h.query_by_label("Quick Heal").is_none(), "no options bar with no image open");
        assert!(h.query_by_label("Hand").is_none(), "no tool rail with no image open");
        h.get_by_label("Open image...  Ctrl+O");
        h.get_by_label("Generate an image").click();
        h.run();
        h.get_by_label("Generate an image - what it needs");
    });
}

#[test]
fn the_shortcut_sheet_keeps_each_note_clear_of_the_source_column() {
    let (store, _) = local_image_store(json!({}));
    with_store_backend(store, || {
        let mut h = app();
        h.key_press(Key::Questionmark);
        h.run_steps(2);
        let bounds = |h: &Harness<'_, App>, label: &str| -> Vec<egui::accesskit::Rect> {
            h.get_all_by_label(label).map(|n| egui_kittest::kittest::NodeT::accesskit_node(&n).bounding_box().unwrap()).collect()
        };
        for (note, source) in [
            ("Toggles the original; press again for the result", "Lightroom"),
            ("Runs the chosen engine on the selection", "Local Image"),
            ("Changes nothing. Ctrl + D also works, as in PS", "Local Image"),
            ("The original goes to the desktop trash first", "Differs from PS"),
        ] {
            let note_end = bounds(&h, note)[0].x1;
            for source in bounds(&h, source) {
                assert!(note_end <= source.x0, "{note:?} ends at {note_end}, past its source at {}", source.x0);
            }
        }
    });
}

#[test]
fn the_shortcut_sheet_puts_a_copy_on_ctrl_s_for_an_image_made_here() {
    let (store, _) = local_image_store(json!({}));
    with_store_backend(store, || {
        let mut h = app();
        h.state_mut().state.settings.save = SaveMode::Overwrite;
        h.state_mut().state.add_doc("made here".into(), None, Image::from_u8(4, 4, ChannelLayout::Rgb, vec![90; 48]).unwrap()).unwrap();
        h.key_press(Key::Questionmark);
        h.run_steps(2);
        let top = |label: &str| egui_kittest::kittest::NodeT::accesskit_node(&h.get_by_label(label)).bounding_box().unwrap().y0;
        assert!(
            top("The original is never touched") < top("The original goes to the desktop trash first"),
            "with no original to save over, the first save row, Ctrl+S, is Save a copy"
        );
    });
}

#[test]
fn the_start_page_reads_the_model_folder_when_it_opens_not_every_frame() {
    let models = scratch_file("models").parent().unwrap().to_owned();
    let (store, _) = local_image_store(json!({ "model_directory": models.display().to_string() }));
    with_store_backend(store, || {
        let mut h = app();
        h.state_mut().state.job = JobKind::Upscale;
        h.run_steps(2);
        assert!(h.query_by_label("Not downloaded").is_some(), "Upscale's model is not in the empty folder");

        for file in h.state_mut().jobs.get_mut(JobKind::Upscale).files() {
            let path = li_ai::download::target_path(&models, &file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"synthetic").unwrap();
        }
        h.run_steps(2);
        assert!(h.query_by_label("Not downloaded").is_some(), "the folder, maybe on a NAS, is not read again while the page stays open");

        h.state_mut().state.add_doc("synthetic.tif".into(), None, Image::from_u8(4, 4, ChannelLayout::Rgb, vec![90; 48]).unwrap()).unwrap();
        h.run_steps(2);
        h.state_mut().state.docs.clear();
        h.run_steps(2);
        assert!(h.query_by_label("Not downloaded").is_none() && h.query_by_label("Present").is_some(), "reopening the page reads the folder");
    });
    std::fs::remove_dir_all(models).unwrap();
}

#[test]
fn the_start_page_follows_the_cutout_tier_picked_while_it_is_open() {
    let models = scratch_file("tiers").parent().unwrap().to_owned();
    let (store, _) = local_image_store(json!({ "model_directory": models.display().to_string() }));
    with_store_backend(store, || {
        for file in Cutout::default().files() {
            let path = li_ai::download::target_path(&models, &file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"synthetic").unwrap();
        }
        let mut h = app();
        h.state_mut().state.job = JobKind::Cutout;
        h.run_steps(2);
        assert!(h.query_by_label("Not downloaded").is_none(), "the Fast tier's files are in the folder");

        h.state_mut().jobs.cutout.tier = Tier::Better;
        h.run_steps(2);
        assert!(h.query_by_label("Not downloaded").is_some(), "the Better tier's files are not, and the page shows the tier now picked");
    });
    std::fs::remove_dir_all(models).unwrap();
}

#[test]
fn the_start_page_takes_qwen_image_21_in_mixed_precisions_and_shows_its_licence_before_a_download() {
    let models = scratch_file("qwen").parent().unwrap().to_owned();
    let (store, _) = local_image_store(json!({ "model_directory": models.display().to_string() }));
    let _service = crate::status::Service::point_at(&crate::status::free_address());
    with_store_backend(store, || {
        let mut h = app();
        h.state_mut().state.job = JobKind::Edit;
        h.run_steps(2);
        assert_eq!(h.query_all_by_label("Not downloaded").count(), 3);
        h.get_by_label("Qwen Research License");
        h.get_by_label_contains("non-commercial use only");

        for name in ["diffusion_models/qwen_image_2.1_bf16", "text_encoders/qwen3vl_8b_int8_convrot", "vae/qwen_image_2.1_vae_bf16"] {
            let path = models.join(format!("{name}.safetensors"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"synthetic").unwrap();
        }
        let mut h = app();
        h.state_mut().state.job = JobKind::Edit;
        h.run_steps(2);
        assert_eq!(h.query_all_by_label("Not downloaded").count(), 0, "either precision of the text encoder serves");
        assert_eq!(h.query_all_by_label("Present").count(), 3);
    });
    std::fs::remove_dir_all(models).unwrap();
}
