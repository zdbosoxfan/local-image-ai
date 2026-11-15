use li_ai_doc::{Document, Error, JobKind, Mask};
use photocraft_codecs::{ChannelLayout, Image, Metadata, SampleType};
use serde_json::json;

const CAP: usize = 64 << 20;

/// Deterministic noise so every pixel differs from its neighbours.
fn noise(seed: u32, len: usize) -> impl Iterator<Item = u32> {
    let mut state = seed;
    (0..len).map(move |_| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        state >> 8
    })
}

fn base(width: u32, height: u32, layout: ChannelLayout, sample: SampleType) -> Image {
    let samples = width as usize * height as usize * layout.channels();
    let image = match sample {
        SampleType::U8 => Image::from_u8(width, height, layout, noise(7, samples).map(|v| v as u8).collect()),
        _ => Image::from_u16(width, height, layout, &noise(7, samples).map(|v| v as u16).collect::<Vec<_>>()),
    };
    let meta = Metadata { exif: Some(b"MM\0*synthetic".to_vec()), xmp: Some("<x:xmpmeta/>".into()), ..Metadata::default() };
    image.expect("valid size").with_icc(Some(vec![1, 2, 3, 4])).with_meta(meta)
}

fn patch(width: u32, height: u32, seed: u32) -> Image {
    let len = width as usize * height as usize * 4;
    Image::from_u8(width, height, ChannelLayout::Rgba, noise(seed, len).map(|v| v as u8).collect()).expect("valid size")
}

/// A disc with a soft edge, like a feathered brush dab.
fn dab(size: usize) -> Mask {
    let r = size as f32 / 2.0;
    Mask::from_fn(size, size, |x, y| {
        let d = ((x as f32 + 0.5 - r).powi(2) + (y as f32 + 0.5 - r).powi(2)).sqrt();
        (((r - d) / 3.0).clamp(0.0, 1.0) * 255.0).round() as u8
    })
}

fn rect(x: usize, y: usize, w: usize, h: usize) -> (usize, usize, Mask) {
    (x, y, Mask::filled(w, h, 255))
}

fn paint(doc: &mut Document, (x, y, mask): (usize, usize, Mask)) {
    doc.paint_mask(x as u32, y as u32, mask).expect("mask inside the image");
}

#[test]
fn flatten_keeps_every_pixel_outside_the_result_masks_byte_identical() {
    for (layout, sample) in [(ChannelLayout::Rgb, SampleType::U16), (ChannelLayout::Rgba, SampleType::U8)] {
        let original = base(64, 48, layout, sample);
        let mut doc = Document::open(original.clone(), CAP).expect("supported base");

        paint(&mut doc, (5, 4, dab(20)));
        let job = doc.start_job(JobKind::Remove).expect("mask painted");
        let r = job.rect();
        let removed = doc.attach_result(job, patch(r.width(), r.height(), 1), json!({"model": "lama"})).expect("patch fits");
        let retry = doc.retry_job(removed).expect("layer exists");
        doc.attach_result(retry, patch(r.width(), r.height(), 2), json!({"seed": 2})).expect("patch fits");

        doc.clear_mask();
        paint(&mut doc, (30, 20, dab(16)));
        let job = doc.start_job(JobKind::Edit).expect("mask painted");
        let r = job.rect();
        let faded = doc.attach_result(job, patch(r.width(), r.height(), 3), json!({})).expect("patch fits");
        doc.set_opacity(faded, 0.4).expect("layer exists");

        doc.clear_mask();
        paint(&mut doc, rect(40, 2, 10, 10));
        let job = doc.start_job(JobKind::QuickHeal).expect("mask painted");
        let r = job.rect();
        let hidden = doc.attach_result(job, patch(r.width(), r.height(), 4), json!({})).expect("patch fits");
        doc.set_visible(hidden, false).expect("layer exists");

        let out = doc.flatten();
        assert_eq!((out.dimensions(), out.layout(), out.sample_type()), (original.dimensions(), layout, sample));
        assert_eq!(out.icc, original.icc);
        assert_eq!(out.meta, original.meta);

        let covered = |x: i32, y: i32| {
            doc.layers().iter().filter(|l| l.visible && l.opacity > 0.0).any(|l| {
                let r = l.rect;
                (r.x0..r.x1).contains(&x) && (r.y0..r.y1).contains(&y) && l.mask.get((x - r.x0) as usize, (y - r.y0) as usize) != 0
            })
        };
        let pixel_bytes = layout.channels() * sample.bytes();
        let mut changed = 0;
        for y in 0..48 {
            for x in 0..64 {
                let at = (y * 64 + x) as usize * pixel_bytes..(y * 64 + x + 1) as usize * pixel_bytes;
                if covered(x, y) {
                    changed += usize::from(out.data()[at.clone()] != original.data()[at]);
                } else {
                    assert_eq!(out.data()[at.clone()], original.data()[at], "{layout:?} {sample:?} pixel ({x}, {y}) outside every mask changed");
                }
            }
        }
        assert!(changed > 100, "the visible layers changed only {changed} pixels");
        assert_eq!(doc.base(), &original, "flatten mutated the base");
    }
}

