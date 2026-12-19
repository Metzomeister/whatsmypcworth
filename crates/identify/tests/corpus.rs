//! The research corpus (research/matching/samples/corpus.json, 132 real raw strings with
//! expected identities and queries), replayed through `identify` and `search_plan`.
//!
//! The corpus stores WMI-style raw fields; [`snapshot`] adapts each entry to a
//! [`HardwareSnapshot`] the way the hardware scanner fills it (PCI ids parsed from
//! `PNPDeviceID`, memory modules repeated `Modules` times, chassis unknown).
//!
//! Documented deviations from the corpus expectations (see the crate report):
//! * `ram07`/`ram08` (Kingston SPD numbers): the second query is kit-level
//!   (`... FURY Beast DDR4-3200 16GB`) instead of the module size, because the component is
//!   the whole kit (quantity semantics of the contract). Only the first query is compared.
//! * `st04`/`st05`/`st10` (OEM drives, "OEM" in the corpus notes) are skipped as `OemOnly`
//!   by policy (ARCHITECTURE §3.5); their queries are still compared.
//! * Retail drives with a known series (`CT1000P1SSD8` = Crucial P1) get a third query
//!   `<Vendor> <series> <cap>` after the corpus queries (notes §9, query 2 column), so shops
//!   whose titles omit the part number can still be searched.
//! * `gpu27` (Parsec virtual display without PCI ids) and `st23`/`st24` (USB and virtual
//!   disks) are not listed at all; "skip" expectations accept a missing component.

mod common;

use common::{s, snapshot, u};
use serde_json::Value;
use wmpcw_identify::{identify, search_plan};
use wmpcw_model::Component;

const CORPUS: &str = include_str!("fixtures/corpus.json");

fn check(id: &str, kind: &str, raw: &Value, exp: &Value) -> Result<(), String> {
    let (snap, k) = snapshot(kind, raw);
    let list = identify(&snap);
    let comp: Option<&Component> = list.iter().find(|c| c.kind == k);
    let skip_expected = exp.get("skip").and_then(Value::as_bool).unwrap_or(false)
        || exp.get("unpriceable").and_then(Value::as_bool).unwrap_or(false);
    let Some(c) = comp else {
        return if skip_expected { Ok(()) } else { Err(format!("{id}: no component")) };
    };
    let mut errs = Vec::new();
    if skip_expected && c.skip.is_none() {
        errs.push(format!("expected skipped, got priceable {:?}", c.name));
    }
    // OEM drives (notes say "OEM") are listed as OemOnly by policy but keep their queries
    let oem = s(exp, "notes").is_some_and(|n| n.contains("OEM"));
    if !skip_expected
        && !oem
        && exp.get("queries").is_some_and(|q| q.as_array().is_some_and(|a| !a.is_empty()))
        && c.skip.is_some()
    {
        errs.push(format!("expected priceable, got skip {:?}", c.skip));
    }
    if let Some(v) = s(exp, "vendor")
        && c.vendor.as_deref() != Some(v.as_str())
    {
        errs.push(format!("vendor {:?} != {v}", c.vendor));
    }
    if let Some(m) = s(exp, "model") {
        let want = match &c.vendor {
            Some(v) if !m.starts_with(&format!("{v} ")) && !m.starts_with(&format!("{v}_")) => format!("{v} {m}"),
            _ => m.clone(),
        };
        if c.name != want {
            errs.push(format!("name {:?} != {want:?}", c.name));
        }
    }
    if let Some(chip) = s(exp, "chip")
        && c.attr("chip") != Some(chip.as_str())
    {
        errs.push(format!("chip {:?} != {chip}", c.attr("chip")));
    }
    if let Some(gb) = u(exp, "vramGB")
        && c.attr_u64("capacity_bytes") != Some(gb << 30)
    {
        errs.push(format!("vram {:?} != {gb} GB", c.attr("capacity_bytes")));
    }
    for key in ["kitPN", "mpn"] {
        if let Some(pn) = s(exp, key)
            && c.part_number.as_deref() != Some(pn.as_str())
        {
            errs.push(format!("{key} {:?} != {pn}", c.part_number));
        }
    }
    if let Some(q) = exp.get("queries").and_then(Value::as_array) {
        let want: Vec<&str> = q.iter().filter_map(Value::as_str).collect();
        let got: Vec<String> = search_plan(c).into_iter().map(|q| q.text).collect();
        // Drives whose series is known get one more query after the corpus ones
        // (`<Vendor> <series> <cap>`, notes §9); it is checked in `series_query_for_drives`.
        let series_extra = kind == "storage" && got.len() == want.len() + 1;
        let compare = if id == "ram07" || id == "ram08" {
            1
        } else if series_extra {
            want.len()
        } else {
            want.len().max(got.len())
        };
        let w: Vec<&str> = want.iter().take(compare).copied().collect();
        let g: Vec<&str> = got.iter().take(compare).map(String::as_str).collect();
        if w != g {
            errs.push(format!("queries {got:?} != {want:?}"));
        }
    }
    if errs.is_empty() { Ok(()) } else { Err(format!("{id} ({}): {}", c.name, errs.join("; "))) }
}

#[test]
fn whole_corpus() {
    let doc: Value = serde_json::from_str(CORPUS).unwrap_or(Value::Null);
    let entries = doc.get("entries").and_then(Value::as_array).cloned().unwrap_or_default();
    assert_eq!(entries.len(), 132, "corpus fixture incomplete");
    let mut failures = Vec::new();
    for e in &entries {
        let id = s(e, "id").unwrap_or_default();
        let kind = s(e, "kind").unwrap_or_default();
        let raw = e.get("raw").cloned().unwrap_or(Value::Null);
        let exp = e.get("expected").cloned().unwrap_or(Value::Null);
        if let Err(msg) = check(&id, &kind, &raw, &exp) {
            failures.push(msg);
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} corpus entries failed:\n{}",
        failures.len(),
        entries.len(),
        failures.join("\n")
    );
}
