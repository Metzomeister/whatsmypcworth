//! Vendor canonicalisation: board makers, chip makers, card partners, memory and drive brands.

use std::sync::LazyLock;

use regex::Regex;

use crate::text::{clean, squash, tokens};

/// A canonical brand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Vendor {
    pub name: String,
    /// The brand makes complete systems (Dell, HP, Lenovo ...), so its boards are OEM parts.
    pub oem_system: bool,
}

/// `(regex on the cleaned lower-case string, canonical name, OEM system vendor)`. First match wins.
const TABLE: &[(&str, &str, bool)] = &[
    (r"^asus(tek)?\b|^asustek|^rog\b", "ASUS", false),
    (r"^micro-?star|^msi\b", "MSI", false),
    (r"^giga-?byte|^aorus\b", "Gigabyte", false),
    (r"^asrock", "ASRock", false),
    (r"^biostar", "Biostar", false),
    (r"^evga", "EVGA", false),
    (r"^nzxt", "NZXT", false),
    (r"^supermicro|^super micro", "Supermicro", false),
    (r"^colorful", "Colorful", false),
    (r"^maxsun", "Maxsun", false),
    (r"^dell\b|^dell inc", "Dell", true),
    (r"^(hp|hewlett[- ]packard|hpe)\b", "HP", true),
    (r"^lenovo", "Lenovo", true),
    (r"^acer\b", "Acer", true),
    (r"^fujitsu", "Fujitsu", true),
    (r"^medion", "Medion", true),
    (r"^apple\b", "Apple", true),
    (r"^microsoft\b", "Microsoft", true),
    (r"^intel corp", "Intel", false),
    (r"^(genuineintel|intel)\b", "Intel", false),
    (r"^(authenticamd|amd|advanced micro devices)\b", "AMD", false),
    (r"^nvidia", "NVIDIA", false),
    (r"^sapphire", "Sapphire", false),
    (r"^(powercolor|tul\b|tul corp)", "PowerColor", false),
    (r"^(xfx|pine group|pine technology)", "XFX", false),
    (r"^zotac", "Zotac", false),
    (r"^palit", "Palit", false),
    (r"^(gainward|cardexpert)", "Gainward", false),
    (r"^pny\b", "PNY", false),
    (r"^(galax|kfa2|galaxy microsystems)", "KFA2", false),
    (r"^(inno3d|innovision)", "Inno3D", false),
    (r"^sparkle", "Sparkle", false),
    (r"^corsair", "Corsair", false),
    (r"^(kingston|hyperx)", "Kingston", false),
    (r"^g[. ]?skill", "G.Skill", false),
    (r"^crucial", "Crucial", false),
    (r"^micron", "Micron", false),
    (r"^(sk ?hynix|hynix|hyundai)", "SK hynix", false),
    (r"^patriot", "Patriot", false),
    (r"^(a-?data|xpg\b)", "ADATA", false),
    (r"^(team ?group|team\b)", "TeamGroup", false),
    (r"^(geil|golden empire)", "GeIL", false),
    (r"^(klevv|essencore)", "KLEVV", false),
    (r"^thermaltake", "Thermaltake", false),
    (r"^transcend", "Transcend", false),
    (r"^lexar", "Lexar", false),
    (r"^silicon power", "Silicon Power", false),
    (r"^mushkin", "Mushkin", false),
    (r"^(goodram|wilk)", "Goodram", false),
    (r"^netac", "Netac", false),
    (r"^kingbank", "Kingbank", false),
    (r"^ramaxel", "Ramaxel", false),
    (r"^nanya", "Nanya", false),
    (r"^elpida", "Elpida", false),
    (r"^samsung", "Samsung", false),
    (r"^(western digital|wdc|wd)\b|^wd_", "WD", false),
    (r"^seagate", "Seagate", false),
    (r"^toshiba", "Toshiba", false),
    (r"^kioxia", "Kioxia", false),
    (r"^sandisk", "SanDisk", false),
    (r"^solidigm", "Solidigm", false),
    (r"^sabrent", "Sabrent", false),
    (r"^fanxiang", "Fanxiang", false),
    (r"^intenso", "Intenso", false),
    (r"^verbatim", "Verbatim", false),
    (r"^hikvision", "Hikvision", false),
    (r"^be ?quiet", "be quiet!", false),
    (r"^cooler ?master", "Cooler Master", false),
    (r"^noctua", "Noctua", false),
    (r"^arctic", "Arctic", false),
    (r"^lian ?li", "Lian Li", false),
    (r"^fractal", "Fractal Design", false),
    (r"^deepcool", "DeepCool", false),
    (r"^seasonic|^sea sonic", "Seasonic", false),
    (r"^creative", "Creative", false),
    (r"^elgato", "Elgato", false),
    (r"^avermedia", "AVerMedia", false),
    (r"^realtek", "Realtek", false),
    (r"^(hl-dt-st|lg electronics|lg\b)", "LG", false),
    (r"^pioneer", "Pioneer", false),
    (r"^(lite-?on|liteon)", "Lite-On", false),
    (r"^tsstcorp", "TSST", false),
];

