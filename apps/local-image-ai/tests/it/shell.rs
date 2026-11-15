use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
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

/// Opens a synthetic image with one Remove layer holding `candidates` results.
fn app_with_result(candidates: usize) -> Harness<'static, App> {
    use li_ai_doc::{JobKind as LayerKind, Mask};
    use photocraft_codecs::{ChannelLayout, Image};
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
    let state = &mut h.state_mut().state;
    state.add_doc("synthetic.tif".into(), None, Image::from_u8(16, 16, ChannelLayout::Rgb, vec![50; 16 * 16 * 3]).unwrap()).unwrap();
    let doc = &mut state.doc_mut().unwrap().doc;
    doc.paint_mask(4, 4, Mask { width: 4, height: 4, data: vec![255; 16] }).unwrap();
    let job = doc.start_job(LayerKind::Remove).unwrap();
    for shade in 0..candidates {
        let patch = Image::from_u8(4, 4, ChannelLayout::Rgba, vec![100 + shade as u8; 64]).unwrap();
        doc.attach_result(job.clone(), patch, serde_json::Value::Null).unwrap();
    }
    h.run();
    h
}

fn top_layer(h: &Harness<'_, App>) -> li_ai_doc::Layer {
    h.state().state.doc().unwrap().doc.layers().last().unwrap().clone()
}

#[test]
fn hiding_a_layer_hides_it_in_the_document_and_edit_undo_brings_it_back() {
    let mut h = app_with_result(1);
    h.get_by_label("Protected - never changed");
    h.get_by_label("Hide layer").click();
    h.run();
    assert!(!top_layer(&h).visible);
    // The title row's Edit menu comes before the Edit workspace in the window.
    h.get_all_by_label("Edit").next().unwrap().click();
    h.run_steps(2);
    h.get_by_label_contains("Undo").click();
    h.run();
    assert!(top_layer(&h).visible);
}

#[test]
fn the_candidate_arrows_pick_between_results() {
    let mut h = app_with_result(2);
    assert_eq!(top_layer(&h).picked, 1, "the newest result shows first");
    h.get_by_label("Candidate 2 of 2");
    h.get_by_label("Previous candidate").click();
    h.run();
    assert_eq!(top_layer(&h).picked, 0);
    h.get_by_label("Candidate 1 of 2");
}

#[test]
fn the_zoom_controls_sit_right_of_the_status_readings() {
    let h = app_with_result(1);
    let readings = h.get_by_label_contains("GPU memory in use").accesskit_node().bounding_box().unwrap();
    let zoom_out = h.get_by_label("Zoom out").accesskit_node().bounding_box().unwrap();
    assert!(readings.x1 <= zoom_out.x0, "the readings ({}) run under the zoom controls ({})", readings.x1, zoom_out.x0);
}
