//! Opening, saving and crash recovery on synthetic files in a temporary folder.

use std::path::{Path, PathBuf};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use li_ai_doc::{JobKind, Mask};
use lightcraft_tiff::{ByteOrder, IfdBuilder, ImageData, TiffWriter, Value, tags};
use local_image_ai::App;
use local_image_ai::app::{AppState, Outcome, Running};
use local_image_ai::io::autosave::Autosave;
use local_image_ai::io::{self, SaveMode};
use local_image_ai::settings::Settings;
use photocraft_codecs::{ChannelLayout, EncodeOptions, Format, Image, Metadata, SampleType};

const IIM: &[u8] = b"\x1c\x02\x00\x00\x02\x00\x04\x1c\x02\x74\x00\x10Synthetic Studio";
const XMP: &str = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description \
                   rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:rights><rdf:Alt><rdf:li xml:lang=\"x-default\">Synthetic \
                   Studio</rdf:li></rdf:Alt></dc:rights></rdf:Description></rdf:RDF></x:xmpmeta>";
const DISCLOSED: &str = "compositeWithTrainedAlgorithmicMedia";

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("li-ai-io-{name}-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// An RGB ICC header: enough for the codecs, which carry the profile as bytes.
fn icc() -> Vec<u8> {
    let mut icc = vec![7; 132];
    icc[..4].copy_from_slice(&132u32.to_be_bytes());
    icc[16..20].copy_from_slice(b"RGB ");
    icc[36..40].copy_from_slice(b"acsp");
    icc
}

fn gradient(width: u32, height: u32) -> Vec<u16> {
    (0..width * height * 3).map(|i| (i * 211 % 65_536) as u16).collect()
}

/// A 16-bit RGB TIFF as Photoshop writes one: ICC, XMP, an EXIF directory with a copyright,
/// IPTC-NAA stored as LONGs, and `extra` tags.
fn camera_tiff(width: u32, height: u32, extra: &[(u16, Value)]) -> Vec<u8> {
    let pixels: Vec<u8> = gradient(width, height).iter().flat_map(|v| v.to_le_bytes()).collect();
    let iptc = IIM.chunks(4).map(|c| u32::from_le_bytes([c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0), *c.get(3).unwrap_or(&0)])).collect();
    let mut ifd = IfdBuilder::new()
        .with(tags::IMAGE_WIDTH, Value::Long(vec![width]))
        .with(tags::IMAGE_LENGTH, Value::Long(vec![height]))
        .with(tags::BITS_PER_SAMPLE, Value::Short(vec![16; 3]))
        .with(tags::COMPRESSION, Value::Short(vec![1]))
        .with(tags::PHOTOMETRIC, Value::Short(vec![2]))
        .with(tags::SAMPLES_PER_PIXEL, Value::Short(vec![3]))
        .with(tags::PLANAR_CONFIGURATION, Value::Short(vec![1]))
        .with(tags::ICC_PROFILE, Value::Undefined(icc()))
        .with(tags::XMP, Value::Byte(XMP.as_bytes().to_vec()))
        .with(tags::IPTC_NAA, Value::Long(iptc));
    for (tag, value) in extra {
        ifd.set(*tag, value.clone());
    }
    ifd.set_child(tags::EXIF_IFD, IfdBuilder::new().with(42032, Value::Ascii("Synthetic Studio".into())));
    ifd.set_image(ImageData::Strips { rows_per_strip: height, strips: vec![pixels] });
    TiffWriter::new(ByteOrder::Little, false).write(&[ifd]).unwrap()
}

/// Opens `path` and adds one Remove result over a feathered square at (x, y).
fn open_with_result(state: &mut AppState, path: &Path, (x, y): (u32, u32), kind: JobKind) {
    let image = io::open(path).unwrap();
    let sample = image.sample_type();
    state.add_doc(path.file_name().unwrap().to_string_lossy().into(), Some(path.to_owned()), image).unwrap();
    let doc = &mut state.doc_mut().unwrap().doc;
    let coverage = vec![0, 128, 255, 255, 128, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0];
    doc.paint_mask(x, y, Mask { width: 4, height: 4, data: coverage }).unwrap();
    let job = doc.start_job(kind).unwrap();
    let (w, h) = (job.rect().width(), job.rect().height());
    let patch = match sample {
        SampleType::U16 => Image::from_u16(w, h, ChannelLayout::Rgba, &vec![40_000; (w * h * 4) as usize]).unwrap(),
        _ => Image::from_u8(w, h, ChannelLayout::Rgba, vec![200; (w * h * 4) as usize]).unwrap(),
    };
    doc.attach_result(job, patch, serde_json::json!({ "seed": 7 })).unwrap();
}

