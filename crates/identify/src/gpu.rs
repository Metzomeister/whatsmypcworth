//! Graphics: driver names, PCI ids and the PCI id database -> chip, card and board partner
//! (notes §5.2).

use wmpcw_model::component::attr;
use wmpcw_model::hardware::RawGpu;
use wmpcw_model::{ComponentKind, IdentityQuality, SkipReason};

use crate::build::Draft;
use crate::text::{clean, collapse_ws, has_digit, is_cap, re, remove, tokens};
use crate::vendor::{self, PartnerKind};

/// A recognised graphics chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Chip {
    /// `NVIDIA`, `AMD` or `Intel`.
    pub maker: &'static str,
    /// e.g. `GeForce RTX 3070 Ti`, `Radeon RX 9070 XT`, `Arc A770`.
    pub display: String,
    /// The tokens that identify the chip and must all be in a title (`3070`; `a770`; `vega 64`).
    pub number: Vec<String>,
    /// Tier suffix tokens (`ti`, `super`, `xt`, `xtx`, `gre`), possibly empty.
    pub tier: Vec<String>,
    /// Any of these tokens names the product family (`geforce`, `rtx` ...).
    pub family: &'static [&'static str],
    /// Laptop-only chip (soldered).
    pub laptop: bool,
    /// The driver reported a family name such as `Radeon RX 580 Series`.
    pub family_name_only: bool,
}

/// All tier tokens that change the SKU when they follow the chip number.
pub(crate) const TIER_WORDS: &[&str] = &["ti", "super", "xt", "xtx", "gre"];

const NVIDIA_FAMILY: &[&str] = &["geforce", "rtx", "gtx", "gt", "nvidia"];
const NVIDIA_PRO_FAMILY: &[&str] = &["rtx", "quadro", "titan", "nvidia"];
const AMD_FAMILY: &[&str] = &["radeon", "rx"];
const ARC_FAMILY: &[&str] = &["arc"];

/// Driver names of display adapters that are not graphics cards.
fn is_virtual(s: &str) -> bool {
    re!(r"(?i)basic display|basic render|remote display|virtual|parsec|citrix|vmware|virtualbox|hyper-v|spacedesk|displaylink|radmin|splashtop|idd ?sample|indirect display|mirage|duet|luminon|oculus|meta virtual|usb mobile monitor|teamviewer|anydesk|\brdp\b|microsoft basic").is_match(s)
}

/// Integrated graphics by name (notes §5.2 step 2). A discrete Arc A/B is checked first.
pub(crate) fn is_integrated_name(s: &str) -> bool {
    if re!(r"(?i)\bArc\s+[AB]\d{3}").is_match(s) {
        return false;
    }
    let patterns = [
        re!(r"(?i)^Intel\b.*\b(HD|UHD|Iris|Iris Xe|Iris Plus|Iris Pro)\b.*Graphics"),
        re!(r"(?i)^Intel\b.*\bGraphics(\s+\d+)?$"),
        re!(r"(?i)^Intel\b.*\bArc\s+Graphics$"),
        re!(r"(?i)^Intel\b.*\bArc\s+1[34]0[VT]\b"),
        re!(r"(?i)^(AMD\s+)?Radeon\s+Graphics$"),
        re!(r"(?i)\bRadeon\s+(RX\s+)?Vega\s+\d+\s+(Mobile\s+)?Graphics"),
        re!(r"(?i)\bRadeon\s+\d{3}M\b"),
        re!(r"(?i)\bRadeon\s+R[2-7]\s+Graphics"),
        re!(r"(?i)\bRadeon\s+(HD\s+)?\d{4}[DG]\b"),
        re!(r"(?i)^Intel\b.*\bHD\s+Graphics"),
    ];
    patterns.iter().any(|rx| rx.is_match(s))
}

fn cap(c: &regex::Captures, i: usize) -> String {
    c.get(i).map_or(String::new(), |m| m.as_str().to_string())
}

