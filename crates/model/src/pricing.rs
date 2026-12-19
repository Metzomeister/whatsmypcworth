//! Products, offers, price quotes and price history.

use crate::component::SkipReason;
use crate::money::{Currency, Money};
use crate::region::Country;
use jiff::civil::Date;
use serde::{Deserialize, Serialize};

/// A product on one price platform.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProductRef {
    /// Provider id, e.g. `"geizhals"` (see `ProviderInfo::id`).
    pub provider: String,
    /// The provider's own product id.
    pub id: String,
    /// Product page a human can open in a browser.
    pub url: String,
}

/// A search hit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProductCandidate {
    pub product: ProductRef,
    pub title: String,
    pub image_url: Option<String>,
    /// Price shown in the result list, if any. Not authoritative.
    pub price_hint: Option<Money>,
    /// Manufacturer part number, when the platform shows it.
    pub mpn: Option<String>,
    /// EAN / GTIN, when the platform shows it.
    pub gtin: Option<String>,
    /// Match quality 0..=100 against the component searched for. Providers leave this 0;
    /// the matcher fills it in.
    pub score: u8,
}

/// One shop's offer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Offer {
    pub merchant: String,
    /// Item price without shipping.
    pub price: Money,
    pub url: Option<String>,
    pub in_stock: Option<bool>,
}

/// What a price is based on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum QuoteBasis {
    /// Offers listed on the platform right now.
    LiveOffers,
    /// The platform's own recorded price history.
    PriceHistory,
    /// A web-archive copy of the product page.
    ArchiveSnapshot {
        /// Day the copy was captured (may differ from the day asked for).
        captured: Date,
        /// Address of the archived copy.
        url: String,
    },
}

/// Set when a price was taken from another country's market and converted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Conversion {
    /// Market the price really comes from.
    pub source_country: Country,
    /// The lowest price in the source market's currency.
    pub original_lowest: Money,
    /// Units of the target currency per one unit of the source currency.
    pub rate: f64,
    /// Day the exchange rate is from.
    pub rate_date: Date,
}

/// What one platform says about a component, kept as a breakdown when several platforms
/// were combined into one [`PriceQuote`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlatformPrice {
    pub product: ProductRef,
    pub lowest: Money,
    pub average: Option<Money>,
    pub offer_count: Option<u32>,
    pub basis: QuoteBasis,
    /// The day this platform's price was valid.
    pub date: Date,
}

/// The price of one product on one day.
///
/// Providers fill in what their platform says. When the engine combines several platforms,
/// `product` is the product on the platform with the cheapest offer, `lowest` the minimum over
/// all platforms, `average` the mean of the platforms' averages, and `platforms` the breakdown.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriceQuote {
    pub product: ProductRef,
    /// Product title as the platform shows it, when the fetched data contains it.
    pub title: Option<String>,
    pub image_url: Option<String>,
    /// The day the price was valid.
    pub date: Date,
    /// Cheapest offer.
    pub lowest: Money,
    /// Typical price: mean of the cheapest offers (see `wmpcw_core::stats`). `None` when the
    /// source only records the minimum.
    pub average: Option<Money>,
    /// Number of shops offering the product, when known.
    pub offer_count: Option<u32>,
    /// Cheapest offers first; at most a handful. Empty for history-based quotes.
    pub offers: Vec<Offer>,
    pub basis: QuoteBasis,
    /// Set by the engine when the price comes from another country's market.
    pub conversion: Option<Conversion>,
    /// Per-platform breakdown. Providers leave this empty; the engine fills it.
    #[serde(default)]
    pub platforms: Vec<PlatformPrice>,
}

/// A provider's answer to "what did this product cost on day D".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DatedPrice {
    Price(PriceQuote),
    /// There is positive evidence that the product was not on sale yet on that day.
    NotYetListed {
        /// First day the platform has a price for.
        first_listed: Date,
        first_price: Option<Money>,
    },
    /// No price is recorded close enough to that day (product status unknown).
    NoData {
        reason: String,
    },
}

/// One point of a price-history series.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryPoint {
    pub date: Date,
    pub lowest: Money,
}

/// Lowest price over time for one product, ascending by date. May be sparse.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriceHistory {
    pub product: ProductRef,
    pub currency: Currency,
    pub points: Vec<HistoryPoint>,
    /// First day the product was listed, when the source says so.
    pub first_listed: Option<Date>,
}

impl PriceHistory {
    /// The last recorded price on or before `date`, if it is at most `max_age_days` old.
    pub fn at(&self, date: Date, max_age_days: i32) -> Option<HistoryPoint> {
        let idx = self.points.partition_point(|p| p.date <= date);
        let point = *self.points.get(idx.checked_sub(1)?)?;
        let age = (date - point.date).get_days();
        (age <= max_age_days).then_some(point)
    }
}

/// The product a component was matched to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MatchedProduct {
    pub product: ProductRef,
    pub title: String,
    pub image_url: Option<String>,
    /// Match quality 0..=100.
    pub score: u8,
    /// `true` when the user chose this product by hand.
    pub pinned: bool,
}

/// Final pricing result for one component.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PriceStatus {
    Priced(PriceQuote),
    /// The product did not exist yet on the requested day.
    NotYetAvailable {
        first_listed: Option<Date>,
        first_price: Option<Money>,
    },
    /// A product was matched, but no price is known for the requested day.
    NoData {
        reason: String,
    },
    /// No product could be matched on any platform of the region.
    NoMatch,
    /// The component is not priced on purpose.
    Skipped(SkipReason),
    /// Something went wrong (network, blocked source ...). English message for the details view.
    Failed {
        message: String,
    },
}

