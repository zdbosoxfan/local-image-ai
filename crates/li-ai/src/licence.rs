//! Whether a model file's outputs may be used for paid client work. One table of licences
//! (`families/licences.json`) and the `licence_id`s on the built-in profiles' presets, components,
//! file variants and families decide it. Only built-in data counts: a downloaded or user-edited
//! profile can never clear a file. A run is as open as its strictest file.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;

use crate::arch::FileKind;
use crate::family::{FileSpec, Registry, Role};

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
    fn strictness(&self) -> (u8, u64) {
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
/// when `file` has one). Empty when the file is unreviewed.
pub fn licences(file: &FileSpec) -> Vec<&'static Licence> {
    let ix = index();
    let mut ids = licence_ids(ix, file);
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter().filter_map(|id| ix.table.licences.get(id)).collect()
}

/// The verdict for `file`: its strictest licence record, or [`ClientUse::Unreviewed`].
pub fn client_use(file: &FileSpec) -> ClientUse {
    licences(file).into_iter().map(|l| &l.verdict).max_by_key(|v| v.strictness()).cloned().unwrap_or(ClientUse::Unreviewed)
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
    let pins: Vec<&str> = families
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
        .collect();
    if !pins.is_empty() || !matches!(file.role, Role::Unet | Role::Checkpoint) {
        return pins;
    }
    // Main weights someone installed: a known variant's name pattern, else the family the name
    // identifies.
    let variants: Vec<&str> = families
        .iter()
        .flat_map(|f| &f.file_overrides)
        .filter(|o| o.patterns.iter().any(|p| crate::inventory::pattern_matches(p, name)))
        .filter_map(|o| o.licence_id.as_deref())
        .collect();
    if !variants.is_empty() {
        return variants;
    }
    let arch = crate::identify::identify(name, FileKind::DiffusionModel, None, &ix.registry).arch;
    arch.and_then(|id| ix.registry.family(&id)).and_then(|f| f.licence_id.as_deref()).into_iter().collect()
}