/// Recognises the chip in a name. `nvidia_known` relaxes the `GeForce`/`NVIDIA` requirement
/// when the PCI vendor id already says NVIDIA (card names such as `RTX 3080 10GB GAMING X TRIO`).
pub(crate) fn parse_chip(s: &str, nvidia_known: bool) -> Option<Chip> {
    let laptop_words = re!(r"(?i)\b(Laptop GPU|Laptop|Max-Q|Mobile)\b").is_match(s);
    if let Some(c) =
        re!(r"(?i)\b(RTX\s+A\d{3,4}|RTX\s+\d{4}(?:\s+SFF)?\s+Ada|RTX\s+PRO\s+\d{4}|Quadro\s+[A-Z]*\s*\d{3,5}|TITAN\s+[A-Z]+|T\d{3,4})\b")
            .captures(s)
    {
        let display = collapse_ws(&cap(&c, 1));
        let mut number: Vec<String> = tokens(&display).into_iter().filter(|t| has_digit(t)).collect();
        if number.is_empty() {
            number = tokens(&display);
        }
        return Some(Chip {
            maker: "NVIDIA",
            display,
            number,
            tier: vec![],
            family: NVIDIA_PRO_FAMILY,
            laptop: laptop_words,
            family_name_only: false,
        });
    }
    let nv = re!(r"(?i)\b(?:GeForce\s*)?(RTX|GTX|GT|MX)\s*(\d{3,4})(?:\s*(Ti))?(?:\s*(SUPER))?\b");
    if let Some(c) = nv.captures(s).filter(|_| nvidia_known || re!(r"(?i)nvidia|geforce").is_match(s)) {
        let series = cap(&c, 1).to_ascii_uppercase();
        let num = cap(&c, 2);
        let ti = c.get(3).is_some();
        let sup = c.get(4).is_some();
        let mut tier = vec![];
        if ti {
            tier.push("ti".to_string());
        }
        if sup {
            tier.push("super".to_string());
        }
        let display =
            format!("GeForce {series} {num}{}{}", if ti { " Ti" } else { "" }, if sup { " SUPER" } else { "" });
        return Some(Chip {
            maker: "NVIDIA",
            display,
            number: vec![num.to_ascii_lowercase()],
            tier,
            family: NVIDIA_FAMILY,
            laptop: laptop_words || series == "MX",
            family_name_only: false,
        });
    }
    if let Some(c) = re!(r"(?i)\bArc\s+([AB]\d{3})([ME])?\b").captures(s) {
        let model = cap(&c, 1).to_ascii_uppercase();
        return Some(Chip {
            maker: "Intel",
            display: format!("Arc {model}"),
            number: vec![model.to_ascii_lowercase()],
            tier: vec![],
            family: ARC_FAMILY,
            laptop: laptop_words || c.get(2).is_some(),
            family_name_only: false,
        });
    }
    if let Some(c) = re!(r"(?i)\bRadeon\s+(RX\s+Vega\s+(?:56|64)|VII)\b").captures(s) {
        let model = collapse_ws(&cap(&c, 1));
        let model = if model.eq_ignore_ascii_case("vii") { "VII".to_string() } else { model.replace("rx", "RX") };
        let number = tokens(&model).into_iter().filter(|t| t != "rx").collect();
        return Some(Chip {
            maker: "AMD",
            display: format!("Radeon {model}"),
            number,
            tier: vec![],
            family: AMD_FAMILY,
            laptop: laptop_words,
            family_name_only: false,
        });
    }
    let amd = re!(r"(?i)\bRadeon\s+(?:(RX|R9|R7|HD|Pro\s+W)\s*)?(\d{3,4})\s*(XTX|XT|GRE|S|M|X)?\b");
    if let Some(c) = amd.captures(s) {
        let series = c.get(1).map_or("RX".to_string(), |m| collapse_ws(m.as_str()).to_ascii_uppercase());
        let num = cap(&c, 2);
        let suffix = cap(&c, 3).to_ascii_uppercase();
        let laptop_suffix = suffix == "M" || suffix == "S";
        let pro = series.starts_with("PRO");
        let display = if pro {
            format!("Radeon Pro W{num}")
        } else if suffix.is_empty() || laptop_suffix {
            format!("Radeon {series} {num}")
        } else {
            format!("Radeon {series} {num} {suffix}")
        };
        let tier = match suffix.as_str() {
            "XT" | "XTX" | "GRE" => vec![suffix.to_ascii_lowercase()],
            _ => vec![],
        };
        let number = if pro { vec![format!("w{num}")] } else { vec![num] };
        return Some(Chip {
            maker: "AMD",
            display,
            number,
            tier,
            family: AMD_FAMILY,
            laptop: laptop_words || laptop_suffix,
            family_name_only: re!(r"(?i)\bSeries\b").is_match(s),
        });
    }
    None
}