#[test]
fn a_fully_covered_pixel_takes_an_8_bit_patch_exactly_in_a_16_bit_base() {
    let mut doc = Document::open(base(8, 8, ChannelLayout::Rgb, SampleType::U16), CAP).expect("supported base");
    paint(&mut doc, rect(2, 2, 3, 3));
    let job = doc.start_job(JobKind::Remove).expect("mask painted");
    let mut solid = patch(3, 3, 9);
    for px in solid.data_mut().as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
    let expected: Vec<u16> = solid.data().as_chunks::<4>().0.iter().flat_map(|p| p[..3].iter().map(|&v| u16::from(v) * 257)).collect();
    doc.attach_result(job, solid, json!({})).expect("patch fits");

    let out = doc.flatten().to_u16_samples().expect("16-bit output");
    let got: Vec<u16> = (2..5).flat_map(|y| (2..5).flat_map(move |x| (0..3).map(move |c| (y * 8 + x) * 3 + c))).map(|i| out[i]).collect();
    assert_eq!(got, expected);
}

#[test]
fn mask_strokes_made_while_a_job_runs_stay_undoable_and_the_late_result_lands_last() {
    let mut doc = Document::open(base(32, 32, ChannelLayout::Rgb, SampleType::U8), CAP).expect("supported base");
    paint(&mut doc, rect(2, 2, 6, 6));
    let job = doc.start_job(JobKind::Remove).expect("mask painted");
    paint(&mut doc, rect(20, 20, 4, 4));
    let mask_after_second_stroke = doc.working_mask().clone();

    let id = doc.attach_result(job, patch(6, 6, 1), json!({})).expect("patch fits");
    let layer = &doc.layers()[0];
    assert_eq!((layer.id, layer.rect.x0, layer.rect.y0, layer.rect.width()), (id, 2, 2, 6), "the result uses the mask frozen at job start");
    assert_eq!(doc.working_mask(), &mask_after_second_stroke);

    assert!(doc.undo());
    assert!(doc.layers().is_empty(), "the first undo removes the late result");
    assert_eq!(doc.working_mask(), &mask_after_second_stroke);
    assert!(doc.undo());
    assert_eq!(doc.working_mask().get(21, 21), 0, "the second undo reverts the stroke made while the job ran");
    assert_eq!(doc.working_mask().get(3, 3), 255);
    assert!(doc.undo());
    assert!(doc.working_mask().data.iter().all(|&v| v == 0));
    assert!(!doc.undo());
}

#[test]
fn a_jobs_selection_clears_only_while_it_is_unchanged() {
    let mut doc = Document::open(base(32, 32, ChannelLayout::Rgb, SampleType::U8), CAP).expect("supported base");
    paint(&mut doc, rect(2, 2, 6, 6));
    let job = doc.start_job(JobKind::Remove).expect("mask painted");
    paint(&mut doc, rect(20, 20, 4, 4));
    doc.clear_job_selection(&job);
    assert_eq!(doc.working_mask().get(21, 21), 255, "a selection changed while the job ran is kept");

    assert!(doc.undo());
    doc.clear_job_selection(&job);
    assert!(doc.working_mask().data.iter().all(|&v| v == 0), "the job's own selection is cleared");
    assert!(doc.undo());
    assert_eq!(doc.working_mask().get(3, 3), 255, "undo brings it back");
}

