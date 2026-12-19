//! Add-in cards, recognised USB devices (coolers, PSUs, fan hubs) and firmware-described PSUs.

use wmpcw_model::component::attr;
use wmpcw_model::hardware::{RawPciDevice, RawPsu, RawUsbDevice};
use wmpcw_model::{ComponentKind, IdentityQuality, SkipReason};

use crate::build::Draft;
use crate::text::{clean, clean_opt, collapse_ws, has_digit, re, tokens};
use crate::vendor;

/// Rated watts in a PSU model name (`HX1000i` -> 1000, `RM850x` -> 850, `750W` -> 750).
pub(crate) fn watts_in(model: &str) -> Option<u32> {
    re!(r"(?i)(?:^|[^0-9])(\d{3,4})\s*(?:W\b|[a-z]{0,3}\b)")
        .captures_iter(model)
        .filter_map(|c| c.get(1)?.as_str().parse::<u32>().ok())
        .find(|w| (200..=3000).contains(w))
}

/// A power supply the firmware describes with real data.
pub(crate) fn psu(p: &RawPsu) -> Option<Draft> {
    let model = clean_opt(p.model.as_deref())?;
    let mut d = Draft::new(ComponentKind::PowerSupply);
    d.raw.push(("PSU model (firmware)".into(), model.clone()));
    if let Some(m) = p.manufacturer.as_deref().filter(|s| !s.trim().is_empty()) {
        d.raw.push(("PSU manufacturer (firmware)".into(), m.trim().to_string()));
    }
    let v = p.manufacturer.as_deref().and_then(vendor::canon).or_else(|| vendor::known(&model));
    d.vendor = v.as_ref().map(|v| v.name.clone());
    d.name = match &d.vendor {
        Some(b) if !model.to_lowercase().starts_with(&b.to_lowercase()) => format!("{b} {model}"),
        _ => model.clone(),
    };
    let watts = p.max_power_watts.filter(|w| (100..=5000).contains(w)).or_else(|| watts_in(&model));
    if let Some(w) = watts {
        d.attrs.insert(attr::WATTS.into(), w.to_string());
        d.summary = format!("{w} W");
        d.raw.push(("Rated power".into(), format!("{w} W")));
    }
    let oem = v.as_ref().is_some_and(|v| v.oem_system);
    if oem {
        d.skip = Some(SkipReason::OemOnly);
        d.identity = IdentityQuality::Model;
    } else if tokens(&model).iter().any(|t| has_digit(t)) && d.vendor.is_some() {
        d.identity = IdentityQuality::Model;
    } else {
        d.identity = IdentityQuality::Unknown;
        d.skip = Some(SkipReason::Unidentified);
    }
    Some(d)
}

/// A USB device inside the case that the scanner recognised (AIO pump, smart PSU, fan hub).
pub(crate) fn usb(u: &RawUsbDevice) -> Option<Draft> {
    let known = u.known.as_ref()?;
    if known.kind == ComponentKind::Motherboard {
        // The mainboard's own RGB / LED controller (`RGB Fusion 2.0`, `Aura`): an onboard
        // device, priced with the board. Listing it would also add a second "mainboard"
        // and change the board's id from `board` to `board-0`.
        return None;
    }
    let mut d = Draft::new(known.kind);
    d.raw.push(("USB id".into(), format!("{:04X}:{:04X}", u.vid, u.pid)));
    if !u.name.trim().is_empty() {
        d.raw.push(("USB device name".into(), u.name.trim().to_string()));
    }
    if let Some(m) = u.manufacturer.as_deref().filter(|s| !s.trim().is_empty()) {
        d.raw.push(("USB manufacturer".into(), m.trim().to_string()));
    }
    let brand = vendor::canon(&known.vendor).map_or_else(|| known.vendor.trim().to_string(), |v| v.name);
    let model = clean(&known.model).unwrap_or_default();
    d.vendor = (!brand.is_empty()).then(|| brand.clone());
    d.name = collapse_ws(&format!("{brand} {model}"));
    if known.kind == ComponentKind::PowerSupply
        && let Some(w) = watts_in(&model)
    {
        d.attrs.insert(attr::WATTS.into(), w.to_string());
        d.summary = format!("{w} W");
    }
    if known.exact && !model.is_empty() {
        d.identity = IdentityQuality::Model;
        if d.summary.is_empty() {
            d.summary = "Recognised by its USB id".into();
        }
    } else {
        // Only the product family is known (several models share the USB id).
        d.identity = IdentityQuality::Generic;
        d.skip = Some(SkipReason::Unidentified);
        d.summary = "Only the product family is known; pick the exact model to price it".into();
    }
    Some(d)
}

