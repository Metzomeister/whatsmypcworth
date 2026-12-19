//! Memory (notes §5.4): grouping modules into kits, decoding vendor part numbers.

use wmpcw_model::component::attr;
use wmpcw_model::hardware::RawMemoryModule;
use wmpcw_model::{ComponentKind, IdentityQuality, SkipReason};

use crate::build::Draft;
use crate::text::{clean, clean_opt, re};
use crate::vendor;

const GIB: u64 = 1_073_741_824;

/// What a memory part number is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PnKind {
    /// A retail kit number (Corsair writes it into every module; G.Skill/Crucial/Kingston kits).
    Kit,
    /// A retail module number whose kit number can be derived (G.Skill DDR4, Crucial).
    ModuleOfKit,
    /// A G.Skill DDR5 module number; retail kits start with `<module>X<n>`.
    ModuleWithKitPrefix,
    /// Kingston's SPD-internal number: not a retail SKU, search by specification.
    KingstonSpd,
    /// A single module sold per piece (OEM Samsung/SK hynix/Micron, Kingston ValueRAM).
    SingleModule,
    /// A marketing string (`7600 Series`, `DDR4 3200`): search by specification.
    Junk,
    /// Some other number: search it, but trust only listings that agree on the capacity.
    Unknown,
}

/// A decoded memory part number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Decoded {
    pub kind: PnKind,
    /// The retail number to search first (kit number, or the module number itself).
    pub retail: Option<String>,
    /// `retail` is only a prefix of the real number (G.Skill DDR5 `...X2`).
    pub retail_is_prefix: bool,
    /// The single-module number, when different from `retail`.
    pub module: Option<String>,
    /// Modules in one retail unit according to the number.
    pub per_unit: Option<u32>,
    pub ddr: Option<String>,
    pub speed: Option<u32>,
    pub cl: Option<u32>,
    /// Retail family for Kingston SPD numbers (`FURY Beast`, `HyperX Fury`).
    pub family: Option<&'static str>,
}

fn num(s: &str) -> Option<u64> {
    if s.is_empty() || s.len() > 9 { None } else { s.parse().ok() }
}

fn kingston_speed(code: &str) -> Option<u32> {
    // `432` = DDR4-3200, `556` = DDR5-5600 (first digit = generation, then speed / 100)
    let two: u32 = code.get(1..3)?.parse().ok()?;
    Some(match two {
        21 => 2133,
        24 => 2400,
        26 => 2666,
        29 => 2933,
        n => n * 100,
    })
}

/// Normalises a raw part number: trimmed, upper-case; `None` for placeholders and hex garbage.
pub(crate) fn clean_pn(raw: Option<&str>) -> Option<String> {
    let pn = clean_opt(raw)?.to_ascii_uppercase();
    if re!(r"^(0X)?[0-9A-F]{8,}$").is_match(&pn) || pn == "UNKNOWN" || pn == "NOT SPECIFIED" {
        return None;
    }
    Some(pn)
}