fn decode(path: &Path) -> Image {
    photocraft_codecs::decode(&std::fs::read(path).unwrap()).unwrap()
}

#[test]
fn a_16_bit_tiff_copy_changes_only_masked_pixels_and_keeps_icc_exif_iptc_and_xmp() {
    let dir = temp_dir("tiff");
    let original = dir.join("patio.tif");
    let bytes = camera_tiff(32, 24, &[]);
    std::fs::write(&original, &bytes).unwrap();
    let mut state = AppState::new(Settings::default());
    open_with_result(&mut state, &original, (10, 6), JobKind::Remove);

    let copy = io::save(state.doc().unwrap(), SaveMode::Copy, false).unwrap();
    assert_eq!(copy, dir.join("patio-ai.tif"));
    assert_eq!(std::fs::read(&original).unwrap(), bytes, "the original is never touched");
    let saved = decode(&copy);
    assert_eq!((saved.dimensions(), saved.layout(), saved.sample_type()), ((32, 24), ChannelLayout::Rgb, SampleType::U16));
    let (before, after) = (decode(&original).to_u16_samples().unwrap(), saved.to_u16_samples().unwrap());
    let mask = state.doc().unwrap().doc.layers()[0].mask.clone();
    for (i, (b, a)) in before.iter().zip(&after).enumerate() {
        let (x, y) = ((i / 3) % 32, i / 3 / 32);
        let masked = (10..14).contains(&x) && (6..10).contains(&y) && mask.get(x - 10, y - 6) > 0;
        assert_eq!(masked, b != a, "pixel ({x}, {y}) changed only if masked");
    }
    assert_eq!(saved.icc, Some(icc()));
    assert!(saved.meta.xmp.as_deref().is_some_and(|x| x.contains("Synthetic") && !x.contains(DISCLOSED)));
    assert!(saved.meta.exif.as_deref().is_some_and(|e| e.windows(16).any(|w| w == b"Synthetic Studio")), "EXIF is kept");
    let resources = saved.meta.photoshop_resources.expect("IPTC is kept in the Photoshop resources");
    assert!(resources.windows(IIM.len()).any(|w| w == IIM));

    let mut open = state.docs.pop().unwrap();
    open.path = Some(copy);
    assert_eq!(io::save(&open, SaveMode::Copy, false).unwrap(), dir.join("patio-ai-2.tif"), "a copy of a copy is numbered");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_saved_layered_tiff_drops_photoshop_layers_and_thumbnail_that_show_the_unedited_photo() {
    let dir = temp_dir("layered");
    let original = dir.join("kitchen.tif");
    let mut resources = b"8BIM\x04\x0c\0\0\0\0\0\x0aunedited!!".to_vec();
    resources.extend_from_slice(b"8BIM\x03\xed\0\0\0\0\0\x02kp");
    let layered = [(34377, Value::Undefined(resources)), (37724, Value::Undefined(b"Adobe Photoshop Document Data Block\0unedited".to_vec()))];
    std::fs::write(&original, camera_tiff(32, 24, &layered)).unwrap();
    let mut state = AppState::new(Settings::default());
    open_with_result(&mut state, &original, (10, 6), JobKind::Remove);
    assert!(state.doc().unwrap().doc.base().meta.photoshop_layers.is_some(), "the test file is read as layered");

    let saved = decode(&io::save(state.doc().unwrap(), SaveMode::Copy, false).unwrap());
    assert_eq!(saved.meta.photoshop_layers, None);
    let resources = saved.meta.photoshop_resources.expect("other resources stay");
    assert!(!resources.windows(8).any(|w| w == b"unedited"), "the Photoshop thumbnail is gone");
    assert!(resources.windows(2).any(|w| w == b"kp") && resources.windows(IIM.len()).any(|w| w == IIM), "the rest is kept");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The app on no ComfyUI, so its status bar leaves the real one alone.
fn app() -> (crate::status::Service, Harness<'static, App>) {
    let service = crate::status::Service::point_at(&crate::status::free_address());
    let h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
    (service, h)
}

#[test]
fn saving_a_copy_leaves_save_over_aimed_at_the_opened_file() {
    let dir = temp_dir("save-target");
    let original = dir.join("patio.png");
    let base = Image::from_u8(8, 8, ChannelLayout::Rgb, vec![30; 192]).unwrap();
    std::fs::write(&original, photocraft_codecs::encode(&base, Format::Png, &EncodeOptions::default()).unwrap()).unwrap();
    let (_service, mut h) = app();
    h.state_mut().open(&original).unwrap();

    assert_eq!(h.state_mut().save(SaveMode::Copy).unwrap(), dir.join("patio-ai.png"));
    assert_eq!(h.state().state.doc().unwrap().path.as_deref(), Some(original.as_path()), "Save over replaces the opened file, not the copy");
    drop(h);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn ctrl_s_set_to_save_over_saves_a_copy_of_an_image_with_no_original() {
    let dir = temp_dir("save-made");
    let source = dir.join("patio.png");
    let (_service, mut h) = app();
    let state = &mut h.state_mut().state;
    state.settings.save = SaveMode::Overwrite;
    state.add_doc("patio-cutout.png".into(), None, Image::from_u8(8, 8, ChannelLayout::Rgb, vec![30; 192]).unwrap()).unwrap();
    state.doc_mut().unwrap().made_from = Some(source);
    h.run_steps(2);

    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::S);
    h.run_steps(2);
    assert!(h.state().state.last.is_none(), "{:?}", h.state().state.last.as_ref().and_then(|l| l.error.as_ref()));
    assert!(dir.join("patio-cutout-ai.png").exists(), "the made image is saved as a copy beside its source");
    drop(h);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_upscaled_16_bit_tiff_is_saved_beside_its_source_as_a_16_bit_tiff_with_its_metadata() {
    let dir = temp_dir("made");
    let original = dir.join("patio.tif");
    std::fs::write(&original, camera_tiff(32, 24, &[])).unwrap();
    let (_service, mut h) = app();
    h.state_mut().open(&original).unwrap();
    // Upscale hands back the enlarged image in the source's channels, depth and metadata.
    let enlarged = io::open(&original).unwrap();
    let (ctx, from) = (h.ctx.clone(), Some(original.clone()));
    h.state_mut().state.running =
        Some(Running::spawn(&ctx, "Upscale 2x".into(), move |_| Ok(Outcome::Image { name: "patio-upscaled-2x.tif".into(), image: enlarged, from })));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while h.state().state.docs.len() < 2 && std::time::Instant::now() < deadline {
        h.step();
    }
    assert_eq!(h.state().state.docs.len(), 2, "the result opens as its own document");
    h.state_mut().state.settings.ai_disclosure = true;

    for name in ["patio-upscaled-2x-ai.tif", "patio-upscaled-2x-ai-2.tif"] {
        let copy = h.state_mut().save(SaveMode::Copy).unwrap();
        assert_eq!(copy, dir.join(name));
        let saved = decode(&copy);
        assert_eq!(saved.sample_type(), SampleType::U16, "{name}");
        assert_eq!(saved.icc, Some(icc()), "{name}");
        assert!(saved.meta.photoshop_resources.is_some_and(|r| r.windows(IIM.len()).any(|w| w == IIM)), "{name} keeps its IPTC");
        let xmp = saved.meta.xmp.unwrap_or_default();
        assert!(xmp.contains("Synthetic") && xmp.contains(DISCLOSED), "{name} keeps its XMP and is disclosed as a composite: {xmp}");
    }
    drop(h);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn upscale_results_are_made_from_the_photo_on_disk_even_when_upscaled_again() {
    let dir = temp_dir("upscale-source");
    let original = dir.join("patio.png");
    let base = Image::from_u8(8, 8, ChannelLayout::Rgb, vec![30; 192]).unwrap();
    std::fs::write(&original, photocraft_codecs::encode(&base, Format::Png, &EncodeOptions::default()).unwrap()).unwrap();
    let server = li_ai::mock::MockComfy::start().unwrap();
    let _service = crate::status::Service::point_at(server.host());
    let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc));
    h.state_mut().open(&original).unwrap();
    h.state_mut().state.job = local_image_ai::jobs::JobKind::Upscale;

    for docs in [2, 3] {
        let ctx = h.ctx.clone();
        h.state_mut().run_job(&ctx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while h.state().state.running.is_some() && std::time::Instant::now() < deadline {
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let state = &h.state().state;
        assert!(state.last.as_ref().is_some_and(|l| l.error.is_none()), "{:?}", state.last.as_ref().and_then(|l| l.error.as_ref()));
        assert_eq!(state.docs.len(), docs, "the result opens as its own document");
        assert_eq!(state.doc().unwrap().made_from.as_deref(), Some(original.as_path()));
    }
    drop(h);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_jpeg_copy_keeps_its_iptc_exif_icc_and_xmp_and_can_disclose_ai_use() {
    let dir = temp_dir("jpeg");
    let original = dir.join("deck.jpg");
    let exif = TiffWriter::new(ByteOrder::Big, false).write(&[IfdBuilder::new().with(tags::COPYRIGHT, Value::Ascii("Synthetic Studio".into()))]).unwrap();
    let image = Image::from_u8(16, 16, ChannelLayout::Rgb, vec![90; 16 * 16 * 3]).unwrap().with_icc(Some(icc())).with_meta(Metadata {
        exif: Some(exif),
        xmp: Some(XMP.into()),
        ..Default::default()
    });
    let jpeg = photocraft_codecs::encode(&image, Format::Jpeg, &EncodeOptions::default()).unwrap();
    let mut app13 = b"Photoshop 3.0\08BIM\x04\x04\0\0".to_vec();
    app13.extend_from_slice(&(IIM.len() as u32).to_be_bytes());
    app13.extend_from_slice(IIM);
    let mut file = jpeg[..2].to_vec();
    file.extend_from_slice(&[0xff, 0xed]);
    file.extend_from_slice(&((app13.len() + 2) as u16).to_be_bytes());
    file.extend_from_slice(&app13);
    file.extend_from_slice(&jpeg[2..]);
    std::fs::write(&original, &file).unwrap();
    let mut state = AppState::new(Settings::default());
    open_with_result(&mut state, &original, (4, 4), JobKind::Remove);

    let plain = std::fs::read(io::save(state.doc().unwrap(), SaveMode::Copy, false).unwrap()).unwrap();
    let disclosed = std::fs::read(io::save(state.doc().unwrap(), SaveMode::Copy, true).unwrap()).unwrap();
    for saved in [&plain, &disclosed] {
        let found = lightcraft_meta::jpeg_segments(saved);
        assert_eq!(found.iptc.as_deref(), Some(IIM));
        assert_eq!(found.icc, Some(icc()));
        assert!(found.exif.is_some_and(|e| e.windows(16).any(|w| w == b"Synthetic Studio")));
        assert!(found.xmp.as_deref().is_some_and(|x| x.contains("Synthetic")), "the existing XMP stays");
    }
    assert!(!lightcraft_meta::jpeg_segments(&plain).xmp.unwrap().contains(DISCLOSED), "disclosure is off unless asked for");
    assert!(lightcraft_meta::jpeg_segments(&disclosed).xmp.unwrap().contains(DISCLOSED));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn raw_files_are_refused_with_a_pointer_to_capture_one() {
    let dir = temp_dir("raw");
    let named = dir.join("frame.nef");
    std::fs::write(&named, camera_tiff(4, 4, &[])).unwrap();
    let detected = dir.join("frame.tif");
    std::fs::write(&detected, b"IIRO\x08\0\0\0").unwrap();
    for path in [named, detected] {
        let error = io::open(&path).unwrap_err().to_string();
        assert!(error.contains("Capture One"), "{}: {error}", path.display());
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_crashed_session_restores_its_documents_and_a_closed_one_leaves_nothing() {
    let dir = temp_dir("autosave");
    let root = dir.join("autosave");
    let original = dir.join("patio.png");
    let base = Image::from_u16(32, 24, ChannelLayout::Rgb, &gradient(32, 24)).unwrap();
    std::fs::write(&original, photocraft_codecs::encode(&base, Format::Png, &EncodeOptions::default()).unwrap()).unwrap();
    let mut state = AppState::new(Settings::default());
    open_with_result(&mut state, &original, (3, 5), JobKind::Remove);
    {
        let doc = &mut state.doc_mut().unwrap().doc;
        let layer = &doc.layers()[0];
        let job = doc.retry_job(layer.id).unwrap();
        let (w, h) = (job.rect().width(), job.rect().height());
        let id =
            doc.attach_result(job, Image::from_u16(w, h, ChannelLayout::Rgba, &vec![9_000; (w * h * 4) as usize]).unwrap(), serde_json::Value::Null).unwrap();
        doc.pick_candidate(id, 0).unwrap();
        doc.set_opacity(id, 0.5).unwrap();
    }
    state.add_doc("generated.png".into(), None, Image::from_u8(8, 8, ChannelLayout::Rgb, vec![50; 192]).unwrap()).unwrap();
    state.doc_mut().unwrap().made_from = Some(original.clone());

    let mut crashed = Autosave::start_in(&root).unwrap();
    crashed.write(&state.docs).unwrap();
    assert_eq!(Autosave::start_in(&root).unwrap().found(), 0, "a running session is not offered");
    drop(crashed);

    let mut next = Autosave::start_in(&root).unwrap();
    assert_eq!(next.found(), 2);
    let mut restored = AppState::new(Settings::default());
    next.restore(&mut restored).unwrap();
    assert_eq!(restored.docs.len(), 2);
    for (was, now) in state.docs.iter().zip(&restored.docs) {
        assert_eq!((&was.name, &was.path, &was.made_from), (&now.name, &now.path, &now.made_from));
        assert_eq!(was.doc.flatten().data(), now.doc.flatten().data());
        let summary = |d: &li_ai_doc::Document| d.layers().iter().map(|l| (l.kind, l.rect, l.candidates.len(), l.picked, l.opacity)).collect::<Vec<_>>();
        assert_eq!(summary(&was.doc), summary(&now.doc));
    }
    next.close().unwrap();
    assert_eq!(Autosave::start_in(&root).unwrap().found(), 0, "restored and closed sessions are gone");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn work_continued_after_saving_over_the_original_is_restored_after_a_crash() {
    let dir = temp_dir("autosave-over");
    let root = dir.join("autosave");
    let original = dir.join("patio.png");
    let base = Image::from_u16(32, 24, ChannelLayout::Rgb, &gradient(32, 24)).unwrap();
    std::fs::write(&original, photocraft_codecs::encode(&base, Format::Png, &EncodeOptions::default()).unwrap()).unwrap();
    let mut state = AppState::new(Settings::default());
    open_with_result(&mut state, &original, (3, 5), JobKind::Remove);
    let mut crashed = Autosave::start_in(&root).unwrap();
    crashed.write(&state.docs).unwrap();

    // What saving over does to the file the document was opened from.
    let flattened = state.doc().unwrap().doc.flatten();
    std::fs::write(&original, photocraft_codecs::encode(&flattened, Format::Png, &EncodeOptions::default()).unwrap()).unwrap();
    crashed.write(&state.docs).unwrap();
    drop(crashed);

    let mut next = Autosave::start_in(&root).unwrap();
    let mut restored = AppState::new(Settings::default());
    next.restore(&mut restored).unwrap();
    next.write(&restored.docs).unwrap();
    drop(next);
    let mut again = AppState::new(Settings::default());
    Autosave::start_in(&root).unwrap().restore(&mut again).unwrap();
    for now in [&restored.docs[0].doc, &again.docs[0].doc] {
        let was = &state.docs[0].doc;
        assert!(was.base().data() == now.base().data(), "the layers go back on the original as it was opened, after a second crash too");
        assert!(was.flatten().data() == now.flatten().data());
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_app_offers_a_crashed_session_back_and_restores_or_discards_it() {
    for (answer, docs) in [("Restore", 1), ("Discard", 0)] {
        let dir = temp_dir(&format!("prompt-{answer}"));
        let root = dir.join("autosave");
        let original = dir.join("patio.png");
        let base = Image::from_u8(16, 16, ChannelLayout::Rgb, vec![60; 16 * 16 * 3]).unwrap();
        std::fs::write(&original, photocraft_codecs::encode(&base, Format::Png, &EncodeOptions::default()).unwrap()).unwrap();
        let mut crashed = AppState::new(Settings::default());
        open_with_result(&mut crashed, &original, (3, 5), JobKind::Remove);
        Autosave::start_in(&root).unwrap().write(&crashed.docs).unwrap();

        let mut h = Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| {
            let mut app = App::new(cc);
            app.autosave = Some(Autosave::start_in(&root).unwrap());
            app
        });
        h.run();
        h.get_by_label("Restore unsaved documents");
        h.get_by_label(answer).click();
        h.run();
        assert!(h.query_by_label("Restore unsaved documents").is_none(), "{answer} closes the prompt");
        assert_eq!(h.state().state.docs.len(), docs, "{answer}");
        assert_eq!(Autosave::start_in(&root).unwrap().found(), 0, "{answer} leaves nothing to offer again");
        drop(h);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_session_folder_still_being_created_is_left_alone() {
    let dir = temp_dir("autosave-young");
    let root = dir.join("autosave");
    // Another start between creating its folder and its lock file.
    let young = root.join("1-1");
    std::fs::create_dir_all(&young).unwrap();
    std::fs::write(young.join("doc-0.json"), "{}").unwrap();
    assert_eq!(Autosave::start_in(&root).unwrap().found(), 0);
    assert!(young.exists());
    std::fs::remove_dir_all(dir).unwrap();
}
