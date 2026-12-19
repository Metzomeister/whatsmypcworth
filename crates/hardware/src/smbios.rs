//! Raw SMBIOS table parser (pure function over bytes).
//!
//! Input is the buffer Windows returns for `GetSystemFirmwareTable('RSMB')`
//! (`RawSMBIOSData`: `u8 calling method, u8 major, u8 minor, u8 DMI revision, u32 length`,
//! then the structure table). Only model-level facts are extracted: serial numbers, asset
//! tags and the system UUID are never read.

use wmpcw_model::hardware::{RawBoard, RawMemoryModule, RawPsu, RawSystem};

/// Facts taken from the SMBIOS table.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SmbiosInfo {
    /// SMBIOS version (major, minor).
    pub version: (u8, u8),
    pub board: Option<RawBoard>,
    pub system: Option<RawSystem>,
    /// Populated processor sockets (type 4).
    pub processors: Vec<Processor>,
    /// Populated memory slots (type 17) of system-memory arrays.
    pub memory: Vec<RawMemoryModule>,
    /// Power supplies with real (non-placeholder) data (type 39).
    pub power_supplies: Vec<RawPsu>,
    /// Expansion slots with a usable PCI address (type 9).
    pub slots: Vec<Slot>,
    /// Problems found while parsing (English).
    pub warnings: Vec<String>,
}

/// One populated processor socket (type 4).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Processor {
    /// Socket name such as `LGA1700` or `AM5`, when the firmware states it.
    pub socket: Option<String>,
    pub manufacturer: Option<String>,
    /// Processor version string (usually the brand string).
    pub version: Option<String>,
    pub cores: Option<u32>,
    pub threads: Option<u32>,
}

/// PCI address of an expansion slot (type 9).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Slot {
    /// Slot label on the board, e.g. `J6B2`, `PCIEX16_1`.
    pub designation: Option<String>,
    pub segment: u16,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

/// Why a table could not be parsed at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SmbiosError {
    /// The buffer is shorter than the 8-byte `RawSMBIOSData` header.
    TooShort(usize),
    /// The header announces no structure data.
    Empty,
}

impl std::fmt::Display for SmbiosError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SmbiosError::TooShort(n) => write!(f, "SMBIOS buffer too short ({n} bytes)"),
            SmbiosError::Empty => f.write_str("SMBIOS table is empty"),
        }
    }
}

/// One structure of the table.
struct Structure<'a> {
    ty: u8,
    handle: u16,
    /// Formatted area including the 4-byte header.
    fmt: &'a [u8],
    strings: Vec<&'a [u8]>,
}

impl Structure<'_> {
    fn byte(&self, off: usize) -> Option<u8> {
        self.fmt.get(off).copied()
    }

    fn word(&self, off: usize) -> Option<u16> {
        Some(u16::from_le_bytes([self.byte(off)?, self.byte(off + 1)?]))
    }

    fn dword(&self, off: usize) -> Option<u32> {
        Some(u32::from_le_bytes([self.byte(off)?, self.byte(off + 1)?, self.byte(off + 2)?, self.byte(off + 3)?]))
    }

    /// The string referenced at `off`, decoded as Latin-1 and trimmed; `None` when absent.
    fn raw_str(&self, off: usize) -> Option<String> {
        let index = usize::from(self.byte(off)?);
        let bytes = self.strings.get(index.checked_sub(1)?)?;
        let s: String = bytes.iter().map(|&b| char::from(b)).collect();
        let s = s.trim();
        (!s.is_empty()).then(|| s.to_owned())
    }

    /// Like [`Self::raw_str`] but placeholder texts count as absent.
    fn str(&self, off: usize) -> Option<String> {
        self.raw_str(off).filter(|s| !is_placeholder(s))
    }
}

