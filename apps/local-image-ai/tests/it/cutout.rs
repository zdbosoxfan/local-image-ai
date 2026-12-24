//! Cutout from a known matte to what the user gets: a layer over the photo or a new image.

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use li_ai::JobControl;
use li_ai::mock::MockComfy;
use li_ai_doc::{Document, JobKind};
use local_image_ai::App;
use local_image_ai::jobs::cutout::{Cutout, Output, Tier, cut_out};
use local_image_ai::status::Engine;
use photocraft_codecs::{ChannelLayout, Image, Metadata, SampleType};

use crate::status::{Service, free_address, info_without, until};

const W: u32 = 24;
const H: u32 = 8;
/// The subject fills the columns left of `EDGE`, column `EDGE` is half covered, the rest is
/// background.
const EDGE: u32 = 10;

fn matte() -> Vec<u8> {
    (0..W * H)
        .map(|i| match (i % W).cmp(&EDGE) {
            std::cmp::Ordering::Less => 255,
            std::cmp::Ordering::Equal => 128,
            std::cmp::Ordering::Greater => 0,
        })
        .collect()
}

/// A 16-bit photo: red subject, green background, and the edge column a mix of both.
fn photo() -> Image {
    let samples: Vec<u16> = (0..W * H)
        .flat_map(|i| {
            let x = i % W;
            // Varying low bits so a byte-for-byte check means something.
            let grain = (i * 37 % 251) as u16;
            match x.cmp(&EDGE) {
                std::cmp::Ordering::Less => [60_000 + grain, 2_000 + grain, 1_000],
                std::cmp::Ordering::Equal => [30_000, 30_000, 1_000],
                std::cmp::Ordering::Greater => [1_000, 60_000 + grain, 1_000],
            }
        })
        .collect();
    let meta = Metadata { exif: Some(b"MM\0*synthetic".to_vec()), ..Metadata::default() };
    Image::from_u16(W, H, ChannelLayout::Rgb, &samples).unwrap().with_icc(Some(vec![1, 2, 3])).with_meta(meta)
}

fn settings(output: Output, decontaminate: bool) -> Cutout {
    Cutout { refine: false, decontaminate, output, colour: [0.0, 0.0, 1.0], ..Cutout::default() }
}

fn pixel(image: &Image, x: u32, y: u32) -> Vec<f32> {
    (0..image.layout().channels()).map(|c| image.get(x, y, c)).collect()
}

#[test]
fn a_colour_background_layer_keeps_the_subject_byte_for_byte_and_replaces_the_rest() {
    let base = photo();
    let mut doc = Document::open(base.clone(), 1 << 26).unwrap();
    let job = doc.start_whole_job(JobKind::Cutout);
    let patch = cut_out(&base, matte(), &settings(Output::Colour, false), &JobControl::new()).unwrap();
    doc.attach_result(job, patch, serde_json::Value::Null).unwrap();
    let flat = doc.flatten();

    let row_bytes = W as usize * 3 * 2;
    for y in 0..H as usize {
        let subject = y * row_bytes..y * row_bytes + EDGE as usize * 3 * 2;
        assert_eq!(flat.data()[subject.clone()], base.data()[subject], "row {y} of the subject changed");
        for x in EDGE + 1..W {
            assert_eq!(pixel(&flat, x, y as u32), [0.0, 0.0, 1.0], "background at {x},{y}");
        }
        // Half the old edge colour over half the new background.
        let edge = pixel(&flat, EDGE, y as u32);
        let a = 128.0 / 255.0;
        let expected = [30_000.0 / 65_535.0 * a, 30_000.0 / 65_535.0 * a, 1_000.0 / 65_535.0 * a + (1.0 - a)];
        for (got, want) in edge.iter().zip(expected) {
            assert!((got - want).abs() < 1e-3, "edge {edge:?}, expected {expected:?}");
        }
    }
    assert_eq!(flat.icc, base.icc);
    assert_eq!(flat.meta, base.meta);
}

#[test]
fn a_transparent_cutout_is_a_new_image_at_the_photos_depth_with_the_matte_as_alpha() {
    let base = photo();
    let cut = cut_out(&base, matte(), &settings(Output::Transparent, false), &JobControl::new()).unwrap();
    assert_eq!((cut.layout(), cut.sample_type(), cut.dimensions()), (ChannelLayout::Rgba, SampleType::U16, (W, H)));
    assert_eq!((&cut.icc, &cut.meta), (&base.icc, &base.meta));
    for (x, y) in [(0, 0), (EDGE - 1, 5)] {
        let mut subject = pixel(&base, x, y);
        subject.push(1.0);
        assert_eq!(pixel(&cut, x, y), subject);
    }
    assert!((pixel(&cut, EDGE, 3)[3] - 128.0 / 255.0).abs() < 1e-4);
    assert_eq!(pixel(&cut, W - 1, 7), [0.0; 4], "uncovered pixels are fully transparent black");
}

