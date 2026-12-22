//! Processors: CPUID brand strings -> model names (notes §5.1).

use regex::Regex;
use wmpcw_model::component::attr;
use wmpcw_model::hardware::RawCpu;
use wmpcw_model::{ComponentKind, IdentityQuality, SkipReason};

use crate::build::Draft;
use crate::text::{clean, collapse_ws, re, tokens};
use crate::vendor;

/// A recognised processor model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CpuModel {
    /// `Intel` / `AMD`, when known.
    pub vendor: Option<String>,
    /// Display name without the brand, e.g. `Core i5-14600K`, `Ryzen 7 7800X3D`.
    pub display: String,
    /// Tokens of the family that a title must name (`ryzen`, `threadripper`, `xeon` ...).
    pub family_tokens: Vec<String>,
    /// Soldered (BGA) laptop part that is never sold on its own.
    pub mobile: bool,
}

/// Removes clock speeds, core counts, iGPU suffixes and generation prefixes.
pub(crate) fn strip(s: &str) -> String {
    let steps: [&Regex; 10] = [
        re!(r"(?i)^\d+(st|nd|rd|th) Gen\s+"),
        re!(r"(?i)\s+CPU\s+@\s*[\d.]+\s*[GM]Hz$"),
        re!(r"(?i)\s*@\s*[\d.]+\s*[GM]Hz$"),
        re!(r"(?i)\s+(with|w/)\s+Radeon.*$"),
        re!(r"(?i),?\s+\d+\s+Compute Cores.*$"),
        re!(r"(?i)\s+Radeon R\d.*$"),
        re!(r"(?i)\s+(\d+|Dual|Triple|Quad|Six|Eight|Ten|Twelve|Sixteen)-Cores?(\s+Processor)?$"),
        re!(r"(?i)\s+Processor$"),
        re!(r"(?i)\s+CPU$"),
        re!(r"(?i)\s+Microsoft Surface\s+Edition$"),
    ];
    let mut s = collapse_ws(s);
    for rx in steps {
        s = collapse_ws(&rx.replace(&s, ""));
    }
    s
}

fn cap(c: &regex::Captures, i: usize) -> String {
    c.get(i).map_or(String::new(), |m| m.as_str().to_string())
}