/// Texts firmware vendors leave in unset fields.
pub fn is_placeholder(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() || t.chars().all(|c| matches!(c, '0' | ' ' | '.' | '-' | '_' | 'X' | 'x' | '#' | '*')) {
        return true;
    }
    const PLACEHOLDERS: [&str; 26] = [
        "default string",
        "to be filled by o.e.m.",
        "to be filled by oem",
        "system product name",
        "system manufacturer",
        "system version",
        "system name",
        "not applicable",
        "not available",
        "not specified",
        "n/a",
        "na",
        "none",
        "unknown",
        "undefined",
        "oem",
        "o.e.m.",
        "0123456789",
        "123456789",
        "base board serial number",
        "base board product name",
        "base board manufacturer",
        "chassis manufacturer",
        "empty",
        "invalid",
        "sku",
    ];
    let lower = t.to_ascii_lowercase();
    if PLACEHOLDERS.contains(&lower.as_str()) {
        return true;
    }
    // `Type2 - Board Product Name1`, `Type1 - Family`, `Type2 - Board Version` ...
    let b = lower.as_bytes();
    b.len() > 7
        && lower.starts_with("type")
        && b.get(4).is_some_and(u8::is_ascii_digit)
        && lower.get(5..8) == Some(" - ")
}

/// Splits the structure table into structures. Stops at the end-of-table structure (127)
/// or at the first malformed structure (reported in `warnings`).
fn structures<'a>(table: &'a [u8], warnings: &mut Vec<String>) -> Vec<Structure<'a>> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + 4 <= table.len() {
        let (Some(&ty), Some(&len)) = (table.get(off), table.get(off + 1)) else { break };
        let len = usize::from(len);
        let Some(fmt) = table.get(off..off + len).filter(|_| len >= 4) else {
            warnings.push(format!("SMBIOS structure of type {ty} is truncated; table read up to it"));
            break;
        };
        let handle = read_handle(fmt);
        // String set: NUL-terminated strings, ended by an extra NUL.
        let start = off + len;
        let Some(rest) = table.get(start..) else { break };
        let Some(end) = rest.windows(2).position(|w| w == [0, 0]) else {
            warnings.push(format!("SMBIOS structure of type {ty} has an unterminated string set"));
            break;
        };
        let strings = if end == 0 {
            Vec::new()
        } else {
            rest.get(..end).map(|s| s.split(|&b| b == 0).collect()).unwrap_or_default()
        };
        out.push(Structure { ty, handle, fmt, strings });
        if ty == 127 {
            break;
        }
        off = start + end + 2;
    }
    out
}

fn read_handle(fmt: &[u8]) -> u16 {
    match (fmt.get(2), fmt.get(3)) {
        (Some(&lo), Some(&hi)) => u16::from_le_bytes([lo, hi]),
        _ => 0,
    }
}

/// Parses a `RawSMBIOSData` buffer as returned by `GetSystemFirmwareTable('RSMB')`.
pub fn parse_raw_smbios_data(raw: &[u8]) -> Result<SmbiosInfo, SmbiosError> {
    let header = raw.get(..8).ok_or(SmbiosError::TooShort(raw.len()))?;
    let (major, minor) = (header.get(1).copied().unwrap_or(0), header.get(2).copied().unwrap_or(0));
    let declared = header.get(4..8).and_then(|b| <[u8; 4]>::try_from(b).ok()).map(u32::from_le_bytes).unwrap_or(0);
    let declared = usize::try_from(declared).unwrap_or(usize::MAX);
    let body = raw.get(8..).unwrap_or_default();
    let mut info = SmbiosInfo::default();
    if declared > body.len() {
        info.warnings.push(format!(
            "SMBIOS header announces {declared} bytes but only {} were returned; parsing what is there",
            body.len()
        ));
    }
    let table = body.get(..declared.min(body.len())).unwrap_or_default();
    if table.is_empty() {
        return Err(SmbiosError::Empty);
    }
    parse_table_into(table, (major, minor), &mut info);
    Ok(info)
}

/// Parses a bare structure table (without the `RawSMBIOSData` header).
pub fn parse_table(table: &[u8], version: (u8, u8)) -> SmbiosInfo {
    let mut info = SmbiosInfo::default();
    parse_table_into(table, version, &mut info);
    info
}