#[test]
fn a_mask_is_a_new_grey_image_of_the_coverage_without_the_photos_profile_or_metadata() {
    let cut = cut_out(&photo(), matte(), &settings(Output::Mask, false), &JobControl::new()).unwrap();
    assert_eq!((cut.layout(), cut.sample_type(), cut.dimensions()), (ChannelLayout::Rgb, SampleType::U16, (W, H)));
    assert_eq!((&cut.icc, &cut.meta), (&None, &Metadata::default()));
    assert_eq!(pixel(&cut, 0, 2), [1.0; 3]);
    assert_eq!(pixel(&cut, W - 1, 2), [0.0; 3]);
    for v in pixel(&cut, EDGE, 2) {
        assert!((v - 128.0 / 255.0).abs() < 1e-4, "edge coverage {v}");
    }
}

#[test]
fn a_blur_background_spreads_the_photo_behind_the_subject_and_zero_blur_keeps_it() {
    let base = photo();
    // Just outside the edge, where a blur pulls in the red subject.
    let red_behind = |blur| {
        let settings = Cutout { blur, ..settings(Output::Blur, false) };
        let patch = cut_out(&base, matte(), &settings, &JobControl::new()).unwrap();
        assert_eq!(pixel(&patch, 0, 4), [0.0; 4], "the solid subject shows the photo through the patch");
        pixel(&patch, EDGE + 1, 4)[0]
    };
    let photo_red = pixel(&base, EDGE + 1, 4)[0];
    assert!((red_behind(0.0) - photo_red).abs() < 1e-4);
    assert!(red_behind(2.0) > photo_red + 0.1, "blurred red {}, photo {photo_red}", red_behind(2.0));
}

#[test]
fn colour_decontaminate_takes_the_old_background_out_of_the_edge() {
    let base = photo();
    let green_at_edge = |decontaminate| {
        let cut = cut_out(&base, matte(), &settings(Output::Transparent, decontaminate), &JobControl::new()).unwrap();
        pixel(&cut, EDGE, 4)[1]
    };
    let (spilled, clean) = (green_at_edge(false), green_at_edge(true));
    assert!(spilled > 0.4, "the photo's edge is half green ({spilled})");
    assert!(clean < 0.15, "a decontaminated edge takes the red subject's colour, green {clean}");
}

#[test]
fn refine_settles_an_undecided_edge_pixel_from_the_photo() {
    let base = photo();
    // The model is unsure about the subject's last column, which the photo shows is all red.
    let unsure: Vec<u8> = matte().iter().enumerate().map(|(i, &v)| if i as u32 % W == EDGE - 1 { 128 } else { v }).collect();
    let alpha_there = |refine| {
        let settings = Cutout { refine, ..settings(Output::Transparent, false) };
        let cut = cut_out(&base, unsure.clone(), &settings, &JobControl::new()).unwrap();
        pixel(&cut, EDGE - 1, 4)[3]
    };
    let (raw, refined) = (alpha_there(false), alpha_there(true));
    assert!((raw - 128.0 / 255.0).abs() < 1e-4);
    assert!(refined > 0.9, "refined coverage {refined}");
}

#[test]
fn the_cut_out_button_waits_for_an_image() {
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
    h.run();
    h.get_by_label("Cutout").click();
    h.run();
    h.get_by_label("Cut out").click();
    h.run();
    assert!(h.state().state.last.is_none(), "nothing was started or refused");
}

/// The window on the Cutout workspace with a photo open: a bright square on a dark ground, in 16
/// bits.
fn window() -> (Harness<'static, App>, Image) {
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
    let samples: Vec<u16> = (0..200 * 160)
        .flat_map(|i| {
            let (x, y, grain) = (i % 200, i / 200, (i * 37 % 251) as u16);
            if (60..140).contains(&x) && (40..120).contains(&y) { [60_000 + grain, 50_000 + grain, grain] } else { [5_000 + grain; 3] }
        })
        .collect();
    let photo = Image::from_u16(200, 160, ChannelLayout::Rgb, &samples).unwrap();
    open(&mut h, &photo);
    h.state_mut().state.job = local_image_ai::jobs::JobKind::Cutout;
    h.state_mut().jobs.cutout.refine = false;
    h.run_steps(2);
    (h, photo)
}

