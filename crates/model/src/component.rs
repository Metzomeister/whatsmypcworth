//! Identified, priceable components.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What kind of part a component is. The order of the variants is the display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ComponentKind {
    Cpu,
    Gpu,
    Motherboard,
    Memory,
    Storage,
    PowerSupply,
    Cooler,
    OpticalDrive,
    NetworkCard,
    SoundCard,
    /// Capture cards, controller cards and other add-in cards.
    ExpansionCard,
    /// Case fans, fan hubs and RGB controllers.
    Fan,
    Other,
}

impl ComponentKind {
    pub const ALL: [ComponentKind; 13] = [
        ComponentKind::Cpu,
        ComponentKind::Gpu,
        ComponentKind::Motherboard,
        ComponentKind::Memory,
        ComponentKind::Storage,
        ComponentKind::PowerSupply,
        ComponentKind::Cooler,
        ComponentKind::OpticalDrive,
        ComponentKind::NetworkCard,
        ComponentKind::SoundCard,
        ComponentKind::ExpansionCard,
        ComponentKind::Fan,
        ComponentKind::Other,
    ];

    /// Stable lower-case key for ids, file names and translations, e.g. `"cpu"`.
    pub fn key(self) -> &'static str {
        match self {
            ComponentKind::Cpu => "cpu",
            ComponentKind::Gpu => "gpu",
            ComponentKind::Motherboard => "motherboard",
            ComponentKind::Memory => "memory",
            ComponentKind::Storage => "storage",
            ComponentKind::PowerSupply => "psu",
            ComponentKind::Cooler => "cooler",
            ComponentKind::OpticalDrive => "optical",
            ComponentKind::NetworkCard => "network",
            ComponentKind::SoundCard => "sound",
            ComponentKind::ExpansionCard => "expansion",
            ComponentKind::Fan => "fan",
            ComponentKind::Other => "other",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.key() == key)
    }
}

/// Identifier of a component, unique within the current component list.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ComponentId(pub String);

impl ComponentId {
    pub fn new(id: impl Into<String>) -> Self {
        ComponentId(id.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ComponentId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where a component entry came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Origin {
    /// Read from the machine.
    Detected,
    /// Typed in by the user (parts that software cannot see, e.g. most power supplies).
    Manual,
}

/// How precisely we know which retail product this is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum IdentityQuality {
    /// Not enough information to search for a product.
    Unknown,
    /// Only the class of product is known (e.g. the GPU chip, or "32 GB DDR5-7600 kit").
    /// The cheapest matching product is a fair price.
    Generic,
    /// Brand and model name are known.
    Model,
    /// A manufacturer part number identifies the exact product.
    Exact,
}

/// Why a component is listed but not priced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SkipReason {
    /// Graphics built into the CPU or mainboard.
    IntegratedGraphics,
    /// Soldered to or part of the mainboard (onboard network, sound, controllers).
    Onboard,
    /// An OEM-only part that is not sold at retail.
    OemOnly,
    /// Not enough information to find it.
    Unidentified,
    /// The user excluded it from the total.
    ExcludedByUser,
}

/// Well-known keys of [`Component::attrs`]. Values are plain strings; numbers are decimal.
pub mod attr {
    /// Total capacity in bytes (RAM: all modules of the entry together; storage: drive size; GPU: VRAM).
    pub const CAPACITY_BYTES: &str = "capacity_bytes";
    /// RAM: number of physical modules this entry stands for.
    pub const MODULE_COUNT: &str = "module_count";
    /// RAM: capacity of one module in bytes.
    pub const MODULE_BYTES: &str = "module_bytes";
    /// RAM: `DDR4`, `DDR5` ...
    pub const MEMORY_TYPE: &str = "memory_type";
    /// RAM: rated speed in MT/s.
    pub const SPEED_MTS: &str = "speed_mts";
    /// RAM: `DIMM` or `SODIMM`.
    pub const FORM_FACTOR: &str = "form_factor";
    /// GPU: chip name without board partner, e.g. `Radeon RX 9070 XT`.
    pub const CHIP: &str = "chip";
    /// Storage: `NVMe`, `SATA`, `SAS`, `USB`.
    pub const INTERFACE: &str = "interface";
    /// Storage: `SSD` or `HDD`.
    pub const MEDIA: &str = "media";
    /// CPU / mainboard socket.
    pub const SOCKET: &str = "socket";
    pub const CORES: &str = "cores";
    pub const THREADS: &str = "threads";
    /// PSU: rated power in watts.
    pub const WATTS: &str = "watts";
    /// Mainboard chipset, e.g. `Z790`.
    pub const CHIPSET: &str = "chipset";
}

/// One line of the component list: a part (or several identical parts) that can be priced.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Component {
    pub id: ComponentId,
    pub kind: ComponentKind,
    /// Canonical brand, e.g. `ASUS`, `Samsung`, `G.Skill`.
    pub vendor: Option<String>,
    /// Display name including the brand, e.g. `ASUS Prime Radeon RX 9070 XT OC`.
    pub name: String,
    /// Manufacturer part number when the hardware reveals one.
    pub part_number: Option<String>,
    /// Number of retail units to buy (a 2-module RAM kit is quantity 1).
    pub quantity: u32,
    /// Short specification line for the UI, e.g. `14 cores · 20 threads · LGA1700`.
    pub summary: String,
    /// Machine-readable facts used for matching, see [`attr`].
    pub attrs: BTreeMap<String, String>,
    pub origin: Origin,
    pub identity: IdentityQuality,
    /// `Some` when the component is shown but must not be priced.
    pub skip: Option<SkipReason>,
    /// Raw strings as read from the machine, for the details view (label, value).
    pub raw: Vec<(String, String)>,
}

impl Component {
    pub fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.get(key).map(String::as_str)
    }

    pub fn attr_u64(&self, key: &str) -> Option<u64> {
        self.attr(key)?.parse().ok()
    }

    pub fn is_priceable(&self) -> bool {
        self.skip.is_none()
    }
}

/// How specific a search query is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum QueryKind {
    /// A manufacturer part number. A hit is the exact product.
    PartNumber,
    /// Brand plus model name.
    Model,
    /// Only the product class (e.g. GPU chip); many products match and the cheapest is taken.
    Generic,
}

/// One search to try on a price platform.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SearchQuery {
    pub text: String,
    pub kind: QueryKind,
}

impl SearchQuery {
    pub fn new(text: impl Into<String>, kind: QueryKind) -> Self {
        SearchQuery { text: text.into(), kind }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_keys_roundtrip_and_are_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for kind in ComponentKind::ALL {
            assert!(seen.insert(kind.key()), "duplicate key {}", kind.key());
            assert_eq!(ComponentKind::from_key(kind.key()), Some(kind));
        }
        assert_eq!(ComponentKind::from_key("nope"), None);
    }
}
