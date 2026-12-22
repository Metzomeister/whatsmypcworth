//! Pure decisions over device facts: id parsing, onboard vs add-in for PCI functions,
//! internal vs external for USB devices, integrated graphics, part kinds.
//!
//! Rules follow research/hardware-detect/NOTES.md §2.4, §2.6 and §2.7.

use crate::smbios::Slot;
use wmpcw_model::ComponentKind;
use wmpcw_model::hardware::PciIds;

/// The "local machine" device container: devices Windows considers part of the PC itself.
pub const MACHINE_CONTAINER: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];

/// Value of `tag` (e.g. `VEN_`) in an id: the `len` characters after it, when they are hex.
fn hex_field(id: &str, tag: &str, len: usize) -> Option<u32> {
    let upper = id.to_ascii_uppercase();
    let start = upper.find(tag)? + tag.len();
    let s = upper.get(start..start + len)?;
    if !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(s, 16).ok()
}

/// `PCI\VEN_1002&DEV_7550&SUBSYS_061A1043&REV_C0` -> ids (subsystem `ssssvvvv`: the last four
/// hex digits are the subsystem vendor).
pub fn pci_ids_from_hardware_id(id: &str) -> Option<PciIds> {
    if !id.get(..4)?.eq_ignore_ascii_case("PCI\\") {
        return None;
    }
    let vendor = u16::try_from(hex_field(id, "VEN_", 4)?).ok()?;
    let device = u16::try_from(hex_field(id, "DEV_", 4)?).ok()?;
    let subsys = hex_field(id, "SUBSYS_", 8).unwrap_or(0);
    let revision = hex_field(id, "REV_", 2).and_then(|r| u8::try_from(r).ok()).unwrap_or(0);
    Some(PciIds {
        vendor,
        device,
        subsys_vendor: u16::try_from(subsys & 0xFFFF).unwrap_or(0),
        subsys_device: u16::try_from(subsys >> 16).unwrap_or(0),
        revision,
    })
}

/// The most specific `ids` with all fields filled from a list of hardware ids.
pub fn best_pci_ids<'a>(hardware_ids: impl IntoIterator<Item = &'a str>) -> Option<PciIds> {
    hardware_ids
        .into_iter()
        .filter_map(pci_ids_from_hardware_id)
        .max_by_key(|i| (i.subsys_vendor != 0, i.revision != 0))
}

/// PCI class code (base, sub, prog-if) from compatible ids such as `PCI\CC_040380`.
pub fn class_code<'a>(compatible_ids: impl IntoIterator<Item = &'a str>) -> Option<(u8, u8, Option<u8>)> {
    let mut best: Option<(u8, u8, Option<u8>)> = None;
    for id in compatible_ids {
        let upper = id.to_ascii_uppercase();
        let Some(pos) = upper.find("CC_") else { continue };
        let digits: String =
            upper.get(pos + 3..).unwrap_or_default().chars().take_while(char::is_ascii_hexdigit).collect();
        let byte = |i: usize| digits.get(i..i + 2).and_then(|s| u8::from_str_radix(s, 16).ok());
        let (Some(base), Some(sub)) = (byte(0), byte(2)) else { continue };
        let prog = byte(4);
        if best.is_none_or(|b| b.2.is_none() && prog.is_some()) {
            best = Some((base, sub, prog));
        }
    }
    best
}

/// USB vendor / product id and whether the id is one interface of a composite device
/// (`USB\VID_048D&PID_5702&MI_00`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbId {
    pub vid: u16,
    pub pid: u16,
    pub interface: bool,
}

pub fn usb_id_from_hardware_id(id: &str) -> Option<UsbId> {
    if !id.get(..4)?.eq_ignore_ascii_case("USB\\") {
        return None;
    }
    let vid = u16::try_from(hex_field(id, "VID_", 4)?).ok()?;
    let pid = u16::try_from(hex_field(id, "PID_", 4)?).ok()?;
    let interface = id.to_ascii_uppercase().contains("&MI_");
    Some(UsbId { vid, pid, interface })
}

/// A PCI location path such as `PCIROOT(0)#PCI(1C02)#PCI(0000)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PciPath {
    pub root: u32,
    /// (device, function) of every hop from the root complex down to the function.
    pub hops: Vec<(u8, u8)>,
}

impl PciPath {
    pub fn parse(path: &str) -> Option<PciPath> {
        let mut parts = path.split('#');
        let root = parts.next()?.strip_prefix("PCIROOT(")?.strip_suffix(')')?;
        let root = u32::from_str_radix(root, 16).ok()?;
        let mut hops = Vec::new();
        for part in parts {
            let hex = part.strip_prefix("PCI(")?.strip_suffix(')')?;
            if hex.len() != 4 {
                return None;
            }
            let device = u8::from_str_radix(hex.get(..2)?, 16).ok()?;
            let function = u8::from_str_radix(hex.get(2..)?, 16).ok()?;
            hops.push((device, function));
        }
        (!hops.is_empty()).then_some(PciPath { root, hops })
    }

