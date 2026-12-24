//! Client-work licence verdicts (`li_ai::licence`) for shipped and self-installed model files.

use li_ai::ModelId;
use li_ai::arch::FileKind;
use li_ai::family::{EMBEDDED, Family, FileSpec, Role};
use li_ai::identify::Identity;
use li_ai::licence::{ClientUse, client_use, licences};

fn named(role: Role, name: &str) -> FileSpec {
    FileSpec { role, name: name.into(), ..Default::default() }
}

fn pinned(model: &str, variant: &str, index: usize) -> FileSpec {
    li_ai::catalog::preset(ModelId::intern(model), variant).unwrap().files[index].clone()
}

/// Every file Local Image can download (preset and component pins, runtime mirrors, on-device
/// models) has a licence record. The verdict need not be green, but it must not be missing.
#[test]
fn every_shipped_file_has_a_licence_verdict() {
    let mut shipped: Vec<(String, FileSpec)> = Vec::new();
    for (id, json) in EMBEDDED {
        let family: Family = serde_json::from_str(json).unwrap();
        for preset in family.models.iter().flat_map(|m| &m.presets) {
            shipped.extend(preset.files.iter().map(|f| (format!("{id} preset {}", preset.variant), f.clone())));
        }
        let components = family.components.iter().chain(family.file_overrides.iter().flat_map(|o| o.components.iter().flatten()));
        shipped.extend(components.filter_map(|c| c.download.clone()).map(|f| (format!("{id} component"), f)));
    }
    let runtime: li_ai::companions::Runtime = serde_json::from_str(li_ai::companions::EMBEDDED_RUNTIME).unwrap();
    for m in runtime.mirrors {
        let role = if m.name.contains("vae") { Role::Vae } else { Role::Clip };
        shipped.push(("runtime mirror".into(), FileSpec { role, name: m.name, sha256: m.sha256, bytes: m.bytes, ..Default::default() }));
    }
    for spec in li_seg::MODELS {
        let files = li_ai::catalog::on_device_files(spec.id).unwrap();
        shipped.extend(files.installed.iter().chain(&files.package).map(|f| (format!("on-device {}", spec.id), f.clone())));
    }
    assert!(shipped.len() > 30, "{}", shipped.len());
    let missing: Vec<String> =
        shipped.iter().filter(|(_, f)| client_use(f, None) == ClientUse::Unreviewed).map(|(at, f)| format!("{at}: {}", f.name)).collect();
    assert!(missing.is_empty(), "files without a licence verdict: {missing:#?}");
}

/// The owner's decisions (2026-11-14): Krea 2 cleared under US$1M revenue, FLUX.3 Klein under
/// US$5M, FLUX.2 Klein 9B and FLUX.2 dev owner-accepted, anything unreviewed not cleared.
#[test]
fn verdicts_follow_the_owner_licence_decisions() {
    let owner = ClientUse::OwnerAccepted { adr: "ADR-2026-11-14 s2(d)".into() };
    assert_eq!(client_use(&pinned("flux2-klein-4b", "bf16", 0), None), ClientUse::Cleared);
    assert_eq!(client_use(&pinned("klein-remove", "bf16", 0), None), ClientUse::Cleared);
    let klein_9b = pinned("flux2-klein-9b", "fp8", 0);
    assert_eq!(client_use(&klein_9b, None), owner);
    // its encoder and the VAE it shares with Klein 4B keep their own (Apache) licences
    assert_eq!(client_use(&pinned("flux2-klein-9b", "fp8", 1), None), ClientUse::Cleared);
    assert_eq!(client_use(&pinned("flux2-klein-9b", "fp8", 2), None), ClientUse::Cleared);
    // the same file name with other content is not the reviewed file
    let other = FileSpec { role: Role::Upscaler, sha256: "0".repeat(64), ..pinned("bsrgan-4x", "default", 0) };
    assert_eq!(client_use(&other, None), ClientUse::Unreviewed);

    // self-installed official releases, by their published file names
    let installed = |name: &str| client_use(&named(Role::Unet, name), None);
    assert_eq!(installed("krea2_turbo_bf16.safetensors"), ClientUse::ClearedUnder { revenue_usd: 1_000_000 });
    assert_eq!(client_use(&named(Role::Lora, "krea2_style_reference.safetensors"), None), ClientUse::ClearedUnder { revenue_usd: 1_000_000 });
    assert_eq!(installed("flux3-image-klein-base-bf16.safetensors"), ClientUse::ClearedUnder { revenue_usd: 5_000_000 });
    assert_eq!(installed("flux2_dev_fp8mixed.safetensors"), owner);
    assert_eq!(installed("flux-2-klein-9b-nvfp4.safetensors"), owner);
    assert_eq!(installed("flux-2-klein-base-4b-fp8.safetensors"), ClientUse::Cleared);
    assert_eq!(installed("moss_image_sft_bf16.safetensors"), ClientUse::Cleared);
    assert_eq!(installed("qwen_image_edit_bf16.safetensors"), ClientUse::Cleared);
    // fine-tunes and merges named like a known family are not the reviewed release
    assert_eq!(installed("flux-2-klein-4b-9b-merge.safetensors"), ClientUse::Unreviewed);
    assert_eq!(installed("flux-2-klein-base-4b-photoreal.safetensors"), ClientUse::Unreviewed);
    assert_eq!(installed("flux3_klein_finetune_v2.safetensors"), ClientUse::Unreviewed);
    assert_eq!(installed("moss_image_someones_merge.safetensors"), ClientUse::Unreviewed);
    assert_eq!(installed("krea2_turbo_someones_finetune.safetensors"), ClientUse::Unreviewed);
    // shown and runnable, but not cleared for client work
    assert_eq!(installed("my_photoreal_merge_v3.safetensors"), ClientUse::Unreviewed);
    assert_eq!(installed("sd_xl_base_1.0.safetensors"), ClientUse::Unreviewed);
    assert_eq!(client_use(&named(Role::Lora, "krea2_someones_style.safetensors"), None), ClientUse::Unreviewed);

    let cutout = &li_ai::catalog::on_device_files("inspyrenet").unwrap().installed[0];
    assert_eq!(client_use(cutout, None), ClientUse::Cleared);
    assert!(licences(cutout, None).iter().any(|l| l.caveat.as_deref().is_some_and(|c| c.contains("DIS5K"))));
}

