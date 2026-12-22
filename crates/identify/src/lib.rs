//! From raw hardware facts to priceable components, search queries and match scores.
//! Pure string logic: no I/O, no platform code, fully unit-testable.
//!
//! CONTRACT: signatures are fixed (docs/ARCHITECTURE.md, "wmpcw-identify").
//!
//! Module map: `text` (cleaning, tokenizer), `vendor` (brand tables), one module per kind
//! (`cpu`, `gpu`, `board`, `memory`, `storage`, `devices`), `build` (ids and order), `plan`
//! (search queries) and `score` (title matching).

use std::collections::BTreeMap;

use wmpcw_model::{
    Component, ComponentId, ComponentKind, HardwareSnapshot, IdentityQuality, Origin, ProductCandidate, QueryKind,
    SearchQuery,
};

mod board;
mod build;
mod cpu;
mod devices;
mod gpu;
mod memory;
mod plan;
mod score;
mod storage;
mod text;
mod vendor;

pub use text::tokens;

/// A candidate needs at least this score to be accepted as "the same product".
pub const ACCEPT_SCORE: u8 = 60;

/// Extra attribute key set by this crate: the MSI board code (`MS-7C91`) of a mainboard, used
/// as a fallback query and to match platform part numbers such as `7C91-069R`.
pub const BOARD_CODE: &str = "board_code";

/// Turns a hardware snapshot into the component list shown to the user, in display order.
///
/// Cleans names, canonicalises vendors, groups identical RAM modules into kits and identical
/// drives into quantities, marks integrated graphics / onboard devices / OEM-only parts as
/// skipped, and assigns stable ids (same hardware -> same ids on every scan).
pub fn identify(snapshot: &HardwareSnapshot) -> Vec<Component> {
    let laptop = snapshot.system.as_ref().and_then(|s| s.chassis_type).is_some_and(board::is_portable_chassis);
    let mut drafts = Vec::new();

    // processors: identical packages are one entry with a quantity
    let mut cpus: Vec<(String, u32, &wmpcw_model::hardware::RawCpu)> = Vec::new();
    for c in &snapshot.cpus {
        let key = text::collapse_ws(&c.brand).to_lowercase();
        match cpus.iter_mut().find(|(k, _, _)| *k == key) {
            Some((_, n, _)) => *n = n.saturating_add(1),
            None => cpus.push((key, 1, c)),
        }
    }
    drafts.extend(cpus.into_iter().map(|(_, n, c)| cpu::draft(c, n, laptop)));

    // graphics
    drafts.extend(merge(snapshot.gpus.iter().filter_map(|g| gpu::draft(g, laptop)).collect()));

    if let Some(b) = &snapshot.board {
        drafts.push(board::draft(b, snapshot.system.as_ref()));
    }

    drafts.extend(memory::groups(&snapshot.memory).iter().filter_map(|g| memory::draft(g, laptop)));

    // drives: identical model and size -> quantity
    let mut disks: Vec<(String, u32, &wmpcw_model::hardware::RawDisk)> = Vec::new();
    for d in &snapshot.disks {
        let key = format!("{}|{}|{:?}", text::collapse_ws(&d.model).to_lowercase(), d.size_bytes, d.bus);
        match disks.iter_mut().find(|(k, _, _)| *k == key) {
            Some((_, n, _)) => *n = n.saturating_add(1),
            None => disks.push((key, 1, d)),
        }
    }
    drafts.extend(disks.into_iter().filter_map(|(_, n, d)| storage::draft(d, n)));

    drafts.extend(merge(snapshot.optical.iter().filter_map(storage::optical).collect()));
    drafts.extend(merge(snapshot.power_supplies.iter().filter_map(devices::psu).collect()));
    drafts.extend(merge(snapshot.usb.iter().filter_map(devices::usb).collect()));
    drafts.extend(merge(snapshot.pci.iter().filter_map(devices::pci).collect()));

    build::finish(drafts)
}

/// Merges identical drafts (same kind, name, part number and skip state) into one entry.
fn merge(drafts: Vec<build::Draft>) -> Vec<build::Draft> {
    let mut out: Vec<build::Draft> = Vec::new();
    for d in drafts {
        match out
            .iter_mut()
            .find(|o| o.kind == d.kind && o.name == d.name && o.part_number == d.part_number && o.skip == d.skip)
        {
            Some(o) => {
                o.quantity = o.quantity.saturating_add(d.quantity);
                // keep the raw facts of every device so the details view stays complete
                o.raw.extend(d.raw);
            }
            None => out.push(d),
        }
    }
    out
}