fn parse_table_into(table: &[u8], version: (u8, u8), info: &mut SmbiosInfo) {
    info.version = version;
    let all = structures(table, &mut info.warnings);

    // Memory arrays that do not hold system memory (video memory, flash, cache ...).
    let non_system_arrays: Vec<u16> = all
        .iter()
        .filter(|s| s.ty == 16 && s.byte(0x05).is_some_and(|u| u != 0x03 && u != 0x02))
        .map(|s| s.handle)
        .collect();

    let mut system_seen = false;
    for s in &all {
        match s.ty {
            1 if !system_seen => {
                system_seen = true;
                info.system = Some(parse_system(s, info.system.take()));
            }
            2 if info.board.is_none() => info.board = parse_board(s),
            3 => {
                let chassis = s.byte(0x05).map(|c| c & 0x7F).filter(|&c| c != 0 && c != 0x02);
                if let Some(chassis) = chassis {
                    let system = info.system.get_or_insert_with(RawSystem::default);
                    if system.chassis_type.is_none() {
                        system.chassis_type = Some(chassis);
                    }
                }
            }
            4 => {
                if let Some(p) = parse_processor(s) {
                    info.processors.push(p);
                }
            }
            9 => {
                if let Some(slot) = parse_slot(s) {
                    info.slots.push(slot);
                }
            }
            17 => {
                let array = s.word(0x04);
                if array.is_some_and(|a| non_system_arrays.contains(&a)) {
                    continue;
                }
                match parse_memory(s) {
                    Ok(Some(m)) => info.memory.push(m),
                    Ok(None) => {}
                    Err(slot) => info.warnings.push(format!(
                        "memory module in slot {} reports no usable size and was left out",
                        slot.as_deref().unwrap_or("?")
                    )),
                }
            }
            39 => {
                if let Some(psu) = parse_psu(s) {
                    info.power_supplies.push(psu);
                }
            }
            _ => {}
        }
    }
}

fn parse_system(s: &Structure<'_>, previous: Option<RawSystem>) -> RawSystem {
    let mut system = previous.unwrap_or_default();
    system.manufacturer = s.str(0x04);
    system.product_name = s.str(0x05);
    system.family = s.str(0x1A);
    system
}

fn parse_board(s: &Structure<'_>) -> Option<RawBoard> {
    let manufacturer = s.str(0x04);
    let product = s.str(0x05);
    if manufacturer.is_none() && product.is_none() {
        return None;
    }
    Some(RawBoard {
        manufacturer: manufacturer.unwrap_or_default(),
        product: product.unwrap_or_default(),
        version: s.str(0x06),
    })
}

fn parse_processor(s: &Structure<'_>) -> Option<Processor> {
    // Status bit 6: socket populated. Processor type 3: central processor.
    let status = s.byte(0x18)?;
    if status & 0x40 == 0 {
        return None;
    }
    if s.byte(0x05).is_some_and(|t| t != 0x03 && t != 0x02 && t != 0x01) {
        return None;
    }
    let count = |short: usize, long: usize| -> Option<u32> {
        match s.byte(short)? {
            0 => None,
            0xFF => s.word(long).filter(|&n| n != 0 && n != 0xFFFF).map(u32::from),
            n => Some(u32::from(n)),
        }
    };
    let socket = match s.byte(0x19) {
        Some(0xFE) => s.str(0x30),
        Some(code) => socket_name(code).map(str::to_owned),
        None => None,
    }
    .or_else(|| s.str(0x04).filter(|d| looks_like_socket(d)));
    Some(Processor {
        socket,
        manufacturer: s.str(0x07),
        version: s.str(0x10),
        cores: count(0x23, 0x2A),
        threads: count(0x25, 0x2E),
    })
}