/// The owner's decision (2026-12-24): Qwen Image 2.1 is accepted, with its non-commercial licence
/// spelled out; its text encoder keeps its own (Apache) licence.
#[test]
fn qwen_image_21_is_owner_accepted_with_a_plain_caveat() {
    let owner = ClientUse::OwnerAccepted { adr: "ADR-2026-12-24".into() };
    for variant in ["int8", "bf16"] {
        for (index, expected) in [(0, &owner), (1, &ClientUse::Cleared), (2, &owner)] {
            assert_eq!(client_use(&pinned("qwen", variant, index), None), *expected, "{variant} file {index}");
        }
        let licence = licences(&pinned("qwen", variant, 0), None)[0];
        assert_eq!(licence.name, "Qwen Research License");
        assert!(licence.url.starts_with("https://"), "{}", licence.url);
        let caveat = licence.caveat.as_deref().unwrap();
        assert!(caveat.contains("non-commercial") && caveat.contains("Check it for your own use"), "{caveat}");
    }
    // Turbo is not offered, but a ComfyUI template can still ask for its files.
    for name in ["qwen_image_2.1_turbo_bf16.safetensors", "qwen_image_2.1_turbo_int8_convrot.safetensors"] {
        assert_eq!(client_use(&named(Role::Unet, name), None), owner, "{name}");
    }
    let lora = Identity { kind: FileKind::Lora, arch: Some("qwen-image-21".into()), ..Default::default() };
    assert_eq!(client_use(&named(Role::Lora, "someones_style.safetensors"), Some(&lora)), owner);
}

/// The owner's decision (2026-11-14): a LoRA inherits the verdict of the base its weights or
/// metadata name. Base weights themselves still clear only by pin or official name.
#[test]
fn loras_inherit_the_verdict_of_their_base() {
    let owner = ClientUse::OwnerAccepted { adr: "ADR-2026-11-14 s2(d)".into() };
    let lora = |arch: Option<&str>, variant: Option<&str>| Identity {
        kind: FileKind::Lora,
        arch: arch.map(Into::into),
        variant: variant.map(Into::into),
        ..Default::default()
    };
    let file = named(Role::Lora, "someones_style.safetensors");
    let verdict = |arch, variant| client_use(&file, Some(&lora(arch, variant)));
    assert_eq!(verdict(Some("krea2"), None), ClientUse::ClearedUnder { revenue_usd: 1_000_000 });
    assert_eq!(verdict(Some("flux3-klein"), Some("base")), ClientUse::ClearedUnder { revenue_usd: 5_000_000 });
    assert_eq!(verdict(Some("flux2-klein"), Some("4b")), ClientUse::Cleared);
    assert_eq!(verdict(Some("flux2-klein"), Some("9b")), owner);
    // a Klein LoRA of unknown size takes the stricter of the two
    assert_eq!(verdict(Some("flux2-klein"), None), owner);
    // bases nobody reviewed, unsupported bases, no base found
    assert_eq!(verdict(Some("sdxl"), None), ClientUse::Unreviewed);
    assert_eq!(verdict(Some("other:flux1"), None), ClientUse::Unreviewed);
    assert_eq!(verdict(None, None), ClientUse::Unreviewed);
    // a LoRA with its own record keeps it
    assert_eq!(
        client_use(&named(Role::Lora, "krea2_style_reference.safetensors"), Some(&lora(Some("flux2-klein"), Some("4b")))),
        ClientUse::ClearedUnder { revenue_usd: 1_000_000 }
    );
    // fine-tunes of base weights are not LoRAs and inherit nothing
    let finetune = Identity { kind: FileKind::DiffusionModel, arch: Some("krea2".into()), ..Default::default() };
    assert_eq!(client_use(&named(Role::Unet, "krea2_turbo_someones_finetune.safetensors"), Some(&finetune)), ClientUse::Unreviewed);

    // the base comes from detection: Krea 2's attention modules in an unnamed LoRA
    let mut header = serde_json::Map::new();
    header.insert("blocks.0.attn.wq.lora_A.weight".into(), serde_json::json!({"dtype": "BF16", "shape": [16, 3072], "data_offsets": [0, 0]}));
    let header = li_ai::arch::parse_safetensors_json(&serde_json::to_vec(&header).unwrap()).unwrap();
    let detected = li_ai::identify::identify(&file.name, FileKind::Lora, Some(&header), li_ai::family::registry());
    assert_eq!(client_use(&file, Some(&detected)), ClientUse::ClearedUnder { revenue_usd: 1_000_000 });

    // with no header, a substring guess from the name ("bernie" has "ernie") clears nothing; a
    // profile's whole-word LoRA prefix in the name still names the base
    let by_name = |name: &str| client_use(&named(Role::Lora, name), Some(&li_ai::identify::identify(name, FileKind::Lora, None, li_ai::family::registry())));
    assert_eq!(by_name("bernie_style_lora.safetensors"), ClientUse::Unreviewed);
    assert_eq!(by_name("calvin_klein_look_lora.safetensors"), ClientUse::Unreviewed);
    assert_eq!(by_name("moss_image_forest_lora.safetensors"), ClientUse::Cleared);
}