/// Chip name from a PCI id database device line: `GA104 [GeForce RTX 3070 Lite Hash Rate]`.
/// Lines naming several models (`Navi 48 [Radeon RX 9070/9070 XT/9070 GRE]`) are ambiguous.
fn chip_from_db(chip_name: &str, nvidia_known: bool) -> Option<Chip> {
    let s = clean(chip_name)?;
    let inner = match (s.find('['), s.rfind(']')) {
        (Some(a), Some(b)) if b > a => s.get(a + 1..b).unwrap_or("").to_string(),
        _ => s.clone(),
    };
    if inner.contains('/') {
        return None;
    }
    let inner = remove(re!(r"(?i)\bLite Hash Rate\b|\bLHR\b"), &inner);
    parse_chip(&inner, nvidia_known)
}

/// Rounds a VRAM size to the marketed size. `None` for the 32-bit clamp (≈4 GiB) and tiny
/// carve-outs.
fn vram_gb(bytes: u64) -> Option<u64> {
    if (4_290_000_000..=4_294_967_295).contains(&bytes) || bytes < 900 * 1024 * 1024 {
        return None;
    }
    let gib = bytes as f64 / 1_073_741_824.0;
    const SIZES: [u64; 17] = [1, 2, 3, 4, 5, 6, 8, 10, 11, 12, 16, 20, 24, 32, 48, 64, 96];
    let best = SIZES.iter().copied().min_by(|a, b| {
        let da = (gib - *a as f64).abs() / *a as f64;
        let db = (gib - *b as f64).abs() / *b as f64;
        da.total_cmp(&db)
    })?;
    if (gib - best as f64).abs() / best as f64 <= 0.10 { Some(best) } else { Some(gib.round() as u64) }
}

/// Card display name from the PCI id database subsystem entry, normalised for searching:
/// partner prefix removed, `OC Edition` -> `OC`. `None` if it names a different chip.
fn card_display(card: &str, partner: &str, chip: &Chip) -> Option<String> {
    let mut c = clean(card)?;
    for alias in std::iter::once(partner.to_lowercase()).chain(vendor::aliases(partner).iter().map(|a| a.to_string())) {
        if c.to_lowercase().starts_with(&format!("{alias} ")) {
            c = c.get(alias.len()..).unwrap_or("").trim().to_string();
        }
    }
    c = collapse_ws(&re!(r"(?i)\bOC\s+Edition\b").replace_all(&c, "OC"));
    let toks = tokens(&c);
    if !chip.number.iter().all(|n| toks.contains(n)) {
        // the database names only the card line (`GAMING X TRIO`)
        if toks.iter().any(|t| re!(r"^\d{3,4}$").is_match(t)) {
            return None;
        }
        return Some(format!("{} {c}", chip.display));
    }
    // `RTX 3070 GAMING X TRIO` -> `GeForce RTX 3070 GAMING X TRIO`
    if chip.maker == "NVIDIA" && re!(r"(?i)^(RTX|GTX|GT)\s").is_match(&c) {
        c = format!("GeForce {c}");
    }
    // a different chip number in the card name means the entry does not belong to this chip
    let numbers: Vec<&String> = toks.iter().filter(|t| re!(r"^\d{3,4}$").is_match(t)).collect();
    if numbers.iter().any(|n| !chip.number.contains(n)) {
        return None;
    }
    // the tier in the card name must agree with the chip's
    if let Some(pos) = toks.iter().position(|t| chip.number.contains(t)) {
        let after: Vec<String> =
            toks.iter().skip(pos + 1).take(2).filter(|t| TIER_WORDS.contains(&t.as_str())).cloned().collect();
        let mut a = after.clone();
        a.sort();
        let mut b = chip.tier.clone();
        b.sort();
        if a != b {
            return None;
        }
    }
    Some(c)
}