#[test]
fn fresh_jobs_arriving_after_other_edits_become_candidates_on_their_own_selections_layer() {
    let mut doc = Document::open(base(32, 32, ChannelLayout::Rgb, SampleType::U8), CAP).expect("supported base");
    paint(&mut doc, rect(2, 2, 6, 6));
    let first = doc.start_job(JobKind::Remove).expect("mask painted");
    let second = doc.start_job(JobKind::Remove).expect("mask painted");
    doc.clear_mask();
    paint(&mut doc, rect(20, 20, 4, 4));
    let other = doc.start_job(JobKind::Edit).expect("mask painted");
    let other = doc.attach_result(other, patch(4, 4, 9), json!({})).expect("patch fits");

    let own = doc.attach_result(first, patch(6, 6, 1), json!({"seed": 1})).expect("patch fits");
    assert_eq!(doc.attach_result(second, patch(6, 6, 2), json!({"seed": 2})), Ok(own), "the second result joins the same selection's layer");
    let ids: Vec<_> = doc.layers().iter().map(|l| l.id).collect();
    assert_eq!(ids, [own, other], "a late result is never a new top layer");
    let layer = &doc.layers()[0];
    assert_eq!((layer.rect.x0, layer.rect.y0, layer.candidates.len(), layer.picked), (2, 2, 2, 1));

    let state = |doc: &Document| doc.layers().iter().map(|l| l.candidates.len()).collect::<Vec<_>>();
    for want in [vec![1, 1], vec![1], vec![]] {
        assert!(doc.undo());
        assert_eq!(state(&doc), want, "undo takes the late steps back in arrival order");
    }
    assert!(doc.undo());
    assert!(doc.working_mask().data.iter().all(|&v| v == 0), "then the stroke made while the jobs ran");
    assert!(doc.undo());
    assert_eq!(doc.working_mask().get(3, 3), 255, "then the clear");
    assert!(doc.undo());
    assert!(!doc.undo());
}

#[test]
fn try_again_adds_a_candidate_on_the_same_mask_and_undo_takes_it_back() {
    let mut doc = Document::open(base(16, 16, ChannelLayout::Rgb, SampleType::U8), CAP).expect("supported base");
    paint(&mut doc, (1, 1, dab(10)));
    let job = doc.start_job(JobKind::Remove).expect("mask painted");
    let r = job.rect();
    let id = doc.attach_result(job, patch(r.width(), r.height(), 1), json!({"seed": 1})).expect("patch fits");
    let retry = doc.retry_job(id).expect("layer exists");
    doc.clear_mask();
    doc.attach_result(retry, patch(r.width(), r.height(), 2), json!({"seed": 2})).expect("patch fits");

    assert_eq!(doc.layers().len(), 1, "try again must not stack another layer");
    let layer = &doc.layers()[0];
    assert_eq!((layer.candidates.len(), layer.picked), (2, 1));
    assert_eq!(layer.picked_candidate().recipe, json!({"seed": 2}));

    assert!(doc.undo());
    assert_eq!(doc.layers()[0].candidates.len(), 1);
    assert!(doc.redo());
    assert_eq!(doc.layers()[0].candidates.len(), 2);
}

#[test]
fn try_again_repairs_the_image_under_its_layer_not_its_own_result() {
    let original = base(16, 16, ChannelLayout::Rgb, SampleType::U8);
    let mut doc = Document::open(original.clone(), CAP).expect("supported base");
    paint(&mut doc, rect(2, 2, 4, 4));
    let job = doc.start_job(JobKind::Remove).expect("mask painted");
    let below = doc.attach_result(job, patch(4, 4, 1), json!({})).expect("patch fits");
    doc.clear_mask();
    paint(&mut doc, rect(8, 8, 4, 4));
    let job = doc.start_job(JobKind::Remove).expect("mask painted");
    let above = doc.attach_result(job, patch(4, 4, 2), json!({})).expect("patch fits");

    assert_eq!(doc.flatten_below(below).expect("layer exists"), original);
    let under_above = doc.flatten_below(above).expect("layer exists");
    assert_ne!(under_above, original, "the layer under it shows");
    assert_ne!(under_above, doc.flatten(), "its own result does not");
    doc.discard_layer(above).expect("layer exists");
    assert_eq!(doc.flatten_below(above), Err(Error::NoLayer));
}

