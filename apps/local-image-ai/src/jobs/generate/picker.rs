//! Which models and LoRAs Generate offers, and the licence chip each one carries.

use li_ai::ModelId;
use li_ai::arch::FileKind;
use li_ai::catalog::{self, FileSpec, Role};
use li_ai::identify::Identity;
use li_ai::inventory::{self, InstalledLora};
use li_ai::licence::{self, ClientUse};

/// The image families Zach chose to show (decision 5 of 2026-11-14) that create from text. Qwen
/// Image Edit is shown in Edit only.
const FAMILIES: [&str; 5] = ["flux2-klein", "flux3-klein", "krea2", "moss-image", "flux2"];

/// The models Generate can draft or refine with, in catalogue order.
pub fn models() -> Vec<ModelId> {
    ModelId::generators().into_iter().filter(|m| FAMILIES.contains(&m.info().family.as_str())).collect()
}

/// The verdict of a model's default files: a run is as open as its strictest file.
pub fn verdict(model: ModelId) -> ClientUse {
    licence::strictest(catalog::preset(model, catalog::default_variant(model)).into_iter().flat_map(|p| &p.files).map(|f| licence::client_use(f, None)))
}

/// A LoRA takes its base family's verdict unless it has a record of its own.
pub fn lora_verdict(lora: &InstalledLora) -> ClientUse {
    let file = FileSpec { role: Role::Lora, name: lora.name.clone(), ..Default::default() };
    let base = Identity { kind: FileKind::Lora, arch: lora.family.clone(), evidence: lora.evidence.clone(), ..Default::default() };
    licence::client_use(&file, Some(&base))
}

/// The installed LoRAs made for `model`'s family; LoRAs of an unknown family are not offered.
pub fn loras_for(model: ModelId) -> Vec<InstalledLora> {
    inventory::loras_for(&model.info().resolved).into_iter().filter_map(|(lora, fits)| fits.then_some(lora)).collect()
}

pub fn fits(model: ModelId, lora: &str) -> bool {
    loras_for(model).iter().any(|l| l.name == lora)
}
