//! The mutable component draft every kind module fills in, and id assignment.

use std::collections::BTreeMap;

use wmpcw_model::{Component, ComponentId, ComponentKind, IdentityQuality, Origin, SkipReason};

/// A component before ids are assigned.
#[derive(Clone, Debug)]
pub(crate) struct Draft {
    pub kind: ComponentKind,
    pub vendor: Option<String>,
    pub name: String,
    pub part_number: Option<String>,
    pub quantity: u32,
    pub summary: String,
    pub attrs: BTreeMap<String, String>,
    pub identity: IdentityQuality,
    pub skip: Option<SkipReason>,
    pub raw: Vec<(String, String)>,
    /// Secondary sort key ("then size"): capacity in bytes or similar.
    pub size: u64,
}

impl Draft {
    pub fn new(kind: ComponentKind) -> Self {
        Draft {
            kind,
            vendor: None,
            name: String::new(),
            part_number: None,
            quantity: 1,
            summary: String::new(),
            attrs: BTreeMap::new(),
            identity: IdentityQuality::Unknown,
            skip: None,
            raw: Vec::new(),
            size: 0,
        }
    }

    fn into_component(self, id: String) -> Component {
        Component {
            id: ComponentId::new(id),
            kind: self.kind,
            vendor: self.vendor,
            name: self.name,
            part_number: self.part_number,
            quantity: self.quantity.max(1),
            summary: self.summary,
            attrs: self.attrs,
            origin: Origin::Detected,
            identity: self.identity,
            skip: self.skip,
            raw: self.raw,
        }
    }
}

/// Readable id prefix per kind (`cpu-0`, `gpu-0`, `board`, `ram-0`, `disk-0` ...).
fn prefix(kind: ComponentKind) -> &'static str {
    match kind {
        ComponentKind::Cpu => "cpu",
        ComponentKind::Gpu => "gpu",
        ComponentKind::Motherboard => "board",
        ComponentKind::Memory => "ram",
        ComponentKind::Storage => "disk",
        ComponentKind::PowerSupply => "psu",
        ComponentKind::Cooler => "cooler",
        ComponentKind::OpticalDrive => "optical",
        ComponentKind::NetworkCard => "net",
        ComponentKind::SoundCard => "sound",
        ComponentKind::ExpansionCard => "card",
        ComponentKind::Fan => "fan",
        ComponentKind::Other => "other",
    }
}

/// Orders drafts (kind display order; within a kind priceable parts first, then by name, then
/// by size) and assigns the stable ids.
pub(crate) fn finish(mut drafts: Vec<Draft>) -> Vec<Component> {
    drafts.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| a.skip.is_some().cmp(&b.skip.is_some()))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.size.cmp(&b.size))
            .then_with(|| a.name.cmp(&b.name))
    });
    let mut counters: BTreeMap<ComponentKind, usize> = BTreeMap::new();
    let boards = drafts.iter().filter(|d| d.kind == ComponentKind::Motherboard).count();
    drafts
        .into_iter()
        .map(|d| {
            let n = counters.entry(d.kind).or_insert(0);
            let id = if d.kind == ComponentKind::Motherboard && boards == 1 {
                "board".to_string()
            } else {
                format!("{}-{}", prefix(d.kind), n)
            };
            *n += 1;
            d.into_component(id)
        })
        .collect()
}