/// Progress of pricing one component.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PriceState {
    /// Nothing requested yet.
    Idle,
    /// Looking for the product on the platforms.
    Searching,
    /// Product found, loading prices.
    Fetching,
    Done(PriceStatus),
}

/// Everything known about the pricing of one component.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ComponentPricing {
    pub matched: Option<MatchedProduct>,
    pub state: PriceState,
}

impl Default for ComponentPricing {
    fn default() -> Self {
        ComponentPricing { matched: None, state: PriceState::Idle }
    }
}

impl ComponentPricing {
    pub fn quote(&self) -> Option<&PriceQuote> {
        match &self.state {
            PriceState::Done(PriceStatus::Priced(q)) => Some(q),
            _ => None,
        }
    }
}

/// Sum over all components of a PC.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Totals {
    /// Sum of the cheapest offers (times quantity).
    pub lowest: Money,
    /// Sum of the typical prices; parts without an average count with their lowest price.
    pub average: Money,
    /// `true` when at least one part had no average and its lowest price was used instead.
    pub average_incomplete: bool,
    /// Components that have a price.
    pub priced: u32,
    /// Components that should have a price (not skipped).
    pub priceable: u32,
    /// `true` when at least one price was converted from another market.
    pub has_converted: bool,
    /// `true` while at least one component is still being priced.
    pub pending: bool,
}

/// Adds up the quotes of all priceable components. `items` yields `(quantity, pricing)`.
/// Quotes in a currency other than `currency` are ignored (the engine converts beforehand).
pub fn totals<'a, I>(currency: Currency, items: I) -> Totals
where
    I: IntoIterator<Item = (u32, &'a ComponentPricing)>,
{
    let mut t = Totals {
        lowest: Money::zero(currency),
        average: Money::zero(currency),
        average_incomplete: false,
        priced: 0,
        priceable: 0,
        has_converted: false,
        pending: false,
    };
    for (quantity, pricing) in items {
        match &pricing.state {
            PriceState::Done(PriceStatus::Skipped(_)) => continue,
            PriceState::Done(PriceStatus::Priced(q)) if q.lowest.currency == currency => {
                t.priceable += 1;
                t.priced += 1;
                t.lowest.cents = t.lowest.cents.saturating_add(q.lowest.times(quantity).cents);
                let avg = match q.average {
                    Some(a) if a.currency == currency => a,
                    _ => {
                        t.average_incomplete = true;
                        q.lowest
                    }
                };
                t.average.cents = t.average.cents.saturating_add(avg.times(quantity).cents);
                t.has_converted |= q.conversion.is_some();
            }
            PriceState::Done(_) => t.priceable += 1,
            PriceState::Idle | PriceState::Searching | PriceState::Fetching => {
                t.priceable += 1;
                t.pending = true;
            }
        }
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn product() -> ProductRef {
        ProductRef { provider: "test".into(), id: "1".into(), url: "https://example.org/1".into() }
    }

    fn quote(lowest: i64, average: Option<i64>) -> ComponentPricing {
        ComponentPricing {
            matched: None,
            state: PriceState::Done(PriceStatus::Priced(PriceQuote {
                product: product(),
                title: None,
                image_url: None,
                date: date(2021, 6, 18),
                lowest: Money::new(lowest, Currency::EUR),
                average: average.map(|a| Money::new(a, Currency::EUR)),
                offer_count: None,
                offers: vec![],
                basis: QuoteBasis::PriceHistory,
                conversion: None,
                platforms: vec![],
            })),
        }
    }

    #[test]
    fn totals_add_up() {
        let a = quote(10_000, Some(11_000));
        let b = quote(5_000, None);
        let skipped =
            ComponentPricing { matched: None, state: PriceState::Done(PriceStatus::Skipped(SkipReason::Onboard)) };
        let missing = ComponentPricing { matched: None, state: PriceState::Done(PriceStatus::NoMatch) };
        let pending = ComponentPricing::default();
        let t = totals(Currency::EUR, [(1, &a), (2, &b), (1, &skipped), (1, &missing), (1, &pending)]);
        assert_eq!(t.lowest.cents, 20_000);
        assert_eq!(t.average.cents, 21_000);
        assert!(t.average_incomplete);
        assert_eq!(t.priced, 2);
        assert_eq!(t.priceable, 4);
        assert!(t.pending);
        assert!(!t.has_converted);
    }

    #[test]
    fn history_lookup() {
        let h = PriceHistory {
            product: product(),
            currency: Currency::EUR,
            points: vec![
                HistoryPoint { date: date(2021, 6, 1), lowest: Money::new(100, Currency::EUR) },
                HistoryPoint { date: date(2021, 6, 10), lowest: Money::new(200, Currency::EUR) },
            ],
            first_listed: Some(date(2021, 6, 1)),
        };
        assert_eq!(h.at(date(2021, 5, 31), 30), None);
        assert_eq!(h.at(date(2021, 6, 1), 30).unwrap().lowest.cents, 100);
        assert_eq!(h.at(date(2021, 6, 18), 30).unwrap().lowest.cents, 200);
        assert_eq!(h.at(date(2021, 8, 18), 30), None);
    }
}
