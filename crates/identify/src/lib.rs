//! From raw hardware facts to priceable components, search queries and match scores.
//! Pure string logic: no I/O, no platform code, fully unit-testable.
//!
//! CONTRACT: signatures are fixed (docs/ARCHITECTURE.md, "wmpcw-identify"); bodies marked
//! `todo!()` are to be implemented.

use wmpcw_model::{Component, ComponentId, ComponentKind, HardwareSnapshot, ProductCandidate, SearchQuery};

/// A candidate needs at least this score to be accepted as "the same product".
pub const ACCEPT_SCORE: u8 = 60;

/// Turns a hardware snapshot into the component list shown to the user, in display order.
///
/// Cleans names, canonicalises vendors, groups identical RAM modules into kits and identical
/// drives into quantities, marks integrated graphics / onboard devices / OEM-only parts as
/// skipped, and assigns stable ids (same hardware -> same ids on every scan).
pub fn identify(_snapshot: &HardwareSnapshot) -> Vec<Component> {
    todo!("implemented by the wmpcw-identify implementer")
}

/// Builds a component from text the user typed (e.g. `be quiet! Straight Power 11 750W`).
pub fn manual_component(_id: ComponentId, _kind: ComponentKind, _text: &str, _quantity: u32) -> Component {
    todo!("implemented by the wmpcw-identify implementer")
}

/// The searches to try for a component, most specific first (part number, then brand + model,
/// then generic class). Empty for components that cannot be searched.
pub fn search_plan(_component: &Component) -> Vec<SearchQuery> {
    todo!("implemented by the wmpcw-identify implementer")
}

/// How well a product title (and part number, if the platform shows one) matches a component:
/// 0 = certainly a different product ... 100 = certainly the same.
pub fn score(_component: &Component, _title: &str, _mpn: Option<&str>) -> u8 {
    todo!("implemented by the wmpcw-identify implementer")
}

/// Scores `candidates` for `component`, drops those below [`ACCEPT_SCORE`] and sorts the rest
/// best first. For [`wmpcw_model::QueryKind::Generic`] queries, acceptable candidates are
/// ordered by ascending `price_hint` instead (the cheapest product of the class is wanted).
pub fn rank_candidates(
    _component: &Component,
    _query: &SearchQuery,
    _candidates: Vec<ProductCandidate>,
) -> Vec<ProductCandidate> {
    todo!("implemented by the wmpcw-identify implementer")
}