/// SMBIOS "processor upgrade" codes that name a socket (DSP0134 3.8, table 22).
fn socket_name(code: u8) -> Option<&'static str> {
    Some(match code {
        0x0D => "Socket 423",
        0x0E => "Socket A",
        0x0F => "Socket 478",
        0x10 => "Socket 754",
        0x11 => "Socket 940",
        0x12 => "Socket 939",
        0x13 => "mPGA604",
        0x14 => "LGA771",
        0x15 => "LGA775",
        0x16 => "Socket S1",
        0x17 => "AM2",
        0x18 => "Socket F",
        0x19 => "LGA1366",
        0x1A => "G34",
        0x1B => "AM3",
        0x1C => "C32",
        0x1D => "LGA1156",
        0x1E => "LGA1567",
        0x1F => "PGA988A",
        0x20 => "BGA1288",
        0x21 => "rPGA988B",
        0x22 => "BGA1023",
        0x23 => "BGA1224",
        0x24 => "LGA1155",
        0x25 => "LGA1356",
        0x26 => "LGA2011",
        0x27 => "FS1",
        0x28 => "FS2",
        0x29 => "FM1",
        0x2A => "FM2",
        0x2B => "LGA2011-3",
        0x2C => "LGA1356-3",
        0x2D => "LGA1150",
        0x2E => "BGA1168",
        0x2F => "BGA1234",
        0x30 => "BGA1364",
        0x31 => "AM4",
        0x32 => "LGA1151",
        0x33 => "BGA1356",
        0x34 => "BGA1440",
        0x35 => "BGA1515",
        0x36 => "LGA3647-1",
        0x37 => "SP3",
        0x38 => "SP3r2",
        0x39 => "LGA2066",
        0x3A => "BGA1392",
        0x3B => "BGA1510",
        0x3C => "BGA1528",
        0x3D => "LGA4189",
        0x3E => "LGA1200",
        0x3F => "LGA4677",
        0x40 => "LGA1700",
        0x41 => "BGA1744",
        0x42 => "BGA1781",
        0x43 => "BGA1211",
        0x44 => "BGA2422",
        0x45 => "LGA1211",
        0x46 => "LGA2422",
        0x47 => "LGA5773",
        0x48 => "BGA5773",
        0x49 => "AM5",
        0x4A => "SP5",
        0x4B => "SP6",
        0x4C => "BGA883",
        0x4D => "BGA1190",
        0x4E => "BGA4129",
        0x4F => "LGA4710",
        0x50 => "LGA7529",
        0x51 => "BGA1964",
        0x52 => "BGA1792",
        0x53 => "BGA2049",
        0x54 => "BGA2551",
        0x55 => "LGA1851",
        0x56 => "BGA2114",
        0x57 => "BGA2833",
        _ => return None,
    })
}

/// Socket designations are usually board labels (`U3E1`, `CPU 1`); accept only real names.
fn looks_like_socket(designation: &str) -> bool {
    let d = designation.to_ascii_uppercase();
    ["LGA", "AM2", "AM3", "AM4", "AM5", "FM1", "FM2", "STR", "SP3", "SP5", "SP6", "TR4", "PGA", "BGA", "SOCKET "]
        .iter()
        .any(|p| d.contains(p))
}

fn parse_slot(s: &Structure<'_>) -> Option<Slot> {
    let segment = s.word(0x0D)?;
    let bus = s.byte(0x0F)?;
    let devfn = s.byte(0x10)?;
    if segment == 0xFFFF || (bus == 0xFF && devfn == 0xFF) {
        return None;
    }
    Some(Slot { designation: s.str(0x04), segment, bus, device: devfn >> 3, function: devfn & 0x07 })
}

/// `Ok(None)` for empty slots, `Err(slot label)` for populated slots without a usable size.
fn parse_memory(s: &Structure<'_>) -> Result<Option<RawMemoryModule>, Option<String>> {
    let slot = s.str(0x10);
    let capacity_bytes = match s.word(0x0C) {
        None | Some(0) => return Ok(None),
        Some(0xFFFF) => return Err(slot),
        Some(0x7FFF) => match s.dword(0x1C).map(|mb| mb & 0x7FFF_FFFF) {
            Some(mb) if mb > 0 => u64::from(mb) << 20,
            _ => return Err(slot),
        },
        Some(size) if size & 0x8000 != 0 => u64::from(size & 0x7FFF) << 10,
        Some(size) => u64::from(size) << 20,
    };
    let speed = |short: usize, long: usize| -> Option<u32> {
        match s.word(short)? {
            0 => None,
            0xFFFF => s.dword(long).map(|v| v & 0x7FFF_FFFF).filter(|&v| v != 0),
            v => Some(u32::from(v)),
        }
    };
    Ok(Some(RawMemoryModule {
        slot,
        manufacturer: memory_manufacturer(s),
        part_number: s.str(0x1A),
        capacity_bytes,
        memory_type: s.byte(0x12).and_then(memory_type).map(str::to_owned),
        rated_speed_mts: speed(0x15, 0x54),
        configured_speed_mts: speed(0x20, 0x58),
        form_factor: s.byte(0x0E).and_then(form_factor).map(str::to_owned),
        voltage_mv: s.word(0x26).filter(|&v| v != 0).map(u32::from),
    }))
}

