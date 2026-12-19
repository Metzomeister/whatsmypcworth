//! Price platform `pricespy`: the PriceSpy / Prisjakt group.
//!
//! One platform, seven country sites with shared product ids: pricespy.co.uk (GB, GBP),
//! prisjakt.nu (SE, SEK), prisjakt.no (NO, NOK), prisjagt.dk (DK, DKK), hintaopas.fi (FI, EUR),
//! ledenicheur.fr (FR, EUR) and pricespy.co.nz (NZ, NZD).
//!
//! * **search** reads the cards of the site's search page (all discontinued products included);
//! * **current** reads the shop offers of the product page (new, orderable offers only);
//! * **history** / **price_on** use `POST /api/price-history` with `timeRange: "ALL"`. The answer
//!   holds every price change of every shop offer, so the market of any past day can be rebuilt:
//!   the cheapest price and a true average over the cheapest shops (see [`history`]). This is
//!   the one platform that can give a real historical average. Before the first real market the
//!   answer is `NotYetListed`.
//!
//! The group's French site `ledenicheur.fr` answers its HTML pages with a Cloudflare challenge,
//! which is never worked around. For FR the search runs on pricespy.co.uk (the ids are shared; no
//! price hint then) and `current` is derived from the (open) history API instead of the page.

mod history;
mod market;
mod product;
mod rsc;
mod search;

use crate::history::Timeline;
use crate::market::{Site, parse_product_url, search_site, site_for};
use async_trait::async_trait;
use jiff::civil::Date;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use wmpcw_core::stats::summarize_offers;
use wmpcw_core::{Http, HttpError, PriceProvider, ProviderError, ProviderInfo, Request};
use wmpcw_model::{
    ComponentKind, Country, DatedPrice, HistoryDepth, Money, PriceHistory, PriceQuote, ProductCandidate, ProductRef,
    QuoteBasis, SearchQuery,
};

/// Provider id used in [`ProductRef::provider`] and in saved state.
const ID: &str = "pricespy";

/// Search answers are kept for a month (the engine asks again for new parts only).
const SEARCH_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
/// Offers of a product page change during the day.
const OFFERS_TTL: Duration = Duration::from_secs(6 * 3600);
/// The history only ever grows by a few events a day.
const HISTORY_TTL: Duration = Duration::from_secs(12 * 3600);
/// At most this many candidates per search.
const MAX_CANDIDATES: usize = 20;
/// Number of cheapest offers in a quote.
const OFFERS_KEPT: usize = 5;

static INFO: ProviderInfo = ProviderInfo {
    id: ID,
    name: "PriceSpy / Prisjakt",
    homepage: "https://pricespy.co.uk",
    markets: &market::MARKETS,
    history: HistoryDepth::Full,
    searchable: true,
};

/// All providers of this crate, ready to use.
///
/// The group's hosts keep the default politeness (one request at a time, 1.5 s apart), which is
/// what the research recommends; nothing is overridden.
pub fn providers(http: &Http) -> Vec<Arc<dyn PriceProvider>> {
    vec![Arc::new(PriceSpy { http: http.clone() })]
}

/// The PriceSpy / Prisjakt platform.
struct PriceSpy {
    http: Http,
}

#[async_trait]
impl PriceProvider for PriceSpy {
    fn info(&self) -> &ProviderInfo {
        &INFO
    }

    async fn search(
        &self,
        country: Country,
        query: &SearchQuery,
        _kind: ComponentKind,
    ) -> Result<Vec<ProductCandidate>, ProviderError> {
        let site = site_of(country)?;
        let text = query.text.trim();
        if text.is_empty() {
            return Ok(Vec::new());
        }
        // NOTE(terms): the group's robots.txt disallows `/search?*` for all crawlers and the terms
        // forbid automated collection beyond robots.txt. This is one user-triggered request per
        // component (cached for a month), never a crawl; the result is only used to find the
        // product id. Product pages and `/api/price-history` are not disallowed.
        let page_site = search_site(site);
        let response = self.http.send(Request::get(page_site.search_url(text)).cache_for(SEARCH_TTL)).await?;
        let html = response.ok().map_err(map_status)?.text();
        let cards = search::parse_search_page(&html)?;
        // A price hint is only meaningful in the currency of the market that was asked.
        let hint_currency = std::ptr::eq(page_site, site).then(|| site.currency());
        Ok(cards
            .into_iter()
            .take(MAX_CANDIDATES)
            .map(|card| {
                let price_hint = hint_currency
                    .filter(|currency| card.currency.as_deref().is_none_or(|code| code == currency.code()))
                    .zip(card.price)
                    .map(|(currency, price)| Money::from_major(price, currency))
                    .filter(|money| money.cents > 0);
                ProductCandidate {
                    product: product_ref(site, card.id),
                    title: card.title,
                    image_url: card.image_url,
                    price_hint,
                    mpn: None,
                    gtin: None,
                    score: 0,
                }
            })
            .collect())
    }

