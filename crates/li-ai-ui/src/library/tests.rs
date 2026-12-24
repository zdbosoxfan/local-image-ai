use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use li_ai::catalog::ModelId;

use super::*;

fn folder() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("li-ai-ui-library-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Puts a preset's files (empty, by name) into `dir`, as if it were installed.
fn install(dir: &Path, model: ModelId, variant: &str) {
    for f in &catalog::preset(model, variant).unwrap().files {
        let path = li_ai::download::target_path(dir, f);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    }
}

#[test]
fn only_installed_models_of_the_shown_families_are_listed_with_their_jobs_and_licence() {
    let dir = folder();
    assert!(scan(&dir, &dir).is_empty(), "an empty folder lists nothing");
    install(&dir, ModelId::Klein4B, "bf16");
    assert!(!FAMILIES.contains(&ModelId::Ernie.info().family.as_str()));
    let ernie = catalog::presets_for(ModelId::Ernie).next().expect("an ERNIE preset");
    install(&dir, ModelId::Ernie, &ernie.variant);
    let entries = scan(&dir, &dir);
    assert_eq!(entries.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(), [ModelId::Klein4B.key()]);
    let klein = &entries[0];
    assert_eq!(klein.jobs.first(), Some(&Job::Remove));
    assert!(klein.jobs.contains(&Job::Generate) && klein.jobs.contains(&Job::Edit));
    assert_eq!(klein.verdict, ClientUse::Cleared);
    assert!(matches!(&klein.removal, Removal::Presets(ids) if ids.len() == 1));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn qwen_image_21_is_listed_once_with_the_text_encoder_of_the_other_precision() {
    let dir = folder().join("qwen");
    install(&dir, ModelId::Qwen, "bf16");
    let encoders = dir.join("text_encoders");
    std::fs::rename(encoders.join("qwen3vl_8b_bf16.safetensors"), encoders.join("qwen3vl_8b_int8_convrot.safetensors")).unwrap();
    let entries = scan(&dir, &dir);
    let [qwen] = entries.as_slice() else { panic!("one entry, got {}", entries.len()) };
    assert_eq!(qwen.key, ModelId::Qwen.key());
    assert!(qwen.jobs.contains(&Job::Cutout) && qwen.jobs.contains(&Job::Edit));
    assert!(matches!(&qwen.removal, Removal::Presets(ids) if ids.len() == 2), "deleting it takes the text encoder too");
    std::fs::remove_dir_all(dir).unwrap();
}

fn entry(title: &str, jobs: Vec<Job>, verdict: ClientUse) -> Entry {
    Entry {
        key: title.into(),
        title: title.into(),
        detail: String::new(),
        jobs,
        verdict,
        licence_url: None,
        disk: 1 << 30,
        vram: Some(13),
        folder: PathBuf::new(),
        removal: Removal::Listed { folders: vec!["loras"], name: title.into() },
    }
}

fn harness(entries: Vec<Entry>) -> Harness<'static, Library> {
    let lib = Library { open: true, entries, scanned: Some(Instant::now() + Duration::from_secs(3600)), ..Default::default() };
    let mut first = true;
    let mut h = Harness::builder().with_size(vec2(1300.0, 760.0)).build_ui_state(
        move |ui, lib: &mut Library| {
            if first {
                crate::testing::setup(ui.ctx());
                first = false;
                return;
            }
            lib.content(ui, &Tokens::get(ui.ctx()), &AiSettings::default());
        },
        lib,
    );
    h.run_steps(3);
    h
}

#[test]
fn models_are_grouped_by_job_once_unless_asked_and_uncleared_ones_wait_behind_their_toggle() {
    let _lock = crate::testing::engine(crate::EngineStatus::default());
    let mut h = harness(vec![
        entry("Klein", vec![Job::Remove, Job::Generate], ClientUse::Cleared),
        entry("Mine", vec![Job::Remove], ClientUse::Unreviewed),
        entry("Krea", vec![Job::Generate], ClientUse::ClearedUnder { revenue_usd: 1_000_000 }),
    ]);
    assert_eq!(h.get_all_by_label("Klein").count(), 1);
    assert!(h.query_by_label("Mine").is_none(), "not cleared models are hidden by default");
    assert!(h.get_all_by_label("Licence: cleared under US$1M revenue").count() > 0);
    h.get_by_label("Show models listed under two jobs").click();
    h.run_steps(3);
    assert_eq!(h.get_all_by_label("Klein").count(), 2);
    h.get_by_label("same files as Remove");
    h.get_by_label("Not cleared models").click();
    h.run_steps(3);
    h.get_by_label("Mine");
    assert!(h.get_all_by_label("Licence: not cleared for client work").count() > 1, "the row and the legend");
}

#[test]
fn a_job_filter_lists_that_job_only_and_a_row_opens_its_delete() {
    let _lock = crate::testing::engine(crate::EngineStatus::default());
    let mut h = harness(vec![entry("Klein", vec![Job::Remove, Job::Generate], ClientUse::Cleared), entry("SeedVR2", vec![Job::Upscale], ClientUse::Cleared)]);
    h.get_by_label("Generate").click();
    h.run_steps(3);
    h.get_by_label("Klein");
    assert!(h.query_by_label("SeedVR2").is_none());
    h.get_by_label("Klein").click();
    h.run_steps(3);
    h.get_by_label("Delete");
    h.get_by_label("Show in folder");
}

#[test]
fn a_deletion_that_keeps_shared_or_mismatched_files_names_them() {
    let note = outcome("Klein", Ok((1 << 30, vec!["qwen_3_4b.safetensors".into()])));
    assert!(note.starts_with("Moved Klein to the trash"), "{note}");
    assert!(note.contains("kept qwen_3_4b.safetensors"), "{note}");
}

#[test]
fn an_empty_library_on_all_jobs_says_so_and_reopening_drops_the_last_deletion_note() {
    let _lock = crate::testing::engine(crate::EngineStatus::default());
    let mut h = harness(Vec::new());
    h.get_by_label("No models yet. Find one in Browse.");
    h.state_mut().note = Some("Moved Klein to the trash (1 GB freed)".into());
    h.run_steps(2);
    h.get_by_label("Moved Klein to the trash (1 GB freed)");
    h.state_mut().open(None);
    h.run_steps(2);
    assert!(h.query_by_label("Moved Klein to the trash (1 GB freed)").is_none());
}

#[test]
fn the_column_titles_sit_over_their_columns() {
    use egui_kittest::kittest::NodeT;
    let _lock = crate::testing::engine(crate::EngineStatus::default());
    let h = harness(vec![entry("Klein", vec![Job::Remove], ClientUse::Cleared)]);
    let left = |node: egui_kittest::Node<'_>| node.accesskit_node().bounding_box().unwrap().x0;
    let disk = h.get_by_label("Disk").accesskit_node().bounding_box().unwrap();
    // The legend repeats the chip further right, and the Group by control also says Licence.
    let licence_title = h.get_all_by_label("Licence").find(|n| (n.accesskit_node().bounding_box().unwrap().y0 - disk.y0).abs() < 2.0).unwrap();
    let chip = h.get_all_by_label("Licence: cleared for client work").map(left).fold(f64::MAX, f64::min);
    for (title, value) in [
        (left(licence_title), chip),
        (disk.x0, left(h.get_by_label(&li_ai::download::human_bytes(1 << 30)))),
        (left(h.get_by_label("VRAM need")), left(h.get_by_label("13 GB"))),
    ] {
        assert!((title - value).abs() < 1.0, "a title at x {title} over its column at x {value}");
    }
}
