//! Drives (notes §5.5): model strings -> brand, model, manufacturer part number.

use wmpcw_model::component::attr;
use wmpcw_model::hardware::{DiskBus, DiskMedia, RawDisk, RawOptical};
use wmpcw_model::{ComponentKind, IdentityQuality, SkipReason};

use crate::build::Draft;
use crate::text::{clean, collapse_ws, fmt_cap, re, remove, title_case, tokens};
use crate::vendor;

/// A recognised drive model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DriveModel {
    pub vendor: Option<String>,
    /// Display name including the brand: `Samsung 970 EVO Plus 1TB`, `WD WD10EZEX`.
    pub name: String,
    /// Manufacturer part number (or its retail prefix, e.g. Samsung `MZ-V7S1T0`).
    pub mpn: Option<String>,
    /// OEM-only drive: the reason.
    pub oem: Option<String>,
    /// The naming was not recognised.
    pub unknown: bool,
    /// The model string looks cut off (a 16-character SCSI field): the series suffix is missing.
    pub truncated: bool,
}

/// Decimal GB from a byte size, snapped to the common marketed sizes when within 8 %.
pub(crate) fn bytes_to_gb(bytes: u64) -> u64 {
    const COMMON: [u64; 33] = [
        16, 32, 60, 64, 120, 128, 160, 240, 250, 256, 320, 480, 500, 512, 640, 750, 800, 960, 1000, 1500, 2000, 3000,
        4000, 5000, 6000, 8000, 10000, 12000, 14000, 16000, 18000, 20000, 24000,
    ];
    let gb = bytes as f64 / 1e9;
    let best = COMMON.iter().copied().min_by(|a, b| {
        let da = (gb - *a as f64).abs() / *a as f64;
        let db = (gb - *b as f64).abs() / *b as f64;
        da.total_cmp(&db)
    });
    match best {
        Some(b) if (gb - b as f64).abs() / (b as f64) < 0.08 => b,
        _ => gb.round() as u64,
    }
}

/// Samsung retail series -> manufacturer part number prefix (capacity code appended).
const SAMSUNG_SERIES: &[(&str, &str)] = &[
    ("970 EVO PLUS", "MZ-V7S"),
    ("970 EVO", "MZ-V7E"),
    ("970 PRO", "MZ-V7P"),
    ("980 PRO", "MZ-V8P"),
    ("980", "MZ-V8V"),
    ("990 PRO", "MZ-V9P"),
    ("990 EVO PLUS", "MZ-V9S"),
    ("990 EVO", "MZ-V9E"),
    ("960 EVO", "MZ-V6E"),
    ("960 PRO", "MZ-V6P"),
    ("850 EVO", "MZ-75E"),
    ("860 EVO", "MZ-76E"),
    ("860 PRO", "MZ-76P"),
    ("860 QVO", "MZ-76Q"),
    ("870 EVO", "MZ-77E"),
    ("870 QVO", "MZ-77Q"),
    ("9100 PRO", "MZ-VAP"),
];

fn samsung_cap_code(gb: u64) -> Option<&'static str> {
    Some(match gb {
        250 => "250",
        500 => "500",
        1000 => "1T0",
        2000 => "2T0",
        4000 => "4T0",
        8000 => "8T0",
        _ => return None,
    })
}

fn samsung_oem_equivalent(pn: &str) -> Option<&'static str> {
    const T: &[(&str, &str)] = &[
        ("MZVLB", "970 EVO class (PM981)"),
        ("MZVL2", "980 PRO class (PM9A1)"),
        ("MZVL4", "990 PRO class (PM9C1/PM9E1)"),
        ("MZVLW", "960 EVO class (PM961)"),
        ("MZVLQ", "980 class (PM991)"),
        ("MZ7LH", "883 DCT class (PM883)"),
        ("MZALQ", "PM991"),
    ];
    T.iter().find(|(p, _)| pn.starts_with(p)).map(|(_, e)| *e)
}