/// The component for a display adapter, or `None` when it is not a piece of hardware
/// (remote/virtual displays, software renderers).
pub(crate) fn draft(gpu: &RawGpu, laptop_system: bool) -> Option<Draft> {
    let name = clean(&gpu.name);
    let ids = gpu.ids;
    let nvidia_known = ids.is_some_and(|i| i.vendor == 0x10DE);
    let mut d = Draft::new(ComponentKind::Gpu);
    d.raw.push(("Adapter name".into(), gpu.name.trim().to_string()));
    if let Some(i) = ids {
        d.raw.push(("PCI id".into(), format!("{:04X}:{:04X} rev {:02X}", i.vendor, i.device, i.revision)));
        d.raw.push(("PCI subsystem".into(), format!("{:04X}:{:04X}", i.subsys_vendor, i.subsys_device)));
    }
    for (label, value) in [
        ("Chip (PCI id database)", &gpu.chip_name),
        ("Board partner", &gpu.board_vendor),
        ("Card (PCI id database)", &gpu.card_name),
    ] {
        if let Some(v) = value.as_deref().filter(|v| !v.trim().is_empty()) {
            d.raw.push((label.into(), v.trim().to_string()));
        }
    }
    if let Some(b) = gpu.vram_bytes {
        d.raw.push(("Video memory".into(), format!("{b} bytes")));
    }

    let name_str = name.clone().unwrap_or_default();
    if ids.is_some_and(|i| i.vendor == 0x1414) {
        return None; // Microsoft software renderer
    }
    let integrated = gpu.integrated || (!name_str.is_empty() && is_integrated_name(&name_str));
    if integrated {
        let chip_vendor = ids.and_then(|i| match i.vendor {
            0x8086 => Some("Intel"),
            0x1002 => Some("AMD"),
            0x10DE => Some("NVIDIA"),
            _ => None,
        });
        d.vendor = chip_vendor.map(str::to_string).or_else(|| vendor::known(&name_str).map(|v| v.name));
        d.name = if name_str.is_empty() { "Integrated graphics".into() } else { name_str };
        d.identity = IdentityQuality::Generic;
        d.skip = Some(SkipReason::IntegratedGraphics);
        d.summary = "Integrated graphics, part of the processor".into();
        return Some(d);
    }
    let virtual_adapter = name_str.is_empty() || is_virtual(&name_str);
    if virtual_adapter && ids.is_none() {
        return None;
    }
    // Without a graphics driver the scanner reports the PCI id database line as the name
    // (`Navi 48 [Radeon RX 9070/9070 XT/9070 GRE]`). Such a line may name several chips, so
    // it must not be read as the driver's exact model name.
    let name_is_db_line = gpu.chip_name.as_deref().and_then(clean).is_some_and(|c| c == name_str)
        || re!(r"\[[^\]]*/[^\]]*\]").is_match(&name_str);

    // The chip: driver name first, then the PCI id database device line, then the card name.
    let chip = (!virtual_adapter && !name_is_db_line)
        .then(|| parse_chip(&name_str, nvidia_known))
        .flatten()
        .or_else(|| gpu.chip_name.as_deref().and_then(|c| chip_from_db(c, nvidia_known)))
        .or_else(|| gpu.card_name.as_deref().and_then(|c| parse_chip(&clean(c).unwrap_or_default(), nvidia_known)));

    let Some(chip) = chip else {
        if virtual_adapter {
            if ids.is_none_or(|i| !matches!(i.vendor, 0x10DE | 0x1002 | 0x8086)) {
                return None;
            }
            d.name = "Graphics card without driver".into();
        } else {
            d.vendor = vendor::known(&name_str).map(|v| v.name);
            d.name = name_str;
        }
        d.identity = IdentityQuality::Unknown;
        d.skip = Some(SkipReason::Unidentified);
        d.summary = "Graphics model not recognised".into();
        return Some(d);
    };

    // Board partner: the decoded name, else the subsystem vendor id.
    let partner: Option<(String, PartnerKind)> = gpu
        .board_vendor
        .as_deref()
        .and_then(vendor::canon)
        .map(|v| {
            let k = vendor::partner_kind(&v.name);
            (v.name, k)
        })
        .or_else(|| ids.and_then(|i| vendor::gpu_partner(i.subsys_vendor)).map(|(n, k)| (n.to_string(), k)));
    let partner = partner.map(|(n, k)| if n == chip.maker { (n, PartnerKind::Reference) } else { (n, k) });

    let vram = gpu.vram_bytes.and_then(vram_gb);
    d.attrs.insert(attr::CHIP.into(), chip.display.clone());
    let mut summary = vec![chip.display.clone()];
    if let Some(gb) = vram {
        d.attrs.insert(attr::CAPACITY_BYTES.into(), gb.saturating_mul(1_073_741_824).to_string());
        d.size = gb;
        summary.push(format!("{gb} GB"));
    }

    let card = match (&partner, gpu.card_name.as_deref()) {
        (Some((p, PartnerKind::Retail)), Some(card)) => card_display(card, p, &chip),
        _ => None,
    };
    match (&partner, card) {
        (Some((p, PartnerKind::Retail)), Some(card)) => {
            d.vendor = Some(p.clone());
            d.name = format!("{p} {card}");
            d.identity = IdentityQuality::Model;
        }
        (Some((p, PartnerKind::Retail)), None) => {
            d.vendor = Some(p.clone());
            d.name = format!("{p} {}", chip.display);
            d.identity = IdentityQuality::Generic;
        }
        (Some((p, PartnerKind::Oem)), _) => {
            d.vendor = Some(p.clone());
            d.name = format!("{p} {}", chip.display);
            d.identity = IdentityQuality::Generic;
            d.skip = Some(SkipReason::OemOnly);
            summary.push(format!("{p} OEM card, not sold separately"));
        }
        _ => {
            d.vendor = Some(chip.maker.to_string());
            d.name = format!("{} {}", chip.maker, chip.display);
            d.identity = IdentityQuality::Generic;
        }
    }
    if chip.laptop || laptop_system {
        d.skip = Some(SkipReason::OemOnly);
        summary.push("laptop graphics, not sold separately".into());
    }
    if chip.family_name_only {
        summary.push("driver reports only the model family".into());
    }
    if virtual_adapter || name_is_db_line {
        summary.push("no graphics driver installed".into());
    }
    d.summary = summary.join(" · ");
    Some(d)
}