fn open(h: &mut Harness<'_, App>, photo: &Image) {
    let state = &mut h.state_mut().state;
    state.docs.clear();
    state.add_doc("chair.tif".into(), None, photo.clone()).unwrap();
}

fn tier(h: &Harness<'_, App>) -> Tier {
    h.state().jobs.cutout.tier
}

fn cut(h: &mut Harness<'_, App>) {
    h.state_mut().state.last = None;
    h.run_steps(2);
    h.get_by_label("Cut out").click();
    until(h, "the cutout", |h| h.state().state.last.is_some());
}

fn error(h: &Harness<'_, App>) -> Option<String> {
    h.state().state.last.as_ref().unwrap().error.as_ref().map(|e| format!("{e:#}"))
}

#[test]
fn cutout_uses_qwen_image_21_while_comfyui_can_run_it_and_fast_otherwise() {
    let comfy = MockComfy::start().unwrap();
    comfy.set_object_info(info_without(&["qwen_image_2.1"]));
    let service = Service::point_at(comfy.host());
    let (mut h, _) = window();
    until(&mut h, "the file list", |h| h.state().state.status.qwen().is_err_and(|e| e.contains("qwen_image_2.1")));
    h.step();
    assert_eq!(tier(&h), Tier::Fast, "the model is not installed");

    // Picked all the same: it stays picked, says what is missing and does not run.
    h.get_by_label("Qwen Image 2.1").click();
    h.run_steps(3);
    assert_eq!(tier(&h), Tier::Qwen);
    assert!(h.query_by_label_contains("qwen_image_2.1_int8_convrot.safetensors").is_some(), "the reason names the missing file");
    h.get_by_label("Cut out").click();
    h.run_steps(3);
    assert!(comfy.prompts().is_empty() && h.state().state.last.is_none());
    drop((h, service, comfy));

    let comfy = MockComfy::start().unwrap();
    comfy.set_object_info(info_without(&["qwen_image_2.1_int8", "qwen3vl_8b_bf16"]));
    let service = Service::point_at(comfy.host());
    let (mut h, _) = window();
    until(&mut h, "Qwen Image 2.1", |h| tier(h) == Tier::Qwen);
    h.get_by_label("Fast").click();
    h.run_steps(3);
    assert_eq!(tier(&h), Tier::Fast, "a pick is not overruled");
    drop((h, service, comfy));

    let _service = Service::point_at(&free_address());
    let (mut h, _) = window();
    until(&mut h, "ComfyUI off", |h| h.query_by_label("ComfyUI off").is_some());
    assert_eq!((h.state().state.status.engine(), tier(&h)), (Engine::Off, Tier::Fast));
}

#[test]
fn a_qwen_cutout_keeps_the_photos_own_pixels_in_every_output() {
    let comfy = MockComfy::start().unwrap();
    let _service = Service::point_at(comfy.host());
    let (mut h, photo) = window();
    until(&mut h, "Qwen Image 2.1", |h| tier(h) == Tier::Qwen);
    let (subject, ground) = ((100, 80), (5, 5));
    for output in [Output::Transparent, Output::Mask, Output::Colour, Output::Blur] {
        open(&mut h, &photo);
        h.state_mut().jobs.cutout.output = output;
        h.state_mut().jobs.cutout.colour = [0.0, 0.0, 1.0];
        cut(&mut h);
        assert_eq!(error(&h), None, "{output:?}");
        let doc = &h.state().state.doc().unwrap().doc;
        let result = doc.flatten();
        assert_eq!((result.dimensions(), result.sample_type()), ((200, 160), SampleType::U16));
        let at = |(x, y): (u32, u32)| pixel(&result, x, y);
        let original = |(x, y): (u32, u32)| pixel(&photo, x, y);
        match output {
            Output::Mask => assert_eq!((at(subject), at(ground)), (vec![1.0; 3], vec![0.0; 3])),
            _ => assert_eq!(at(subject)[..3], original(subject)[..], "{output:?} keeps the subject's 16-bit pixels"),
        }
        match output {
            Output::Transparent => assert_eq!((at(subject)[3], at(ground)[3]), (1.0, 0.0)),
            Output::Colour => assert_eq!(at(ground), [0.0, 0.0, 1.0]),
            Output::Blur | Output::Mask => {}
        }
        if matches!(output, Output::Colour | Output::Blur) {
            let recipe = &doc.layers().last().unwrap().candidates[0].recipe;
            assert_eq!((&recipe["model"], &recipe["variant"]), (&"qwen".into(), &"int8".into()));
            let prompt = comfy.prompts().pop().unwrap();
            let sampler = prompt.as_object().unwrap().values().find(|n| n["class_type"] == "KSampler").unwrap();
            assert_eq!(recipe["seed"], sampler["inputs"]["seed"], "the seed that ran");
        }
    }
    assert_eq!(comfy.prompts().len(), 4);
}

