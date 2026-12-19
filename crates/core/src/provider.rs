//! The interface every price platform implements.

use crate::http::HttpError;
use async_trait::async_trait;
use wmpcw_model::{
    ComponentKind, Country, Currency, Date, DatedPrice, HistoryDepth, PriceHistory, PriceQuote, ProductCandidate,
    ProductRef, QuoteBasis, SearchQuery,
};

/// One country a platform serves, with the currency it quotes there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Market {
    pub country: Country,
    pub currency: Currency,
}

impl Market {
    /// `Market::new(*b"DE", *b"EUR")`, usable in `const`/`static` tables.
    pub const fn new(country: [u8; 2], currency: [u8; 3]) -> Self {
        Market { country: Country::from_code(country), currency: Currency::from_code(currency) }
    }
}

/// Static description of a platform.
#[derive(Clone, Copy, Debug)]
pub struct ProviderInfo {
    /// Stable lower-case id, e.g. `"geizhals"`. Used in [`ProductRef::provider`] and in saved state.
    pub id: &'static str,
    /// Name shown to the user, e.g. `"Geizhals"`.
    pub name: &'static str,
    pub homepage: &'static str,
    pub markets: &'static [Market],
    /// How far back [`PriceProvider::price_on`] can usually answer.
    pub history: HistoryDepth,
    /// `false` when the platform has no usable search and products must be pinned by address.
    pub searchable: bool,
}

/// Why a provider call failed.
#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    /// The platform refused automated access (challenge page, 403/429, cool-down active).
    /// The engine stops using the platform for a while.
    #[error("{host} is not accepting requests right now")]
    Blocked { host: String },
    /// The product or page does not exist (any more).
    #[error("not found")]
    NotFound,
    /// The product page exists, but no shop offers the product right now (sold out, discontinued).
    /// The match stays valid; only today's price is missing.
    #[error("no shop offers it right now")]
    NoOffers,
    /// The platform cannot do this (no search, no history, country not served).
    #[error("not supported by this platform: {0}")]
    Unsupported(&'static str),
    /// The page was fetched but did not have the expected structure.
    #[error("unexpected page structure: {0}")]
    Parse(String),
    #[error(transparent)]
    Http(HttpError),
}

impl From<HttpError> for ProviderError {
    fn from(e: HttpError) -> Self {
        match e {
            HttpError::Blocked { host, .. } => ProviderError::Blocked { host },
            other => ProviderError::Http(other),
        }
    }
}

impl ProviderError {
    pub fn parse(message: impl Into<String>) -> Self {
        ProviderError::Parse(message.into())
    }
}

/// How many days before the requested day a recorded price may be and still count as
/// "the price on that day" when a history series is sparse.
pub const MAX_HISTORY_GAP_DAYS: i32 = 21;

/// When no price is known on or before the requested day, the first price recorded at most this
/// many days AFTER it is used instead ("a price from that week"). The quote carries the real day.
pub const MAX_HISTORY_LOOKAHEAD_DAYS: i32 = 7;

/// A price platform.
///
/// Implementations hold an [`crate::http::Http`] handle (and, if they use web archives, a
/// `wmpcw_archive::Wayback`). They must be cheap to clone behind an `Arc` and safe to call
/// concurrently. All network access goes through `Http`, which enforces politeness, caching
/// and block detection - providers never sleep or retry on their own.
#[async_trait]
pub trait PriceProvider: Send + Sync + 'static {
    fn info(&self) -> &ProviderInfo;

    /// Currency quoted for `country`, `None` when the country is not served.
    fn currency(&self, country: Country) -> Option<Currency> {
        self.info().markets.iter().find(|m| m.country == country).map(|m| m.currency)
    }

    /// Searches the platform. Returns candidates in the platform's own order with `score` 0
    /// (the engine scores them). An empty list means "nothing found", not an error.
    ///
    /// `kind` lets the provider restrict the search to the right category when the platform
    /// supports that. Providers without search return `Unsupported`.
    async fn search(
        &self,
        country: Country,
        query: &SearchQuery,
        kind: ComponentKind,
    ) -> Result<Vec<ProductCandidate>, ProviderError>;

    /// Current offers of a product: cheapest price, typical price, a few offers, title, image.
    /// The quote's `basis` is [`QuoteBasis::LiveOffers`] and its `date` is today.
    async fn current(&self, country: Country, product: &ProductRef) -> Result<PriceQuote, ProviderError>;

    /// The platform's own price history (lowest price over time), as far back as it goes.
    async fn history(&self, _country: Country, _product: &ProductRef) -> Result<PriceHistory, ProviderError> {
        Err(ProviderError::Unsupported("price history"))
    }

    /// What the product cost on `date` (a day in the past).
    ///
    /// The default implementation reads [`PriceProvider::history`]. Providers that can do
    /// better (per-shop history giving an average, web-archive copies) override it.
    async fn price_on(&self, country: Country, product: &ProductRef, date: Date) -> Result<DatedPrice, ProviderError> {
        let history = self.history(country, product).await?;
        Ok(dated_price_from_history(&history, date))
    }

    /// Recognises a product page address of this platform (for products the user pins by hand).
    fn parse_url(&self, _url: &str) -> Option<(Country, ProductRef)> {
        None
    }
}

