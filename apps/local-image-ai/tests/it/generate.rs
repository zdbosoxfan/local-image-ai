//! Generate against the mock ComfyUI.

use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use li_ai::ModelId;
use li_ai::comfy::ObjectInfo;
use li_ai::mock::MockComfy;
use local_image_ai::App;
use local_image_ai::jobs::{JobKind, generate};

#[test]
fn drafts_arrive_one_seed_apart_at_half_the_requested_size() {
    let server = MockComfy::start().unwrap();
    li_ai::set_service_override(Some(server.host().to_owned()));
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
    h.run();
    h.get_by_label("Generate").click();
    h.run();
    assert_eq!(h.state().state.job, JobKind::Generate);
    // The prompt shows under the image and in the inspector; both edit the same text.
    h.get_all_by_label("Prompt").next().unwrap().focus();
    h.run();
    h.get_all_by_label("Prompt").next().unwrap().type_text("a cedar pergola over a stone patio");
    h.run();
    h.get_by_label("Draft 4").click();
    h.step();
    assert!(h.state().state.running.is_some(), "the click starts the job: {:?}", h.state().state.last.as_ref().and_then(|f| f.error.as_ref()));
    let deadline = Instant::now() + Duration::from_secs(30);
    while h.state().state.running.is_some() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        h.step();
    }
    h.step();
    li_ai::set_service_override(None);
    let app = h.state();
    assert!(app.state.last.as_ref().is_some_and(|f| f.error.is_none()), "{:?}", app.state.last.as_ref().and_then(|f| f.error.as_ref()));
    assert!(app.state.docs.is_empty(), "drafts wait to be picked instead of opening");
    let drafts = app.jobs.generate.drafts();
    assert_eq!(drafts.len(), 4);
    assert_eq!(server.prompts().len(), 4);
    for (i, draft) in drafts.iter().enumerate() {
        assert_eq!(draft.seed, drafts[0].seed + i as u64);
        // Half of the default 3:2 size, 2400 x 1600.
        assert_eq!(draft.picture.image.dimensions(), (1200, 800));
    }
}

#[test]
fn only_the_chosen_families_are_offered() {
    li_ai::inventory::refresh(&ObjectInfo(li_ai::mock::object_info()), None);
    let offered: Vec<_> = generate::models().into_iter().map(|m| m.info().family.clone()).collect();
    li_ai::catalog::set_installed(Vec::new());
    assert!(generate::models().contains(&ModelId::Klein4B));
    assert!(offered.iter().any(|f| f == "flux2"), "FLUX.2 dev is installed on the mock: {offered:?}");
    for hidden in ["sd15", "sdxl", "pony", "sd35", "ernie", "hidream", "qwen-image", "qwen-edit"] {
        assert!(!offered.iter().any(|f| f == hidden), "{hidden} is offered: {offered:?}");
    }
}