/// Canonicalises a raw vendor string. Unknown vendors keep their cleaned spelling.
pub(crate) fn canon(raw: &str) -> Option<Vendor> {
    let s = clean(raw)?;
    let low = s.to_lowercase();
    if low.starts_with('(') {
        // localised driver placeholders such as `(Standardlaufwerke)`
        return None;
    }
    Some(lookup(&low).unwrap_or(Vendor { name: s, oem_system: false }))
}

/// Canonicalises only when the brand is in the table.
pub(crate) fn known(raw: &str) -> Option<Vendor> {
    let s = clean(raw)?;
    lookup(&s.to_lowercase())
}

fn lookup(low: &str) -> Option<Vendor> {
    static RES: LazyLock<Vec<(Regex, (&'static str, bool))>> = LazyLock::new(|| {
        let pairs: Vec<(&str, (&'static str, bool))> = TABLE.iter().map(|(p, n, o)| (*p, (*n, *o))).collect();
        compile(&pairs)
    });
    RES.iter()
        .find(|(rx, _)| rx.is_match(low))
        .map(|(_, (name, oem))| Vendor { name: (*name).to_string(), oem_system: *oem })
}

/// The brand at the start of a free-text product name (`be quiet! Straight Power 11` -> `be quiet!`).
pub(crate) fn leading_brand(text: &str) -> Option<String> {
    known(text).map(|v| v.name)
}

/// Graphics-card brand from the PCI subsystem vendor id. `(brand, retail)`: `retail` is false for
/// the chip makers' reference boards and for PC makers' OEM cards.
pub(crate) fn gpu_partner(subsys_vendor: u16) -> Option<(&'static str, PartnerKind)> {
    use PartnerKind::*;
    Some(match subsys_vendor {
        0x1462 => ("MSI", Retail),
        0x1043 => ("ASUS", Retail),
        0x1458 => ("Gigabyte", Retail),
        0x19DA => ("Zotac", Retail),
        0x1569 => ("Palit", Retail),
        0x10B0 => ("Gainward", Retail),
        0x3842 => ("EVGA", Retail),
        0x1DA2 => ("Sapphire", Retail),
        0x148C => ("PowerColor", Retail),
        0x1682 | 0x1EAE => ("XFX", Retail),
        0x1849 => ("ASRock", Retail),
        0x196E => ("PNY", Retail),
        0x7377 => ("Colorful", Retail),
        0x1B4C => ("KFA2", Retail),
        0x10DE => ("NVIDIA", Reference),
        0x1002 => ("AMD", Reference),
        0x8086 => ("Intel", Reference),
        0x1028 => ("Dell", Oem),
        0x103C => ("HP", Oem),
        0x17AA => ("Lenovo", Oem),
        0x1025 => ("Acer", Oem),
        0x1179 => ("Toshiba", Oem),
        0x144D => ("Samsung", Oem),
        0x152D => ("Quanta", Oem),
        0x1558 => ("Clevo", Oem),
        0x1D05 => ("Tongfang", Oem),
        0x105B => ("Foxconn", Oem),
        _ => return None,
    })
}

/// What a graphics-card brand is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PartnerKind {
    /// A retail board partner (MSI, Sapphire ...).
    Retail,
    /// The chip maker's own board (Founders Edition, AMD/Intel reference).
    Reference,
    /// A PC maker's card that is not sold separately.
    Oem,
}

/// Classifies a canonical brand name the same way as [`gpu_partner`].
pub(crate) fn partner_kind(name: &str) -> PartnerKind {
    match name {
        "NVIDIA" | "AMD" | "Intel" => PartnerKind::Reference,
        "Dell" | "HP" | "Lenovo" | "Acer" | "Fujitsu" | "Medion" | "Apple" | "Microsoft" | "Quanta" | "Clevo"
        | "Tongfang" | "Foxconn" => PartnerKind::Oem,
        _ => PartnerKind::Retail,
    }
}

/// Brand of an add-in card from its PCI subsystem vendor id (not the chip maker).
pub(crate) fn card_brand(subsys_vendor: u16) -> Option<&'static str> {
    Some(match subsys_vendor {
        0x1102 => "Creative",
        0x1043 => "ASUS",
        0x1458 => "Gigabyte",
        0x1462 => "MSI",
        0x1849 => "ASRock",
        0x8086 => "Intel",
        0x10EC => "Realtek",
        0x1D6A => "Aquantia",
        0x1FC9 => "Tehuti",
        0x12AB => "AVerMedia",
        0x1CD7 => "Magewell",
        0x1461 => "AVerMedia",
        0x13F6 => "C-Media",
        0x1186 => "D-Link",
        0x1737 => "Linksys",
        0x2646 => "Kingston",
        0x15B7 => "SanDisk",
        0x144D => "Samsung",
        0x1B21 => "ASMedia",
        0x1912 => "Renesas",
        0x9005 => "Adaptec",
        0x1000 => "Broadcom",
        0x14E4 => "Broadcom",
        0x15B3 => "Mellanox",
        0x1077 => "QLogic",
        0x10DF => "Emulex",
        0x2109 => "VIA",
        _ => return None,
    })
}