/// Builds a component from text the user typed (e.g. `be quiet! Straight Power 11 750W`).
pub fn manual_component(id: ComponentId, kind: ComponentKind, text: &str, quantity: u32) -> Component {
    let name = text.trim().to_string();
    let vendor = vendor::leading_brand(&name);
    let mut attrs = BTreeMap::new();
    if kind == ComponentKind::PowerSupply
        && let Some(w) = devices::watts_in(&name)
    {
        attrs.insert(wmpcw_model::component::attr::WATTS.to_string(), w.to_string());
    }
    Component {
        id,
        kind,
        vendor,
        name: name.clone(),
        part_number: None,
        quantity: quantity.max(1),
        summary: "Entered by hand".into(),
        attrs,
        origin: Origin::Manual,
        identity: IdentityQuality::Model,
        skip: None,
        raw: vec![("Entered text".into(), name)],
    }
}

/// Text typed by the user in the spelling the platforms' searches understand (`850 W` -> `850W`).
pub fn search_text(text: &str) -> String {
    plan::search_text(text)
}

/// The searches to try for a component, most specific first (part number, then brand + model,
/// then generic class). Empty for components that cannot be searched.
pub fn search_plan(component: &Component) -> Vec<SearchQuery> {
    plan::plan(component)
}

/// How well a product title (and part number, if the platform shows one) matches a component:
/// 0 = certainly a different product ... 100 = certainly the same.
pub fn score(component: &Component, title: &str, mpn: Option<&str>) -> u8 {
    score::score(component, title, mpn, score::Ctx::default())
}

/// Scores `candidates` for `component`, drops those below [`ACCEPT_SCORE`] and sorts the rest
/// best first. For [`wmpcw_model::QueryKind::Generic`] queries, acceptable candidates are
/// ordered by ascending `price_hint` instead (the cheapest product of the class is wanted).
///
/// The query narrows the match: for a generic graphics query (`ASUS Radeon RX 9070 XT`) the card
/// line is not required, but a partner named in the query is. Ties keep the cheaper candidate
/// first; candidates without a price come last in generic order.
pub fn rank_candidates(
    component: &Component,
    query: &SearchQuery,
    candidates: Vec<ProductCandidate>,
) -> Vec<ProductCandidate> {
    let ctx = score::Ctx { query: Some(query) };
    let mut kept: Vec<ProductCandidate> = candidates
        .into_iter()
        .map(|mut c| {
            c.score = score::score(component, &c.title, c.mpn.as_deref(), ctx);
            c
        })
        .filter(|c| c.score >= ACCEPT_SCORE)
        .collect();
    let price_key = |c: &ProductCandidate| c.price_hint.map(|m| (m.currency, m.cents));
    let by_price = |a: &ProductCandidate, b: &ProductCandidate| match (price_key(a), price_key(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    };
    if query.kind == QueryKind::Generic {
        kept.sort_by(|a, b| by_price(a, b).then_with(|| b.score.cmp(&a.score)));
    } else {
        kept.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| by_price(a, b)));
    }
    kept
}

#[cfg(test)]
mod tests {
    /// Every `re!` literal and every vendor table pattern compiles (they are compiled lazily, so
    /// a typo would otherwise only show when that code path first runs).
    #[test]
    fn all_regex_literals_compile() {
        let sources = [
            include_str!("board.rs"),
            include_str!("cpu.rs"),
            include_str!("devices.rs"),
            include_str!("gpu.rs"),
            include_str!("memory.rs"),
            include_str!("plan.rs"),
            include_str!("score.rs"),
            include_str!("storage.rs"),
            include_str!("text.rs"),
            include_str!("vendor.rs"),
        ];
        let mut n = 0;
        for src in sources {
            let mut rest = src;
            while let Some(at) = rest.find("re!(") {
                rest = &rest[at + 4..];
                let trimmed = rest.trim_start();
                let Some(body) = trimmed.strip_prefix("r\"") else { continue };
                let Some(end) = body.find('"') else { continue };
                let pattern = &body[..end];
                if pattern == "$pat" {
                    continue;
                }
                assert!(regex::Regex::new(pattern).is_ok(), "invalid regex: {pattern}");
                n += 1;
            }
            let mut rest = src;
            while let Some(at) = rest.find("(r\"") {
                rest = &rest[at + 3..];
                let Some(end) = rest.find('"') else { break };
                assert!(regex::Regex::new(&rest[..end]).is_ok(), "invalid regex: {}", &rest[..end]);
                n += 1;
            }
        }
        assert!(n > 250, "only {n} patterns found");
    }
}