#[test]
fn a_job_sees_every_visible_layer_except_the_one_its_result_joins() {
    let original = base(16, 8, ChannelLayout::Rgb, SampleType::U8);
    let mut doc = Document::open(original.clone(), CAP).expect("supported base");
    let add = |doc: &mut Document, at: (usize, usize, Mask), seed: u32| {
        doc.clear_mask();
        paint(doc, at);
        let job = doc.start_job(JobKind::Edit).expect("mask painted");
        let r = job.rect();
        doc.attach_result(job, patch(r.width(), r.height(), seed), json!({})).expect("patch fits")
    };
    add(&mut doc, rect(0, 0, 8, 8), 1);
    let top = add(&mut doc, rect(8, 0, 8, 8), 2);
    let full = doc.flatten();

    // Both a retry and a fresh job on the same selection join the right-hand layer.
    let fresh = doc.start_job(JobKind::Edit).expect("mask painted");
    for job in [doc.retry_job(top).expect("layer exists"), fresh] {
        let flat = doc.flatten_for(&job);
        for (x, y) in [(3, 4), (12, 4)] {
            let expected = if x < 8 { &full } else { &original };
            assert_eq!(flat.get(x, y, 0), expected.get(x, y, 0), "pixel {x},{y}");
        }
    }
}

#[test]
fn a_retry_finishing_after_its_layer_was_discarded_becomes_a_new_layer() {
    let mut doc = Document::open(base(16, 16, ChannelLayout::Rgb, SampleType::U8), CAP).expect("supported base");
    paint(&mut doc, rect(4, 4, 5, 5));
    let job = doc.start_job(JobKind::Generate).expect("mask painted");
    let id = doc.attach_result(job, patch(5, 5, 1), json!({})).expect("patch fits");
    let retry = doc.retry_job(id).expect("layer exists");
    doc.discard_layer(id).expect("layer exists");

    let new = doc.attach_result(retry, patch(5, 5, 2), json!({})).expect("patch fits");
    assert_ne!(new, id);
    assert_eq!(doc.layers().len(), 1);
    assert_eq!((doc.layers()[0].kind, doc.layers()[0].rect.x0), (JobKind::Generate, 4));
}

#[test]
fn pick_hide_and_discard_are_one_undo_step_each() {
    let mut doc = Document::open(base(16, 16, ChannelLayout::Rgb, SampleType::U8), CAP).expect("supported base");
    paint(&mut doc, rect(0, 0, 4, 4));
    let job = doc.start_job(JobKind::Remove).expect("mask painted");
    let id = doc.attach_result(job, patch(4, 4, 1), json!({})).expect("patch fits");
    for seed in 2..4 {
        let retry = doc.retry_job(id).expect("layer exists");
        doc.attach_result(retry, patch(4, 4, seed), json!({})).expect("patch fits");
    }
    let state = |doc: &Document| doc.layers().first().map(|l| (l.candidates.len(), l.picked, l.visible));
    assert_eq!(state(&doc), Some((3, 2, true)));

    doc.pick_candidate(id, 0).expect("candidate exists");
    doc.set_visible(id, false).expect("layer exists");
    doc.discard_candidate(id, 0).expect("candidate exists");
    assert_eq!(state(&doc), Some((2, 0, false)));
    doc.discard_candidate(id, 1).expect("candidate exists");
    doc.discard_candidate(id, 0).expect("candidate exists");
    assert_eq!(state(&doc), None, "discarding the last candidate discards the layer");

    let expected = [Some((1, 0, false)), Some((2, 0, false)), Some((3, 0, false)), Some((3, 0, true)), Some((3, 2, true))];
    for want in expected {
        assert!(doc.undo());
        assert_eq!(state(&doc), want);
    }
}