/// Decodes `pn` (already cleaned) for a group of `modules` identical modules.
pub(crate) fn decode(vendor: Option<&str>, pn: &str, modules: u32) -> Decoded {
    let mut d = Decoded {
        kind: PnKind::Unknown,
        retail: Some(pn.to_string()),
        retail_is_prefix: false,
        module: None,
        per_unit: None,
        ddr: None,
        speed: None,
        cl: None,
        family: None,
    };
    let v = vendor.unwrap_or("");
    if let Some(c) = re!(r"^(CM[A-Z]{1,4})(\d+)GX(\d)M(\d)([A-Z])(\d{4,5})C(\d{2})([A-Z0-9]*)$").captures(pn)
        && (v.is_empty() || v == "Corsair")
    {
        d.kind = PnKind::Kit;
        d.ddr = Some(format!("DDR{}", &c[3]));
        d.per_unit = c[4].parse().ok().filter(|n: &u32| *n > 0);
        d.speed = c[6].parse().ok();
        d.cl = c[7].parse().ok();
        return d;
    }
    if let Some(c) = re!(r"^F([345])-(\d{4,5})([CJU])(\d{2}(?:-\d{2}){0,3})([DQO])?-(\d+)G([A-Z0-9]+)$").captures(pn) {
        let (dgen, spd, l, lat, letter, gb, suffix) = (&c[1], &c[2], &c[3], &c[4], c.get(5), &c[6], &c[7]);
        d.ddr = Some(format!("DDR{dgen}"));
        d.speed = spd.parse().ok();
        d.cl = lat.get(..2).and_then(|x| x.parse().ok());
        let gb = num(gb).unwrap_or(0);
        match letter.map(|m| m.as_str()) {
            Some(letter) => {
                let n: u32 = match letter {
                    "D" => 2,
                    "Q" => 4,
                    _ => 8,
                };
                d.kind = PnKind::Kit;
                d.per_unit = Some(n);
                if gb > 0 && gb.is_multiple_of(u64::from(n)) {
                    d.module = Some(format!("F{dgen}-{spd}{l}{lat}-{}G{suffix}", gb / u64::from(n)));
                }
            }
            None => {
                d.kind = PnKind::ModuleOfKit;
                d.module = Some(pn.to_string());
                let letter = match modules {
                    2 => Some("D"),
                    4 => Some("Q"),
                    8 => Some("O"),
                    _ => None,
                };
                d.retail = letter
                    .map(|k| format!("F{dgen}-{spd}{l}{lat}{k}-{}G{suffix}", gb.saturating_mul(u64::from(modules))));
                d.per_unit = d.retail.as_ref().map(|_| modules);
            }
        }
        return d;
    }
    if let Some(c) = re!(r"^(F5-\d{4,5}[CJU]\d{4}[A-Z]\d+G)(?:X(\d))?(?:-[A-Z0-9]+)?$").captures(pn) {
        let module = c[1].to_string();
        d.ddr = Some("DDR5".into());
        d.speed = pn.get(3..7).and_then(|s| s.parse().ok());
        if let Some(n) = c.get(2).and_then(|m| m.as_str().parse::<u32>().ok()) {
            d.kind = PnKind::Kit;
            d.per_unit = Some(n);
            d.module = Some(module);
            return d;
        }
        d.kind = PnKind::ModuleWithKitPrefix;
        d.module = Some(module.clone());
        if modules == 2 || modules == 4 {
            d.retail = Some(format!("{module}X{modules}"));
            d.retail_is_prefix = true;
            d.per_unit = Some(modules);
        } else {
            d.retail = Some(module);
            d.per_unit = None;
        }
        return d;
    }
    if let Some(c) = re!(r"^(BLS|BLT|BLM|BLE|BL|CT)(\d)K(\d+G)([A-Z0-9]+?)(\.[A-Z0-9]+)?$").captures(pn) {
        let n: u32 = c[2].parse().unwrap_or(0);
        d.kind = PnKind::Kit;
        d.per_unit = Some(n).filter(|n| *n > 0);
        d.retail = Some(format!("{}{}K{}{}", &c[1], &c[2], &c[3], &c[4]));
        d.module = Some(format!("{}{}{}", &c[1], &c[3], &c[4]));
        crucial_spec(&mut d, &c[3], &c[4]);
        return d;
    }
    if let Some(c) = re!(r"^(BLS|BLT|BLM|BLE|BL|CT)(\d+G)([A-Z0-9]+?)(\.[A-Z0-9]+)?$").captures(pn)
        && (v.is_empty() || v == "Crucial" || v == "Micron")
    {
        let base = format!("{}{}{}", &c[1], &c[2], &c[3]);
        crucial_spec(&mut d, &c[2], &c[3]);
        if modules == 2 || modules == 4 {
            d.kind = PnKind::ModuleOfKit;
            d.retail = Some(format!("{}{modules}K{}{}", &c[1], &c[2], &c[3]));
            d.per_unit = Some(modules);
            d.module = Some(base);
        } else {
            d.kind = PnKind::SingleModule;
            d.retail = Some(base);
            d.per_unit = Some(1);
        }
        return d;
    }
    if let Some(c) = re!(r"^(KHX|KF)(\d{4})C(\d{2})(D4|D5)?/(\d+)GX?$").captures(pn) {
        d.kind = PnKind::KingstonSpd;
        d.retail = None;
        d.family = Some(if &c[1] == "KF" { "FURY Beast" } else { "HyperX Fury" });
        let speed: u32 = c[2].parse().unwrap_or(0);
        d.speed = Some(speed).filter(|s| *s > 0);
        d.cl = c[3].parse().ok();
        d.ddr = match c.get(4).map(|m| m.as_str()) {
            Some("D5") => Some("DDR5".into()),
            Some(_) => Some("DDR4".into()),
            None => Some(if speed >= 4800 { "DDR5" } else { "DDR4" }.into()),
        };
        return d;
    }
    if let Some(c) = re!(r"^(KF|KHX)(\d{3})C(\d{2})([A-Z0-9]*?)(?:K(\d))?/(\d+)(?:GX?)?$").captures(pn) {
        d.ddr = c[2].get(..1).map(|g| format!("DDR{g}"));
        d.speed = kingston_speed(&c[2]);
        d.cl = c[3].parse().ok();
        match c.get(5).and_then(|m| m.as_str().parse::<u32>().ok()) {
            Some(n) if n > 1 => {
                d.kind = PnKind::Kit;
                d.per_unit = Some(n);
            }
            _ => {
                d.kind = PnKind::SingleModule;
                d.per_unit = Some(1);
            }
        }
        return d;
    }
    if re!(r"^(M[34]\d{2}[A-Z]\w+-\w+|HM[ACT]\w+-\w+|\d*[AJK]TF\w+-\w+|MTA\w+-\w+|KVR\w+/\d+G?|KCP\w+/\d+G?)$")
        .is_match(pn)
    {
        d.kind = PnKind::SingleModule;
        d.per_unit = Some(1);
        return d;
    }
    // marketing strings and Kingston's internal SPD numbers (`99U5471-012.A00LF`)
    if re!(r"SERIES|^DDR\d|^LPDDR|TEAMGROUP-|^\d{4}\s*C\d|^PC\d-|^\d{4,5}$|^99[UP]\d{4}-").is_match(pn) || pn.len() < 6
    {
        d.kind = PnKind::Junk;
        d.retail = None;
        return d;
    }
    if !re!(r"[A-Z]").is_match(pn) || !re!(r"\d").is_match(pn) {
        d.kind = PnKind::Junk;
        d.retail = None;
    }
    d
}