fn cap_str(gb: Option<u64>) -> String {
    gb.map(fmt_cap).unwrap_or_default()
}

fn with_cap(s: &str, gb: Option<u64>) -> String {
    collapse_ws(&format!("{s} {}", cap_str(gb)))
}

/// Recognises a drive model string. `gb` is the drive size in decimal GB, if known.
pub(crate) fn parse(raw_model: &str, gb: Option<u64>) -> DriveModel {
    let Some(s) = clean(raw_model) else {
        return DriveModel { name: "Unknown drive".into(), unknown: true, ..Default::default() };
    };
    let s = remove(re!(r"(?i)\s+(SCSI Disk Device|ATA Device|NVMe Device|SATA Disk Device)$"), &s);
    let s = remove(re!(r"^(?i)ATA\s+"), &s);
    let up = s.to_ascii_uppercase();
    let dm = |vendor: &str, name: String, mpn: Option<String>| DriveModel {
        vendor: Some(vendor.to_string()),
        name,
        mpn,
        oem: None,
        unknown: false,
        truncated: false,
    };

    // Samsung retail: "Samsung SSD 970 EVO Plus 1TB", "Samsung SSD 990 PRO with Heatsink 2TB"
    if let Some(c) = re!(r"^SAMSUNG SSD (\d{3,4})\s*(EVO PLUS|EVO|PRO PLUS|PRO|QVO)?\b").captures(&up) {
        let series = collapse_ws(&format!("{} {}", &c[1], c.get(2).map_or("", |m| m.as_str())));
        // No suffix and no capacity: the 16-character SCSI inquiry field cut "... 980 PRO 1TB" off.
        // "980" would then be priced as the cheaper non-PRO drive, so leave the choice to the user.
        if c.get(2).is_none() && !re!(r"\d+\s*(GB|TB)\b").is_match(&up) {
            return DriveModel {
                vendor: Some("Samsung".into()),
                name: format!("Samsung SSD {}", &c[1]),
                mpn: None,
                oem: None,
                unknown: true,
                truncated: true,
            };
        }
        let gb = gb.or_else(|| {
            re!(r"(\d+)\s*(GB|TB)\b").captures(&up).and_then(|m| {
                let n: u64 = m[1].parse().ok()?;
                Some(if &m[2] == "TB" { n.saturating_mul(1000) } else { n })
            })
        });
        let mpn = SAMSUNG_SERIES
            .iter()
            .find(|(k, _)| *k == series)
            .and_then(|(_, p)| gb.and_then(samsung_cap_code).map(|code| format!("{p}{code}")));
        let disp = series.replace("PLUS", "Plus");
        return dm("Samsung", with_cap(&format!("Samsung {disp}"), gb), mpn);
    }
    // Samsung OEM: "SAMSUNG MZVLB512HAJQ-000L7"
    if let Some(c) = re!(r"^(?:SAMSUNG\s+)?(MZ[0-9A-Z]{3,5}(?:\d{3}|\dT\d)[0-9A-Z]{4,5}-[0-9A-Z]{5})$").captures(&up) {
        let pn = c[1].to_string();
        let mut d = dm("Samsung", format!("Samsung {pn}"), Some(pn.clone()));
        d.oem = Some(match samsung_oem_equivalent(&pn) {
            Some(e) => format!("Samsung OEM drive, retail equivalent {e}"),
            None => "Samsung OEM drive".into(),
        });
        return d;
    }
    // WD HDDs and SATA/NVMe SSDs by part number: "WDC WD10EZEX-08WN4A0", "WDS100T3X0C-00SJG0"
    if let Some(c) = re!(r"^(?:WDC\s+)?(WDS?\d{2,4}[A-Z0-9]{3,8})(?:-[0-9A-Z]{1,7})?$").captures(&up) {
        let pn = c[1].to_string();
        return dm("WD", format!("WD {pn}"), Some(pn));
    }
    // WD retail NVMe by name: "WD_BLACK SN850X 1000GB", "WD Blue SN570 1TB"
    if let Some(c) = re!(r"^(?:WDC\s+)?WD[_ ]?(BLACK|BLUE|GREEN|RED)\s+(SN\d{3,4}[A-Z]?)\b").captures(&up) {
        let line = if &c[1] == "BLACK" { "WD_BLACK".to_string() } else { format!("WD {}", title_case(&c[1])) };
        return dm("WD", with_cap(&format!("{line} {}", &c[2]), gb), None);
    }
    if let Some(c) = re!(r"^(?:WDC\s+|WD\s+)?PC\s+(SN\d{3,4}|SN\w+)\b").captures(&up) {
        let mut d = dm("WD", with_cap(&format!("WD PC {}", &c[1]), gb), None);
        d.oem = Some(format!("WD OEM drive (PC {}), not sold at retail", &c[1]));
        return d;
    }
    // Seagate: "ST2000DM008-2FR102", truncated "ST2000DM008-2FR1"
    if let Some(c) = re!(r"^(ST\d{3,5}[A-Z]{2}\d{3,4}[A-Z]?)(?:-[0-9A-Z]{1,6})?$").captures(&up) {
        let pn = c[1].to_string();
        return dm("Seagate", format!("Seagate {pn}"), Some(pn));
    }
    if let Some(c) = re!(r"^SEAGATE\s+(.*?)\s+(Z[APL]\d{3,4}[A-Z]{2}\w+)$").captures(&up) {
        return dm("Seagate", format!("Seagate {}", title_case(&c[1])), Some(c[2].to_string()));
    }
    // Toshiba: "TOSHIBA DT01ACA100"
    if let Some(c) = re!(r"^TOSHIBA\s+([A-Z0-9]{6,12})$").captures(&up) {
        return dm("Toshiba", format!("Toshiba {}", &c[1]), Some(c[1].to_string()));
    }
    // Kingston: "KINGSTON SNV2S1000G" -> "SNV2S/1000G" (retail numbers contain a slash)
    let kingston = re!(
        r"^KINGSTON\s+(S[A-Z0-9]+?)((?:120|128|240|250|256|480|500|512|960|1000|1024|2000|2048|3840|4000|4096|7680|8000)G)$"
    );
    if let Some(c) = kingston.captures(&up) {
        let mpn = format!("{}/{}", &c[1], &c[2]);
        return dm("Kingston", format!("Kingston {mpn}"), Some(mpn));
    }
    // Crucial: the model is the retail number
    if let Some(c) = re!(r"^(?:CRUCIAL[_ ])?(CT\d{3,4}[A-Z0-9]+SSD\d|CT\d{3,4}[A-Z]\d[A-Z0-9]*)$").captures(&up) {
        let pn = c[1].to_string();
        return dm("Crucial", format!("Crucial {pn}"), Some(pn));
    }
    if let Some(c) = re!(r"^INTEL\s+(SSD[A-Z0-9]{8,12})$").captures(&up) {
        return dm("Intel", format!("Intel {}", &c[1]), Some(c[1].to_string()));
    }
    if let Some(c) = re!(r"^(SHGP\d{2}-\d{3,4}G[A-Z]?)").captures(&up) {
        return dm("SK hynix", format!("SK hynix {}", &c[1]), Some(c[1].to_string()));
    }
    if re!(r"^(SKHYNIX|SK HYNIX|HFS|HFM)").is_match(&up) {
        let model = remove(re!(r"(?i)^(SKHYNIX_|SK HYNIX\s+)"), &s);
        let mut d = dm("SK hynix", format!("SK hynix {model}"), None);
        d.oem = Some("SK hynix OEM drive, no retail part number".into());
        return d;
    }
    if re!(r"^(MICRON[_ ]|MTFD)").is_match(&up) {
        let model = remove(re!(r"(?i)^MICRON[_ ]"), &s).replace('_', " ");
        let mut d = dm("Micron", format!("Micron {model}"), None);
        d.oem = Some("Micron OEM drive, no retail part number".into());
        return d;
    }
    if re!(r"^(KBG|KXG|BG\d|THNSN|KIOXIA\s+KBG)").is_match(&up) || (up.contains("KIOXIA") && !up.contains("EXCERIA")) {
        let mut d = dm("Kioxia", format!("Kioxia {}", remove(re!(r"(?i)\bKIOXIA\b"), &s)), None);
        d.oem = Some("Kioxia OEM client drive, no retail part number".into());
        return d;
    }
    let generic = re!(
        r"(?i)^(Lexar|ADATA|XPG|Patriot|PNY|Corsair|Sabrent|Netac|TEAM|Teamgroup|Gigabyte|Seagate|SanDisk|Transcend|Fanxiang|KIOXIA|Solidigm|Silicon Power|Verbatim|Intenso|Hikvision|Acer|Kingston|Samsung|WD|Crucial|Toshiba|MSI|Corsair|Kingspec|Goodram|Apacer|Inland|Micron|Biwin|Lenovo|Mushkin|Teclast|Hiksemi|Fikwot|Orico)\b[\s_]*(?:SSD\s+)?(.*)$"
    );
    if let Some(c) = generic.captures(&s) {
        let brand = vendor::canon(&c[1]).map_or_else(|| c[1].to_string(), |v| v.name);
        let rest = remove(re!(r"(?i)\b\d+(?:[.,]\d+)?\s*[GT]B?\b"), &c[2]);
        if !rest.is_empty() && re!(r"\d").is_match(&rest) {
            return dm(&brand, with_cap(&format!("{brand} {rest}"), gb), None);
        }
    }
    // unknown naming: keep the string, but name the brand when its prefix is known
    let vendor = vendor::drive(&up).map(str::to_string);
    let name = match &vendor {
        Some(v) if !up.starts_with(&v.to_ascii_uppercase()) => format!("{v} {s}"),
        _ => s,
    };
    DriveModel { vendor, name, mpn: None, oem: None, unknown: true, truncated: false }
}

