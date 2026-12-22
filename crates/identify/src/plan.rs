//! Search plans: the queries to try for a component, most specific first (notes §9).

use wmpcw_model::component::attr;
use wmpcw_model::{Component, ComponentKind, IdentityQuality, Origin, QueryKind, SearchQuery, SkipReason};

use crate::memory::{self, PnKind};
use crate::text::{collapse_ws, fmt_cap, has_digit, is_cap, re, remove, tokens};
use crate::vendor::{self, PartnerKind};
use crate::{BOARD_CODE, cpu, gpu, storage};

/// `name` without a leading `brand ` (case-insensitive).
pub(crate) fn without_brand(name: &str, brand: Option<&str>) -> String {
    if let Some(b) = brand {
        let prefix = format!("{} ", b.to_lowercase());
        if name.to_lowercase().starts_with(&prefix) {
            return name.get(prefix.len()..).unwrap_or("").trim().to_string();
        }
    }
    name.trim().to_string()
}

/// Memory unit facts of a component: modules per retail unit, GB per module, total GB per unit.
pub(crate) struct MemoryUnit {
    pub modules: u32,
    pub module_gb: u64,
    pub unit_gb: u64,
    pub ddr: Option<String>,
    pub speed: Option<u32>,
    pub sodimm: bool,
}

pub(crate) fn memory_unit(c: &Component) -> Option<MemoryUnit> {
    let count = c.attr_u64(attr::MODULE_COUNT).filter(|n| *n > 0)?;
    let module_bytes = c.attr_u64(attr::MODULE_BYTES).filter(|b| *b > 0)?;
    let qty = u64::from(c.quantity.max(1));
    let modules = if count % qty == 0 { count / qty } else { count };
    let module_gb = module_bytes.saturating_add(536_870_912) / 1_073_741_824;
    Some(MemoryUnit {
        modules: u32::try_from(modules).unwrap_or(1),
        module_gb,
        unit_gb: module_gb.saturating_mul(modules),
        ddr: c.attr(attr::MEMORY_TYPE).map(str::to_string),
        speed: c.attr_u64(attr::SPEED_MTS).and_then(|s| u32::try_from(s).ok()),
        sodimm: c.attr(attr::FORM_FACTOR) == Some("SODIMM"),
    })
}

/// A query is acceptable only if it names a model, not just a brand or a product class:
/// at least one token with letters and digits or a number of three or more digits.
/// Names without digits (`ROG CROSSHAIR VIII HERO`) need at least two words besides the brand.
fn specific_enough(text: &str, brand: Option<&str>) -> bool {
    let brand_tokens = brand.map(vendor::brand_tokens).unwrap_or_default();
    let toks: Vec<String> = tokens(text).into_iter().filter(|t| !brand_tokens.contains(t) && !is_cap(t)).collect();
    let model_number =
        toks.iter().any(|t| has_digit(t) && (t.chars().any(|c| c.is_ascii_alphabetic()) || t.len() >= 3));
    let words = toks.iter().filter(|t| t.chars().count() >= 3 && !has_digit(t)).count();
    model_number || words >= 2
}

/// A search text the way platforms write product names: `850 W` and `850 Watt` become `850W`
/// (Geizhals finds nothing for a separate `W`).
pub(crate) fn search_text(text: &str) -> String {
    collapse_ws(&re!(r"(?i)\b(\d{2,4})\s*(?:watts?|w)\b").replace_all(text, "${1}W"))
}

fn push(out: &mut Vec<SearchQuery>, text: String, kind: QueryKind) {
    let text = search_text(&text);
    if text.is_empty() || out.iter().any(|q| q.text.eq_ignore_ascii_case(&text)) {
        return;
    }
    out.push(SearchQuery::new(text, kind));
}

