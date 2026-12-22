//! Price platform Akakçe (`akakce`, Turkey, TRY).
//!
//! * search: `GET https://www.akakce.com/arama/?q=<text>` (first result page only);
//! * current prices: the product page's JSON-LD `AggregateOffer` (total offer count, lowest
//!   price and the ten cheapest offers with shop names);
//! * past prices: the product page's price-change table, which covers about the last six
//!   months ([`HistoryDepth::Days`]`(180)`). Older days have no source: Akakçe shows nothing
//!   older and the research found no web-archive coverage worth using.
//!
//! Both current and past prices come from the same product page, so pricing a product costs
//! one request (cached 6 h for offers, 12 h for history).

pub mod parse;

use async_trait::async_trait;
use parse::{PROVIDER_ID, ProductPage, TRY};
use std::sync::Arc;
use std::time::Duration;
use wmpcw_core::provider::MAX_HISTORY_LOOKAHEAD_DAYS;
use wmpcw_core::stats::summarize_offers;
use wmpcw_core::{HostPolicy, Http, Market, PriceProvider, ProviderError, ProviderInfo, Request};
use wmpcw_model::{
    ComponentKind, Country, DatedPrice, HistoryDepth, PriceHistory, PriceQuote, ProductCandidate, ProductRef,
    QuoteBasis, SearchQuery,
};

/// Turkey, the only market.
pub const TR: Country = Country::from_code(*b"TR");
/// Host of every page request.
pub const HOST: &str = "www.akakce.com";
/// Days of history the product page shows (about six months).
pub const HISTORY_WINDOW_DAYS: i32 = 180;
/// A history that starts this many days after the start of the six-month window means the
/// product had no price before: it was listed later.
pub const LISTED_LATER_MARGIN_DAYS: i32 = 14;
/// Most offers kept in a quote.
pub const MAX_OFFERS: usize = 5;

const SEARCH_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
const OFFERS_TTL: Duration = Duration::from_secs(6 * 3600);
const HISTORY_TTL: Duration = Duration::from_secs(12 * 3600);

static MARKETS: [Market; 1] = [Market::new(*b"TR", *b"TRY")];

static INFO: ProviderInfo = ProviderInfo {
    id: PROVIDER_ID,
    name: "Akakçe",
    homepage: "https://www.akakce.com",
    markets: &MARKETS,
    history: HistoryDepth::Days(HISTORY_WINDOW_DAYS as u32),
    searchable: true,
};

/// All providers of this crate, ready to use.
pub fn providers(http: &Http) -> Vec<Arc<dyn PriceProvider>> {
    vec![Arc::new(Akakce::new(http.clone()))]
}

/// The Akakçe price platform.
#[derive(Clone)]
pub struct Akakce {
    http: Http,
}

impl Akakce {
    /// Creates the provider and sets the host's politeness: one request at a time, 2 s apart
    /// (the research paced requests at 1.6 s or more and never saw a 429).
    pub fn new(http: Http) -> Self {
        http.set_host_policy(HOST, HostPolicy { min_interval: Duration::from_secs(2), max_concurrent: 1 });
        Akakce { http }
    }

    /// Fetches and parses a product page. Removed products (404/410, or a redirect to a page
    /// that is not this product) are `NotFound`.
    async fn product_page(&self, product: &ProductRef, ttl: Duration) -> Result<ProductPage, ProviderError> {
        let (id, url) = parse::product_url(&product.url)
            .ok_or_else(|| ProviderError::Parse(format!("not an Akakçe product address: {}", product.url)))?;
        if id != product.id {
            log::warn!("akakce: product id {} differs from its address id {id}; using the address", product.id);
        }
        // NOTE(terms): robots.txt allows product pages for every user agent; no terms of use were
        // found (research/europe-other/NOTES.md §3.4, §6).
        let response = self.http.send(Request::get(url).cache_for(ttl)).await?;
        if matches!(response.status, 404 | 410) {
            return Err(ProviderError::NotFound);
        }
        let response = response.ok()?;
        if parse::product_url(&response.url).map(|(final_id, _)| final_id).as_deref() != Some(id.as_str()) {
            log::info!("akakce: product {id} redirected to another page");
            return Err(ProviderError::NotFound);
        }
        // The server sends `Content-Type: text/html` without a charset; the pages are UTF-8.
        let page = parse::parse_product(&response.text_as("utf-8"))?;
        if page.id.as_deref().is_some_and(|page_id| page_id != id) {
            log::info!("akakce: page of product {id} describes another product");
            return Err(ProviderError::NotFound);
        }
        Ok(page)
    }
}