/// Marketing series a retail part number belongs to (for titles that omit the number).
/// Only well-known numbering schemes; `None` when unsure.
pub(crate) fn series_of(vendor: Option<&str>, mpn: &str) -> Option<String> {
    let up = mpn.to_ascii_uppercase();
    match vendor {
        Some("Crucial") => {
            let c = re!(r"^CT\d{3,4}([A-Z]+\d*)(P)?SSD\d$").captures(&up)?;
            let base = c[1].to_string();
            Some(if c.get(2).is_some() { format!("{base} Plus") } else { base })
        }
        Some("Kingston") => {
            const T: &[(&str, &str)] = &[
                ("SNV3S", "NV3"),
                ("SNV2S", "NV2"),
                ("SNVS", "NV1"),
                ("SA400S37", "A400"),
                ("SKC3000", "KC3000"),
                ("SFYR", "FURY Renegade"),
                ("SKC600", "KC600"),
            ];
            T.iter().find(|(p, _)| up.starts_with(p)).map(|(_, s)| (*s).to_string())
        }
        Some("WD") => {
            const T: &[(&str, &str)] =
                &[("3X0C", "SN750"), ("1X0E", "SN850"), ("2X0E", "SN850X"), ("2B0C", "SN550"), ("3B0C", "SN570")];
            let c = re!(r"^WDS\d{3}[GT]([0-9][A-Z][0-9][A-Z])$").captures(&up)?;
            T.iter().find(|(k, _)| *k == &c[1]).map(|(_, s)| (*s).to_string())
        }
        _ => None,
    }
}