/// The ordered queries for a component.
pub(crate) fn plan(c: &Component) -> Vec<SearchQuery> {
    let mut out = Vec::new();
    if c.origin == Origin::Manual {
        push(&mut out, c.name.trim().to_string(), QueryKind::Model);
        return out;
    }
    if matches!(
        c.skip,
        Some(SkipReason::IntegratedGraphics) | Some(SkipReason::Unidentified) | Some(SkipReason::Onboard)
    ) || c.identity == IdentityQuality::Unknown
    {
        return out;
    }
    let brand = c.vendor.as_deref();
    match c.kind {
        ComponentKind::Cpu => {
            push(&mut out, c.name.clone(), QueryKind::Model);
            let bare = without_brand(&c.name, brand);
            if cpu::parse(&c.name).is_some() {
                push(&mut out, bare, QueryKind::Model);
            }
        }
        ComponentKind::Gpu => gpu_plan(c, &mut out),
        ComponentKind::Motherboard => {
            push(&mut out, c.name.clone(), QueryKind::Model);
            if let (Some(code), Some(b)) = (c.attr(BOARD_CODE), brand) {
                push(&mut out, format!("{b} {code}"), QueryKind::Model);
            }
        }
        ComponentKind::Memory => memory_plan(c, &mut out),
        ComponentKind::Storage => storage_plan(c, &mut out),
        _ => {
            if c.identity >= IdentityQuality::Model {
                push(&mut out, c.name.clone(), QueryKind::Model);
            }
        }
    }
    out.retain(|q| q.kind == QueryKind::PartNumber || specific_enough(&q.text, brand));
    out
}

fn gpu_plan(c: &Component, out: &mut Vec<SearchQuery>) {
    let Some(chip) = gpu::chip_of(c.attr(attr::CHIP), &c.name) else {
        push(out, c.name.clone(), QueryKind::Model);
        return;
    };
    let partner = c.vendor.as_deref().filter(|v| vendor::partner_kind(v) == PartnerKind::Retail && *v != "KFA2");
    if c.identity >= IdentityQuality::Model {
        // the full card name, without the memory size (`10GB` is noise for search engines)
        push(out, remove(re!(r"(?i)\b\d+\s*GB\b"), &c.name), QueryKind::Model);
    }
    if let Some(p) = partner {
        push(out, format!("{p} {}", chip.display), QueryKind::Generic);
    }
    push(out, chip.display.clone(), QueryKind::Generic);
}

fn memory_plan(c: &Component, out: &mut Vec<SearchQuery>) {
    let brand = c.vendor.as_deref();
    let unit = memory_unit(c);
    let decoded = c.part_number.as_deref().map(|pn| memory::decode(brand, pn, unit.as_ref().map_or(1, |u| u.modules)));
    let spec_query = |family: Option<&str>, cl: Option<u32>| -> Option<String> {
        let u = unit.as_ref()?;
        let b = brand?;
        let ddr = u.ddr.as_deref()?;
        let speed = u.speed?;
        let fam = family.map(|f| format!(" {f}")).unwrap_or_default();
        let cl = cl.map(|c| format!(" CL{c}")).unwrap_or_default();
        let so = if u.sodimm { " SO-DIMM" } else { "" };
        Some(format!("{b}{fam} {ddr}-{speed}{cl} {}GB{so}", u.unit_gb))
    };
    if let Some(d) = decoded {
        match d.kind {
            PnKind::Kit | PnKind::SingleModule => {
                if let Some(r) = d.retail.or_else(|| c.part_number.clone()) {
                    push(out, r, QueryKind::PartNumber);
                }
                // G.Skill / Crucial kits: the single-module number finds listings that name it
                if let Some(m) = d.module {
                    push(out, m, QueryKind::PartNumber);
                }
            }
            PnKind::ModuleOfKit | PnKind::ModuleWithKitPrefix => {
                let modules = unit.as_ref().map_or(1, |u| u.modules);
                if modules > 1
                    && let Some(r) = d.retail
                {
                    push(out, r, QueryKind::PartNumber);
                }
                if let Some(m) = d.module {
                    push(out, m, QueryKind::PartNumber);
                }
            }
            PnKind::KingstonSpd | PnKind::Junk => {}
            PnKind::Unknown => {
                if let Some(pn) = &c.part_number {
                    push(out, pn.clone(), QueryKind::PartNumber);
                }
                if let Some(q) = spec_query(None, None) {
                    push(out, q, QueryKind::Generic);
                }
            }
        }
    }
    if out.is_empty() {
        // Kingston SPD numbers and marketing strings: search the specification
        let fam = if c.name.contains("FURY Beast") {
            Some("FURY Beast")
        } else if c.name.contains("HyperX Fury") {
            Some("HyperX Fury")
        } else {
            None
        };
        let cl = c.raw.iter().find_map(|(_, v)| {
            re!(r"(?:KF|KHX)\d{4}C(\d{2})").captures(&v.to_ascii_uppercase()).and_then(|m| m[1].parse::<u32>().ok())
        });
        if let Some(q) = spec_query(fam, if fam.is_some() { cl } else { None }) {
            push(out, q, QueryKind::Generic);
        }
        if fam.is_some()
            && let Some(q) = spec_query(fam, None)
        {
            push(out, q, QueryKind::Generic);
        }
    }
}

