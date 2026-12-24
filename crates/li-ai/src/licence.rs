//! Whether a model file's outputs may be used for paid client work. One table of licences
//! (`families/licences.json`, with the official file names it lists) and the `licence_id`s on the
//! built-in profiles' presets and components decide it. Only built-in data counts: a downloaded or
//! user-edited profile can never clear a file. Main weights count only as a pinned file or an
//! official file name; a fine-tune or merge named like a known family is unreviewed, since its
//! name cannot show what it was trained on or merged with. A LoRA with no record of its own takes
//! the verdict of the base detection names for it (`lora_bases`). A run is as open as its
//! strictest file.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;

use crate::arch::FileKind;
use crate::detect::{Gen, generation};
use crate::family::{FileSpec, Registry, Role};
use crate::identify::Identity;

/// The client-work verdict for a file.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientUse {
    Cleared,
    /// Only while the owner's yearly company revenue stays under this many US dollars.
    ClearedUnder {
        revenue_usd: u64,
    },
    /// Reviewers disagree on the licence; the owner accepted it in this decision record.
    OwnerAccepted {
        adr: String,
    },
    Barred,
    /// No licence record covers the file: not cleared for client work, but still runnable.
    #[serde(skip)]
    Unreviewed,
}

impl ClientUse {
    /// Higher is stricter; a lower revenue threshold is stricter than a higher one.
    pub fn strictness(&self) -> (u8, u64) {
        match self {
            Self::Cleared => (0, 0),
            Self::ClearedUnder { revenue_usd } => (1, u64::MAX - revenue_usd),
            Self::OwnerAccepted { .. } => (2, 0),
            Self::Unreviewed => (3, 0),
            Self::Barred => (4, 0),
        }
    }
}

/// One licence record.
#[derive(Debug, Deserialize)]
pub struct Licence {
    pub name: String,
    pub url: String,
    pub verdict: ClientUse,
    /// A known risk the verdict does not settle (training-data terms, a disputed clause).
    pub caveat: Option<String>,
}

#[derive(Deserialize)]
struct Table {
    licences: BTreeMap<String, Licence>,
    /// On-device model id (`li_seg::MODELS`) → licence id.
    on_device: BTreeMap<String, String>,
    /// File names published in an official release, for files Local Image does not pin.
    official: Vec<Official>,
    /// Base architectures (`crate::identify` ids) whose LoRAs take the base's licence.
    lora_bases: Vec<LoraBase>,
}

#[derive(Deserialize)]
struct LoraBase {
    arch: String,
    /// The base's size or variant when the licence depends on it (`4b`, `9b`).
    variant: Option<String>,
    licence: String,
}

#[derive(Deserialize)]
struct Official {
    licence: String,
    names: Vec<String>,
}

struct Index {
    table: Table,
    registry: Registry,
    mirrors: Vec<crate::companions::Mirror>,
}

fn index() -> &'static Index {
    static INDEX: OnceLock<Index> = OnceLock::new();
    INDEX.get_or_init(|| {
        let raw = crate::family::EMBEDDED.iter().map(|(id, json)| ((*id).to_owned(), serde_json::from_str(json).expect("built-in profile parses"))).collect();
        let runtime: crate::companions::Runtime = serde_json::from_str(crate::companions::EMBEDDED_RUNTIME).expect("built-in runtime.json parses");
        Index {
            table: serde_json::from_str(include_str!("../families/licences.json")).expect("built-in licences.json parses"),
            registry: Registry { families: crate::family::build_tolerant(&raw).0, ..Default::default() },
            mirrors: runtime.mirrors,
        }
    })
}

/// The licence records that cover `file`, matched by name (and by SHA-256 against pinned files
/// when `file` has one), or for a LoRA with none, its base's from `detected`. Empty when the file
/// is unreviewed.
pub fn licences(file: &FileSpec, detected: Option<&Identity>) -> Vec<&'static Licence> {
    let ix = index();
    let mut ids = licence_ids(ix, file);
    if ids.is_empty()
        && let Some(base) = detected.filter(|d| d.kind == FileKind::Lora)
    {
        ids = base_licence_ids(ix, base);
    }
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter().filter_map(|id| ix.table.licences.get(id)).collect()
}