    /// The first path of a `LocationPaths` list that is a PCI path.
    pub fn from_list<'a>(paths: impl IntoIterator<Item = &'a str>) -> Option<PciPath> {
        paths.into_iter().find_map(PciPath::parse)
    }

    /// The canonical text of the first `n` hops.
    pub fn prefix_text(&self, n: usize) -> String {
        let mut s = format!("PCIROOT({:X})", self.root);
        for (d, f) in self.hops.iter().take(n) {
            s.push_str(&format!("#PCI({d:02X}{f:02X})"));
        }
        s
    }

    /// Integrated in the CPU or chipset: directly on the root bus, no bridge in between.
    pub fn on_root_bus(&self) -> bool {
        self.hops.len() == 1
    }

    /// Same physical device as `other` (same path up to the last hop's device number):
    /// e.g. the HDMI audio function next to a graphics function on one card.
    pub fn same_device(&self, other: &PciPath) -> bool {
        self.root == other.root
            && self.hops.len() == other.hops.len()
            && self
                .hops
                .split_last()
                .zip(other.hops.split_last())
                .is_some_and(|((a, pa), (b, pb))| pa == pb && a.0 == b.0)
    }
}

/// What is known about the slots of the board.
pub struct SlotInfo<'a> {
    pub slots: &'a [Slot],
}

