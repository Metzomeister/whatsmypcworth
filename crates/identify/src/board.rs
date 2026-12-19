//! Mainboards (notes §5.3): vendor, product, MSI board codes, OEM boards.

use wmpcw_model::component::attr;
use wmpcw_model::hardware::{RawBoard, RawSystem};
use wmpcw_model::{ComponentKind, IdentityQuality, SkipReason};

use crate::BOARD_CODE;
use crate::build::Draft;
use crate::text::{clean, clean_opt, collapse_ws, re};
use crate::vendor;

/// SMBIOS chassis types of portable machines (laptop, notebook, sub-notebook, convertible ...).
pub(crate) fn is_portable_chassis(t: u8) -> bool {
    matches!(t, 8 | 9 | 10 | 11 | 14 | 30 | 31 | 32)
}

/// Chipset in a board name (`B550`, `Z790`, `X670E`, `TRX40`).
pub(crate) fn chipset(product: &str) -> Option<String> {
    re!(r"(?i)\b(TRX\d{2}|WRX\d{2}|[ABHQXZW]\d{2,3}[EM]?)\b")
        .captures(product)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_ascii_uppercase())
}

/// Extracts and removes an MSI board code `MS-7C91` from a product string.
pub(crate) fn split_code(product: &str) -> (String, Option<String>) {
    match re!(r"(?i)\(?\b(MS-[0-9A-Z]{4})\b\)?").captures(product) {
        Some(c) => {
            let code = c.get(1).map(|m| m.as_str().to_ascii_uppercase());
            let whole = c.get(0).map_or("", |m| m.as_str());
            (collapse_ws(&product.replacen(whole, " ", 1)), code)
        }
        None => (product.to_string(), None),
    }
}

/// OEM board numbers: Dell `0YNVJG`, HP `8054`, Lenovo `3102`, Fujitsu `D3644-B1`.
fn is_oem_product(p: &str) -> bool {
    if re!(r"^(SKYBAY|D\d{4}-[A-Z]\d)$").is_match(p) {
        return true;
    }
    re!(r"^(0?[0-9A-Z]{5,6}|[0-9A-F]{4})$").is_match(p)
        && !re!(r"^[A-Z]+$").is_match(p)
        && !re!(r"^(TRX|WRX|[ABHQXZW]\d{2,3})").is_match(p)
}

/// The mainboard component, if the firmware names one.
pub(crate) fn draft(board: &RawBoard, system: Option<&RawSystem>) -> Draft {
    let mut d = Draft::new(ComponentKind::Motherboard);
    d.raw.push(("Board manufacturer".into(), board.manufacturer.trim().to_string()));
    d.raw.push(("Board product".into(), board.product.trim().to_string()));
    if let Some(v) = board.version.as_deref().filter(|v| !v.trim().is_empty()) {
        d.raw.push(("Board version".into(), v.trim().to_string()));
    }
    let sys_vendor = system.and_then(|s| s.manufacturer.as_deref()).and_then(vendor::canon);
    let sys_product = system.and_then(|s| clean_opt(s.product_name.as_deref()));
    let portable = system.and_then(|s| s.chassis_type).is_some_and(is_portable_chassis);
    if let Some(s) = system {
        for (label, value) in [
            ("System manufacturer", &s.manufacturer),
            ("System product", &s.product_name),
            ("System family", &s.family),
        ] {
            if let Some(v) = value.as_deref().filter(|v| !v.trim().is_empty()) {
                d.raw.push((label.into(), v.trim().to_string()));
            }
        }
        if let Some(t) = s.chassis_type {
            d.raw.push(("Chassis type".into(), t.to_string()));
        }
    }

    let v = vendor::canon(&board.manufacturer).or_else(|| sys_vendor.clone());
    d.vendor = v.as_ref().map(|v| v.name.clone());
    let Some(product) = clean(&board.product) else {
        d.name = match &d.vendor {
            Some(v) => format!("{v} mainboard"),
            None => "Unknown mainboard".into(),
        };
        d.identity = IdentityQuality::Unknown;
        d.skip = Some(SkipReason::Unidentified);
        d.summary = "The firmware does not name the mainboard model".into();
        return d;
    };
    let (product, code) = split_code(&product);
    let oem_vendor = v.as_ref().is_some_and(|v| v.oem_system);
    if oem_vendor || portable || is_oem_product(&product) {
        let shown = if product.is_empty() { code.clone().unwrap_or_default() } else { product.clone() };
        d.name = collapse_ws(&format!("{} {shown}", d.vendor.clone().unwrap_or_default()));
        d.identity = IdentityQuality::Model;
        d.skip = Some(SkipReason::OemOnly);
        let system_name = match (&sys_vendor, &sys_product) {
            (Some(v), Some(p)) if !p.to_lowercase().starts_with(&v.name.to_lowercase()) => format!("{} {p}", v.name),
            (_, Some(p)) => p.clone(),
            _ => String::new(),
        };
        d.summary = if system_name.is_empty() {
            "Mainboard of a pre-built system, not sold separately".into()
        } else {
            format!("Mainboard of the {system_name}, not sold separately")
        };
        return d;
    }
    if let Some(c) = &code {
        d.attrs.insert(BOARD_CODE.into(), c.clone());
    }
    let brand = d.vendor.clone().unwrap_or_default();
    if product.is_empty() || re!(r"(?i)^MS-[0-9A-Z]{4}$").is_match(&product) {
        // Only the MSI board code is known (older MSI firmware).
        let c = code.unwrap_or(product);
        d.name = collapse_ws(&format!("{brand} {c}"));
        d.identity = IdentityQuality::Model;
        d.summary = "Only the board code is known".into();
        return d;
    }
    d.name = if brand.is_empty() || product.to_lowercase().starts_with(&brand.to_lowercase()) {
        product.clone()
    } else {
        format!("{brand} {product}")
    };
    d.identity = IdentityQuality::Model;
    if let Some(cs) = chipset(&product) {
        d.summary = format!("Chipset {cs}");
        d.attrs.insert(attr::CHIPSET.into(), cs);
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_chipsets() {
        assert_eq!(split_code("MAG B550 TOMAHAWK (MS-7C91)"), ("MAG B550 TOMAHAWK".into(), Some("MS-7C91".into())));
        assert_eq!(chipset("ROG STRIX B550-F GAMING").as_deref(), Some("B550"));
        assert_eq!(chipset("PRIME B450M-A").as_deref(), Some("B450M"));
        assert!(is_oem_product("0YNVJG"));
        assert!(is_oem_product("8054"));
        assert!(is_oem_product("D3644-B1"));
        assert!(!is_oem_product("B550M Pro4"));
        assert!(!is_oem_product("SKYLAKE"));
        assert!(!is_oem_product("B450"));
        assert!(!is_oem_product("B550M"));
        assert!(is_oem_product("SKYBAY"));
    }
}