/// The licence of the model whose prompt enhancer `file` is, when the enhancer has no record of its
/// own.
pub fn enhanced_model(file: &FileSpec) -> Option<&'static Licence> {
    if !crate::browser::hf::is_prompt_enhancer(&file.name) || !licences(file, None).is_empty() {
        return None;
    }
    let Gen::Known(arch) = generation(&file.name) else { return None };
    let table = &index().table;
    table.lora_bases.iter().find(|b| b.arch == arch && b.variant.is_none()).and_then(|b| table.licences.get(&b.licence))
}

/// The verdict for `file`: its strictest licence record, or [`ClientUse::Unreviewed`].
pub fn client_use(file: &FileSpec, detected: Option<&Identity>) -> ClientUse {
    strictest(licences(file, detected).into_iter().map(|l| l.verdict.clone()))
}

/// The strictest of `verdicts`, as a run is as open as its strictest file;
/// [`ClientUse::Unreviewed`] when there are none.
pub fn strictest(verdicts: impl IntoIterator<Item = ClientUse>) -> ClientUse {
    verdicts.into_iter().max_by_key(ClientUse::strictness).unwrap_or(ClientUse::Unreviewed)
}

/// A base of unknown size matches every size, so the strictest applies. A bare substring guess
/// from the name (evidence exactly "file name": "bernie" holds "ernie") names no base.
fn base_licence_ids<'a>(ix: &'a Index, base: &Identity) -> Vec<&'a str> {
    let Some(arch) = base.arch.as_deref().filter(|_| base.evidence != "file name") else { return Vec::new() };
    ix.table
        .lora_bases
        .iter()
        .filter(|b| b.arch == arch && (b.variant.is_none() || base.variant.is_none() || b.variant == base.variant))
        .map(|b| b.licence.as_str())
        .collect()
}

fn licence_ids<'a>(ix: &'a Index, file: &FileSpec) -> Vec<&'a str> {
    let name = file.name.replace('\\', "/");
    let name = name.rsplit('/').next().unwrap_or(&name);
    let pinned = |pin: &FileSpec| {
        pin.name.eq_ignore_ascii_case(name)
            && (file.sha256.is_empty()
                || pin.sha256.eq_ignore_ascii_case(&file.sha256)
                || pin.compatible.iter().any(|(_, s)| s.eq_ignore_ascii_case(&file.sha256)))
    };
    let on_device: Vec<&str> = ix
        .table
        .on_device
        .iter()
        .filter(|(id, _)| crate::catalog::on_device_files(id).is_some_and(|f| f.installed.iter().chain(&f.package).any(pinned)))
        .map(|(_, licence)| licence.as_str())
        .collect();
    if !on_device.is_empty() {
        return on_device;
    }
    let families = &ix.registry.families;
    // Encoders and VAEs have their own licences: a shared VAE is not bound by each preset using it.
    if matches!(file.role, Role::Clip | Role::Clip2 | Role::Clip3 | Role::Clip4 | Role::Vae) {
        let stem = crate::stem::stem_key(name).key;
        let ids: Vec<&str> = families
            .iter()
            .flat_map(|f| f.components.iter().chain(f.file_overrides.iter().flat_map(|o| o.components.iter().flatten())))
            .filter(|c| {
                c.names.iter().any(|n| n.eq_ignore_ascii_case(name))
                    || c.download.as_ref().is_some_and(pinned)
                    || c.stems.contains(&stem)
                    || c.patterns.iter().any(|p| crate::inventory::pattern_matches(p, name))
            })
            .filter_map(|c| c.licence_id.as_deref())
            .collect();
        if !ids.is_empty() {
            return ids;
        }
    }
    families
        .iter()
        .flat_map(|f| f.models.iter().flat_map(|m| &m.presets))
        .filter(|p| p.files.iter().any(pinned))
        .filter_map(|p| p.licence_id.as_deref())
        .chain(
            ix.mirrors
                .iter()
                .filter(|m| m.name.eq_ignore_ascii_case(name) && (file.sha256.is_empty() || m.sha256.eq_ignore_ascii_case(&file.sha256)))
                .filter_map(|m| m.licence_id.as_deref()),
        )
        .chain(ix.table.official.iter().filter(|o| o.names.iter().any(|n| n.eq_ignore_ascii_case(name))).map(|o| o.licence.as_str()))
        .collect()
}
