use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use local_image_ai::App;
use local_image_ai::jobs::JobKind;

#[test]
fn opening_the_models_for_a_job_shows_the_library_on_that_job_and_escape_closes_it() {
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
    h.run();
    assert!(h.query_by_label("Not cleared models").is_none());
    h.state_mut().state.models.open(JobKind::Cutout);
    h.run();
    h.get_by_label("Not cleared models");
    let cutout = h.get_all_by_label("Cutout").find(|n| n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True));
    assert!(cutout.is_some(), "the job's row is selected in the library");
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.query_by_label("Not cleared models").is_none());
}

#[test]
fn view_models_opens_the_library_on_the_active_job() {
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
    h.state_mut().state.job = JobKind::Upscale;
    h.run();
    h.get_by_label("View").click();
    h.run();
    h.get_by_label("Models...").click();
    h.run();
    h.get_by_label("Not cleared models");
    let upscale = h.get_all_by_label("Upscale").find(|n| n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True));
    assert!(upscale.is_some(), "the active job's row is selected in the library");
}