/// Alternative spellings that count as "the brand is named in the title".
pub(crate) fn aliases(name: &str) -> &'static [&'static str] {
    match name {
        "ASUS" => &["asus", "asustek"],
        "Gigabyte" => &["gigabyte", "giga-byte", "aorus"],
        "WD" => &["wd", "western digital", "wdc", "wd_black"],
        "SK hynix" => &["hynix", "skhynix", "sk hynix"],
        "ADATA" => &["adata", "a-data", "xpg"],
        "TeamGroup" => &["teamgroup", "team group", "t-force", "tforce", "team"],
        "KFA2" => &["kfa2", "galax"],
        "Kingston" => &["kingston", "hyperx"],
        "G.Skill" => &["g.skill", "gskill", "g skill"],
        "Samsung" => &["samsung", "サムスン", "三星"],
        "Corsair" => &["corsair", "コルセア", "海盗船"],
        "Crucial" => &["crucial", "ballistix", "英睿达"],
        "Kioxia" => &["kioxia", "キオクシア"],
        "be quiet!" => &["be quiet"],
        "PowerColor" => &["powercolor", "撼讯"],
        "Sapphire" => &["sapphire", "蓝宝石"],
        "MSI" => &["msi", "微星"],
        "Zotac" => &["zotac", "索泰"],
        "Palit" => &["palit", "パリット"],
        _ => &[],
    }
}

/// Is the brand named in a title? `title_tokens` are the title's tokens, `title_low` the
/// normalised lower-case title, `title_sq` its squashed form.
pub(crate) fn present(
    name: &str,
    title_tokens: &std::collections::HashSet<String>,
    title_low: &str,
    title_sq: &str,
) -> bool {
    let own = tokens(name);
    if !own.is_empty() && own.iter().all(|t| title_tokens.contains(t)) {
        return true;
    }
    let sq = squash(name);
    if sq.len() >= 4 && title_sq.contains(&sq) {
        return true;
    }
    aliases(name).iter().any(|a| {
        let at = tokens(a);
        if a.is_ascii() { !at.is_empty() && at.iter().all(|t| title_tokens.contains(t)) } else { title_low.contains(a) }
    })
}