    async fn current(&self, country: Country, product: &ProductRef) -> Result<PriceQuote, ProviderError> {
        let site = site_of(country)?;
        let id = product_id(product)?;
        if !site.html_open {
            // ledenicheur.fr: no HTML (Cloudflare challenge); the market of today from the history.
            let timeline = self.timeline(site, id).await?;
            let today = timeline.today();
            let market = timeline.market_on(today);
            return timeline
                .quote(product_ref(site, id), today, &market, QuoteBasis::PriceHistory)
                .ok_or(ProviderError::NotFound);
        }
        let response = self.http.send(Request::get(site.product_url(id)).cache_for(OFFERS_TTL)).await?;
        let html = response.ok().map_err(map_status)?.text();
        let page = product::parse_product_page(&html, site.currency())?;
        // A product without a new, orderable offer (discontinued, sold out) has no current price.
        let stats = summarize_offers(&page.offers, OFFERS_KEPT).ok_or(ProviderError::NotFound)?;
        Ok(PriceQuote {
            product: product_ref(site, id),
            title: page.title,
            image_url: page.image_url,
            date: market::today(site),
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
        let site = site_of(country)?;
        let id = product_id(product)?;
        let timeline = self.timeline(site, id).await?;
        timeline.series(product_ref(site, id), timeline.today())
    }

    async fn price_on(&self, country: Country, product: &ProductRef, date: Date) -> Result<DatedPrice, ProviderError> {
        let site = site_of(country)?;
        let id = product_id(product)?;
        let timeline = self.timeline(site, id).await?;
        if date > timeline.today() {
            return Ok(DatedPrice::NoData { reason: format!("{date} is in the future") });
        }
        Ok(timeline.price_on(product_ref(site, id), date))
    }

    fn parse_url(&self, url: &str) -> Option<(Country, ProductRef)> {
        let (site, id) = parse_product_url(url)?;
        Some((site.country(), product_ref(site, id)))
    }
}

impl PriceSpy {
    /// The parsed price history of product `id` on `site` (one POST, cached for 12 hours).
    async fn timeline(&self, site: &'static Site, id: u64) -> Result<Timeline, ProviderError> {
        let body = json!({ "productId": id, "timeRange": "ALL", "shopIds": [], "variantIds": [] });
        let request = Request::post_json(site.history_url(), &body).cache_for(HISTORY_TTL);
        let response = self.http.send(request).await?;
        let response = response.ok().map_err(map_status)?;
        Timeline::from_json(&response.body, site)
    }
}

/// The site for a country, or `Unsupported` when the group has none there.
fn site_of(country: Country) -> Result<&'static Site, ProviderError> {
    site_for(country).ok_or(ProviderError::Unsupported("PriceSpy has no site in this country"))
}

/// The numeric product id of `product`.
fn product_id(product: &ProductRef) -> Result<u64, ProviderError> {
    product.id.trim().parse::<u64>().ok().filter(|&id| id > 0).ok_or(ProviderError::NotFound)
}

/// The reference of product `id` whose address opens the page of `site`.
fn product_ref(site: &Site, id: u64) -> ProductRef {
    ProductRef { provider: ID.to_string(), id: id.to_string(), url: site.product_url(id) }
}

/// A missing product page (404/410) is `NotFound`; everything else passes through.
fn map_status(error: HttpError) -> ProviderError {
    match error {
        HttpError::Status { status: 404 | 410, .. } => ProviderError::NotFound,
        other => other.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmpcw_core::HttpConfig;

    fn provider() -> Arc<dyn PriceProvider> {
        let http = Http::new(HttpConfig::default()).expect("client");
        providers(&http).pop().expect("provider")
    }

    #[test]
    fn info_describes_the_group() {
        let provider = provider();
        let info = provider.info();
        assert_eq!(info.id, "pricespy");
        assert!(info.searchable);
        assert_eq!(info.history, HistoryDepth::Full);
        let countries: Vec<&str> = info.markets.iter().map(|m| m.country.code()).collect();
        assert_eq!(countries, ["GB", "SE", "NO", "DK", "FI", "FR", "NZ"]);
        assert_eq!(
            provider.currency(Country::parse("SE").expect("SE")).map(|c| c.code().to_string()),
            Some("SEK".into())
        );
        assert_eq!(provider.currency(Country::parse("DE").expect("DE")), None);
    }

    #[test]
    fn parse_url_gives_country_and_a_reference_that_opens_that_country() {
        let provider = provider();
        let (country, product) = provider.parse_url("https://prisjakt.nu/product.php?p=5588360").expect("url");
        assert_eq!(country, Country::parse("SE").expect("SE"));
        assert_eq!(product.provider, "pricespy");
        assert_eq!(product.id, "5588360");
        assert_eq!(product.url, "https://www.prisjakt.nu/produkt.php?p=5588360");
        assert!(provider.parse_url("https://www.geizhals.de/a1.html").is_none());
    }

    #[test]
    fn bad_ids_are_not_found() {
        let product = ProductRef { provider: ID.into(), id: "abc".into(), url: String::new() };
        assert!(matches!(product_id(&product), Err(ProviderError::NotFound)));
        let product = ProductRef { id: " 42 ".into(), ..product };
        assert_eq!(product_id(&product).expect("id"), 42);
    }

    #[test]
    fn missing_pages_are_not_found() {
        assert!(matches!(map_status(HttpError::Status { status: 404, url: "u".into() }), ProviderError::NotFound));
        assert!(matches!(
            map_status(HttpError::Status { status: 500, url: "u".into() }),
            ProviderError::Http(HttpError::Status { status: 500, .. })
        ));
    }
}
