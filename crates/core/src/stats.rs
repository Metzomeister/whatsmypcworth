//! Turning a list of offers into the two numbers the application shows:
//! the cheapest price and the typical ("average") price.
//!
//! CONTRACT: signatures are fixed; bodies marked `todo!()` are to be implemented.

use wmpcw_model::{Money, Offer};

/// How many of the cheapest offers form the "typical" price.
pub const AVERAGE_OVER_CHEAPEST: usize = 5;

/// Summary of a product's offers.
#[derive(Clone, Debug, PartialEq)]
pub struct OfferStats {
    /// Cheapest plausible offer.
    pub lowest: Money,
    /// Mean of the [`AVERAGE_OVER_CHEAPEST`] cheapest plausible offers.
    pub average: Money,
    /// Number of plausible offers.
    pub count: u32,
    /// The plausible offers, cheapest first, truncated to `keep`.
    pub cheapest: Vec<Offer>,
}

/// Summarises offers of ONE product in ONE currency.
///
/// Rules (see docs/ARCHITECTURE.md, "Offer statistics"):
/// * offers with a non-positive price, or in a currency other than the first offer's, are ignored;
/// * offers explicitly out of stock (`in_stock == Some(false)`) are ignored when at least one
///   other offer remains;
/// * implausibly cheap offers are ignored: below 50 % of the median of all remaining offers
///   (only applied when there are at least 4 offers) - these are accessories, defects or errors;
/// * `lowest` = minimum, `average` = mean of the 5 cheapest, `count` = number of remaining offers;
/// * `cheapest` = the remaining offers sorted ascending, at most `keep` entries.
///
/// Returns `None` when no offer remains.
pub fn summarize_offers(_offers: &[Offer], _keep: usize) -> Option<OfferStats> {
    todo!("implemented by the wmpcw-core implementer")
}

/// Median of amounts in one currency (`None` when empty or currencies differ).
pub fn median(_amounts: &[Money]) -> Option<Money> {
    todo!("implemented by the wmpcw-core implementer")
}