/// The manufacturer string, or the JEDEC name when the string is missing or a hex code.
fn memory_manufacturer(s: &Structure<'_>) -> Option<String> {
    let text = s.raw_str(0x17);
    if let Some(t) = &text {
        if let Some(name) = jedec_from_hex_text(t) {
            return Some(name.to_owned());
        }
        if !is_placeholder(t) && hex_code(t).is_none() {
            return Some(t.clone());
        }
    }
    // Module manufacturer id (SMBIOS 3.2+): low byte = bank, high byte = code.
    if let Some(id) = s.word(0x2C) {
        let [bank, code] = id.to_le_bytes();
        if let Some(name) = jedec_name(bank, code) {
            return Some(name.to_owned());
        }
    }
    None
}

/// The hex digits of a manufacturer field that holds a JEDEC code instead of a name:
/// 4 to 16 hex digits, even count, optionally with a `0x` prefix.
fn hex_code(t: &str) -> Option<&str> {
    let h = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
    (h.len() >= 4 && h.len() <= 16 && h.len().is_multiple_of(2) && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some(h)
}

/// Manufacturer fields with a JEDEC code -> JEDEC manufacturer name. Firmwares write the
/// code in two orders:
/// * continuation (bank) byte first: `80CE` (Samsung), `859B` (Crucial), `0198` (Kingston),
///   `80AD000080AD` (SK hynix);
/// * code byte first, zero padded: `CE00000000000000` (Samsung), `2C00` / `0x2C00` (Micron).
///
/// The bank-first reading is tried first; the code-first reading only when the second byte
/// is a zero bank (`00`/`80`), so a value is never guessed from two unrelated bytes.
pub fn jedec_from_hex_text(t: &str) -> Option<&'static str> {
    let h = hex_code(t.trim())?;
    let first = u8::from_str_radix(h.get(0..2)?, 16).ok()?;
    let second = u8::from_str_radix(h.get(2..4)?, 16).ok()?;
    jedec_name(first, second).or_else(|| if second & 0x7F == 0 { jedec_name(0, first) } else { None })
}

/// JEP106 name for a (continuation byte, code byte) pair as stored in SPD/SMBIOS; the odd
/// parity bit 7 of both bytes is ignored.
pub fn jedec_name(bank: u8, code: u8) -> Option<&'static str> {
    let (cc, id) = (bank & 0x7F, code & 0x7F);
    if id == 0 || id == 0x7F {
        return None;
    }
    crate::ids::jedec_name(cc, id)
}

fn memory_type(code: u8) -> Option<&'static str> {
    Some(match code {
        0x03 => "DRAM",
        0x04 => "EDRAM",
        0x05 => "VRAM",
        0x06 => "SRAM",
        0x07 => "RAM",
        0x0F => "SDRAM",
        0x10 => "SGRAM",
        0x11 => "RDRAM",
        0x12 => "DDR",
        0x13 => "DDR2",
        0x14 => "DDR2 FB-DIMM",
        0x18 => "DDR3",
        0x19 => "FBD2",
        0x1A => "DDR4",
        0x1B => "LPDDR",
        0x1C => "LPDDR2",
        0x1D => "LPDDR3",
        0x1E => "LPDDR4",
        0x1F => "Logical non-volatile device",
        0x20 => "HBM",
        0x21 => "HBM2",
        0x22 => "DDR5",
        0x23 => "LPDDR5",
        0x24 => "HBM3",
        _ => return None,
    })
}

fn form_factor(code: u8) -> Option<&'static str> {
    Some(match code {
        0x03 => "SIMM",
        0x04 => "SIP",
        0x05 => "Chip",
        0x06 => "DIP",
        0x07 => "ZIP",
        0x08 => "Proprietary Card",
        0x09 => "DIMM",
        0x0A => "TSOP",
        0x0B => "Row of chips",
        0x0C => "RIMM",
        0x0D => "SODIMM",
        0x0E => "SRIMM",
        0x0F => "FB-DIMM",
        0x10 => "Die",
        0x11 => "CAMM",
        _ => return None,
    })
}

