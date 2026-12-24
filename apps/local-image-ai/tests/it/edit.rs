//! The Edit job against the mock ComfyUI, driven through the window.

use std::time::{Duration, Instant};

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use li_ai::mock::MockComfy;
use local_image_ai::App;
use photocraft_codecs::{ChannelLayout, Image};

use crate::status::{Service, info_without};

fn harness() -> Harness<'static, App> {
    Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc))
}

/// Opens Edit, types the instruction and runs it to the end.
fn apply(h: &mut Harness<'_, App>, instruction: &str) {
    h.run();
    // The Edit menu shares the label; the workspace pill is the toggle.
    h.get_all_by_label("Edit").find(|n| n.accesskit_node().toggled().is_some()).expect("the Edit workspace").click();
    h.run();
    h.get_by_role(Role::MultilineTextInput).focus();
    h.run();
    h.get_by_role(Role::MultilineTextInput).type_text(instruction);
    h.run();
    h.get_by_label("Apply edit").click();
    finish(h);
}

fn finish(h: &mut Harness<'_, App>) {
    let deadline = Instant::now() + Duration::from_secs(20);
    h.run_steps(2);
    while h.state().state.running.is_some() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        h.step();
    }
    h.run_steps(2);
    let last = h.state().state.last.as_ref().expect("the edit ended");
    assert!(last.error.is_none(), "the edit failed: {:?}", last.error);
}

#[test]
fn an_edit_changes_only_the_selection_and_try_again_adds_a_candidate() {
    let comfy = MockComfy::start().unwrap();
    comfy.delay_ms.store(20, std::sync::atomic::Ordering::SeqCst);
    let _service = Service::point_at(comfy.host());
    let mut h = harness();
    // Dark left of x = 240, bright from it, so a patch taken from the wrong place shows.
    let samples: Vec<u16> = (0..600 * 400).flat_map(|i| [if i % 600 < 240 { 0x2000 } else { 0xe000 }; 3]).collect();
    let base = Image::from_u16(600, 400, ChannelLayout::Rgb, &samples).unwrap();
    let state = &mut h.state_mut().state;
    state.add_doc("patio.tif".into(), None, base.clone()).unwrap();
    let selection = li_ai_doc::Mask { width: 80, height: 60, data: vec![255; 80 * 60] };
    state.doc_mut().unwrap().doc.paint_mask(200, 150, selection).unwrap();
    apply(&mut h, "make the stone darker");

    let doc = &h.state().state.doc().unwrap().doc;
    let [layer] = doc.layers() else { panic!("one result layer, got {}", doc.layers().len()) };
    assert_eq!(layer.kind, li_ai_doc::JobKind::Edit);
    assert_eq!((layer.rect.x0, layer.rect.y0, layer.rect.x1, layer.rect.y1), (200, 150, 280, 210));
    let flat = doc.flatten();
    let changed = |x: u32, y: u32| (0..3).any(|c| flat.get(x, y, c) != base.get(x, y, c));
    assert!(changed(210, 180) && changed(270, 180), "the selection changes");
    assert!(flat.get(210, 180, 0) < 0.4 && flat.get(270, 180, 0) > 0.6, "the edited pixels stay where they were");
    for (x, y) in [(0, 0), (199, 180), (280, 180), (240, 149), (240, 210), (599, 399)] {
        assert!(!changed(x, y), "({x}, {y}) is outside the selection and must keep its pixels");
    }

    // Try again keeps to the result's own selection after the selection moves.
    let open = h.state_mut().state.doc_mut().unwrap();
    open.doc.clear_mask();
    open.doc.paint_mask(400, 50, li_ai_doc::Mask { width: 40, height: 40, data: vec![255; 40 * 40] }).unwrap();
    h.run();
    h.get_by_label("Try again").click();
    finish(&mut h);
    let doc = &h.state().state.doc().unwrap().doc;
    let [layer] = doc.layers() else { panic!("Try again adds to the same layer, got {} layers", doc.layers().len()) };
    assert_eq!((layer.rect.x0, layer.rect.y0, layer.candidates.len()), (200, 150, 2));
    assert_eq!(layer.picked, 1);
    let seeds: Vec<_> = layer.candidates.iter().map(|c| c.recipe["seed"].clone()).collect();
    assert_ne!(seeds[0], seeds[1], "Try again uses a new seed");
    assert_eq!(layer.candidates[1].recipe["prompt"], "make the stone darker");
    // The mock's edit is the same for the same prompt and input, so a fresh sample of the same edit
    // matches the first; editing the first result again would not.
    let patches: Vec<_> = layer.candidates.iter().map(|c| c.patch.to_rgba8()).collect();
    assert!(patches[0] == patches[1], "Try again edits the photo, not the result it replaces");
}