fn crucial_spec(d: &mut Decoded, _size: &str, rest: &str) {
    if let Some(c) = re!(r"^(\d{2})C\d{2}").captures(rest) {
        d.speed = c[1].parse::<u32>().ok().map(|s| s * 100);
    }
    if let Some(c) = re!(r"U([45])[A-Z]").captures(rest) {
        d.ddr = Some(format!("DDR{}", &c[1]));
    } else if let Some(c) = re!(r"^([45])D").captures(rest) {
        d.ddr = Some(format!("DDR{}", &c[1]));
    }
}

/// Normalised memory type (`DDR4`, `DDR5`, `LPDDR5` ...).
fn memory_type(raw: Option<&str>) -> Option<String> {
    let s = clean_opt(raw)?.to_ascii_uppercase().replace(' ', "");
    re!(r"^(LP)?DDR\d[XE]?$").is_match(&s).then_some(s)
}

/// `DIMM` or `SODIMM`.
fn form_factor(raw: Option<&str>) -> Option<String> {
    let s = clean_opt(raw)?.to_ascii_uppercase().replace(['-', ' '], "");
    match s.as_str() {
        "DIMM" | "UDIMM" | "RDIMM" | "LRDIMM" => Some("DIMM".into()),
        "SODIMM" | "SODIMMDDR" | "CSODIMM" => Some("SODIMM".into()),
        "CAMM" | "CAMM2" => Some("CAMM".into()),
        _ => None,
    }
}

/// Identical modules (same brand, number, size, type, speed and form factor).
pub(crate) struct Group<'a> {
    pub modules: Vec<&'a RawMemoryModule>,
}

/// Groups the populated slots.
pub(crate) fn groups(modules: &[RawMemoryModule]) -> Vec<Group<'_>> {
    let mut out: Vec<(String, Group)> = Vec::new();
    for m in modules.iter().filter(|m| m.capacity_bytes > 0) {
        let pn = clean_pn(m.part_number.as_deref());
        let key = format!(
            "{:?}|{:?}|{}|{:?}|{:?}|{:?}",
            vendor::memory(m.manufacturer.as_deref(), pn.as_deref()),
            pn,
            m.capacity_bytes,
            memory_type(m.memory_type.as_deref()),
            m.rated_speed_mts,
            form_factor(m.form_factor.as_deref())
        );
        match out.iter_mut().find(|(k, _)| *k == key) {
            Some((_, g)) => g.modules.push(m),
            None => out.push((key, Group { modules: vec![m] })),
        }
    }
    out.into_iter().map(|(_, g)| g).collect()
}