fn check_country(country: Country) -> Result<(), ProviderError> {
    if country == TR { Ok(()) } else { Err(ProviderError::Unsupported("countries other than Turkey")) }
}

fn today() -> wmpcw_model::Date {
    jiff::ZonedDateTime::now().date()
}

/// A product reference whose address is the canonical product page.
fn canonical(product: &ProductRef) -> ProductRef {
    match parse::product_url(&product.url) {
        Some((id, url)) => ProductRef { provider: PROVIDER_ID.to_string(), id, url },
        None => product.clone(),
    }
}

/// The current quote of a parsed product page.
///
/// Lowest and typical price come from the offers the page lists (the platform's cheapest ones);
/// `offer_count` is the platform's total number of offers. A page without an offer list but
/// with a lowest price gives a quote without a typical price. A page with no price at all is
/// `NoOffers` (the product currently has no offers).
pub fn quote_from_page(
    page: &ProductPage,
    product: &ProductRef,
    today: wmpcw_model::Date,
) -> Result<PriceQuote, ProviderError> {
    let (lowest, average, count, offers) = match summarize_offers(&page.offers, MAX_OFFERS) {
        Some(stats) => (stats.lowest, Some(stats.average), stats.count, stats.cheapest),
        None => match page.low_price {
            Some(low) => (low, None, 0, Vec::new()),
            None => return Err(ProviderError::NoOffers),
        },
    };
    let offer_count = page.offer_count.filter(|&n| n > 0).or((count > 0).then_some(count));
    Ok(PriceQuote {
        product: canonical(product),
        title: page.title.clone(),
        image_url: page.image_url.clone(),
        date: today,
        lowest,
        average,
        offer_count,
        offers,
        basis: QuoteBasis::LiveOffers,
        conversion: None,
        platforms: Vec::new(),
    })
}

/// The day the product first had a price, when the page proves it: its price-change table
/// starts clearly after the start of the six-month window. `None` when the history simply
/// reaches back to the window start (the product is older than what Akakçe shows).
pub fn first_listed(page: &ProductPage, today: wmpcw_model::Date) -> Option<wmpcw_model::Date> {
    let first = page.history.first()?.date;
    let rendered = page.rendered_on.unwrap_or(today);
    let window_start = rendered.checked_sub(jiff::Span::new().days(HISTORY_WINDOW_DAYS)).ok()?;
    let evidence_from = window_start.checked_add(jiff::Span::new().days(LISTED_LATER_MARGIN_DAYS)).ok()?;
    (first > evidence_from).then_some(first)
}

/// The platform's history of a parsed product page.
pub fn history_from_page(page: &ProductPage, product: &ProductRef, today: wmpcw_model::Date) -> PriceHistory {
    PriceHistory {
        product: canonical(product),
        currency: TRY,
        points: page.history.clone(),
        first_listed: first_listed(page, today),
    }
}