/// Reads the price on `date` out of a history series.
///
/// * a point at most [`MAX_HISTORY_GAP_DAYS`] days old -> `Price` (basis `PriceHistory`, no average)
/// * `date` before the first listing (or before the first point of a series that says when
///   the product was first listed) -> `NotYetListed`
/// * otherwise -> `NoData`
pub fn dated_price_from_history(history: &PriceHistory, date: Date) -> DatedPrice {
    if let Some(point) = history.at(date, MAX_HISTORY_GAP_DAYS) {
        return DatedPrice::Price(PriceQuote {
            product: history.product.clone(),
            title: None,
            image_url: None,
            date: point.date,
            lowest: point.lowest,
            average: None,
            offer_count: None,
            offers: Vec::new(),
            basis: QuoteBasis::PriceHistory,
            conversion: None,
            platforms: Vec::new(),
        });
    }
    // Nothing on or shortly before the day: take the first price of the following week.
    let next = history.points.iter().find(|p| p.date > date);
    if let Some(point) = next.filter(|p| (p.date - date).get_days() <= MAX_HISTORY_LOOKAHEAD_DAYS) {
        return DatedPrice::Price(PriceQuote {
            product: history.product.clone(),
            title: None,
            image_url: None,
            date: point.date,
            lowest: point.lowest,
            average: None,
            offer_count: None,
            offers: Vec::new(),
            basis: QuoteBasis::PriceHistory,
            conversion: None,
            platforms: Vec::new(),
        });
    }
    let first_point = history.points.first();
    if let Some(first_listed) = history.first_listed
        && date < first_listed
    {
        return DatedPrice::NotYetListed {
            first_listed,
            first_price: first_point.filter(|p| (p.date - first_listed).get_days().abs() <= 31).map(|p| p.lowest),
        };
    }
    match first_point {
        None => DatedPrice::NoData { reason: "the platform has no price history for this product".into() },
        Some(first) if date < first.date => {
            DatedPrice::NoData { reason: format!("the platform's price history starts on {}", first.date) }
        }
        Some(_) => DatedPrice::NoData { reason: format!("no price recorded close to {date}") },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;
    use wmpcw_model::{HistoryPoint, Money};

    fn history(first_listed: Option<Date>) -> PriceHistory {
        PriceHistory {
            product: ProductRef { provider: "t".into(), id: "1".into(), url: "https://example.org".into() },
            currency: Currency::EUR,
            points: vec![
                HistoryPoint { date: date(2021, 6, 1), lowest: Money::new(27_900, Currency::EUR) },
                HistoryPoint { date: date(2021, 6, 17), lowest: Money::new(28_200, Currency::EUR) },
            ],
            first_listed,
        }
    }

    #[test]
    fn price_found() {
        match dated_price_from_history(&history(None), date(2021, 6, 18)) {
            DatedPrice::Price(q) => {
                assert_eq!(q.lowest.cents, 28_200);
                assert_eq!(q.date, date(2021, 6, 17));
                assert_eq!(q.basis, QuoteBasis::PriceHistory);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn not_yet_listed_needs_evidence() {
        let d = date(2019, 3, 1);
        assert!(matches!(dated_price_from_history(&history(None), d), DatedPrice::NoData { .. }));
        match dated_price_from_history(&history(Some(date(2021, 6, 1))), d) {
            DatedPrice::NotYetListed { first_listed, first_price } => {
                assert_eq!(first_listed, date(2021, 6, 1));
                assert_eq!(first_price.unwrap().cents, 27_900);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn a_price_from_the_following_week_is_used() {
        // 2021-05-27 has nothing before it; the first price is 5 days later.
        for first_listed in [None, Some(date(2021, 6, 1))] {
            match dated_price_from_history(&history(first_listed), date(2021, 5, 27)) {
                DatedPrice::Price(q) => assert_eq!((q.lowest.cents, q.date), (27_900, date(2021, 6, 1))),
                other => panic!("unexpected {other:?}"),
            }
        }
        // 8 days before the first price is outside the week.
        assert!(matches!(
            dated_price_from_history(&history(Some(date(2021, 6, 1))), date(2021, 5, 24)),
            DatedPrice::NotYetListed { .. }
        ));
    }

    #[test]
    fn gap_too_large_is_no_data() {
        assert!(matches!(
            dated_price_from_history(&history(Some(date(2021, 6, 1))), date(2022, 1, 1)),
            DatedPrice::NoData { .. }
        ));
    }

    #[test]
    fn market_table_is_const() {
        static MARKETS: [Market; 2] = [Market::new(*b"DE", *b"EUR"), Market::new(*b"GB", *b"GBP")];
        assert_eq!(MARKETS[1].currency, Currency::GBP);
    }
}