/// An add-in card. Onboard devices and functions without a kind are not listed.
pub(crate) fn pci(p: &RawPciDevice) -> Option<Draft> {
    if p.onboard {
        return None;
    }
    let kind = p.kind_hint?;
    if matches!(kind, ComponentKind::Gpu | ComponentKind::Storage | ComponentKind::Cpu | ComponentKind::Memory) {
        // graphics and drives are listed from their own sources
        return None;
    }
    if p.class.eq_ignore_ascii_case("Display") {
        return None;
    }
    let mut d = Draft::new(kind);
    d.raw.push(("Device".into(), p.name.trim().to_string()));
    d.raw.push(("Device class".into(), p.class.trim().to_string()));
    d.raw.push((
        "PCI id".into(),
        format!(
            "{:04X}:{:04X} subsystem {:04X}:{:04X}",
            p.ids.vendor, p.ids.device, p.ids.subsys_vendor, p.ids.subsys_device
        ),
    ));
    for (label, value) in [
        ("Vendor (PCI id database)", &p.vendor_name),
        ("Device (PCI id database)", &p.device_name),
        ("Product (PCI id database)", &p.subsystem_name),
        ("Driver manufacturer", &p.manufacturer),
    ] {
        if let Some(v) = value.as_deref().filter(|v| !v.trim().is_empty()) {
            d.raw.push((label.into(), v.trim().to_string()));
        }
    }
    let brand = vendor::card_brand(p.ids.subsys_vendor)
        .map(str::to_string)
        .or_else(|| p.vendor_name.as_deref().and_then(vendor::canon).map(|v| v.name))
        .or_else(|| p.manufacturer.as_deref().and_then(vendor::known).map(|v| v.name));
    d.vendor = brand.clone();
    let product = clean_opt(p.subsystem_name.as_deref());
    let fallback =
        clean_opt(p.device_name.as_deref()).or_else(|| clean(&p.name)).unwrap_or_else(|| "Add-in card".into());
    let with_brand = |s: &str| match &brand {
        Some(b) if !s.to_lowercase().starts_with(&b.to_lowercase()) => format!("{b} {s}"),
        _ => s.to_string(),
    };
    d.summary = match kind {
        ComponentKind::NetworkCard => "Network card",
        ComponentKind::SoundCard => "Sound card",
        ComponentKind::ExpansionCard => "Add-in card",
        _ => "Add-in device",
    }
    .into();
    match product {
        // The database names a retail product for this subsystem.
        Some(prod) if tokens(&prod).iter().any(|t| has_digit(t)) || tokens(&prod).len() >= 2 => {
            d.name = with_brand(&prod);
            d.identity = IdentityQuality::Model;
        }
        _ => {
            d.name = with_brand(&fallback);
            d.identity = IdentityQuality::Generic;
            d.skip = Some(SkipReason::Unidentified);
            d.summary.push_str(" · exact retail product unknown");
        }
    }
    Some(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watts() {
        assert_eq!(watts_in("HX1000i"), Some(1000));
        assert_eq!(watts_in("RM850x"), Some(850));
        assert_eq!(watts_in("Straight Power 11 750W"), Some(750));
        assert_eq!(watts_in("Kraken X"), None);
    }
}
