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
pub fn summarize_offers(offers: &[Offer], keep: usize) -> Option<OfferStats> {
    let currency = offers.first()?.price.currency;
    let mut remaining: Vec<&Offer> =
        offers.iter().filter(|o| o.price.cents > 0 && o.price.currency == currency).collect();

    // Out-of-stock offers only count when nothing else is left.
    if remaining.iter().any(|o| o.in_stock != Some(false)) {
        remaining.retain(|o| o.in_stock != Some(false));
    }

    // Implausibly cheap offers (accessories, defects, typos): below half the median.
    if remaining.len() >= 4 {
        let amounts: Vec<Money> = remaining.iter().map(|o| o.price).collect();
        if let Some(med) = median(&amounts) {
            remaining.retain(|o| i128::from(o.price.cents) * 2 >= i128::from(med.cents));
        }
    }

    // Stable sort: equal prices keep the platform's order.
    remaining.sort_by_key(|o| o.price.cents);
    let lowest = remaining.first()?.price;
    let average = Money::mean(remaining.iter().take(AVERAGE_OVER_CHEAPEST).map(|o| o.price))?;
    let count = u32::try_from(remaining.len()).unwrap_or(u32::MAX);
    let cheapest = remaining.iter().take(keep).map(|o| (*o).clone()).collect();
    Some(OfferStats { lowest, average, count, cheapest })
}

/// Median of amounts in one currency (`None` when empty or currencies differ).
/// For an even number of amounts it is the mean of the two middle ones (rounded half away from zero).
pub fn median(amounts: &[Money]) -> Option<Money> {
    let currency = amounts.first()?.currency;
    if amounts.iter().any(|m| m.currency != currency) {
        return None;
    }
    let mut cents: Vec<i64> = amounts.iter().map(|m| m.cents).collect();
    cents.sort_unstable();
    let mid = cents.len() / 2;
    if cents.len() % 2 == 1 {
        cents.get(mid).map(|&c| Money::new(c, currency))
    } else {
        let lower = *cents.get(mid.checked_sub(1)?)?;
        let upper = *cents.get(mid)?;
        Money::mean([Money::new(lower, currency), Money::new(upper, currency)])
    }
}