fn bus_text(bus: DiskBus) -> Option<&'static str> {
    match bus {
        DiskBus::Nvme => Some("NVMe"),
        DiskBus::Sata => Some("SATA"),
        DiskBus::Sas => Some("SAS"),
        DiskBus::Usb => Some("USB"),
        DiskBus::Raid | DiskBus::Other => None,
    }
}

/// External and virtual drives are not parts of the PC.
fn is_external_or_virtual(model: &str) -> bool {
    re!(r"(?i)USB Device$|Storage Space|Msft Virtual|Virtual Disk|VMware|VBOX|QEMU|SD/MMC|Card Reader|Multi-Card|Generic- |Mass Storage|iSCSI").is_match(model)
}

/// The component for a group of identical drives, or `None` for external/virtual drives.
pub(crate) fn draft(disk: &RawDisk, count: u32) -> Option<Draft> {
    if disk.bus == DiskBus::Usb || is_external_or_virtual(&disk.model) {
        return None;
    }
    let mut d = Draft::new(ComponentKind::Storage);
    d.quantity = count;
    d.raw.push(("Drive model".into(), disk.model.trim().to_string()));
    if let Some(v) = disk.vendor.as_deref().filter(|v| !v.trim().is_empty()) {
        d.raw.push(("Drive vendor".into(), v.trim().to_string()));
    }
    if let Some(f) = disk.firmware.as_deref().filter(|v| !v.trim().is_empty()) {
        d.raw.push(("Firmware".into(), f.trim().to_string()));
    }
    d.raw.push(("Size".into(), format!("{} bytes", disk.size_bytes)));
    let gb = (disk.size_bytes > 0).then(|| bytes_to_gb(disk.size_bytes));
    let mut model = parse(&disk.model, gb);
    if model.vendor.is_none() {
        // the model string did not reveal the brand: try the vendor field
        if let Some(v) = disk.vendor.as_deref().and_then(vendor::known) {
            model.name = collapse_ws(&format!("{} {}", v.name, model.name));
            model.vendor = Some(v.name);
        }
    }
    d.vendor = model.vendor.clone();
    d.name = model.name.clone();
    d.part_number = model.mpn.clone();
    d.size = disk.size_bytes;
    let mut summary = Vec::new();
    if let Some(g) = gb {
        d.attrs.insert(attr::CAPACITY_BYTES.into(), g.saturating_mul(1_000_000_000).to_string());
        summary.push(fmt_cap(g).replace("TB", " TB").replace("GB", " GB"));
    }
    let media = match disk.media {
        DiskMedia::Ssd => Some("SSD"),
        DiskMedia::Hdd => Some("HDD"),
        DiskMedia::Unknown => None,
    };
    if let Some(b) = bus_text(disk.bus) {
        d.attrs.insert(attr::INTERFACE.into(), b.into());
    }
    if let Some(m) = media {
        d.attrs.insert(attr::MEDIA.into(), m.into());
    }
    let kind_text = collapse_ws(&format!("{} {}", bus_text(disk.bus).unwrap_or(""), media.unwrap_or("drive")));
    summary.push(kind_text);
    if let (Some(pn), v) = (&model.mpn, model.vendor.as_deref())
        && let Some(series) = series_of(v, pn)
    {
        summary.push(series);
    }
    if model.truncated {
        d.skip = Some(SkipReason::Unidentified);
        d.identity = IdentityQuality::Unknown;
        summary.push("the RAID driver hides the exact model".into());
        d.summary = summary.join(" · ");
        return Some(d);
    }
    d.identity = match (&model.mpn, model.unknown) {
        (_, true) => IdentityQuality::Generic,
        (Some(pn), _) if model.vendor.as_deref() != Some("Samsung") || !pn.starts_with("MZ-") => IdentityQuality::Exact,
        _ => IdentityQuality::Model,
    };
    if let Some(reason) = &model.oem {
        d.skip = Some(SkipReason::OemOnly);
        summary.push(reason.clone());
    } else if model.unknown && !tokens(&model.name).iter().any(|t| crate::text::has_digit(t) && !crate::text::is_cap(t))
    {
        d.skip = Some(SkipReason::Unidentified);
        d.identity = IdentityQuality::Unknown;
        summary.push("drive model not recognised".into());
    }
    d.summary = summary.join(" · ");
    Some(d)
}

