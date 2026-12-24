//! Alone in its program: the model folder a run reads is process-wide, and any other window that
//! loads the settings changes it.

use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use li_ai::mock::MockComfy;
use li_ai::settings::{StoreBackend, with_store_backend};
use local_image_ai::App;
use local_image_ai::jobs::cutout::{Cutout, Tier};
use local_image_ai::jobs::{Job, JobKind};
use photocraft_codecs::{ChannelLayout, Image};

fn until(h: &mut Harness<'_, App>, what: &str, done: impl Fn(&Harness<'_, App>) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(h) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
        h.step();
    }
}

/// Try again runs what ran before, so ComfyUI coming up after a run does not change the tier.
#[test]
fn a_run_with_fast_stays_on_fast_when_comfyui_comes_up() {
    let address = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
    li_ai::set_service_override(Some(address.clone()));
    let models = std::env::temp_dir().join(format!("local-image-ai-tier-{}", std::process::id()));
    // The right size and no content: the run starts and then fails to load the model.
    for file in Cutout::default().files() {
        let path = li_ai::download::target_path(&models, &file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::File::create(path).unwrap().set_len(file.bytes).unwrap();
    }
    let ai = serde_json::json!({ "model_directory": models.display().to_string() });
    let store = StoreBackend { load: std::sync::Arc::new(move || Ok(Some(ai.clone()))), save: std::sync::Arc::new(|_| Ok(())) };
    with_store_backend(store, || {
        let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
        let photo = Image::from_u8(64, 64, ChannelLayout::Rgb, vec![90; 64 * 64 * 3]).unwrap();
        h.state_mut().state.add_doc("chair.tif".into(), None, photo).unwrap();
        h.state_mut().state.job = JobKind::Cutout;
        until(&mut h, "ComfyUI off", |h| h.query_by_label("ComfyUI off").is_some());
        h.run_steps(2);
        h.get_by_label("Cut out").click();
        until(&mut h, "the run", |h| h.state().state.last.is_some());
        assert!(h.state().state.last.as_ref().unwrap().error.is_some(), "the model's file is empty");

        let _comfy = MockComfy::start_on(&address).unwrap();
        h.get_by_label("Check again").click();
        until(&mut h, "Qwen Image 2.1", |h| h.state().state.status.qwen().is_ok());
        h.run_steps(2);
        assert_eq!(h.state().jobs.cutout.tier, Tier::Fast);
    });
    std::fs::remove_dir_all(models).unwrap();
}