/// Tokens of a brand and its aliases (excluded from query coverage).
pub(crate) fn brand_tokens(name: &str) -> Vec<String> {
    let mut out = tokens(name);
    for a in aliases(name) {
        out.extend(tokens(a));
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Memory

/// JEDEC manufacturer codes as BIOSes print them (bank byte with parity, code byte with parity).
/// Cross-checked values from the research notes; Nanya is left out because the notes disagree
/// on its bank.
const JEDEC: &[(&str, &str)] = &[
    ("802C", "Micron"),
    ("80AD", "SK hynix"),
    ("80CE", "Samsung"),
    ("80C1", "Infineon"),
    ("0198", "Kingston"),
    ("029E", "Corsair"),
    ("04CD", "G.Skill"),
    ("859B", "Crucial"),
    ("04CB", "ADATA"),
    ("04EF", "TeamGroup"),
    ("8502", "Patriot"),
    ("014F", "Transcend"),
    ("017A", "Apacer"),
    ("01BA", "PNY"),
    ("8313", "GeIL"),
    ("0443", "Ramaxel"),
    ("86D3", "Silicon Power"),
    ("8394", "Mushkin"),
    ("02FE", "Elpida"),
    ("0898", "KLEVV"),
    ("8A91", "CXMT"),
    ("075D", "Goodram"),
    ("8AC2", "Thermaltake"),
    ("0B92", "Kingbank"),
    ("8A76", "Lexar"),
    ("865E", "Lexar"),
    ("89F7", "Netac"),
    ("0BDC", "ASUS"),
];

/// Decodes a hex JEDEC manufacturer field (`80AD`, `0x80AD`, `80AD000080AD`, `859B000000000000`).
fn jedec(s: &str) -> Option<&'static str> {
    let h = s.trim().trim_start_matches("0x").trim_start_matches("0X").to_ascii_uppercase();
    if h.len() < 4 || h.len() > 16 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let code = h.get(..4)?;
    let rest = h.get(4..)?;
    let shape_ok = rest.is_empty()
        || rest.bytes().all(|b| b == b'0')
        || (h.len() == 12 && h.get(4..8) == Some("0000") && h.get(8..12) == Some(code));
    if !shape_ok {
        return None;
    }
    JEDEC.iter().find(|(c, _)| *c == code).map(|(_, n)| *n)
}

/// `true` when the field is a hex code (resolved or not) rather than a name.
pub(crate) fn is_hex_code(s: &str) -> bool {
    let h = s.trim().trim_start_matches("0x").trim_start_matches("0X");
    h.len() >= 4 && h.bytes().all(|b| b.is_ascii_hexdigit()) && h.bytes().any(|b| b.is_ascii_digit())
}

/// Memory brand from the manufacturer field, else from the part-number prefix.
pub(crate) fn memory(manufacturer: Option<&str>, part: Option<&str>) -> Option<String> {
    if let Some(m) = manufacturer.and_then(clean) {
        if let Some(n) = jedec(&m) {
            return Some(n.to_string());
        }
        if !is_hex_code(&m) {
            if let Some(v) = known(&m) {
                return Some(v.name);
            }
            let low = m.to_lowercase();
            if let Some((_, n)) = MEMORY_NAMES.iter().find(|(k, _)| low.contains(k)) {
                return Some((*n).to_string());
            }
        }
    }
    static RES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| compile(PN_PREFIX));
    let pn = part?.to_ascii_uppercase();
    RES.iter().find(|(rx, _)| rx.is_match(&pn)).map(|(_, n)| (*n).to_string())
}

const MEMORY_NAMES: &[(&str, &str)] = &[
    ("corsair", "Corsair"),
    ("kingston", "Kingston"),
    ("hyperx", "Kingston"),
    ("skill", "G.Skill"),
    ("crucial", "Crucial"),
    ("micron", "Micron"),
    ("samsung", "Samsung"),
    ("hynix", "SK hynix"),
    ("patriot", "Patriot"),
    ("a-data", "ADATA"),
    ("adata", "ADATA"),
    ("team", "TeamGroup"),
    ("geil", "GeIL"),
    ("klevv", "KLEVV"),
];