/// Recognises the model in a (cleaned, stripped) brand string or product name.
pub(crate) fn parse(s: &str) -> Option<CpuModel> {
    let fam = |f: &str| -> Vec<String> { tokens(f) };
    let intel_mobile = re!(r"^(?:\d{3,5}(U|Y|H|HQ|HK|HS|HX|HL|G\d|M|MQ|MX|QM|XM|V|UE|HE|RE|NG\d)|1[2-4]\d{2}P)$");
    let amd_mobile = re!(r"^\d{4}(U|H|HS|HX|HN|M|E)$");

    if let Some(c) = re!(r"\bCore\s*2\s+(Duo|Quad|Extreme)\s+(?:CPU\s+)?([A-Z]{1,2}\d{4})\b").captures(s) {
        let mobile = re!(r"^[TPLSU]\d{4}$").is_match(&cap(&c, 2));
        return Some(CpuModel {
            vendor: Some("Intel".into()),
            display: format!("Core 2 {} {}", cap(&c, 1), cap(&c, 2)),
            family_tokens: vec![],
            mobile,
        });
    }
    if let Some(c) = re!(r"\bCore\s+Ultra\s+([3579])\s+(\d{3}[A-Z]{0,2})\b").captures(s) {
        let model = cap(&c, 2);
        return Some(CpuModel {
            vendor: Some("Intel".into()),
            display: format!("Core Ultra {} {}", cap(&c, 1), model),
            family_tokens: fam("ultra"),
            mobile: re!(r"(U|H|HX|V)$").is_match(&model),
        });
    }
    if let Some(c) = re!(r"\bCore\s+(i[3579])[- ](\d{3,5}[A-Z]{0,2}\d?)\b").captures(s) {
        let model = cap(&c, 2);
        return Some(CpuModel {
            vendor: Some("Intel".into()),
            display: format!("Core {}-{}", cap(&c, 1), model),
            family_tokens: vec![],
            mobile: intel_mobile.is_match(&model),
        });
    }
    if let Some(c) = re!(r"\bCore\s+(i[3579])\s+([A-Z]\s+)?(\d{3})\b").captures(s) {
        let letter = cap(&c, 2).trim().to_string();
        let display = collapse_ws(&format!("Core {} {}{}", cap(&c, 1), letter, cap(&c, 3)));
        return Some(CpuModel {
            vendor: Some("Intel".into()),
            display,
            family_tokens: vec![],
            mobile: !letter.is_empty() && letter != "K",
        });
    }
    if let Some(c) = re!(r"\bCore\s+([3579])\s+(\d{3}[A-Z]{0,2})\b").captures(s) {
        let model = cap(&c, 2);
        return Some(CpuModel {
            vendor: Some("Intel".into()),
            display: format!("Core {} {}", cap(&c, 1), model),
            family_tokens: fam("core"),
            mobile: intel_mobile.is_match(&model),
        });
    }
    let xeon = re!(
        r"\bXeon\s+(?:CPU\s+)?((?:Gold|Silver|Platinum|Bronze|w[3579]-)\s*\d{4,5}[A-Z]{0,2}|[EWD]-?\d{4,5}[A-Z]{0,2}(?:\s+[vV]\d)?|E[357]-\d{4}[A-Z]?(?:\s+[vV]\d)?|[XLEW]\d{4})\b"
    );
    if let Some(c) = xeon.captures(s) {
        return Some(CpuModel {
            vendor: Some("Intel".into()),
            display: format!("Xeon {}", cap(&c, 1).replace(" V", " v")),
            family_tokens: fam("xeon"),
            mobile: false,
        });
    }
    let pentium =
        re!(r"\b(Pentium|Celeron)\s+(?:Gold\s+|Silver\s+|Dual-Core\s+)?(?:CPU\s+)?([GJNE]?\d{3,4}[A-Z]{0,2})\b");
    if let Some(c) = pentium.captures(s) {
        let model = cap(&c, 2);
        return Some(CpuModel {
            vendor: Some("Intel".into()),
            display: format!("{} {}", cap(&c, 1), model),
            family_tokens: fam(&cap(&c, 1)),
            mobile: re!(r"^[JN]\d|U$|Y$").is_match(&model),
        });
    }
    if let Some(c) = re!(r"\bRyzen\s+Threadripper\s+(PRO\s+)?(\d{4}[A-Z]{0,2})\b").captures(s) {
        let pro = if c.get(1).is_some() { "PRO " } else { "" };
        return Some(CpuModel {
            vendor: Some("AMD".into()),
            display: format!("Ryzen Threadripper {pro}{}", cap(&c, 2)),
            family_tokens: fam("threadripper"),
            mobile: false,
        });
    }
    if let Some(c) = re!(r"\bRyzen\s+AI\s+(MAX\+?\s+)?(?:(\d)\s+)?(PRO\s+)?(HX\s+)?(\d{3})\b").captures(s) {
        return Some(CpuModel {
            vendor: Some("AMD".into()),
            display: collapse_ws(&cap(&c, 0)),
            family_tokens: fam("ryzen ai"),
            mobile: true,
        });
    }
    if let Some(c) = re!(r"\bRyzen\s+([3579])\s+(PRO\s+)?(\d{4}[A-Z0-9]{0,3})\b").captures(s) {
        let pro = if c.get(2).is_some() { "PRO " } else { "" };
        let model = cap(&c, 3);
        return Some(CpuModel {
            vendor: Some("AMD".into()),
            display: format!("Ryzen {} {pro}{model}", cap(&c, 1)),
            family_tokens: fam("ryzen"),
            mobile: amd_mobile.is_match(&model),
        });
    }
    if let Some(c) = re!(r"\bRyzen\s+([3579])\s+(\d{3})\b").captures(s) {
        return Some(CpuModel {
            vendor: Some("AMD".into()),
            display: format!("Ryzen {} {}", cap(&c, 1), cap(&c, 2)),
            family_tokens: fam("ryzen"),
            mobile: true,
        });
    }
    if let Some(c) = re!(r"\bEPYC\s+(\d{4}[A-Z]{0,2})\b").captures(s) {
        return Some(CpuModel {
            vendor: Some("AMD".into()),
            display: format!("EPYC {}", cap(&c, 1)),
            family_tokens: fam("epyc"),
            mobile: false,
        });
    }
    if let Some(c) = re!(r"\bAthlon\s+(?:Gold\s+|Silver\s+|PRO\s+)?(\d{3,4}[A-Z]{0,2})\b").captures(s) {
        let model = cap(&c, 1);
        return Some(CpuModel {
            vendor: Some("AMD".into()),
            display: format!("Athlon {model}"),
            family_tokens: fam("athlon"),
            mobile: re!(r"U$").is_match(&model),
        });
    }
    if let Some(c) = re!(r"\bFX\s*-\s*(\d{4}[A-Z]?)\b").captures(s) {
        return Some(CpuModel {
            vendor: Some("AMD".into()),
            display: format!("FX-{}", cap(&c, 1)),
            family_tokens: fam("fx"),
            mobile: false,
        });
    }
    if let Some(c) = re!(r"\b(A\d{1,2})-(\d{4}[A-Z]?)\b").captures(s) {
        return Some(CpuModel {
            vendor: Some("AMD".into()),
            display: format!("{}-{}", cap(&c, 1), cap(&c, 2)),
            family_tokens: vec![],
            mobile: false,
        });
    }
    None
}

/// Normalises an SMBIOS socket designation; BIOS slot labels such as `U3E1` are dropped.
fn socket(raw: Option<&str>) -> Option<String> {
    let s = clean(raw?)?;
    let c =
        re!(r"(?i)^(?:socket\s+)?(?:FC)?(LGA\s?\d{3,4}|AM[2-5]\+?|FM[12]\+?|sTRX4|sWRX8|sTR5|sWRX9|TR4|SP[3-6]|AM1)$")
            .captures(&s)?;
    let v = cap(&c, 1).replace(' ', "");
    Some(if v.to_ascii_uppercase().starts_with("LGA") { v.to_ascii_uppercase() } else { v })
}

