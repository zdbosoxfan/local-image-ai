use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use local_image_ai::App;
use local_image_ai::jobs::JobKind;

#[test]
fn the_workspace_row_switches_the_active_job() {
    // Nothing answers here, so the status bar leaves the real shared ComfyUI alone.
    let _service = crate::status::Service::point_at(&crate::status::free_address());
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
    h.run();
    h.get_by_label("Upscale").click();
    h.run();
    assert_eq!(h.state().state.job, JobKind::Upscale);
}