#[test]
fn an_edit_without_a_selection_changes_the_whole_image() {
    let comfy = MockComfy::start().unwrap();
    let _service = Service::point_at(comfy.host());
    let mut h = harness();
    let base = Image::from_u16(300, 200, ChannelLayout::Rgb, &vec![0x8000; 300 * 200 * 3]).unwrap();
    h.state_mut().state.add_doc("patio.tif".into(), None, base.clone()).unwrap();
    apply(&mut h, "make it warmer");

    let doc = &h.state().state.doc().unwrap().doc;
    let [layer] = doc.layers() else { panic!("one result layer, got {}", doc.layers().len()) };
    assert_eq!((layer.rect.x0, layer.rect.y0, layer.rect.x1, layer.rect.y1), (0, 0, 300, 200));
    let flat = doc.flatten();
    for (x, y) in [(0, 0), (150, 100), (299, 199)] {
        assert!((0..3).any(|c| flat.get(x, y, c) != base.get(x, y, c)), "({x}, {y}) changes");
    }
}

/// A photo over the model's 4 megapixels goes to it smaller, and the edit comes back at the
/// photo's size with everything where it was.
#[test]
fn an_edit_of_a_very_wide_photo_keeps_its_size_and_edges() {
    let comfy = MockComfy::start().unwrap();
    let _service = Service::point_at(comfy.host());
    let mut h = harness();
    let (width, height, edge) = (8000, 600, 5000);
    // Dark left of the edge, bright from it.
    let samples: Vec<u8> = (0..width * height).flat_map(|i| [if i % width < edge { 32 } else { 224 }; 3]).collect();
    h.state_mut().state.add_doc("patio.tif".into(), None, Image::from_u8(width, height, ChannelLayout::Rgb, samples).unwrap()).unwrap();
    apply(&mut h, "make it warmer");

    let doc = &h.state().state.doc().unwrap().doc;
    let [layer] = doc.layers() else { panic!("one result layer, got {}", doc.layers().len()) };
    assert_eq!((layer.candidates[0].recipe["model"].as_str(), layer.candidates[0].patch.dimensions()), (Some("qwen"), (width, height)));
    let flat = doc.flatten();
    assert_eq!(flat.dimensions(), (width, height));
    for y in [0, 300, height - 1] {
        let bright = (0..width).position(|x| flat.get(x, y, 0) > 0.5).unwrap() as u32;
        // One pixel the model sees is about two of the photo's.
        assert!(bright.abs_diff(edge) <= 3, "row {y} turns bright at {bright}, the photo at {edge}");
    }
}

#[test]
fn edit_runs_qwen_image_21_with_the_precisions_that_are_installed_until_another_model_is_picked() {
    let comfy = MockComfy::start().unwrap();
    comfy.set_object_info(info_without(&["qwen_image_2.1_int8", "qwen3vl_8b_bf16"]));
    let _service = Service::point_at(comfy.host());
    let mut h = harness();
    let base = Image::from_u16(300, 200, ChannelLayout::Rgb, &vec![0x8000; 300 * 200 * 3]).unwrap();
    h.state_mut().state.add_doc("patio.tif".into(), None, base.clone()).unwrap();
    h.state_mut().state.add_doc("sky.tif".into(), None, base).unwrap();
    h.state_mut().state.active = 0;
    h.state_mut().state.job = local_image_ai::jobs::JobKind::Edit;
    h.run();
    h.get_by_role_and_label(Role::CheckBox, "sky.tif").click();
    apply(&mut h, "use the sky of the second photo");

    let prompt = comfy.prompts().pop().unwrap();
    let input = |class: &str| prompt.as_object().unwrap().values().find(|n| n["class_type"] == class).unwrap_or_else(|| panic!("no {class}"))["inputs"].clone();
    assert_eq!(input("UNETLoader")["unet_name"], "qwen_image_2.1_bf16.safetensors");
    assert_eq!(input("CLIPLoader")["clip_name"], "qwen3vl_8b_int8_convrot.safetensors");
    assert!(input("TextEncodeQwenImage21")["images.image_2"].is_array(), "the reference goes along");
    let recipe = |h: &Harness<'_, App>| h.state().state.doc().unwrap().doc.layers().last().unwrap().candidates.last().unwrap().recipe.clone();
    assert_eq!((&recipe(&h)["model"], &recipe(&h)["variant"]), (&"qwen".into(), &"bf16".into()));

    let klein = li_ai::ModelId::Klein4B;
    h.get_by_value("Qwen Image 2.1").click();
    h.run();
    h.get_by_label(&klein.info().label).click();
    h.run();
    h.get_by_label("Apply edit").click();
    finish(&mut h);
    assert_eq!(recipe(&h)["model"], klein.key());
}
