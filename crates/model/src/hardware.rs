//! Raw hardware facts as the scanner reads them from the machine.
//!
//! Nothing in here is cleaned up or interpreted beyond decoding binary ids into names.
//! Turning these facts into priceable [`crate::component::Component`]s is the job of the
//! `wmpcw-identify` crate.
//!
//! Privacy rule: these structs must never carry serial numbers, UUIDs, MAC addresses,
//! container ids or PnP instance-id suffixes. Only model-level identity is kept.

use crate::component::ComponentKind;
use serde::{Deserialize, Serialize};

/// Everything the scanner found, plus how long it took.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HardwareSnapshot {
    pub cpus: Vec<RawCpu>,
    pub board: Option<RawBoard>,
    pub system: Option<RawSystem>,
    pub memory: Vec<RawMemoryModule>,
    pub gpus: Vec<RawGpu>,
    pub disks: Vec<RawDisk>,
    /// PCI functions that may be separately bought parts (network, sound, capture, storage
    /// controllers ...). Chipset plumbing (bridges, SMBus, system devices) is not listed.
    pub pci: Vec<RawPciDevice>,
    /// USB devices that sit inside the case (AIO pumps, fan/RGB hubs, smart PSUs, onboard
    /// controllers). External peripherals are not listed.
    pub usb: Vec<RawUsbDevice>,
    /// Power supplies the firmware describes (SMBIOS type 39) with real data. Usually empty.
    pub power_supplies: Vec<RawPsu>,
    pub optical: Vec<RawOptical>,
    /// Wall-clock duration of the scan in milliseconds.
    pub scan_ms: f32,
    /// Human-readable problems that did not stop the scan (English).
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RawCpu {
    /// CPUID brand string, e.g. `Intel(R) Core(TM) i5-14600K`.
    pub brand: String,
    /// CPUID vendor, e.g. `GenuineIntel`, `AuthenticAMD`.
    pub vendor: String,
    pub family: u32,
    pub model: u32,
    pub stepping: u32,
    /// Socket designation from SMBIOS type 4, e.g. `LGA1700`, `AM5`.
    pub socket: Option<String>,
    pub cores: Option<u32>,
    pub threads: Option<u32>,
}

/// Baseboard (SMBIOS type 2).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RawBoard {
    pub manufacturer: String,
    pub product: String,
    pub version: Option<String>,
}

/// Whole-system identity (SMBIOS types 1 and 3). Lets us recognise laptops and OEM pre-builts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RawSystem {
    pub manufacturer: Option<String>,
    pub product_name: Option<String>,
    pub family: Option<String>,
    /// SMBIOS chassis type byte (3 = desktop, 9/10/14 = laptop/notebook/sub-notebook ...).
    pub chassis_type: Option<u8>,
}

/// One populated memory slot (SMBIOS type 17).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RawMemoryModule {
    /// Slot label, e.g. `DIMM_A2`.
    pub slot: Option<String>,
    /// Manufacturer name: the SMBIOS string, or the name resolved from the JEDEC id when the
    /// string is missing or a hex code.
    pub manufacturer: Option<String>,
    /// Part number, trimmed. May be a non-identifying marketing string.
    pub part_number: Option<String>,
    pub capacity_bytes: u64,
    /// `DDR3`, `DDR4`, `DDR5`, `LPDDR5` ...
    pub memory_type: Option<String>,
    /// Rated (XMP/EXPO/SPD maximum) speed in MT/s.
    pub rated_speed_mts: Option<u32>,
    /// Speed the module currently runs at in MT/s.
    pub configured_speed_mts: Option<u32>,
    /// `DIMM`, `SODIMM` ...
    pub form_factor: Option<String>,
    pub voltage_mv: Option<u32>,
}

/// PCI identity of a device, taken from its hardware id.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PciIds {
    pub vendor: u16,
    pub device: u16,
    pub subsys_vendor: u16,
    pub subsys_device: u16,
    pub revision: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RawGpu {
    /// Name as the driver reports it, e.g. `AMD Radeon RX 9070 XT`.
    pub name: String,
    pub ids: Option<PciIds>,
    /// Dedicated video memory in bytes (64-bit source, not the capped WMI value).
    pub vram_bytes: Option<u64>,
    /// Chip name from the PCI id database, when known.
    pub chip_name: Option<String>,
    /// Board partner derived from the subsystem vendor id, e.g. `ASUS`, `MSI`, `Sapphire`.
    pub board_vendor: Option<String>,
    /// Exact card name from the PCI id database subsystem entry, when it has one,
    /// e.g. `Prime Radeon RX 9070 XT OC Edition`.
    pub card_name: Option<String>,
    /// `true` for graphics built into the CPU or mainboard.
    pub integrated: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DiskBus {
    Nvme,
    Sata,
    Sas,
    Usb,
    Raid,
    #[default]
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DiskMedia {
    Ssd,
    Hdd,
    #[default]
    Unknown,
}

/// A fixed internal drive.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RawDisk {
    /// Model string, e.g. `Samsung SSD 970 EVO Plus 1TB`, `WDS100T3X0C-00SJG0`.
    pub model: String,
    pub vendor: Option<String>,
    pub firmware: Option<String>,
    pub size_bytes: u64,
    pub bus: DiskBus,
    pub media: DiskMedia,
}

/// A PCI function that could be an add-in card.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RawPciDevice {
    /// Windows device setup class, e.g. `Net`, `MEDIA`, `SCSIAdapter`.
    pub class: String,
    /// Friendly name from the driver.
    pub name: String,
    pub manufacturer: Option<String>,
    pub ids: PciIds,
    /// `true` when the device is soldered to the mainboard or part of the chipset/CPU
    /// (not a separately bought part).
    pub onboard: bool,
    /// Names from the PCI id database.
    pub vendor_name: Option<String>,
    pub device_name: Option<String>,
    pub subsystem_name: Option<String>,
    /// What kind of part this would be if it is priced.
    pub kind_hint: Option<ComponentKind>,
}

/// A product recognised from a table of well-known USB ids (smart PSUs, AIO coolers, hubs).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KnownDevice {
    pub kind: ComponentKind,
    pub vendor: String,
    /// Product or product-family name, e.g. `HX1000i`, `Kraken X (X53, X63 or X73)`.
    pub model: String,
    /// `true` when `model` names one exact product, `false` for a family of products.
    pub exact: bool,
}

/// A USB device located inside the case.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RawUsbDevice {
    pub vid: u16,
    pub pid: u16,
    pub name: String,
    pub manufacturer: Option<String>,
    pub known: Option<KnownDevice>,
}

/// Power supply as described by the firmware. Only present when the data is real.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RawPsu {
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub max_power_watts: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RawOptical {
    pub model: String,
}
