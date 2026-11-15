//! The Model Browser and Set Up Models windows as the editor shows them: what they draw and what
//! their buttons do to the rest of the app. These go through the editor's own entry points only.

use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;

use crate::PhotocraftApp;

fn harness() -> Harness<'static, PhotocraftApp> {
    let mut session = photocraft_engine::Session::new();
    session.execute("file.new", json!({"width": 64, "height": 48})).unwrap();
    let mut h = Harness::builder().with_size(vec2(1200.0, 850.0)).with_max_steps(64).build_eframe(move |cc| {
        PhotocraftApp::setup_context(&cc.egui_ctx, Default::default());
        PhotocraftApp::new(session, crate::Services::default())
    });
    h.run_steps(4);
    h
}

fn engine(connected: bool, new: &[&str]) {
    let mut st = crate::ai_ui::EngineStatus { connected, checked: true, ..Default::default() };
    st.setup.new = new.iter().map(|k| (*k).to_owned()).collect();
    crate::ai_ui::TEST_STATUS.with(|s| *s.borrow_mut() = Some(st));
}

#[test]
fn the_model_browser_shows_its_navigation_cards_and_footer_and_hands_bring_your_own_to_restore() {
    let _lock = crate::ai_ui::AI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    engine(false, &[]);
    let mut h = harness();
    crate::model_browser::open_restoration();
    h.run_steps(4);
    for label in ["Models", "LoRAs", "Trending", "Installed", "Works on my GPU", "Bring your own model…", "Update Model Profiles"] {
        h.get_by_label(label);
    }
    h.get_by_label("Restoration installs only vetted official weights with pinned size and SHA-256.");
    assert!(h.get_all_by_label("FBCNN · JPEG cleanup").count() > 0);
    assert!(!crate::restoration_ui::is_open(h.state()));
    h.get_by_label("Bring your own model…").click();
    h.run_steps(4);
    assert!(!crate::model_browser::is_open(), "bring your own model leaves the browser");
    assert!(crate::restoration_ui::is_open(h.state()), "and opens Restore");
    crate::model_browser::close();
}

#[test]
fn set_up_models_checks_on_open_closes_on_escape_and_posts_one_notice_for_new_models() {
    let _lock = crate::ai_ui::AI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    engine(true, &["unet:a.safetensors"]);
    let mut h = harness();
    crate::model_setup::record_actions();
    h.run_steps(2);
    assert!(h.state().ui.notices.is_empty(), "the count at start-up is the Generate banner's");
    crate::model_setup::open(None);
    h.run_steps(4);
    assert!(crate::model_setup::is_open());
    for label in ["Re-check", "Verify all ready (0)", "Copy report"] {
        h.get_by_label(label);
    }
    assert!(h.get_all_by_label("Checking models…").count() > 0);
    engine(true, &["unet:a.safetensors", "unet:b.safetensors"]);
    h.run_steps(3);
    assert_eq!(h.state().ui.notices.len(), 1);
    assert_eq!(h.state().ui.notices[0].title, "2 new models found");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(!crate::model_setup::is_open());
}