impl<'a> SlotInfo<'a> {
    /// Slot data that deserves trust. Many firmwares fill type-9 addresses with zeros or
    /// stale numbers; trusting such data would turn every add-in card into "onboard" (rule 3
    /// of [`is_onboard`]) and hide it from pricing. The table is therefore used only when at
    /// least one slot address (other than `00:00.0`, the host bridge, which is never a slot)
    /// is a PCI function that is present right now (`present(bus, device, function)`), i.e.
    /// the firmware demonstrably uses the same numbering as Windows. Otherwise the slots are
    /// ignored and the subsystem-vendor rule decides.
    pub fn checked(slots: &'a [Slot], present: &dyn Fn(u8, u8, u8) -> bool) -> SlotInfo<'a> {
        let trusted = slots
            .iter()
            .filter(|s| (s.bus, s.device, s.function) != (0, 0, 0))
            .any(|s| present(s.bus, s.device, s.function));
        SlotInfo { slots: if trusted { slots } else { &[] } }
    }

    pub fn usable(&self) -> bool {
        !self.slots.is_empty()
    }

    /// Whether any node on the path (with its bus number, where known) is a slot address.
    /// `bus_of(prefix_len)` returns the bus number of the node formed by the first
    /// `prefix_len` hops.
    pub fn in_slot(&self, path: &PciPath, bus_of: &dyn Fn(usize) -> Option<u8>) -> bool {
        (1..=path.hops.len()).any(|n| {
            let Some(&(device, function)) = path.hops.get(n - 1) else { return false };
            let bus = bus_of(n).or_else(|| (n == 1 && path.root == 0).then_some(0));
            let Some(bus) = bus else { return false };
            self.slots.iter().any(|s| s.bus == bus && s.device == device && s.function == function)
        })
    }
}

/// Onboard (soldered / part of chipset or CPU) vs add-in card for one PCI function:
/// 1. directly on the root bus -> onboard;
/// 2. a node of its path is an SMBIOS type-9 slot -> add-in;
/// 3. the board has trusted slot data ([`SlotInfo::checked`]) but none matched -> onboard;
/// 4. no (trusted) slot data: AMD chipset functions (vendor 1022) or subsystem vendor = mainboard
///    vendor -> onboard (not for display),
///    else add-in.
pub fn is_onboard(
    path: Option<&PciPath>,
    slots: &SlotInfo<'_>,
    bus_of: &dyn Fn(usize) -> Option<u8>,
    ids: &PciIds,
    is_display: bool,
    board_pci_vendor: Option<u16>,
) -> bool {
    if let Some(path) = path {
        if path.on_root_bus() {
            return true;
        }
        if slots.usable() {
            return !slots.in_slot(path, bus_of);
        }
    }
    // AMD (1022) chipset and CPU functions are never add-in cards, whatever subsystem id a bridge gives them.
    !is_display && (ids.vendor == 0x1022 || board_pci_vendor.is_some_and(|v| v != 0 && v == ids.subsys_vendor))
}

/// A bare Wi-Fi module (class 02/80, subsystem id of the chip maker itself). Boards and laptops
/// come with such an M.2 module, so without slot data it counts as part of the board; adapter
/// cards of a brand carry that brand's subsystem id.
pub fn is_wifi_module(class: Option<(u8, u8, Option<u8>)>, ids: &PciIds) -> bool {
    matches!(class, Some((0x02, 0x80, _))) && ids.vendor != 0 && ids.vendor == ids.subsys_vendor
}

/// PCI vendor id used by a mainboard maker for its onboard devices' subsystem ids.
pub fn board_pci_vendor(manufacturer: &str) -> Option<u16> {
    let m = manufacturer.to_ascii_lowercase();
    let table: &[(&str, u16)] = &[
        ("gigabyte", 0x1458),
        ("asustek", 0x1043),
        ("asus", 0x1043),
        ("micro-star", 0x1462),
        ("msi", 0x1462),
        ("asrock", 0x1849),
        ("biostar", 0x1565),
        ("evga", 0x3842),
        ("supermicro", 0x15d9),
        ("super micro", 0x15d9),
        ("dell", 0x1028),
        ("hewlett", 0x103c),
        ("hp", 0x103c),
        ("lenovo", 0x17aa),
        ("acer", 0x1025),
        ("fujitsu", 0x1734),
        ("intel", 0x8086),
        ("colorful", 0x7377),
        ("apple", 0x106b),
        ("samsung", 0x144d),
        ("toshiba", 0x1179),
        ("dynabook", 0x1179),
        ("medion", 0x17c0),
        ("zotac", 0x19da),
        ("nzxt", 0x1e71),
        ("microsoft", 0x1414),
    ];
    let words: Vec<&str> =
        m.split(|c: char| !c.is_ascii_alphanumeric() && c != '-').filter(|w| !w.is_empty()).collect();
    table.iter().find(|(name, _)| if name.contains(' ') { m.contains(name) } else { words.contains(name) }).map(|e| e.1)
}

/// Short brand of a graphics card's board partner from the subsystem vendor id.
pub fn board_partner(subsys_vendor: u16) -> Option<&'static str> {
    Some(match subsys_vendor {
        0x1043 => "ASUS",
        0x1462 => "MSI",
        0x1458 => "Gigabyte",
        0x3842 => "EVGA",
        0x19da => "Zotac",
        0x1569 => "Palit",
        0x10b0 => "Gainward",
        0x1da2 | 0x174b => "Sapphire",
        0x148c => "PowerColor",
        0x1682 => "XFX",
        0x1849 => "ASRock",
        0x196e => "PNY",
        0x1b4c => "KFA2/Galax",
        0x10de => "NVIDIA",
        0x1002 => "AMD",
        0x8086 => "Intel",
        0x1acc => "Point of View",
        0x1787 => "HIS",
        0x7377 => "Colorful",
        0x107d => "Leadtek",
        0x1554 => "Prolink",
        0x1d05 => "Tongfang",
        0x1028 => "Dell",
        0x103c => "HP",
        0x17aa => "Lenovo",
        0x1025 => "Acer",
        0x106b => "Apple",
        0x1642 => "Bitland",
        0x172f => "Sparkle",
        0x1bd4 => "Inspur",
        0x152d => "Quanta",
        0x1b0a => "Pegatron",
        0x16f3 => "Jetway",
        _ => return None,
    })
}

/// Integrated graphics: on the root bus (Intel iGPU at 0:2.0), or an AMD APU / Intel
/// integrated adapter recognised by its driver name.
pub fn is_integrated_gpu(path: Option<&PciPath>, vendor: u16, name: &str) -> bool {
    if path.is_some_and(PciPath::on_root_bus) {
        return true;
    }
    let n = name.to_ascii_lowercase();
    match vendor {
        // AMD APUs: `AMD Radeon(TM) Graphics`, `AMD Radeon(TM) Vega 8 Graphics`,
        // `AMD Radeon(TM) RX Vega 10 Graphics`, `AMD Radeon 780M Graphics`; discrete cards
        // are `Radeon RX 9070 XT`, `Radeon RX Vega 64`, `Radeon Pro WX 3200 Graphics` ...
        // Some APUs carry no `Graphics` word: `AMD Radeon(TM) 610M`, `Radeon 8060S`; discrete
        // mobile chips always say `RX` (`Radeon RX 7600M XT`) or `Pro` (`Radeon Pro 5500M`).
        0x1002 => {
            let padded = format!(" {n} ");
            let workstation = [" pro ", "firepro", "instinct"].iter().any(|m| padded.contains(m));
            let rx = padded.contains(" rx ");
            let apu_number = n.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| {
                let b = w.as_bytes();
                let digits = b.len().saturating_sub(1);
                matches!((digits, b.last()), (3, Some(b'm')) | (4, Some(b's')))
                    && b.get(..digits).is_some_and(|d| d.iter().all(u8::is_ascii_digit))
            });
            (n.contains("graphics") || apu_number) && !workstation && (!rx || n.contains("vega"))
        }
        // Intel: discrete Arc cards are `Arc(TM) A770`, `Arc(TM) B580`; iGPUs are `UHD`,
        // `Iris`, `HD Graphics` and the plain `Arc(TM) Graphics` of Core Ultra CPUs.
        0x8086 => {
            let model_number = n.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| {
                let b = w.as_bytes();
                b.len() >= 4
                    && matches!(b.first(), Some(b'a' | b'b' | b'c'))
                    && b.get(1..).is_some_and(|d| d.iter().all(u8::is_ascii_digit))
            });
            // `Iris Xe MAX` (DG1) is a discrete laptop chip.
            !(n.contains("arc") && model_number) && !n.contains("data center") && !n.contains("xe max")
        }
        // Server-board BMC graphics and virtual machines' display adapters.
        0x1a03 | 0x1414 | 0x15ad | 0x80ee | 0x1234 | 0x1b36 | 0x1af4 => true,
        0x102b => n.contains("g200"),
        _ => false,
    }
}