/// The component for an optical drive.
pub(crate) fn optical(o: &RawOptical) -> Option<Draft> {
    let mut d = Draft::new(ComponentKind::OpticalDrive);
    d.raw.push(("Optical drive".into(), o.model.trim().to_string()));
    let s = clean(&o.model)?;
    let s = remove(re!(r"(?i)\s+(ATA Device|SCSI CdRom Device|CdRom Device|USB Device)$"), &s);
    let v = vendor::known(&s);
    d.vendor = v.as_ref().map(|v| v.name.clone());
    // "HL-DT-ST DVDRAM GH24NSD1" -> "LG DVDRAM GH24NSD1"
    let rest = match &v {
        Some(v) => {
            let first = s.split_whitespace().next().unwrap_or("");
            let rest = s.get(first.len()..).unwrap_or("").trim().to_string();
            format!("{} {rest}", v.name)
        }
        None => s.clone(),
    };
    d.name = collapse_ws(&rest);
    let has_model = tokens(&d.name).iter().any(|t| crate::text::has_digit(t));
    d.identity = if has_model { IdentityQuality::Model } else { IdentityQuality::Unknown };
    if !has_model {
        d.skip = Some(SkipReason::Unidentified);
    }
    d.summary = "Optical drive".into();
    Some(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(bytes_to_gb(1_000_204_886_016), 1000);
        assert_eq!(bytes_to_gb(240_057_409_536), 240);
        assert_eq!(bytes_to_gb(512_110_190_592), 512);
        assert_eq!(bytes_to_gb(2_000_398_934_016), 2000);
    }

    #[test]
    fn models() {
        let p = parse("Samsung SSD 970 EVO Plus 1TB", Some(1000));
        assert_eq!((p.name.as_str(), p.mpn.as_deref()), ("Samsung 970 EVO Plus 1TB", Some("MZ-V7S1T0")));
        let p = parse("Samsung SSD 980 ", Some(1000));
        assert!(p.truncated && p.unknown && p.mpn.is_none());
        let p = parse("Samsung SSD 980 PRO 1TB", Some(1000));
        assert!(!p.truncated && p.mpn.as_deref() == Some("MZ-V8P1T0"));
        for pn in ["MZVL21T0HCLR-00BL7", "MZVLB1T0HBLR-000L7"] {
            let p = parse(&format!("SAMSUNG {pn}"), Some(1000));
            assert_eq!(p.mpn.as_deref(), Some(pn));
            assert!(p.oem.is_some(), "{pn}");
        }
        let p = parse("WDS100T3X0C-00SJG0", Some(1000));
        assert_eq!((p.name.as_str(), p.mpn.as_deref()), ("WD WDS100T3X0C", Some("WDS100T3X0C")));
        let p = parse("KINGSTON SA400S37240G", Some(240));
        assert_eq!(p.mpn.as_deref(), Some("SA400S37/240G"));
        let p = parse("ST2000DM008-2FR1", Some(2000));
        assert_eq!(p.mpn.as_deref(), Some("ST2000DM008"));
        let p = parse("Samsung SSD 990 PRO with Heatsink 2TB", Some(2000));
        assert_eq!((p.name.as_str(), p.mpn.as_deref()), ("Samsung 990 PRO 2TB", Some("MZ-V9P2T0")));
        assert_eq!(series_of(Some("Crucial"), "CT1000MX500SSD1").as_deref(), Some("MX500"));
        assert_eq!(series_of(Some("Crucial"), "CT1000P3PSSD8").as_deref(), Some("P3 Plus"));
        assert_eq!(series_of(Some("WD"), "WDS100T3X0C").as_deref(), Some("SN750"));
        assert_eq!(series_of(Some("Kingston"), "SNV2S/1000G").as_deref(), Some("NV2"));
    }
}