#[test]
fn history_over_its_byte_cap_drops_the_oldest_steps_and_says_so() {
    let mut doc = Document::open(base(64, 64, ChannelLayout::Rgb, SampleType::U8), 1000).expect("supported base");
    for i in 0..10 {
        paint(&mut doc, (i, 0, Mask::filled(16, 16, 200)));
    }
    assert!(doc.history_trimmed());
    let mut steps = 0;
    while doc.undo() {
        steps += 1;
    }
    assert_eq!(steps, 3, "1000 bytes hold three 256-byte stroke steps");
    assert_eq!(doc.working_mask().get(6, 0), 200, "the trimmed strokes stay applied");
}

#[test]
fn history_under_its_cap_keeps_every_step() {
    let mut doc = Document::open(base(32, 32, ChannelLayout::Rgb, SampleType::U8), CAP).expect("supported base");
    for i in 0..10 {
        paint(&mut doc, (i, 0, Mask::filled(8, 8, 9)));
    }
    assert!(!doc.history_trimmed());
    assert!((0..10).all(|_| doc.undo()));
    assert!(!doc.can_undo());
}

#[test]
fn open_refuses_float_and_grey_bases() {
    for (layout, sample) in [(ChannelLayout::Rgb, SampleType::F32), (ChannelLayout::Gray, SampleType::U16)] {
        let image = Image::new(4, 4, layout, sample).expect("valid size");
        assert_eq!(Document::open(image, CAP).err(), Some(Error::UnsupportedBase { layout, sample }));
    }
}

#[test]
fn a_patch_that_does_not_fit_the_job_is_refused_without_a_history_step() {
    let mut doc = Document::open(base(16, 16, ChannelLayout::Rgb, SampleType::U8), CAP).expect("supported base");
    paint(&mut doc, rect(2, 2, 4, 4));
    let job = doc.start_job(JobKind::Remove).expect("mask painted");
    assert_eq!(doc.attach_result(job.clone(), patch(5, 4, 1), json!({})), Err(Error::PatchMismatch { width: 4, height: 4 }));
    let rgb = Image::from_u8(4, 4, ChannelLayout::Rgb, vec![0; 48]).expect("valid size");
    assert_eq!(doc.attach_result(job, rgb, json!({})), Err(Error::PatchMismatch { width: 4, height: 4 }));
    assert!(doc.layers().is_empty());
    assert!(doc.undo(), "the stroke is the only step");
    assert!(!doc.can_undo());
}

#[test]
fn starting_a_job_needs_a_painted_mask_inside_the_image() {
    let mut doc = Document::open(base(16, 16, ChannelLayout::Rgb, SampleType::U8), CAP).expect("supported base");
    assert!(matches!(doc.start_job(JobKind::Remove), Err(Error::EmptyMask)));
    assert_eq!(doc.paint_mask(10, 10, Mask::filled(8, 8, 255)), Err(Error::OutOfBounds));
    assert!(!doc.can_undo());
}

#[test]
fn a_whole_image_job_changes_only_where_its_patch_is_opaque() {
    let original = base(16, 8, ChannelLayout::Rgb, SampleType::U16);
    let mut doc = Document::open(original.clone(), CAP).expect("supported base");
    let job = doc.start_whole_job(JobKind::Cutout);
    assert_eq!((job.rect().width(), job.rect().height()), (16, 8));
    assert!(!doc.can_undo(), "starting the job leaves the working mask and history alone");

    // The left half keeps the base; the right half becomes white.
    let pixels: Vec<u8> = (0..16 * 8).flat_map(|i| if i % 16 < 8 { [0, 0, 0, 0] } else { [255; 4] }).collect();
    doc.attach_result(job, Image::from_u8(16, 8, ChannelLayout::Rgba, pixels).expect("valid size"), json!({})).expect("patch fits");
    let flat = doc.flatten();
    for y in 0..8 {
        for x in 0..16 {
            for c in 0..3 {
                let expected = if x < 8 { original.get(x, y, c) } else { 1.0 };
                assert_eq!(flat.get(x, y, c), expected, "pixel {x},{y} channel {c}");
            }
        }
    }
}
