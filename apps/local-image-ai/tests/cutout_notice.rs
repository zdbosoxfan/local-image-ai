//! Alone in its program: the ComfyUI address is process-wide, and a test that expects no ComfyUI
//! fails while this one holds its server.

use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use li_ai::mock::MockComfy;
use local_image_ai::App;
use local_image_ai::jobs::JobKind;
use local_image_ai::jobs::cutout::{Output, Tier};
use photocraft_codecs::{ChannelLayout, Image};

fn until(h: &mut Harness<'_, App>, what: &str, done: impl Fn(&Harness<'_, App>) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(h) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
        h.step();
    }
}

fn cut(h: &mut Harness<'_, App>) {
    h.state_mut().state.last = None;
    h.run_steps(2);
    h.get_by_label("Cut out").click();
    until(h, "the cutout", |h| h.state().state.last.is_some());
}

#[test]
fn a_cutout_that_stays_see_through_is_kept_with_a_notice() {
    let comfy = MockComfy::start().unwrap();
    li_ai::set_service_override(Some(comfy.host().to_owned()));
    let samples = (0..200 * 160).flat_map(|i| if (60..140).contains(&(i % 200)) && (40..120).contains(&(i / 200)) { [230, 200, 10] } else { [20; 3] });
    let photo = Image::from_u8(200, 160, ChannelLayout::Rgb, samples.collect()).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
    h.state_mut().state.add_doc("chair.tif".into(), None, photo.clone()).unwrap();
    h.state_mut().state.job = JobKind::Cutout;
    h.state_mut().jobs.cutout.refine = false;
    until(&mut h, "Qwen Image 2.1", |h| h.state().jobs.cutout.tier == Tier::Qwen);
    h.state_mut().jobs.cutout.output = Output::Colour;
    let pixels = image::RgbaImage::from_raw(200, 160, photo.to_rgba8()).unwrap();
    // The photo with 120 columns kept, the first `soft` of them half-transparent.
    let result = |soft: u32| {
        let mut png = std::io::Cursor::new(Vec::new());
        let picture = image::RgbaImage::from_fn(200, 160, |x, y| {
            let [r, g, b, _] = pixels.get_pixel(x, y).0;
            let alpha = match x {
                x if x < soft => 128,
                0..120 => 255,
                _ => 0,
            };
            image::Rgba([r, g, b, alpha])
        });
        picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
        png.into_inner()
    };
    comfy.queue_outputs([result(100), result(60), result(80)]);
    comfy.delay_ms.store(300, std::sync::atomic::Ordering::SeqCst);
    h.step();
    h.get_by_label("Cut out").click();
    until(&mut h, "the second run", |h| h.query_by_label_contains("trying again").is_some());
    until(&mut h, "the cutout", |h| h.state().state.last.is_some());
    assert!(h.state().state.last.as_ref().unwrap().error.is_none());
    let recipe = h.state().state.doc().unwrap().doc.layers()[0].candidates[0].recipe.clone();
    let seeds: Vec<_> = comfy
        .prompts()
        .iter()
        .map(|graph| graph.as_object().unwrap().values().find(|n| n["class_type"] == "KSampler").unwrap()["inputs"]["seed"].clone())
        .collect();
    assert_eq!((seeds.len(), &recipe["seed"]), (3, &seeds[1]), "the result with the fewest half-transparent pixels, and its seed");

    let notice = "This cutout may be incomplete.";
    until(&mut h, "the notice", |h| h.query_by_label(notice).is_some());
    // The card's first frame only sizes it; click where it settles.
    h.step();
    h.get_by_label("Dismiss").click();
    until(&mut h, "the dismissal", |h| h.query_by_label(notice).is_none());

    comfy.queue_outputs([result(100), result(60), result(80)]);
    cut(&mut h);
    until(&mut h, "the notice again", |h| h.query_by_label(notice).is_some());
    h.state_mut().state.docs.clear();
    h.state_mut().state.add_doc("chair.tif".into(), None, photo).unwrap();
    cut(&mut h);
    h.run_steps(2);
    assert!(h.query_by_label(notice).is_none(), "a clean cutout has nothing to say");
}