/// What the product cost on `date` according to a parsed product page.
///
/// The table lists price *changes*, and it lists every change inside its window, so the price
/// on a day is the one of the last change on or before it, however long ago that change was.
/// A day at most [`MAX_HISTORY_LOOKAHEAD_DAYS`] days before the table's first row takes that
/// row's price, with the row's date. Earlier days are `NotYetListed` when [`first_listed`] proves a later
/// listing, otherwise `NoData`. The quote has no average: the table holds only the cheapest price.
pub fn dated_price_from_page(
    page: &ProductPage,
    product: &ProductRef,
    date: wmpcw_model::Date,
    today: wmpcw_model::Date,
) -> DatedPrice {
    if date > today.max(page.rendered_on.unwrap_or(today)) {
        return DatedPrice::NoData { reason: format!("{date} is in the future") };
    }
    let Some(first) = page.history.first() else {
        let reason = if page.history_unreadable {
            "Akakçe's price history table could not be read"
        } else {
            "Akakçe shows no price history for this product"
        };
        return DatedPrice::NoData { reason: reason.into() };
    };
    let on_or_before = page.history.iter().rev().find(|p| p.date <= date).map(|p| (date, p.lowest));
    let soon_after =
        || ((first.date - date).get_days() <= MAX_HISTORY_LOOKAHEAD_DAYS).then_some((first.date, first.lowest));
    if let Some((date, lowest)) = on_or_before.or_else(soon_after) {
        return DatedPrice::Price(PriceQuote {
            product: canonical(product),
            title: page.title.clone(),
            image_url: page.image_url.clone(),
            date,
            lowest,
            average: None,
            offer_count: None,
            offers: Vec::new(),
            basis: QuoteBasis::PriceHistory,
            conversion: None,
            platforms: Vec::new(),
        });
    }
    match first_listed(page, today) {
        Some(first_listed) => DatedPrice::NotYetListed { first_listed, first_price: Some(first.lowest) },
        None => DatedPrice::NoData {
            reason: format!("Akakçe's price history covers only about the last 6 months (from {})", first.date),
        },
    }
}

#[async_trait]
impl PriceProvider for Akakce {
    fn info(&self) -> &ProviderInfo {
        &INFO
    }

    async fn search(
        &self,
        country: Country,
        query: &SearchQuery,
        _kind: ComponentKind,
    ) -> Result<Vec<ProductCandidate>, ProviderError> {
        check_country(country)?;
        if query.text.trim().is_empty() {
            return Ok(Vec::new());
        }
        // NOTE(terms): robots.txt allows `/arama/` for every user agent (the page itself says
        // `noindex`, which concerns search engines); no terms of use were found.
        let request = Request::get(parse::search_url(&query.text)).cache_for(SEARCH_TTL);
        let response = self.http.send(request).await?.ok()?;
        parse::parse_search(&response.text_as("utf-8"))
    }

    async fn current(&self, country: Country, product: &ProductRef) -> Result<PriceQuote, ProviderError> {
        check_country(country)?;
        let page = self.product_page(product, OFFERS_TTL).await?;
        quote_from_page(&page, product, today())
    }

    async fn history(&self, country: Country, product: &ProductRef) -> Result<PriceHistory, ProviderError> {
        check_country(country)?;
        let page = self.product_page(product, HISTORY_TTL).await?;
        if page.history_unreadable {
            return Err(ProviderError::parse("akakce product: price history rows without date or price"));
        }
        Ok(history_from_page(&page, product, today()))
    }

    async fn price_on(
        &self,
        country: Country,
        product: &ProductRef,
        date: wmpcw_model::Date,
    ) -> Result<DatedPrice, ProviderError> {
        check_country(country)?;
        // Also for days long before the six-month window: the page may prove that the product
        // was listed later (`NotYetListed`). The page is usually cached already by `current`.
        let page = self.product_page(product, HISTORY_TTL).await?;
        Ok(dated_price_from_page(&page, product, date, today()))
    }

    fn parse_url(&self, url: &str) -> Option<(Country, ProductRef)> {
        let (id, url) = parse::product_url(url)?;
        Some((TR, ProductRef { provider: PROVIDER_ID.to_string(), id, url }))
    }
}
