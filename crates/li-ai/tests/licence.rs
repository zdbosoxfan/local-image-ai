//! Client-work licence verdicts (`li_ai::licence`) for shipped and self-installed model files.

use li_ai::ModelId;
use li_ai::family::{EMBEDDED, Family, FileSpec, Role};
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
    let missing: Vec<String> = shipped.iter().filter(|(_, f)| client_use(f) == ClientUse::Unreviewed).map(|(at, f)| format!("{at}: {}", f.name)).collect();
    assert!(missing.is_empty(), "files without a licence verdict: {missing:#?}");
}

/// The owner's decisions (2026-11-14): Krea 2 cleared under US$1M revenue, FLUX.3 Klein under
/// US$5M, FLUX.2 Klein 9B and FLUX.2 dev owner-accepted, anything unreviewed not cleared.
#[test]
fn verdicts_follow_the_owner_licence_decisions() {
    let owner = ClientUse::OwnerAccepted { adr: "ADR-2026-11-14 s2(d)".into() };
    assert_eq!(client_use(&pinned("flux2-klein-4b", "bf16", 0)), ClientUse::Cleared);
    assert_eq!(client_use(&pinned("klein-remove", "bf16", 0)), ClientUse::Cleared);
    let klein_9b = pinned("flux2-klein-9b", "fp8", 0);
    assert_eq!(client_use(&klein_9b), owner);
    // its encoder and the VAE it shares with Klein 4B keep their own (Apache) licences
    assert_eq!(client_use(&pinned("flux2-klein-9b", "fp8", 1)), ClientUse::Cleared);
    assert_eq!(client_use(&pinned("flux2-klein-9b", "fp8", 2)), ClientUse::Cleared);
    // the same file name with other content is not the reviewed file
    let other = FileSpec { role: Role::Upscaler, sha256: "0".repeat(64), ..pinned("bsrgan-4x", "default", 0) };
    assert_eq!(client_use(&other), ClientUse::Unreviewed);

    // self-installed official releases, by their published file names
    let installed = |name: &str| client_use(&named(Role::Unet, name));
    assert_eq!(installed("krea2_turbo_bf16.safetensors"), ClientUse::ClearedUnder { revenue_usd: 1_000_000 });
    assert_eq!(client_use(&named(Role::Lora, "krea2_style_reference.safetensors")), ClientUse::ClearedUnder { revenue_usd: 1_000_000 });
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
    assert_eq!(client_use(&named(Role::Lora, "krea2_someones_style.safetensors")), ClientUse::Unreviewed);

    let cutout = &li_ai::catalog::on_device_files("inspyrenet").unwrap().installed[0];
    assert_eq!(client_use(cutout), ClientUse::Cleared);
    assert!(licences(cutout).iter().any(|l| l.caveat.as_deref().is_some_and(|c| c.contains("DIS5K"))));
}
