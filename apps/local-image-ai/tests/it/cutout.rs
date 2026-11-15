//! Cutout from a known matte to what the user gets: a layer over the photo or a new image.

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use li_ai::JobControl;
use li_ai_doc::{Document, JobKind};
use local_image_ai::App;
use local_image_ai::jobs::cutout::{Cutout, Output, cut_out};
use photocraft_codecs::{ChannelLayout, Image, Metadata, SampleType};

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