fn parse_psu(s: &Structure<'_>) -> Option<RawPsu> {
    let manufacturer = s.str(0x07);
    let model = s.str(0x0A).or_else(|| s.str(0x06));
    let max_power_watts = s.word(0x0C).filter(|&w| w != 0 && w != 0x8000 && w != 0xFFFF).map(u32::from);
    if manufacturer.is_none() && model.is_none() {
        return None;
    }
    Some(RawPsu { manufacturer, model, max_power_watts })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &[u8] = include_bytes!("../tests/fixtures/smbios_rsmb_raw_redacted.bin");

    fn info() -> SmbiosInfo {
        parse_raw_smbios_data(FIXTURE).expect("fixture parses")
    }

    #[test]
    fn header_and_no_warnings() {
        let i = info();
        assert_eq!(i.version, (3, 6));
        assert!(i.warnings.is_empty(), "{:?}", i.warnings);
    }

    #[test]
    fn type1_system_and_type3_chassis() {
        let s = info().system.expect("system");
        assert_eq!(s.manufacturer.as_deref(), Some("Gigabyte Technology Co., Ltd."));
        assert_eq!(s.product_name.as_deref(), Some("Z790 AORUS ELITE AX"));
        assert_eq!(s.family.as_deref(), Some("Z790 MB"));
        assert_eq!(s.chassis_type, Some(3));
    }

    #[test]
    fn type2_board() {
        let b = info().board.expect("board");
        assert_eq!(b.manufacturer, "Gigabyte Technology Co., Ltd.");
        assert_eq!(b.product, "Z790 AORUS ELITE AX");
        assert_eq!(b.version, None, "`x.x` is a placeholder");
    }

    #[test]
    fn type4_processor() {
        let p = info().processors;
        assert_eq!(p.len(), 1);
        let p = &p[0];
        assert_eq!(p.socket.as_deref(), Some("LGA1700"), "upgrade code 0x40, designation U3E1 ignored");
        assert_eq!(p.version.as_deref(), Some("Intel(R) Core(TM) i5-14600K"));
        assert_eq!(p.manufacturer.as_deref(), Some("Intel(R) Corporation"));
        assert_eq!((p.cores, p.threads), (Some(14), Some(20)));
    }

    #[test]
    fn type17_memory() {
        let m = info().memory;
        assert_eq!(m.len(), 2, "two of four slots populated");
        for (module, slot) in m.iter().zip(["DDR5-A2", "DDR5-B2"]) {
            assert_eq!(module.slot.as_deref(), Some(slot));
            assert_eq!(module.capacity_bytes, 16 * 1024 * 1024 * 1024);
            assert_eq!(module.memory_type.as_deref(), Some("DDR5"));
            assert_eq!(module.form_factor.as_deref(), Some("DIMM"));
            assert_eq!(module.rated_speed_mts, Some(7600));
            assert_eq!(module.configured_speed_mts, Some(7000));
            assert_eq!(module.voltage_mv, Some(1460));
            assert_eq!(module.manufacturer.as_deref(), Some("Patriot Memory (PDP Systems)"));
            assert_eq!(module.part_number.as_deref(), Some("7600 Series"), "padding trimmed");
        }
    }

    #[test]
    fn type39_placeholder_psu_is_dropped() {
        assert!(info().power_supplies.is_empty());
    }

    #[test]
    fn type9_slots() {
        let slots = info().slots;
        let j6b2 = slots.iter().find(|s| s.designation.as_deref() == Some("J6B2")).expect("J6B2");
        assert_eq!((j6b2.segment, j6b2.bus, j6b2.device, j6b2.function), (0, 0, 1, 0));
        let chipset: Vec<_> = slots.iter().filter(|s| s.device == 28).map(|s| s.function).collect();
        assert_eq!(chipset, vec![3, 4, 5, 6]);
    }

    #[test]
    fn no_serials_or_uuid_leak() {
        let text = format!("{:?}", info());
        assert!(!text.contains("XXXX"), "redacted serial strings must never be read: {text}");
        assert!(!text.contains("9876543210"));
    }

    #[test]
    fn jedec_ids_with_parity_bits() {
        assert_eq!(jedec_name(0x85, 0x02), Some("Patriot Memory (PDP Systems)"));
        assert_eq!(jedec_from_hex_text("80CE"), Some("Samsung"));
        assert_eq!(jedec_from_hex_text("80AD"), Some("SK Hynix"));
        assert_eq!(jedec_from_hex_text("802C"), Some("Micron Technology"));
        assert_eq!(jedec_from_hex_text("859B"), Some("Crucial Technology"));
        assert_eq!(jedec_from_hex_text("0198"), Some("Kingston"));
        assert_eq!(jedec_from_hex_text("029E"), Some("Corsair"));
        assert_eq!(jedec_from_hex_text("04CD"), Some("G Skill Intl"));
        assert_eq!(jedec_from_hex_text("04EF"), Some("Team Group Inc"));
        assert_eq!(jedec_from_hex_text("04CB"), Some("A-DATA Technology"));
        assert_eq!(jedec_from_hex_text("030B"), Some("Nanya Technology"));
        assert_eq!(jedec_from_hex_text("80AD000080AD"), Some("SK Hynix"));
        assert_eq!(jedec_from_hex_text("0000"), None);
        assert_eq!(jedec_from_hex_text("Kingston"), None);
    }

    #[test]
    fn jedec_code_first_and_prefixed_forms() {
        // Laptop firmwares: code byte first, zero padded to 8 bytes, or with a `0x` prefix.
        assert_eq!(jedec_from_hex_text("CE00000000000000"), Some("Samsung"));
        assert_eq!(jedec_from_hex_text("AD00000000000000"), Some("SK Hynix"));
        assert_eq!(jedec_from_hex_text("2C00"), Some("Micron Technology"));
        assert_eq!(jedec_from_hex_text("0x2C00"), Some("Micron Technology"));
        assert_eq!(jedec_from_hex_text("0x80CE"), Some("Samsung"));
        // Not a code / not decodable: never guessed.
        assert_eq!(jedec_from_hex_text("2C0"), None);
        assert_eq!(jedec_from_hex_text("FFFFFFFFFFFFFFFFFF"), None);
        assert_eq!(jedec_from_hex_text("9801"), None);
        assert_eq!(jedec_from_hex_text("ÄÄÄÄ"), None);
    }

    #[test]
    fn code_first_hex_manufacturer_is_decoded() {
        let mut table =
            structure(&memory_device(0x4000, 0, 2, [0, 0]), &["DIMM 0", "CE00000000000000", "M471A2K43EB1-CWE"]);
        table.extend(structure(&[127, 4, 0xFF, 0xFF], &[]));
        let info = parse_table(&table, (3, 3));
        assert_eq!(info.memory.len(), 1, "{:?}", info.warnings);
        assert_eq!(info.memory[0].manufacturer.as_deref(), Some("Samsung"));
        // An undecodable hex code is hidden, not passed on as a "name".
        let mut table = structure(&memory_device(0x4000, 0, 2, [0, 0]), &["DIMM 0", "9801", "X"]);
        table.extend(structure(&[127, 4, 0xFF, 0xFF], &[]));
        assert_eq!(parse_table(&table, (3, 3)).memory[0].manufacturer, None);
    }

    /// Builds a structure: formatted bytes (header included) followed by its strings.
    fn structure(fmt: &[u8], strings: &[&str]) -> Vec<u8> {
        let mut out = fmt.to_vec();
        if strings.is_empty() {
            out.extend_from_slice(&[0, 0]);
        } else {
            for s in strings {
                out.extend_from_slice(s.as_bytes());
                out.push(0);
            }
            out.push(0);
        }
        out
    }

    fn memory_device(size: u16, ext_size: u32, manufacturer_str: u8, module_id: [u8; 2]) -> Vec<u8> {
        let mut f = vec![0u8; 0x5C];
        f[0] = 17;
        f[1] = 0x5C;
        f[0x0C..0x0E].copy_from_slice(&size.to_le_bytes());
        f[0x0E] = 0x0D; // SODIMM
        f[0x10] = 1; // locator
        f[0x12] = 0x1A; // DDR4
        f[0x15..0x17].copy_from_slice(&0xFFFFu16.to_le_bytes());
        f[0x54..0x58].copy_from_slice(&3200u32.to_le_bytes());
        f[0x17] = manufacturer_str;
        f[0x1A] = 3;
        f[0x1C..0x20].copy_from_slice(&ext_size.to_le_bytes());
        f[0x2C] = module_id[0];
        f[0x2D] = module_id[1];
        f
    }

    #[test]
    fn hex_manufacturer_extended_size_and_speed() {
        let mut table =
            structure(&memory_device(0x7FFF, 65536, 2, [0, 0]), &["ChannelA-DIMM0", "80CE", "M471A1K43DB1-CWE"]);
        table.extend(structure(&[127, 4, 0xFF, 0xFF], &[]));
        let i = parse_table(&table, (3, 3));
        let m = &i.memory[0];
        assert_eq!(m.capacity_bytes, 64 * 1024 * 1024 * 1024);
        assert_eq!(m.manufacturer.as_deref(), Some("Samsung"));
        assert_eq!(m.part_number.as_deref(), Some("M471A1K43DB1-CWE"));
        assert_eq!(m.rated_speed_mts, Some(3200), "0xFFFF -> extended speed");
        assert_eq!(m.form_factor.as_deref(), Some("SODIMM"));
        assert_eq!(m.memory_type.as_deref(), Some("DDR4"));
    }

    #[test]
    fn missing_manufacturer_falls_back_to_module_id() {
        let table = structure(&memory_device(8192, 0, 0, [0x04, 0xCD]), &["DIMM_A1", "unused", "F4-3200C16-8GVKB"]);
        let i = parse_table(&table, (3, 3));
        assert_eq!(i.memory[0].manufacturer.as_deref(), Some("G Skill Intl"));
        assert_eq!(i.memory[0].capacity_bytes, 8 << 30);
    }

    #[test]
    fn video_memory_arrays_are_skipped() {
        let mut array = vec![0u8; 0x17];
        array[0] = 16;
        array[1] = 0x17;
        array[2] = 0x40; // handle 0x0040
        array[5] = 0x04; // use: video memory
        let mut dev = memory_device(4096, 0, 0, [0, 0]);
        dev[4] = 0x40; // belongs to array 0x0040
        let mut table = structure(&array, &[]);
        table.extend(structure(&dev, &["VRAM", "x", "y"]));
        assert!(parse_table(&table, (3, 3)).memory.is_empty());
    }

    #[test]
    fn real_psu_is_kept() {
        let mut f = vec![0u8; 0x16];
        f[0] = 39;
        f[1] = 0x16;
        f[0x06] = 1;
        f[0x07] = 2;
        f[0x08] = 3; // serial: never read
        f[0x0A] = 4;
        f[0x0C..0x0E].copy_from_slice(&750u16.to_le_bytes());
        let table = structure(&f, &["PSU 1", "DELTA", "SN123456", "DPS-750AB"]);
        let i = parse_table(&table, (3, 0));
        assert_eq!(
            i.power_supplies,
            vec![RawPsu {
                manufacturer: Some("DELTA".into()),
                model: Some("DPS-750AB".into()),
                max_power_watts: Some(750)
            }]
        );
    }

    #[test]
    fn garbage_never_panics() {
        assert_eq!(parse_raw_smbios_data(&[]), Err(SmbiosError::TooShort(0)));
        assert_eq!(parse_raw_smbios_data(&[0, 3, 6, 0, 0, 0, 0, 0]), Err(SmbiosError::Empty));
        // Every prefix and a few corruptions of the real table.
        for n in 0..FIXTURE.len() {
            let _ = parse_raw_smbios_data(&FIXTURE[..n]);
        }
        let mut broken = FIXTURE.to_vec();
        for i in (8..broken.len()).step_by(7) {
            broken[i] = broken[i].wrapping_mul(31).wrapping_add(7);
            let _ = parse_raw_smbios_data(&broken);
        }
        let mut huge = FIXTURE[..8].to_vec();
        huge[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        huge.extend_from_slice(&[4, 2, 0, 0]);
        let _ = parse_raw_smbios_data(&huge);
    }

    #[test]
    fn placeholders() {
        for p in [
            "Default string",
            "To Be Filled By O.E.M.",
            "x.x",
            "0123456789",
            "Type2 - Board Product Name1",
            "   ",
            "0000",
        ] {
            assert!(is_placeholder(p), "{p}");
        }
        for real in ["Z790 AORUS ELITE AX", "1.0", "Rev 1.xx", "ASUSTeK COMPUTER INC."] {
            assert!(!is_placeholder(real), "{real}");
        }
    }
}