fn storage_plan(c: &Component, out: &mut Vec<SearchQuery>) {
    let brand = c.vendor.as_deref().unwrap_or("");
    match c.part_number.as_deref() {
        Some(pn) => {
            let up = pn.to_ascii_uppercase();
            match brand {
                "Samsung" if up.starts_with("MZ-") => {
                    push(out, pn.to_string(), QueryKind::PartNumber);
                    push(out, c.name.clone(), QueryKind::Model);
                }
                "Samsung" => {
                    push(out, pn.to_string(), QueryKind::PartNumber);
                    if let Some(head) = pn.split('-').next() {
                        push(out, head.to_string(), QueryKind::PartNumber);
                    }
                }
                "Seagate" if up.starts_with('Z') => {
                    push(out, pn.to_string(), QueryKind::PartNumber);
                    push(out, c.name.clone(), QueryKind::Model);
                }
                "Toshiba" => push(out, format!("Toshiba {pn}"), QueryKind::PartNumber),
                "Intel" | "SK hynix" => push(out, pn.to_string(), QueryKind::PartNumber),
                "" => push(out, pn.to_string(), QueryKind::PartNumber),
                b => {
                    push(out, format!("{b} {pn}"), QueryKind::PartNumber);
                    push(out, pn.to_string(), QueryKind::PartNumber);
                    // notes §9: then `<Vendor> <model> <cap>` for shops whose titles omit the
                    // number (`WD_BLACK SN750 1 TB, SSD`); the scorer accepts those by series
                    if c.skip.is_none()
                        && let Some(series) = storage::series_of(Some(b), pn)
                        && let Some(gb) = c.attr_u64(attr::CAPACITY_BYTES).map(storage::bytes_to_gb)
                    {
                        push(out, format!("{b} {series} {}", fmt_cap(gb)), QueryKind::Model);
                    }
                }
            }
        }
        None => {
            if c.skip == Some(SkipReason::OemOnly) {
                // OEM drives without a number: only the retail line they belong to
                if let Some(m) = re!(r"(?i)\bPC\s+(SN\d{3,4}\w*)").captures(&c.name) {
                    push(out, format!("{brand} {}", &m[1]), QueryKind::Model);
                } else {
                    push(out, c.name.clone(), QueryKind::Model);
                }
                return;
            }
            push(out, c.name.clone(), QueryKind::Model);
            if brand == "WD"
                && let Some(m) = re!(r"(?i)\b(SN\d{3,4}[A-Z]?)\b(.*)$").captures(&c.name)
            {
                push(out, format!("WD {} {}", &m[1], m[2].trim()), QueryKind::Model);
            }
        }
    }
}
