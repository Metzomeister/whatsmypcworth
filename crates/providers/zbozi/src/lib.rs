//! Price platform `zbozi`: Zboží.cz (Seznam), the Czech price comparison site. Market: CZ, prices in CZK.
//!
//! What the platform offers and how it is used:
//!
//! * **search** - the search page (`/hledej/?q=`, HTML with a `__NEXT_DATA__` JSON block). It is
//!   the only place that lists products for a text; a JSON search API is not known.
//!   NOTE(terms): the site's robots.txt disallows `/hledej/` for crawlers (`/api/` is explicitly
//!   allowed). Search is therefore one single, cached, user-triggered request per component, never a
//!   crawl. The Seznam terms of use were not found in the research notes.
//! * **current** - the product JSON API (`/api/v3/product/{slug}/`), which lists *all* offers.
//! * **history** - the price-trend JSON API (`/api/v3/pricetrend/product-v3/{id}`). The platform keeps
//!   history from 2024-03-01 only. It is one point per month (on the 1st) up to the last ~3 months,
//!   which are daily. Months before ~2025-08 hold a single averaged value; later monthly points hold
//!   the month's lowest price (which can be a short sale), so a day inside such a month gets that
//!   month's value. A release day (`releaseDateUTC`) is the evidence for "not on sale yet", unless
//!   the series has a price from an earlier month. There is no per-shop history, so `average` stays
//!   empty in history based quotes.
//! * **parse_url** - `https://www.zbozi.cz/vyrobek/<slug>/`.
//!
//! A product is identified by its slug (`normalizedName`, e.g. `amd-ryzen-5-5600x-100-100000065box`):
//! it is what the product page and the product API are addressed by. The numeric product id that
//! the price-trend API needs comes from the (cached, tiny) product API answer without `filterFields`.

mod parse;

use async_trait::async_trait;
use jiff::civil::Date;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use wmpcw_core::provider::{MAX_HISTORY_GAP_DAYS, dated_price_from_history};
use wmpcw_core::stats::summarize_offers;
use wmpcw_core::{HostPolicy, Http, Market, PriceProvider, ProviderError, ProviderInfo, Request, Response};
use wmpcw_model::{
    ComponentKind, Country, Currency, DatedPrice, HistoryDepth, HistoryPoint, PriceHistory, PriceQuote,
    ProductCandidate, ProductRef, QuoteBasis, SearchQuery,
};

use parse::{PROVIDER_ID, SITE};

/// The platform's host.
const HOST: &str = "www.zbozi.cz";

/// First day the platform's price history covers (its retention floor, verified 2026-12).
const HISTORY_FLOOR: Date = Date::constant(2024, 3, 1);

/// How many months back the price-trend request asks for; the platform answers from its floor.
const MONTHS_BACK: u32 = 72;

/// How many of the cheapest offers `current` returns.
const OFFERS_KEPT: usize = 5;

/// Cache lifetimes (ARCHITECTURE.md, "Cache lifetime").
const SEARCH_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
const OFFERS_TTL: Duration = Duration::from_secs(6 * 3600);
const HISTORY_TTL: Duration = Duration::from_secs(12 * 3600);
/// Product id and release day never change.
const IDENTITY_TTL: Duration = Duration::from_secs(30 * 24 * 3600);

/// A history point stands for its whole month when it is the first of a month (older months are
/// monthly aggregates); this is how far back such a point is accepted.
const MONTHLY_BUCKET_DAYS: i32 = 31;

/// Points this far (or farther) from their neighbour belong to the monthly part of a series;
/// daily points are 1 day apart (a few days at most when a day had no offer).
const MIN_MONTHLY_SPACING_DAYS: i32 = 7;

/// The one market of this platform.
const CZ: Country = Country::from_code(*b"CZ");

static MARKETS: [Market; 1] = [Market::new(*b"CZ", *b"CZK")];

/// All providers of this crate, ready to use.
pub fn providers(http: &Http) -> Vec<Arc<dyn PriceProvider>> {
    // One request at a time, 2 s apart (the notes measured no rate limit but recommend >= 1.6 s).
    http.set_host_policy(HOST, HostPolicy { min_interval: Duration::from_secs(2), max_concurrent: 1 });
    vec![Arc::new(Zbozi::new(http.clone(), SITE.to_string()))]
}