/// The chip of a component: its `chip` attribute, else parsed from the name.
pub(crate) fn chip_of(chip_attr: Option<&str>, name: &str) -> Option<Chip> {
    chip_attr.and_then(|c| parse_chip(c, true)).or_else(|| parse_chip(name, true))
}

/// Tokens of a card name that name the card line (`prime`, `gaming`, `x`, `trio` ...):
/// everything that is not brand, chip, memory size or a generic word.
pub(crate) fn card_line_tokens(name: &str, brand: Option<&str>, chip: &Chip) -> Vec<String> {
    const GENERIC: &[&str] = &[
        "oc", "edition", "graphics", "card", "gddr5", "gddr6", "gddr6x", "gddr7", "lhr", "rev", "version", "v2",
        "white", "black", "nvidia", "amd", "intel",
    ];
    let mut skip: Vec<String> = tokens(&chip.display);
    skip.extend(chip.family.iter().map(|s| s.to_string()));
    if let Some(b) = brand {
        skip.extend(vendor::brand_tokens(b));
    }
    tokens(name)
        .into_iter()
        .filter(|t| {
            !skip.contains(t) && !GENERIC.contains(&t.as_str()) && !is_cap(t) && !TIER_WORDS.contains(&t.as_str())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chips() {
        let c = |s: &str| parse_chip(&clean(s).unwrap_or_default(), false).map(|c| c.display);
        assert_eq!(c("NVIDIA GeForce RTX 3070 Ti").as_deref(), Some("GeForce RTX 3070 Ti"));
        assert_eq!(c("NVIDIA GeForce RTX 4070 SUPER").as_deref(), Some("GeForce RTX 4070 SUPER"));
        assert_eq!(c("AMD Radeon RX 9070 XT").as_deref(), Some("Radeon RX 9070 XT"));
        assert_eq!(c("AMD Radeon Pro W6800").as_deref(), Some("Radeon Pro W6800"));
        assert_eq!(c("Intel(R) Arc(TM) A770 Graphics").as_deref(), Some("Arc A770"));
        assert_eq!(c("NVIDIA RTX A4000").as_deref(), Some("RTX A4000"));
        assert_eq!(c("NVIDIA RTX 4000 SFF Ada Generation").as_deref(), Some("RTX 4000 SFF Ada"));
        assert_eq!(c("NVIDIA GeForce MX450").as_deref(), Some("GeForce MX 450"));
        assert!(parse_chip("AMD Radeon RX 6600M", false).is_some_and(|c| c.laptop));
    }

    #[test]
    fn database_lines() {
        let c = chip_from_db("GA104 [GeForce RTX 3060 Ti Lite Hash Rate]", true);
        assert_eq!(c.map(|c| c.display).as_deref(), Some("GeForce RTX 3060 Ti"));
        assert!(chip_from_db("Navi 48 [Radeon RX 9070/9070 XT/9070 GRE]", false).is_none());
    }

    #[test]
    fn vram_rounding() {
        assert_eq!(vram_gb(17_095_983_104), Some(16));
        assert_eq!(vram_gb(16_977_985_536), Some(16));
        assert_eq!(vram_gb(4_293_918_720), None);
        assert_eq!(vram_gb(12_884_901_888), Some(12));
    }

    #[test]
    fn card_names() {
        let chip = parse_chip("Radeon RX 9070 XT", false).unwrap_or_else(|| panic!("chip"));
        assert_eq!(
            card_display("Prime Radeon RX 9070 XT OC Edition", "ASUS", &chip).as_deref(),
            Some("Prime Radeon RX 9070 XT OC")
        );
        assert_eq!(card_display("Radeon RX 9070 GRE", "ASUS", &chip), None);
        let nv = parse_chip("GeForce RTX 3080", false).unwrap_or_else(|| panic!("chip"));
        assert_eq!(
            card_display("RTX 3080 10GB GAMING X TRIO", "MSI", &nv).as_deref(),
            Some("GeForce RTX 3080 10GB GAMING X TRIO")
        );
        assert_eq!(card_line_tokens("MSI RTX 3080 10GB GAMING X TRIO", Some("MSI"), &nv), ["gaming", "x", "trio"]);
    }
}
