//! Taking an installed model's files out of the model folder: what it frees, then the removal.

use std::collections::BTreeMap;
use std::path::Path;

use li_ai::AiSettings;
use li_ai::catalog;

/// What removing an installed model takes out.
#[derive(Clone, Debug, PartialEq)]
pub enum Removal {
    /// An on-device CPU model.
    Seg(&'static li_seg::ModelSpec),
    /// Curated presets' verified files (by preset id; files other installed presets use stay).
    Presets(Vec<String>),
    /// One file ComfyUI lists (an installed model or LoRA), from the model folder.
    Listed { folders: Vec<&'static str>, name: String },
}

impl Removal {
    /// Names the removal, so the same one never runs twice at once.
    pub fn key(&self) -> String {
        match self {
            Removal::Seg(s) => format!("seg:{}", s.id),
            Removal::Presets(ids) => ids.join("+"),
            Removal::Listed { name, .. } => format!("file:{name}"),
        }
    }
}

/// The catalogue presets `ids` names, and every other one (those may hold shared files back).
fn split_presets(ids: &[String]) -> (Vec<&'static catalog::Preset>, Vec<catalog::Preset>) {
    let all = catalog::presets();
    (all.iter().filter(|p| ids.contains(&p.id())).collect(), all.iter().filter(|p| !ids.contains(&p.id())).cloned().collect())
}

/// The bytes removing `target` frees and the files it keeps because other installed models use
/// them (cheap: sizes only, no hashing).
pub fn plan(target: &Removal) -> (u64, Vec<String>) {
    let model_dir = AiSettings::load().model_dir();
    match target {
        Removal::Seg(spec) => (li_seg::installed_bytes(&AiSettings::cached_model_dir(), spec).unwrap_or(0), Vec::new()),
        Removal::Presets(ids) => {
            let (these, others) = split_presets(ids);
            let mut files = BTreeMap::new();
            let mut kept = Vec::new();
            for p in these {
                let plan = li_ai::download::removal_plan(&model_dir, p, &others);
                files.extend(plan.remove);
                kept.extend(plan.shared.into_iter().filter(|n| !kept.contains(n)).collect::<Vec<_>>());
            }
            (files.values().sum(), kept)
        }
        Removal::Listed { folders, name } => {
            (li_ai::download::listed_file(&model_dir, folders, name).and_then(|p| std::fs::metadata(p).ok()).map_or(0, |m| m.len()), Vec::new())
        }
    }
}

/// Removes `target`'s files, each through `dispose`: the bytes freed and the files kept because
/// other installed models use them or they did not match their checksum.
pub fn remove(target: &Removal, dispose: &dyn Fn(&Path) -> std::io::Result<()>) -> anyhow::Result<(u64, Vec<String>)> {
    let model_dir = AiSettings::load().model_dir();
    match target {
        Removal::Seg(spec) => li_seg::remove_bundle_with(&AiSettings::cached_model_dir(), spec, dispose).map(|b| (b, Vec::new())),
        Removal::Presets(ids) => {
            let (these, others) = split_presets(ids);
            these.into_iter().try_fold((0u64, Vec::<String>::new()), |(freed, mut kept), p| {
                let r = li_ai::download::remove_preset(&model_dir, p, &others, dispose)?;
                for n in r.shared.into_iter().chain(r.mismatched) {
                    if !kept.contains(&n) {
                        kept.push(n);
                    }
                }
                Ok((freed + r.freed, kept))
            })
        }
        Removal::Listed { folders, name } => li_ai::download::remove_listed_file(&model_dir, folders, name, dispose).map(|b| (b, Vec::new())),
    }
}