/// Spec text `DDR5-7600`, or what is known of it.
fn spec(ddr: Option<&str>, speed: Option<u32>) -> String {
    match (ddr, speed) {
        (Some(d), Some(s)) => format!("{d}-{s}"),
        (Some(d), None) => d.to_string(),
        (None, Some(s)) => format!("{s} MT/s"),
        (None, None) => String::new(),
    }
}

/// The component for one group of identical modules.
pub(crate) fn draft(group: &Group, laptop: bool) -> Option<Draft> {
    let first = *group.modules.first()?;
    let n = u32::try_from(group.modules.len()).unwrap_or(u32::MAX);
    let mut d = Draft::new(ComponentKind::Memory);
    let pn = clean_pn(first.part_number.as_deref());
    let brand = vendor::memory(first.manufacturer.as_deref(), pn.as_deref());
    for m in &group.modules {
        let slot = m.slot.as_deref().and_then(clean).unwrap_or_else(|| "Slot".into());
        let mut parts = vec![format!("{} MB", m.capacity_bytes / 1_048_576)];
        if let Some(mf) = m.manufacturer.as_deref().filter(|s| !s.trim().is_empty()) {
            parts.push(mf.trim().to_string());
        }
        if let Some(p) = m.part_number.as_deref().filter(|s| !s.trim().is_empty()) {
            parts.push(p.trim().to_string());
        }
        match (m.rated_speed_mts, m.configured_speed_mts) {
            (Some(r), Some(c)) if r != c => parts.push(format!("{r} MT/s (running at {c})")),
            (Some(r), _) => parts.push(format!("{r} MT/s")),
            (None, Some(c)) => parts.push(format!("running at {c} MT/s")),
            _ => {}
        }
        if let Some(v) = m.voltage_mv {
            parts.push(format!("{v} mV"));
        }
        d.raw.push((format!("Memory {slot}"), parts.join(" · ")));
    }

    let module_bytes = first.capacity_bytes;
    let module_gb = module_bytes.saturating_add(GIB / 2) / GIB;
    let decoded = pn.as_deref().map(|p| decode(brand.as_deref(), p, n));
    let ddr = decoded
        .as_ref()
        .and_then(|x| x.ddr.clone())
        .or_else(|| memory_type(first.memory_type.as_deref()))
        .filter(|t| !t.is_empty());
    let speed = decoded
        .as_ref()
        .and_then(|x| x.speed)
        .or(first.rated_speed_mts.filter(|s| *s > 0))
        .or(first.configured_speed_mts.filter(|s| *s > 0));
    let ff = form_factor(first.form_factor.as_deref());
    let soldered = ddr.as_deref().is_some_and(|t| t.starts_with("LP")) && ff.as_deref() != Some("CAMM");

    d.vendor = brand.clone();
    d.size = module_bytes;
    d.attrs.insert(attr::CAPACITY_BYTES.into(), module_bytes.saturating_mul(u64::from(n)).to_string());
    d.attrs.insert(attr::MODULE_COUNT.into(), n.to_string());
    d.attrs.insert(attr::MODULE_BYTES.into(), module_bytes.to_string());
    if let Some(t) = &ddr {
        d.attrs.insert(attr::MEMORY_TYPE.into(), t.clone());
    }
    if let Some(s) = speed {
        d.attrs.insert(attr::SPEED_MTS.into(), s.to_string());
    }
    if let Some(f) = &ff {
        d.attrs.insert(attr::FORM_FACTOR.into(), f.clone());
    }

    // How many modules one retail unit holds, and how the entry is identified.
    let (per_unit, part_number, identity) = match &decoded {
        Some(x) => match x.kind {
            PnKind::Kit => match x.per_unit {
                Some(k) if k > 0 && n % k == 0 => (k, x.retail.clone(), IdentityQuality::Exact),
                _ => (n, None, IdentityQuality::Generic),
            },
            PnKind::ModuleOfKit | PnKind::ModuleWithKitPrefix => match x.per_unit {
                Some(k) if k == n => {
                    let pn_shown = if x.retail_is_prefix { x.module.clone() } else { x.retail.clone() };
                    let q = if x.retail_is_prefix { IdentityQuality::Model } else { IdentityQuality::Exact };
                    (k, pn_shown, q)
                }
                _ => (1, x.module.clone().or_else(|| x.retail.clone()), IdentityQuality::Exact),
            },
            PnKind::SingleModule => (1, x.retail.clone(), IdentityQuality::Exact),
            PnKind::KingstonSpd | PnKind::Junk => (n, None, IdentityQuality::Generic),
            PnKind::Unknown => (n, x.retail.clone(), IdentityQuality::Generic),
        },
        None => (n, None, IdentityQuality::Generic),
    };
    d.quantity = (n / per_unit.max(1)).max(1);
    d.part_number = part_number;
    d.identity = identity;

    let unit_gb = module_gb.saturating_mul(u64::from(per_unit));
    let family = decoded.as_ref().and_then(|x| x.family);
    let brand_part = match (&brand, family) {
        (Some(b), Some(f)) => format!("{b} {f} "),
        (Some(b), None) => format!("{b} "),
        _ => String::new(),
    };
    let layout =
        if per_unit > 1 { format!("{unit_gb} GB ({per_unit} x {module_gb} GB)") } else { format!("{module_gb} GB") };
    let sodimm = if ff.as_deref() == Some("SODIMM") { " SO-DIMM" } else { "" };
    let spec_text = spec(ddr.as_deref(), speed);
    d.name = format!("{brand_part}{layout} {spec_text}{sodimm}").split_whitespace().collect::<Vec<_>>().join(" ");

    let mut summary = vec![format!("{n} x {module_gb} GB")];
    if !spec_text.is_empty() {
        summary.push(spec_text);
    }
    if let Some(f) = &ff {
        summary.push(f.clone());
    }
    if d.quantity > 1 && per_unit > 1 {
        summary.push(format!("{} kits", d.quantity));
    }
    if soldered || (laptop && ff.is_none()) {
        d.skip = Some(SkipReason::OemOnly);
        summary.push("soldered memory, not sold separately".into());
    } else if brand.is_none() && d.part_number.is_none() {
        d.skip = Some(SkipReason::Unidentified);
        d.identity = IdentityQuality::Unknown;
        summary.push("brand and part number unknown".into());
    }
    d.summary = summary.join(" · ");
    Some(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoders() {
        let g = decode(Some("G.Skill"), "F4-3200C16-8GVKB", 2);
        assert_eq!(g.retail.as_deref(), Some("F4-3200C16D-16GVKB"));
        assert_eq!(g.kind, PnKind::ModuleOfKit);
        let k = decode(Some("G.Skill"), "F4-3200C16D-16GVKB", 2);
        assert_eq!((k.kind, k.module.as_deref(), k.per_unit), (PnKind::Kit, Some("F4-3200C16-8GVKB"), Some(2)));
        let c = decode(Some("Corsair"), "CMK16GX4M2B3200C16", 2);
        assert_eq!((c.kind, c.per_unit, c.speed, c.ddr.as_deref()), (PnKind::Kit, Some(2), Some(3200), Some("DDR4")));
        let cr = decode(Some("Crucial"), "BL8G32C16U4B.M8FE1", 2);
        assert_eq!(cr.retail.as_deref(), Some("BL2K8G32C16U4B"));
        assert_eq!(cr.module.as_deref(), Some("BL8G32C16U4B"));
        assert_eq!((cr.speed, cr.ddr.as_deref()), (Some(3200), Some("DDR4")));
        let crk = decode(Some("Crucial"), "BL2K8G32C16U4B", 2);
        assert_eq!((crk.kind, crk.module.as_deref()), (PnKind::Kit, Some("BL8G32C16U4B")));
        let ks = decode(Some("Kingston"), "KF3200C16D4/8GX", 2);
        assert_eq!((ks.kind, ks.family, ks.speed), (PnKind::KingstonSpd, Some("FURY Beast"), Some(3200)));
        let kr = decode(Some("Kingston"), "KF432C16BBK2/16", 2);
        assert_eq!((kr.kind, kr.per_unit, kr.speed), (PnKind::Kit, Some(2), Some(3200)));
        assert_eq!(decode(Some("Patriot"), "7600 SERIES", 2).kind, PnKind::Junk);
        assert_eq!(decode(Some("Samsung"), "M378A1K43CB2-CTD", 2).kind, PnKind::SingleModule);
        let g5 = decode(Some("G.Skill"), "F5-6000J3038F16G", 2);
        assert_eq!((g5.retail.as_deref(), g5.retail_is_prefix), (Some("F5-6000J3038F16GX2"), true));
    }
}