/// Name of Windows' inbox fallback driver instead of the card (`Microsoft Basic Display
/// Adapter`, `Microsoft Basisanzeigeadapter`, `Standard VGA Graphics Adapter`): shown when no
/// graphics driver is installed. Such a name says nothing about the card and, for an Intel
/// Arc card, would even make it look integrated.
pub fn is_generic_gpu_name(name: &str, vendor: u16) -> bool {
    let n = name.trim().to_lowercase();
    n.is_empty()
        || (vendor != 0x1414 && n.starts_with("microsoft"))
        || ["standard", "generic", "generisch"].iter().any(|g| n.contains(g))
}

/// Microsoft Basic Render Driver and other software adapters.
pub fn is_software_adapter(vendor: u16, device: u16) -> bool {
    vendor == 0x1414 && (device == 0x008C || device == 0x008D)
}

/// What a PCI function would be as a bought part, from its class code and Windows class.
/// `None` for functions that are never separate parts (bridges, system peripherals, NVMe
/// drives which are counted as disks, graphics which are listed as GPUs).
pub fn pci_kind(class: Option<(u8, u8, Option<u8>)>, setup_class: Option<&str>, vendor: u16) -> Option<ComponentKind> {
    const CAPTURE_VENDORS: [u16; 9] = [0x12ab, 0x1cd7, 0x1461, 0xbdbd, 0xf1d0, 0x0070, 0x13eb, 0x4444, 0x1805];
    if let Some((base, sub, _)) = class {
        return match (base, sub) {
            (0x03, _) => None,
            (0x01, 0x08) => None, // NVMe: the drive itself, listed under disks
            (0x01, _) => Some(ComponentKind::ExpansionCard),
            (0x02, _) | (0x0D, _) => Some(ComponentKind::NetworkCard),
            (0x04, 0x01) | (0x04, 0x03) if !CAPTURE_VENDORS.contains(&vendor) => Some(ComponentKind::SoundCard),
            (0x04, _) => Some(ComponentKind::ExpansionCard),
            (0x0C, 0x00) | (0x0C, 0x03) => Some(ComponentKind::ExpansionCard),
            _ => None,
        };
    }
    match setup_class.map(str::to_ascii_lowercase).as_deref() {
        Some("net") => Some(ComponentKind::NetworkCard),
        Some("media") if !CAPTURE_VENDORS.contains(&vendor) => Some(ComponentKind::SoundCard),
        Some("media" | "camera" | "image" | "scsiadapter" | "hdc" | "usb" | "1394") => {
            Some(ComponentKind::ExpansionCard)
        }
        _ => None,
    }
}

/// Whether a PCI function is (or may be) a graphics adapter.
pub fn is_display(class: Option<(u8, u8, Option<u8>)>, setup_class: Option<&str>) -> bool {
    match class {
        Some((base, _, _)) => base == 0x03,
        None => setup_class.is_some_and(|c| c.eq_ignore_ascii_case("display")),
    }
}

/// Internal USB device: Windows puts it in the machine's own container (internal headers,
/// onboard controllers), or it is a known in-case part (some boards declare header ports
/// as external, so the table wins).
pub fn usb_is_internal(in_local_machine_container: Option<bool>, container: Option<[u8; 16]>, known: bool) -> bool {
    known || in_local_machine_container == Some(true) || container == Some(MACHINE_CONTAINER)
}