/// Number of days from the platform's history floor up to `today` (at least 1).
fn history_days(today: Date) -> u32 {
    u32::try_from((today - HISTORY_FLOOR).get_days()).unwrap_or(0).max(1)
}

/// Zboží.cz.
struct Zbozi {
    http: Http,
    /// Site root without trailing slash; the real site except in tests.
    base: String,
    info: ProviderInfo,
}

impl Zbozi {
    fn new(http: Http, base: String) -> Self {
        let info = ProviderInfo {
            id: PROVIDER_ID,
            name: "Zboží.cz",
            homepage: "https://www.zbozi.cz/",
            markets: &MARKETS,
            history: HistoryDepth::Days(history_days(parse::today())),
            searchable: true,
        };
        Zbozi { http, base, info }
    }

    fn check_country(country: Country) -> Result<(), ProviderError> {
        if country == CZ { Ok(()) } else { Err(ProviderError::Unsupported("Zboží.cz serves the Czech market only")) }
    }

    /// The slug of a product, checked so it is safe inside an address.
    fn slug(product: &ProductRef) -> Result<&str, ProviderError> {
        if product.provider == PROVIDER_ID && parse::is_valid_slug(&product.id) {
            Ok(&product.id)
        } else {
            Err(ProviderError::NotFound)
        }
    }

    /// Sends a request; `404` and an empty `204` become `None` ("no such product").
    async fn fetch(&self, request: Request) -> Result<Option<Response>, ProviderError> {
        let response = self.http.send(request.allow_status(404)).await?;
        if response.status == 404 || response.status == 204 || response.body.is_empty() {
            return Ok(None);
        }
        Ok(Some(response.ok()?))
    }

    /// Numeric id and first listing day of a product (tiny answer, cached for a month).
    async fn identity(&self, slug: &str) -> Result<(u64, Option<Date>), ProviderError> {
        let url = format!("{}/api/v3/product/{slug}/", self.base);
        let response = self.fetch(Request::get(url).cache_for(IDENTITY_TTL)).await?.ok_or(ProviderError::NotFound)?;
        parse::parse_product_light(&response.body)
    }
}

/// Builds the quote for one history point.
fn quote_from_point(history: &PriceHistory, point: HistoryPoint) -> PriceQuote {
    PriceQuote {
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
    }
}

/// The price on `date` out of a Zboží.cz history.
///
/// Like [`dated_price_from_history`], but months before the daily section are one point on the 1st
/// of the month standing for the whole month, so a day inside such a month (up to 31 days after
/// its point) is answered from that month's point instead of being "too far from a point".
fn dated_price(history: &PriceHistory, date: Date) -> DatedPrice {
    if history.at(date, MAX_HISTORY_GAP_DAYS).is_none()
        && let Some(point) = history.at(date, MONTHLY_BUCKET_DAYS)
        && (point.date.year(), point.date.month()) == (date.year(), date.month())
        && is_month_bucket(history, point.date)
    {
        return DatedPrice::Price(quote_from_point(history, point));
    }
    dated_price_from_history(history, date)
}

/// `true` when the point on `day` is a monthly aggregate rather than one day's price.
///
/// Monthly points fall on the 1st and lie at least [`MIN_MONTHLY_SPACING_DAYS`] away from their
/// neighbour (the previous point, or the next one for the very first point). A point on the 1st
/// inside the daily section - e.g. the last point of a product that stopped being offered on
/// the 1st - is only that day's price and must not stand for the rest of the month.
fn is_month_bucket(history: &PriceHistory, day: Date) -> bool {
    if day.day() != 1 {
        return false;
    }
    let idx = history.points.partition_point(|p| p.date < day);
    let neighbour = match idx.checked_sub(1) {
        Some(prev) => history.points.get(prev),
        None => history.points.get(idx.saturating_add(1)),
    };
    neighbour.is_none_or(|n| (n.date - day).get_days().abs() >= MIN_MONTHLY_SPACING_DAYS)
}

