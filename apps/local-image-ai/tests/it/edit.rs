//! The Edit job against the mock ComfyUI, driven through the window.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use li_ai::mock::MockComfy;
use local_image_ai::App;
use photocraft_codecs::{ChannelLayout, Image};

/// The service override is process-wide, so tests that set it take turns, and dropping this
/// clears it even when the test panics.
struct Service(#[allow(dead_code, reason = "held for the lock, never read")] MutexGuard<'static, ()>);

impl Service {
    fn mock(comfy: &MockComfy) -> Self {
        static LOCK: Mutex<()> = Mutex::new(());
        let lock = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        li_ai::set_service_override(Some(comfy.host().to_owned()));
        Self(lock)
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        li_ai::set_service_override(None);
    }
}

fn harness() -> Harness<'static, App> {
    Harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_eframe(|cc| App::new(cc))
}

/// Opens Edit, types the instruction and runs it to the end.
fn apply(h: &mut Harness<'_, App>, instruction: &str) {
    h.run();
    h.get_by_label("Edit").click();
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
    let _service = Service::mock(&comfy);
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
    let _service = Service::mock(&comfy);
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