/// Text from Windows that is only a generic placeholder (`(Standard USB Host Controller)`).
pub fn is_generic_text(s: &str) -> bool {
    let t = s.trim();
    t.is_empty() || (t.starts_with('(') && t.ends_with(')'))
}

/// Whether a driver's manufacturer text names the maker of the device: drops generic class
/// texts (`(Standard system devices)`, `Standardmäßiger SATA AHCI-Controller`,
/// `Generic USB xHCI Host Controller`), Microsoft's inbox drivers, and copies of the name.
pub fn is_real_manufacturer(manufacturer: &str, name: Option<&str>, vendor: u16) -> bool {
    let m = manufacturer.trim().to_lowercase();
    if is_generic_text(&m) || name.is_some_and(|n| n.trim().eq_ignore_ascii_case(manufacturer.trim())) {
        return false;
    }
    if vendor != 0x1414 && m.starts_with("microsoft") {
        return false;
    }
    !["standard", "generic", "generisch", "générique", "genérico", "generico"].iter().any(|g| m.contains(g))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pci_hardware_ids() {
        let ids = pci_ids_from_hardware_id("PCI\\VEN_1002&DEV_7550&SUBSYS_061A1043&REV_C0").expect("ids");
        assert_eq!(
            ids,
            PciIds { vendor: 0x1002, device: 0x7550, subsys_vendor: 0x1043, subsys_device: 0x061A, revision: 0xC0 }
        );
        let short = pci_ids_from_hardware_id("PCI\\VEN_8086&DEV_7A4D").expect("short");
        assert_eq!((short.subsys_vendor, short.revision), (0, 0));
        assert_eq!(pci_ids_from_hardware_id("USB\\VID_048D&PID_5702"), None);
        assert_eq!(pci_ids_from_hardware_id("PCI\\VEN_10&DEV_7550"), None);
        assert_eq!(pci_ids_from_hardware_id("PC"), None);
        let best = best_pci_ids([
            "PCI\\VEN_10EC&DEV_8125&SUBSYS_E0001458&REV_05",
            "PCI\\VEN_10EC&DEV_8125&SUBSYS_E0001458",
            "PCI\\VEN_10EC&DEV_8125&CC_020000",
        ])
        .expect("best");
        assert_eq!((best.subsys_device, best.revision), (0xE000, 5));
    }

    #[test]
    fn class_codes() {
        let ids = ["PCI\\VEN_8086&DEV_7A50&REV_11", "PCI\\VEN_8086&CC_040380", "PCI\\VEN_8086&CC_0403", "PCI\\CC_0403"];
        assert_eq!(class_code(ids), Some((0x04, 0x03, Some(0x80))));
        assert_eq!(class_code(["PCI\\CC_0200"]), Some((0x02, 0x00, None)));
        assert_eq!(class_code(["PCI\\VEN_1"]), None);
    }

    #[test]
    fn usb_ids() {
        assert_eq!(
            usb_id_from_hardware_id("USB\\VID_048D&PID_5702&REV_0001"),
            Some(UsbId { vid: 0x048d, pid: 0x5702, interface: false })
        );
        assert_eq!(
            usb_id_from_hardware_id("USB\\VID_048D&PID_5702&MI_01"),
            Some(UsbId { vid: 0x048d, pid: 0x5702, interface: true })
        );
        assert_eq!(usb_id_from_hardware_id("USB\\ROOT_HUB30"), None);
        assert_eq!(usb_id_from_hardware_id("HID\\VID_046D&PID_C52B"), None);
    }

    #[test]
    fn location_paths() {
        let p = PciPath::parse("PCIROOT(0)#PCI(1C02)#PCI(0000)").expect("path");
        assert_eq!(p.hops, vec![(0x1C, 2), (0, 0)]);
        assert!(!p.on_root_bus());
        assert_eq!(p.prefix_text(1), "PCIROOT(0)#PCI(1C02)");
        assert!(PciPath::parse("PCIROOT(0)#PCI(1403)").expect("cnvi").on_root_bus());
        assert_eq!(PciPath::parse("ACPI(_SB_)#ACPI(PC00)"), None);
        assert_eq!(PciPath::parse("PCIROOT(0)#PCI(14)"), None);
        let list = ["ACPI(_SB_)#ACPI(PC00)#ACPI(PEG1)", "PCIROOT(0)#PCI(0100)#PCI(0000)"];
        assert_eq!(PciPath::from_list(list).map(|p| p.hops.len()), Some(2));
        let gpu = PciPath::parse("PCIROOT(0)#PCI(0100)#PCI(0000)#PCI(0000)#PCI(0000)").expect("gpu");
        let hdmi = PciPath::parse("PCIROOT(0)#PCI(0100)#PCI(0000)#PCI(0000)#PCI(0001)").expect("hdmi");
        let other = PciPath::parse("PCIROOT(0)#PCI(0100)#PCI(0000)#PCI(0000)#PCI(0100)").expect("other");
        assert!(gpu.same_device(&hdmi));
        assert!(!gpu.same_device(&other));
    }

    fn this_pc_slots() -> Vec<Slot> {
        let slot = |name: &str, device, function| Slot {
            designation: Some(name.into()),
            segment: 0,
            bus: 0,
            device,
            function,
        };
        vec![slot("J6B2", 1, 0), slot("J6B1", 28, 3), slot("J6D1", 28, 4), slot("J7B1", 28, 5), slot("J8B4", 28, 6)]
    }

    #[test]
    fn onboard_rules_on_this_pc() {
        let slots = this_pc_slots();
        let info = SlotInfo { slots: &slots };
        let no_bus = |_: usize| None;
        let gigabyte = board_pci_vendor("Gigabyte Technology Co., Ltd.");
        assert_eq!(gigabyte, Some(0x1458));
        let realtek =
            PciIds { vendor: 0x10ec, device: 0x8125, subsys_vendor: 0x1458, subsys_device: 0xe000, revision: 5 };
        let nic = PciPath::parse("PCIROOT(0)#PCI(1C02)#PCI(0000)").expect("nic");
        assert!(is_onboard(Some(&nic), &info, &no_bus, &realtek, false, gigabyte), "NIC behind a non-slot root port");
        let gpu_ids =
            PciIds { vendor: 0x1002, device: 0x7550, subsys_vendor: 0x1043, subsys_device: 0x061a, revision: 0xc0 };
        let gpu = PciPath::parse("PCIROOT(0)#PCI(0100)#PCI(0000)#PCI(0000)#PCI(0000)").expect("gpu");
        assert!(!is_onboard(Some(&gpu), &info, &no_bus, &gpu_ids, true, gigabyte), "card in slot J6B2");
        let wifi =
            PciIds { vendor: 0x8086, device: 0x7a70, subsys_vendor: 0x8086, subsys_device: 0x0094, revision: 0x11 };
        let cnvi = PciPath::parse("PCIROOT(0)#PCI(1403)").expect("cnvi");
        assert!(is_onboard(Some(&cnvi), &info, &no_bus, &wifi, false, gigabyte));
        // A sound card in the x1 slot J6B1 (root port 28.3).
        let card = PciIds { vendor: 0x1102, device: 0x0012, subsys_vendor: 0x1102, subsys_device: 0x0051, revision: 0 };
        let x1 = PciPath::parse("PCIROOT(0)#PCI(1C03)#PCI(0000)").expect("x1");
        assert!(!is_onboard(Some(&x1), &info, &no_bus, &card, false, gigabyte));
    }

    #[test]
    fn slot_matched_on_downstream_bus() {
        // Firmware that records the card's own bus/dev/fn (bus 5, 0.0) instead of the root port.
        let slots = vec![Slot { designation: None, segment: 0, bus: 5, device: 0, function: 0 }];
        let info = SlotInfo { slots: &slots };
        let path = PciPath::parse("PCIROOT(0)#PCI(1C04)#PCI(0000)").expect("path");
        let bus_of = |n: usize| if n == 2 { Some(5) } else { Some(0) };
        assert!(info.in_slot(&path, &bus_of));
        let bus_of_other = |n: usize| if n == 2 { Some(6) } else { Some(0) };
        assert!(!info.in_slot(&path, &bus_of_other));
    }

    #[test]
    fn onboard_without_slot_data() {
        let none = SlotInfo { slots: &[] };
        let no_bus = |_: usize| None;
        let path = PciPath::parse("PCIROOT(0)#PCI(1C02)#PCI(0000)").expect("path");
        let board_nic =
            PciIds { vendor: 0x10ec, device: 0x8125, subsys_vendor: 0x1043, subsys_device: 0x87d7, revision: 5 };
        assert!(is_onboard(Some(&path), &none, &no_bus, &board_nic, false, Some(0x1043)));
        // ASUS board + ASUS graphics card: the subsystem rule must not apply to display.
        let asus_gpu =
            PciIds { vendor: 0x1002, device: 0x7550, subsys_vendor: 0x1043, subsys_device: 0x061a, revision: 0 };
        assert!(!is_onboard(Some(&path), &none, &no_bus, &asus_gpu, true, Some(0x1043)));
        let intel_card =
            PciIds { vendor: 0x8086, device: 0x1528, subsys_vendor: 0x8086, subsys_device: 0x0001, revision: 1 };
        assert!(!is_onboard(Some(&path), &none, &no_bus, &intel_card, false, Some(0x1043)));
        assert!(!is_onboard(None, &none, &no_bus, &intel_card, false, None));
        // AMD chipset SATA controller of a B550 board: ASMedia subsystem id, still onboard.
        let amd_chipset =
            PciIds { vendor: 0x1022, device: 0x43eb, subsys_vendor: 0x1b21, subsys_device: 0x1062, revision: 0 };
        assert!(is_onboard(Some(&path), &none, &no_bus, &amd_chipset, false, Some(0x1043)));
    }

    #[test]
    fn bare_wifi_modules_belong_to_the_board() {
        let ids =
            |subsys_vendor| PciIds { vendor: 0x8086, device: 0x2723, subsys_vendor, subsys_device: 0x84, revision: 1 };
        assert!(is_wifi_module(Some((0x02, 0x80, Some(0))), &ids(0x8086)));
        assert!(!is_wifi_module(Some((0x02, 0x80, Some(0))), &ids(0x1043)), "a branded adapter card");
        assert!(!is_wifi_module(Some((0x02, 0x00, Some(0))), &ids(0x8086)), "a wired network card");
    }

    #[test]
    fn board_vendors() {
        assert_eq!(board_pci_vendor("ASUSTeK COMPUTER INC."), Some(0x1043));
        assert_eq!(board_pci_vendor("Micro-Star International Co., Ltd."), Some(0x1462));
        assert_eq!(board_pci_vendor("ASRock"), Some(0x1849));
        assert_eq!(board_pci_vendor("HP"), Some(0x103c));
        assert_eq!(board_pci_vendor("Super Micro Computer, Inc."), Some(0x15d9));
        assert_eq!(board_pci_vendor("Shipment"), None, "no substring matches such as `hp` in `Shipment`");
    }

    #[test]
    fn partners() {
        assert_eq!(board_partner(0x1043), Some("ASUS"));
        assert_eq!(board_partner(0x1da2), Some("Sapphire"));
        assert_eq!(board_partner(0xffff), None);
    }

    #[test]
    fn integrated_graphics() {
        let igpu = PciPath::parse("PCIROOT(0)#PCI(0200)").expect("igpu");
        assert!(is_integrated_gpu(Some(&igpu), 0x8086, "Intel(R) UHD Graphics 770"));
        let apu = PciPath::parse("PCIROOT(0)#PCI(0801)#PCI(0000)").expect("apu");
        assert!(is_integrated_gpu(Some(&apu), 0x1002, "AMD Radeon(TM) Graphics"));
        assert!(is_integrated_gpu(None, 0x1002, "AMD Radeon 780M Graphics"));
        assert!(is_integrated_gpu(None, 0x1002, "AMD Radeon(TM) Vega 8 Graphics"));
        assert!(is_integrated_gpu(None, 0x1002, "AMD Radeon(TM) RX Vega 10 Graphics"));
        assert!(!is_integrated_gpu(None, 0x1002, "Radeon RX Vega 64"));
        assert!(is_integrated_gpu(None, 0x1a03, "ASPEED Graphics Family(WDDM)"));
        assert!(is_integrated_gpu(None, 0x15ad, "VMware SVGA 3D"));
        let slot = PciPath::parse("PCIROOT(0)#PCI(0100)#PCI(0000)").expect("slot");
        assert!(!is_integrated_gpu(Some(&slot), 0x1002, "AMD Radeon RX 9070 XT"));
        assert!(!is_integrated_gpu(Some(&slot), 0x1002, "AMD Radeon Pro W7900 Graphics"));
        assert!(!is_integrated_gpu(Some(&slot), 0x8086, "Intel(R) Arc(TM) B580 Graphics"));
        assert!(!is_integrated_gpu(Some(&slot), 0x8086, "Intel(R) Arc(TM) A770 Graphics"));
        assert!(is_integrated_gpu(None, 0x8086, "Intel(R) Arc(TM) Graphics"));
        assert!(!is_integrated_gpu(Some(&slot), 0x10de, "NVIDIA GeForce RTX 4070"));
        // APUs without the word `Graphics`, and discrete chips that look alike.
        assert!(is_integrated_gpu(Some(&apu), 0x1002, "AMD Radeon(TM) 610M"));
        assert!(is_integrated_gpu(Some(&apu), 0x1002, "AMD Radeon(TM) 8060S Graphics"));
        assert!(!is_integrated_gpu(Some(&slot), 0x1002, "AMD Radeon RX 7600M XT"));
        assert!(!is_integrated_gpu(Some(&slot), 0x1002, "AMD Radeon Pro 5500M"));
        assert!(!is_integrated_gpu(Some(&slot), 0x1002, "AMD Radeon RX 6500 XT"));
        assert!(!is_integrated_gpu(Some(&slot), 0x8086, "Intel(R) Iris(R) Xe MAX Graphics"));
        // A driverless Arc card named by pci.ids.
        assert!(!is_integrated_gpu(Some(&slot), 0x8086, "DG2 [Arc A770]"));
    }

    #[test]
    fn generic_gpu_names() {
        assert!(is_generic_gpu_name("Microsoft Basic Display Adapter", 0x8086));
        assert!(is_generic_gpu_name("Microsoft Basisanzeigeadapter", 0x10de));
        assert!(is_generic_gpu_name("Standard VGA Graphics Adapter", 0x1002));
        assert!(is_generic_gpu_name("  ", 0x1002));
        assert!(!is_generic_gpu_name("Microsoft Hyper-V Video", 0x1414));
        assert!(!is_generic_gpu_name("AMD Radeon RX 9070 XT", 0x1002));
        assert!(!is_generic_gpu_name("VMware SVGA 3D", 0x15ad));
    }

    #[test]
    fn slot_data_is_trusted_only_when_it_matches_present_functions() {
        let slots = this_pc_slots();
        // This PC: J6B2 (00:01.0, the x16 root port) exists; the root ports of the empty x1
        // slots (00:1C.3-6) are hidden by the firmware.
        let present = |b: u8, d: u8, f: u8| (b, d, f) == (0, 1, 0) || (b, d, f) == (0, 0x1c, 2);
        assert!(SlotInfo::checked(&slots, &present).usable());
        // Firmware that writes 00:00.0 (or numbers that exist nowhere) into every slot.
        let zeros = vec![Slot { designation: None, segment: 0, bus: 0, device: 0, function: 0 }; 4];
        let everything = |_: u8, _: u8, _: u8| true;
        assert!(!SlotInfo::checked(&zeros, &everything).usable());
        let stale = vec![Slot { designation: None, segment: 0, bus: 0x40, device: 3, function: 0 }];
        assert!(!SlotInfo::checked(&stale, &present).usable());
        // With untrusted slot data, a sound card behind a bridge is an add-in card again.
        let info = SlotInfo::checked(&stale, &present);
        let card = PciIds { vendor: 0x1102, device: 0x0012, subsys_vendor: 0x1102, subsys_device: 0x0051, revision: 0 };
        let path = PciPath::parse("PCIROOT(0)#PCI(1C03)#PCI(0000)").expect("path");
        assert!(!is_onboard(Some(&path), &info, &|_| None, &card, false, Some(0x1458)));
    }

    #[test]
    fn kinds() {
        assert_eq!(pci_kind(Some((0x02, 0x00, None)), Some("Net"), 0x10ec), Some(ComponentKind::NetworkCard));
        assert_eq!(pci_kind(Some((0x04, 0x03, Some(0))), Some("System"), 0x8086), Some(ComponentKind::SoundCard));
        assert_eq!(pci_kind(Some((0x04, 0x80, None)), Some("MEDIA"), 0x12ab), Some(ComponentKind::ExpansionCard));
        assert_eq!(pci_kind(Some((0x01, 0x08, Some(2))), Some("SCSIAdapter"), 0x144d), None);
        assert_eq!(pci_kind(Some((0x01, 0x06, Some(1))), Some("HDC"), 0x8086), Some(ComponentKind::ExpansionCard));
        assert_eq!(pci_kind(Some((0x06, 0x04, None)), Some("System"), 0x8086), None);
        assert_eq!(pci_kind(Some((0x03, 0x00, None)), Some("Display"), 0x1002), None);
        assert_eq!(pci_kind(None, Some("Net"), 0x10ec), Some(ComponentKind::NetworkCard));
        assert_eq!(pci_kind(None, Some("System"), 0x8086), None);
    }

    #[test]
    fn driver_manufacturers() {
        assert!(is_real_manufacturer("Realtek", Some("Realtek Gaming 2.5GbE Family Controller"), 0x10ec));
        assert!(is_real_manufacturer("Intel Corporation", None, 0x8086));
        assert!(!is_real_manufacturer("Microsoft", None, 0x8086));
        assert!(!is_real_manufacturer("Generischer USB-xHCI-Hostcontroller", None, 0x8086));
        let sata = "Standardmäßiger SATA AHCI- Controller";
        assert!(!is_real_manufacturer(sata, Some(sata), 0x8086));
        assert!(!is_real_manufacturer("(Standard system devices)", None, 0x8086));
    }

    #[test]
    fn usb_internal_rule() {
        assert!(usb_is_internal(Some(true), None, false));
        assert!(usb_is_internal(None, Some(MACHINE_CONTAINER), false));
        assert!(!usb_is_internal(Some(false), Some([7; 16]), false));
        assert!(usb_is_internal(Some(false), Some([7; 16]), true), "known table wins");
    }
}