#[async_trait]
impl PriceProvider for Zbozi {
    fn info(&self) -> &ProviderInfo {
        &self.info
    }

    async fn search(
        &self,
        country: Country,
        query: &SearchQuery,
        _kind: ComponentKind,
    ) -> Result<Vec<ProductCandidate>, ProviderError> {
        Self::check_country(country)?;
        let text = query.text.trim();
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!("{}/hledej/?q={}", self.base, parse::percent_encode(text));
        let response = self.http.send(Request::get(url).cache_for(SEARCH_TTL)).await?.ok()?;
        parse::parse_search(&response.text())
    }

    async fn current(&self, country: Country, product: &ProductRef) -> Result<PriceQuote, ProviderError> {
        Self::check_country(country)?;
        let slug = Self::slug(product)?;
        let url = format!(
            "{}/api/v3/product/{slug}/?filterFields=%24all%24&limitCheapOffers=-1&limitTopOffers=100",
            self.base
        );
        let response = self.fetch(Request::get(url).cache_for(OFFERS_TTL)).await?.ok_or(ProviderError::NotFound)?;
        let parsed = parse::parse_product(&response.body)?;
        let stats = summarize_offers(&parsed.offers, OFFERS_KEPT).ok_or(ProviderError::NotFound)?;
        Ok(PriceQuote {
            product: parse::product_ref(slug),
            title: parsed.title,
            image_url: parsed.image_url,
            date: parse::today(),
            lowest: stats.lowest,
            average: Some(stats.average),
            offer_count: Some(stats.count),
            offers: stats.cheapest,
            basis: QuoteBasis::LiveOffers,
            conversion: None,
            platforms: Vec::new(),
        })
    }

    async fn history(&self, country: Country, product: &ProductRef) -> Result<PriceHistory, ProviderError> {
        Self::check_country(country)?;
        let slug = Self::slug(product)?;
        let (id, first_listed) = self.identity(slug).await?;
        let url = format!("{}/api/v3/pricetrend/product-v3/{id}", self.base);
        let request = Request::post_json(url, &json!({ "monthsBack": MONTHS_BACK })).cache_for(HISTORY_TTL);
        let response = self.fetch(request).await?.ok_or(ProviderError::NotFound)?;
        let points = parse::parse_trend(&response.body)?;
        // The release day is the only evidence for "not on sale yet". A recorded price from a
        // month before it proves it wrong, and then there is no evidence at all (the series may
        // start at the platform's retention floor, which says nothing about the market).
        let first_listed =
            first_listed.filter(|release| points.first().is_none_or(|p| p.date >= release.first_of_month()));
        Ok(PriceHistory { product: parse::product_ref(slug), currency: Currency::CZK, points, first_listed })
    }

    async fn price_on(&self, country: Country, product: &ProductRef, date: Date) -> Result<DatedPrice, ProviderError> {
        let history = self.history(country, product).await?;
        Ok(dated_price(&history, date))
    }

    fn parse_url(&self, url: &str) -> Option<(Country, ProductRef)> {
        let slug = slug_from_url(url)?;
        Some((CZ, parse::product_ref(&slug)))
    }
}

/// The slug in a Zboží.cz product page address (`https://www.zbozi.cz/vyrobek/<slug>/`, also
/// without `www.` or with `http`; query and fragment are ignored).
fn slug_from_url(url: &str) -> Option<String> {
    let url = url.trim();
    let rest = strip_prefix_ignore_case(url, "https://").or_else(|| strip_prefix_ignore_case(url, "http://"))?;
    let (host, path) = rest.split_once('/')?;
    if !host.eq_ignore_ascii_case("www.zbozi.cz") && !host.eq_ignore_ascii_case("zbozi.cz") {
        return None;
    }
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let slug = path.strip_prefix("vyrobek/")?.split('/').next()?.to_ascii_lowercase();
    parse::is_valid_slug(&slug).then_some(slug)
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) { text.get(prefix.len()..) } else { None }
}

#[cfg(test)]
mod tests;