/// A photo over the model's 4 megapixels goes to it smaller, and the matte comes back at the
/// photo's size with its edges where the subject's are.
#[test]
fn a_qwen_cutout_of_a_very_wide_photo_keeps_its_size_and_edges() {
    let comfy = MockComfy::start().unwrap();
    let _service = Service::point_at(comfy.host());
    let (mut h, _) = window();
    until(&mut h, "Qwen Image 2.1", |h| tier(h) == Tier::Qwen);
    let (width, height) = (8000, 600);
    let (columns, rows) = (3000..5000, 150..450);
    let samples: Vec<u8> =
        (0..width * height).flat_map(|i| if columns.contains(&(i % width)) && rows.contains(&(i / width)) { [240, 200, 10] } else { [20; 3] }).collect();
    open(&mut h, &Image::from_u8(width, height, ChannelLayout::Rgb, samples).unwrap());
    cut(&mut h);
    assert_eq!(error(&h), None);
    let result = h.state().state.doc().unwrap().doc.flatten();
    assert_eq!(result.dimensions(), (width, height));
    let covered = |x: u32, y: u32| result.get(x, y, 3) > 0.5;
    let across: Vec<u32> = (0..width).filter(|&x| covered(x, 300)).collect();
    let down: Vec<u32> = (0..height).filter(|&y| covered(4000, y)).collect();
    // One pixel the model sees is about two of the photo's.
    for (found, subject) in [(across, columns), (down, rows)] {
        let (first, end) = (found[0], found[found.len() - 1] + 1);
        assert!(first.abs_diff(subject.start) <= 3 && end.abs_diff(subject.end) <= 3, "covered {first}..{end}, subject {subject:?}");
        assert_eq!(found.len() as u32, end - first, "one solid subject");
    }
}

#[test]
fn a_picture_without_transparency_is_an_error_that_leaves_the_photo_alone() {
    let comfy = MockComfy::start().unwrap();
    let _service = Service::point_at(comfy.host());
    let (mut h, photo) = window();
    until(&mut h, "Qwen Image 2.1", |h| tier(h) == Tier::Qwen);
    let mut opaque = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_raw(200, 160, photo.to_rgba8()).unwrap().write_to(&mut opaque, image::ImageFormat::Png).unwrap();
    comfy.queue_outputs(vec![opaque.into_inner(); 3]);
    cut(&mut h);
    assert!(error(&h).unwrap().contains("no transparency"), "{:?}", error(&h));
    assert_eq!(h.state().state.docs.len(), 1);
    assert!(h.state().state.doc().unwrap().doc.layers().is_empty());
    assert_eq!(tier(&h), Tier::Qwen, "no other model steps in");
}

#[test]
fn a_cutout_that_stays_see_through_is_kept_with_a_notice() {
    let comfy = MockComfy::start().unwrap();
    let _service = Service::point_at(comfy.host());
    let (mut h, photo) = window();
    until(&mut h, "Qwen Image 2.1", |h| tier(h) == Tier::Qwen);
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
    assert_eq!(error(&h), None);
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
    open(&mut h, &photo);
    cut(&mut h);
    h.run_steps(2);
    assert!(h.query_by_label(notice).is_none(), "a clean cutout has nothing to say");
}

#[test]
fn stop_ends_the_cutout_on_comfyui() {
    let comfy = MockComfy::start().unwrap();
    // Far longer than the test waits, so only a cancel can end the job.
    comfy.delay_ms.store(60_000, std::sync::atomic::Ordering::SeqCst);
    let _service = Service::point_at(comfy.host());
    let (mut h, _) = window();
    until(&mut h, "Qwen Image 2.1", |h| tier(h) == Tier::Qwen);
    h.step();
    h.get_by_label("Cut out").click();
    let on_comfyui = || li_ai::service().client.queue_state().unwrap()["queue_running"].as_array().unwrap().len();
    until(&mut h, "the job on ComfyUI", |_| on_comfyui() == 1);
    h.step();
    h.get_by_label("Stop").click();
    until(&mut h, "the stop", |h| h.state().state.running.is_none());
    assert_eq!(on_comfyui(), 0, "ComfyUI stopped the job too");
    assert_eq!(comfy.interrupts(), 0, "a global interrupt could stop another app's job");
    assert_eq!(h.state().state.docs.len(), 1);
}