/// Part-number prefixes that reveal the brand when the manufacturer field is useless.
const PN_PREFIX: &[(&str, &str)] = &[
    (r"^CM[A-Z]{1,4}\d+GX\dM\d", "Corsair"),
    (r"^F[345]-\d{4}", "G.Skill"),
    (r"^(KHX|KF\d|KVR|HX\d|KCP|KSM|99U|9905|9965|ACR|KTD|KTH|KTL)", "Kingston"),
    (r"^(BLS|BLT|BLM|BLE|BL|CT)\d", "Crucial"),
    (r"^M[34]\d{2}[A-Z]", "Samsung"),
    (r"^HM[ACT]", "SK hynix"),
    (r"^(MTA?\d|\d+[AJK]TF)", "Micron"),
    (r"^(PVE|PVS|PVB|PVV|PSD|PV)\d", "Patriot"),
    (r"^(AX4U|AX5U|AD4U|AD5U|AD4S)", "ADATA"),
    (r"^(TEAMGROUP|TLZ|TDP|TED|TPD|TF\d|FF\d)", "TeamGroup"),
];

/// Canonical brand from the start of a drive model string (`Samsung SSD ...`, `WDC WD10...`).
pub(crate) fn drive(model_upper: &str) -> Option<&'static str> {
    static RES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
        compile(&[
            (r"^SAMSUNG\b|^MZ[0-9A-Z]", "Samsung"),
            (r"^(WDC\b|WD[_ ]|WD\d|WDS\d|WD(BLACK|BLUE|GREEN|RED)\b)", "WD"),
            (r"^(ST\d|SEAGATE\b)", "Seagate"),
            (r"^TOSHIBA\b", "Toshiba"),
            (r"^KINGSTON\b", "Kingston"),
            (r"^(CRUCIAL\b|CRUCIAL_|CT\d)", "Crucial"),
            (r"^INTEL\b", "Intel"),
            (r"^(SHGP|SKHYNIX|SK HYNIX|HFS|HFM)", "SK hynix"),
            (r"^(MICRON\b|MICRON_|MTFD)", "Micron"),
            (r"^(KIOXIA\b|KBG|KXG|THNSN)", "Kioxia"),
        ])
    });
    RES.iter().find(|(rx, _)| rx.is_match(model_upper)).map(|(_, n)| *n)
}

/// Compiles a `(pattern, value)` table once.
fn compile<T: Copy>(table: &[(&str, T)]) -> Vec<(Regex, T)> {
    table.iter().map(|(p, v)| (Regex::new(p).expect("table regex of wmpcw-identify is valid"), *v)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_vendors() {
        let n = |s: &str| canon(s).map(|v| v.name);
        assert_eq!(n("ASUSTeK COMPUTER INC.").as_deref(), Some("ASUS"));
        assert_eq!(n("Micro-Star International Co., Ltd.").as_deref(), Some("MSI"));
        assert_eq!(n("Gigabyte Technology Co., Ltd.").as_deref(), Some("Gigabyte"));
        assert_eq!(n("Advanced Micro Devices, Inc.").as_deref(), Some("AMD"));
        assert_eq!(n("GenuineIntel").as_deref(), Some("Intel"));
        assert_eq!(n("(Standardlaufwerke)"), None);
        assert_eq!(n("To Be Filled By O.E.M."), None);
        assert!(canon("Dell Inc.").is_some_and(|v| v.oem_system));
        assert!(canon("LENOVO").is_some_and(|v| v.oem_system && v.name == "Lenovo"));
        assert_eq!(n("Some Brand Ltd").as_deref(), Some("Some Brand Ltd"));
    }

    #[test]
    fn memory_vendors() {
        assert_eq!(memory(Some("80AD000080AD"), None).as_deref(), Some("SK hynix"));
        assert_eq!(memory(Some("04CD"), None).as_deref(), Some("G.Skill"));
        assert_eq!(memory(Some("0x859B"), None).as_deref(), Some("Crucial"));
        assert_eq!(memory(Some("Patriot Memory (PDP Systems)"), None).as_deref(), Some("Patriot"));
        assert_eq!(memory(Some("Unknown"), Some("CMK16GX4M2B3200C16")).as_deref(), Some("Corsair"));
        assert_eq!(memory(Some("G Skill Intl"), None).as_deref(), Some("G.Skill"));
        assert_eq!(memory(Some("A-DATA Technology"), None).as_deref(), Some("ADATA"));
        assert_eq!(memory(Some("Team Group Inc."), None).as_deref(), Some("TeamGroup"));
        assert_eq!(memory(Some("0000"), None), None);
    }
}