/// The component for one (group of identical) processor(s).
pub(crate) fn draft(cpu: &RawCpu, count: u32, laptop: bool) -> Draft {
    let mut d = Draft::new(ComponentKind::Cpu);
    d.quantity = count;
    d.raw.push(("Processor".into(), cpu.brand.trim().to_string()));
    if !cpu.vendor.trim().is_empty() {
        d.raw.push(("CPU vendor".into(), cpu.vendor.trim().to_string()));
    }
    d.raw.push(("Family / model / stepping".into(), format!("{} / {} / {}", cpu.family, cpu.model, cpu.stepping)));
    if let Some(s) = cpu.socket.as_deref().filter(|s| !s.trim().is_empty()) {
        d.raw.push(("Socket designation".into(), s.trim().to_string()));
    }

    let socket = socket(cpu.socket.as_deref());
    let mut summary = Vec::new();
    if let Some(c) = cpu.cores.filter(|c| *c > 0) {
        d.attrs.insert(attr::CORES.into(), c.to_string());
        summary.push(format!("{c} cores"));
    }
    if let Some(t) = cpu.threads.filter(|t| *t > 0) {
        d.attrs.insert(attr::THREADS.into(), t.to_string());
        summary.push(format!("{t} threads"));
    }
    if let Some(s) = &socket {
        d.attrs.insert(attr::SOCKET.into(), s.clone());
        summary.push(s.clone());
    }

    let Some(cleaned) = clean(&cpu.brand) else {
        d.name = "Unknown processor".into();
        d.identity = IdentityQuality::Unknown;
        d.skip = Some(SkipReason::Unidentified);
        d.summary = summary.join(" · ");
        return d;
    };
    let stripped = strip(&cleaned);
    let id_vendor = vendor::known(&cpu.vendor).map(|v| v.name);
    match parse(&stripped) {
        Some(model) => {
            let brand = model.vendor.clone().or(id_vendor);
            d.name = match &brand {
                Some(b) => format!("{b} {}", model.display),
                None => model.display.clone(),
            };
            d.vendor = brand;
            d.identity = IdentityQuality::Model;
            if model.mobile || laptop {
                d.skip = Some(SkipReason::OemOnly);
                summary.push("soldered laptop processor, not sold separately".into());
            }
        }
        None => {
            // Unknown naming: keep the cleaned string; still searchable, but only as typed.
            d.vendor = id_vendor;
            d.name = stripped;
            d.identity = IdentityQuality::Generic;
            if laptop {
                d.skip = Some(SkipReason::OemOnly);
            }
        }
    }
    d.summary = summary.join(" · ");
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_and_parse() {
        let p = |s: &str| parse(&strip(&clean(s).unwrap_or_default())).map(|m| (m.display, m.mobile));
        assert_eq!(p("Intel(R) Core(TM) i7-10700K CPU @ 3.80GHz"), Some(("Core i7-10700K".into(), false)));
        assert_eq!(p("12th Gen Intel(R) Core(TM) i5-12400F"), Some(("Core i5-12400F".into(), false)));
        assert_eq!(p("AMD Ryzen 5 2600 Six-Core Processor"), Some(("Ryzen 5 2600".into(), false)));
        assert_eq!(p("AMD Ryzen 7 5800H with Radeon Graphics"), Some(("Ryzen 7 5800H".into(), true)));
        assert_eq!(p("Intel(R) Core(TM) Ultra 7 155H"), Some(("Core Ultra 7 155H".into(), true)));
        assert_eq!(p("Intel(R) Core(TM) i5-1135G7 @ 2.40GHz"), Some(("Core i5-1135G7".into(), true)));
        assert_eq!(p("AMD Ryzen 5 PRO 2400GE w/ Radeon Vega Graphics"), Some(("Ryzen 5 PRO 2400GE".into(), false)));
        assert_eq!(p("Intel(R) Xeon(R) CPU E3-1230 V2 @ 3.30GHz"), Some(("Xeon E3-1230 v2".into(), false)));
        assert_eq!(p("Intel(R) Core(TM) i5-3350P CPU @ 3.10GHz"), Some(("Core i5-3350P".into(), false)));
        assert_eq!(p("12th Gen Intel(R) Core(TM) i5-1240P"), Some(("Core i5-1240P".into(), true)));
    }

    #[test]
    fn sockets() {
        assert_eq!(socket(Some("LGA1700")).as_deref(), Some("LGA1700"));
        assert_eq!(socket(Some("FCLGA1700")).as_deref(), Some("LGA1700"));
        assert_eq!(socket(Some("Socket AM4")).as_deref(), Some("AM4"));
        assert_eq!(socket(Some("U3E1")), None);
    }
}
