//! Remove, driven through the window on synthetic 16-bit images: Quick Heal with its real fill,
//! AI Remove against li-ai's stand-in ComfyUI.

use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use li_ai::mock::MockComfy;
use li_ai_doc::{JobKind, Mask};
use local_image_ai::App;
use photocraft_codecs::{ChannelLayout, Image};

const W: u32 = 96;
const H: u32 = 64;
/// The object to remove, x0..x1 by y0..y1: solid red on a textured gradient.
const OBJECT: (u32, u32, u32, u32) = (40, 52, 24, 36);

fn inside(x: u32, y: u32) -> bool {
    (OBJECT.0..OBJECT.1).contains(&x) && (OBJECT.2..OBJECT.3).contains(&y)
}

fn photo() -> Image {
    let pixels: Vec<u16> =
        (0..H)
            .flat_map(|y| (0..W).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                if inside(x, y) { [65535, 0, 0] } else { [20_000 + x as u16 * 200, 30_000 + y as u16 * 150, 25_000 + ((x * 7 + y * 13) % 17) as u16 * 300] }
            })
            .collect();
    Image::from_u16(W, H, ChannelLayout::Rgb, &pixels).unwrap()
}

/// The app with `photo()` open and the object selected exactly.
fn harness() -> Harness<'static, App> {
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
    let state = &mut h.state_mut().state;
    state.add_doc("synthetic.tif".into(), None, photo()).unwrap();
    let (x0, x1, y0, y1) = OBJECT;
    state.doc_mut().unwrap().doc.paint_mask(x0, y0, Mask::filled((x1 - x0) as usize, (y1 - y0) as usize, 255)).unwrap();
    h.run_steps(2);
    h
}

fn wait_for_job(h: &mut Harness<'static, App>) {
    h.state_mut().state.last = None;
    let deadline = Instant::now() + Duration::from_secs(60);
    while h.state().state.last.is_none() && Instant::now() < deadline {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    let last = h.state().state.last.as_ref().expect("the job ran and ended");
    assert!(last.error.is_none(), "{:?}", last.error);
    // The new layer card takes a frame to settle into place.
    h.run_steps(2);
}

/// Every pixel outside the object is byte for byte the original; returns the object's pixels.
fn object_after(h: &Harness<'static, App>) -> Vec<[u16; 3]> {
    let (before, after) = (photo(), h.state().state.doc().unwrap().doc.flatten());
    let (before, after) = (before.to_u16_samples().unwrap(), after.to_u16_samples().unwrap());
    let mut object = Vec::new();
    for (i, (b, a)) in before.chunks(3).zip(after.chunks(3)).enumerate() {
        let (x, y) = (i as u32 % W, i as u32 / W);
        if inside(x, y) {
            object.push([a[0], a[1], a[2]]);
        } else {
            assert_eq!(a, b, "pixel ({x}, {y}) outside the selection changed");
        }
    }
    object
}

#[test]
fn quick_heal_fills_exactly_the_selection_and_try_again_adds_a_candidate() {
    let mut h = harness();
    assert!(h.query_by_label("Not an edit until Remove").is_some(), "a painted mask shows as the Selection row");
    h.get_by_label("Quick Heal").click();
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    wait_for_job(&mut h);

    let layers = h.state().state.doc().unwrap().doc.layers();
    assert_eq!((layers.len(), layers[0].kind), (1, JobKind::QuickHeal));
    assert!(object_after(&h).iter().all(|&[r, g, _]| r < 45_000 && g > 25_000), "the red object is still there");
    assert!(h.state().state.doc().unwrap().doc.working_mask().data.iter().all(|&v| v == 0), "the run takes the selection with it");
    assert!(h.query_by_label("Not an edit until Remove").is_none(), "the Selection row goes with the selection");

    h.get_by_label("Try again").click();
    wait_for_job(&mut h);
    let layers = h.state().state.doc().unwrap().doc.layers();
    assert_eq!(layers.len(), 1, "Try again adds to the same layer");
    let seeds: Vec<_> = layers[0].candidates.iter().map(|c| c.recipe["seed"].as_u64().unwrap()).collect();
    assert_eq!((seeds.len(), layers[0].picked), (2, 1));
    assert_ne!(seeds[0], seeds[1], "each try has its own seed");
    object_after(&h);
}

#[test]
fn the_selection_stays_while_ai_remove_runs_and_after_it_fails() {
    let _service = crate::status::Service::point_at(&crate::status::free_address());
    let mut h = harness();
    h.key_press(egui::Key::Enter);
    h.step();
    let selected = |h: &Harness<'static, App>| h.state().state.doc().unwrap().doc.working_mask().data.iter().any(|&v| v != 0);
    assert!(h.state().state.running.is_some() || h.state().state.last.is_some(), "Enter started AI Remove");
    assert!(selected(&h), "the selection stays while the job runs");

    let deadline = Instant::now() + Duration::from_secs(60);
    while h.state().state.last.is_none() && Instant::now() < deadline {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(h.state().state.last.as_ref().is_some_and(|last| last.error.is_some()), "with no ComfyUI the job fails");
    h.run_steps(2);
    assert!(selected(&h), "a failed job leaves the selection to run again");
    assert!(h.query_by_label("Not an edit until Remove").is_some(), "and its Selection row");
}

#[test]
fn ai_remove_runs_klein_through_comfyui_on_exactly_the_selection() {
    let server = MockComfy::start().unwrap();
    let _service = crate::status::Service::point_at(server.host());
    let mut h = harness();
    h.key_press(egui::Key::Enter);
    wait_for_job(&mut h);

    assert!(!server.prompts().is_empty(), "the removal went to ComfyUI");
    let layer = &h.state().state.doc().unwrap().doc.layers()[0];
    assert_eq!(layer.kind, JobKind::Remove);
    assert_eq!(layer.picked_candidate().recipe["model"], "klein");
    assert!(object_after(&h).iter().any(|&p| p != [65535, 0, 0]), "the selection was not repaired");
}

#[test]
fn a_result_layer_shows_in_one_layers_card() {
    let mut h = harness();
    let doc = &mut h.state_mut().state.doc_mut().unwrap().doc;
    let job = doc.start_job(JobKind::Remove).unwrap();
    let r = job.rect();
    let patch = Image::from_u8(r.width(), r.height(), ChannelLayout::Rgba, vec![200; r.width() as usize * r.height() as usize * 4]).unwrap();
    doc.attach_result(job, patch, serde_json::json!({})).unwrap();
    h.run_steps(2);
    assert_eq!(h.query_all_by_label("1 edit").count(), 1);
}

#[test]
fn a_result_layer_card_fits_the_inspector() {
    let mut h = harness();
    let doc = &mut h.state_mut().state.doc_mut().unwrap().doc;
    let job = doc.start_job(JobKind::Remove).unwrap();
    let r = job.rect();
    let patch = Image::from_u8(r.width(), r.height(), ChannelLayout::Rgba, vec![200; r.width() as usize * r.height() as usize * 4]).unwrap();
    doc.attach_result(job, patch, serde_json::json!({})).unwrap();
    h.run_steps(3);
    let bounds = |label: &str| h.get_by_label(label).accesskit_node().bounding_box().unwrap();
    // The rightmost compare pill, "Original", is the toggle of that name.
    let original = h.get_all_by_label("Original").find(|n| n.accesskit_node().toggled().is_some()).unwrap();
    let (compare, heading) = (original.accesskit_node().bounding_box().unwrap().x1, bounds("Layers").x0);
    assert!(compare <= heading, "the canvas's compare row ({compare}) runs into the inspector ({heading})");
}
