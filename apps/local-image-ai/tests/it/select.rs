use std::sync::mpsc;

use egui_kittest::Harness;
use local_image_ai::App;
use local_image_ai::app::Running;
use photocraft_codecs::{ChannelLayout, Image};

#[test]
fn a_brush_stroke_on_the_canvas_is_undoable_while_a_job_runs() {
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
    let image = Image::from_u8(300, 200, ChannelLayout::Rgb, vec![120; 300 * 200 * 3]).unwrap();
    h.state_mut().state.add_doc("synthetic.tif".into(), None, image).unwrap();
    let (finish, finished) = mpsc::channel::<()>();
    let ctx = egui::Context::default();
    h.state_mut().state.running = Some(Running::spawn(&ctx, "AI Remove".into(), move |_| {
        finished.recv()?;
        anyhow::bail!("stopped by the test")
    }));
    h.run();

    // The fitted image fills the middle of the canvas; the Remove workspace starts on the brush.
    h.drag_at(egui::pos2(700.0, 450.0));
    h.step();
    h.hover_at(egui::pos2(760.0, 470.0));
    h.step();
    h.drop_at(egui::pos2(760.0, 470.0));
    h.step();
    h.step();

    let state = &mut h.state_mut().state;
    assert!(state.running.is_some(), "the job is still running");
    let doc = &mut state.docs[0].doc;
    assert!(doc.working_mask().data.contains(&255), "the stroke reached the mask");
    assert!(doc.undo(), "the stroke is undoable while the job runs");
    assert!(doc.working_mask().data.iter().all(|&v| v == 0));
    assert!(!doc.can_undo(), "the stroke was one step");
    finish.send(()).unwrap();
}
