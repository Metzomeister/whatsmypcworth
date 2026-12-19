//! Price platform `enuri` (price.enuri.com, South Korea, KRW).
//!
//! * `search` - one request to `price.enuri.com/search?keyword=...`; the result list is JSON inside
//!   the Next.js page. Only catalog products are returned (single-shop marketplace listings and
//!   other non-catalog entries are dropped), at most 20.
//! * `current` - one request to the catalog page; shop offers (up to 20, cheapest first) are summarised
//!   with [`wmpcw_core::stats::summarize_offers`]. When the page carries no shop list, the JSON-LD
//!   `lowPrice` is used and the typical price stays empty.
//! * History: the platform shows none (the notes and a Wayback CDX query found nothing), so
//!   [`HistoryDepth::None`]. `price_on` answers today's date from the live offers and every other date
//!   with [`DatedPrice::NoData`] and the reason; nothing is invented.
//!
//! Matching hint for the engine (not done here): Hangul product names rarely contain the Latin
//! model, so match on the model token ("12400F"), and beware of "5600X" vs "5600XT" and of
//! "[해외구매]" (overseas purchase) / "[중고]" (used) catalogs, which keep that wording in the title.
//!
//! NOTE(terms): `robots.txt` of enuri.com allows search and catalog pages (`Disallow` only for
//! `/member/ /my/ /emoney/ /estore/`); its terms of use were not reviewed. Shop links of the offers
//! are enuri's own redirect addresses and are never followed here.

mod parse;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use wmpcw_core::stats::summarize_offers;
use wmpcw_core::{Http, Market, PriceProvider, ProviderError, ProviderInfo, Request};
use wmpcw_model::{
    ComponentKind, Country, Date, DatedPrice, HistoryDepth, PriceQuote, ProductCandidate, ProductRef, QuoteBasis,
    SearchQuery,
};

use parse::{PROVIDER_ID, catalog_id_from_url, catalog_url, is_catalog_id, parse_catalog, parse_search, search_url};

/// Largest number of search candidates returned.
const MAX_CANDIDATES: usize = 20;
/// Offers handed to the caller with a quote.
const KEPT_OFFERS: usize = 5;
/// Search result lifetime (cache table of the architecture).
const SEARCH_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
/// Offer list lifetime.
const OFFERS_TTL: Duration = Duration::from_secs(6 * 3600);

/// South Korea.
const KR: Country = Country::from_code(*b"KR");

static MARKETS: [Market; 1] = [Market::new(*b"KR", *b"KRW")];

/// All providers of this crate, ready to use.
///
/// The host policy of `price.enuri.com` stays at the default (one request at a time, 1.5 s apart):
/// the notes saw no bot protection and no stricter rule.
pub fn providers(http: &Http) -> Vec<Arc<dyn PriceProvider>> {
    vec![Arc::new(Enuri::new(http.clone()))]
}

/// The Enuri price comparison platform.
pub struct Enuri {
    http: Http,
    info: ProviderInfo,
}

impl Enuri {
    /// Creates the provider on top of the shared HTTP client.
    pub fn new(http: Http) -> Self {
        Enuri {
            http,
            info: ProviderInfo {
                id: PROVIDER_ID,
                name: "Enuri",
                homepage: "https://www.enuri.com",
                markets: &MARKETS,
                history: HistoryDepth::None,
                searchable: true,
            },
        }
    }

    /// Fails unless `country` is South Korea.
    fn check_country(country: Country) -> Result<(), ProviderError> {
        if country == KR { Ok(()) } else { Err(ProviderError::Unsupported("enuri serves South Korea only")) }
    }

    /// Fetches a page as text. 404/410 mean the product does not exist (any more).
    ///
    /// With `catalog` set, a redirect away from the catalog area (enuri sends removed products to
    /// its search or start page) is also `NotFound` instead of a confusing parse error.
    async fn fetch(&self, request: Request, catalog: bool) -> Result<String, ProviderError> {
        let response = self.http.send(request).await?;
        if matches!(response.status, 404 | 410) {
            return Err(ProviderError::NotFound);
        }
        let response = response.ok()?;
        if catalog && !response.url.contains("/catalog/") {
            return Err(ProviderError::NotFound);
        }
        Ok(response.text())
    }
}

/// Today's date in the user's time zone (the date the engine asks for "today" with).
fn today() -> Date {
    jiff::ZonedDateTime::now().date()
}

#[async_trait]
impl PriceProvider for Enuri {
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
        let keyword = query.text.trim();
        if keyword.is_empty() {
            return Ok(Vec::new());
        }
        let html = self.fetch(Request::get(search_url(keyword)).cache_for(SEARCH_TTL), false).await?;
        parse_search(&html, MAX_CANDIDATES)
    }

    async fn current(&self, country: Country, product: &ProductRef) -> Result<PriceQuote, ProviderError> {
        Self::check_country(country)?;
        if !is_catalog_id(&product.id) {
            return Err(ProviderError::NotFound);
        }
        let url = catalog_url(&product.id);
        let html = self.fetch(Request::get(url.clone()).cache_for(OFFERS_TTL), true).await?;
        let catalog = parse_catalog(&html)?;

        let (lowest, average, offer_count, offers) = match summarize_offers(&catalog.offers, KEPT_OFFERS) {
            Some(stats) => {
                // The shop list is only its first page (<= 20); the page states the real shop count.
                let count = catalog.offer_count.map_or(stats.count, |n| n.max(stats.count));
                (stats.lowest, Some(stats.average), Some(count), stats.cheapest)
            }
            None => {
                let low = catalog.ld_low.ok_or_else(|| ProviderError::parse("enuri catalog page without a price"))?;
                (parse::won(low), None, catalog.offer_count, Vec::new())
            }
        };
        Ok(PriceQuote {
            product: ProductRef { provider: PROVIDER_ID.to_string(), id: product.id.clone(), url },
            title: catalog.title,
            image_url: catalog.image_url,
            date: today(),
            lowest,
            average,
            offer_count,
            offers,
            basis: QuoteBasis::LiveOffers,
            conversion: None,
            platforms: Vec::new(),
        })
    }

    /// Enuri has no price history: today is answered from the live offers, any other day is `NoData`.
    async fn price_on(&self, country: Country, product: &ProductRef, date: Date) -> Result<DatedPrice, ProviderError> {
        Self::check_country(country)?;
        let now = today();
        if date == now {
            return Ok(DatedPrice::Price(self.current(country, product).await?));
        }
        let reason = if date > now {
            "the date is in the future".to_string()
        } else {
            format!("enuri shows current prices only and keeps no price history (asked for {date})")
        };
        Ok(DatedPrice::NoData { reason })
    }

    fn parse_url(&self, url: &str) -> Option<(Country, ProductRef)> {
        let id = catalog_id_from_url(url)?;
        let url = catalog_url(&id);
        Some((KR, ProductRef { provider: PROVIDER_ID.to_string(), id, url }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmpcw_core::HttpConfig;
    use wmpcw_model::Currency;

    fn provider() -> Enuri {
        Enuri::new(Http::new(HttpConfig::default()).unwrap())
    }

    fn product(id: &str) -> ProductRef {
        ProductRef { provider: "enuri".into(), id: id.into(), url: catalog_url(id) }
    }

    #[test]
    fn info_describes_korea_without_history() {
        let p = provider();
        let info = p.info();
        assert_eq!(info.id, "enuri");
        assert_eq!(info.history, HistoryDepth::None);
        assert!(info.searchable);
        assert_eq!(p.currency(KR), Some(Currency::KRW));
        assert_eq!(p.currency(Country::DE), None);
    }

    #[test]
    fn providers_constructor_returns_one_provider() {
        let http = Http::new(HttpConfig::default()).unwrap();
        let list = providers(&http);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].info().id, "enuri");
    }

    #[test]
    fn parse_url_recognises_catalog_pages() {
        let p = provider();
        let (country, product) = p.parse_url("https://price.enuri.com/catalog/102088523?x=1").unwrap();
        assert_eq!(country, KR);
        assert_eq!(product.provider, "enuri");
        assert_eq!(product.id, "102088523");
        assert_eq!(product.url, "https://price.enuri.com/catalog/102088523");
        assert!(p.parse_url("https://www.enuri.com/detail.jsp?modelno=79194188").is_some());
        assert!(p.parse_url("https://www.kakaku.com/item/K0001/").is_none());
    }

    #[tokio::test]
    async fn past_dates_have_no_data_and_need_no_network() {
        let p = provider();
        let kr = KR;
        let day = Date::constant(2026, 1, 15);
        match p.price_on(kr, &product("102088523"), day).await.unwrap() {
            DatedPrice::NoData { reason } => assert!(reason.contains("no price history"), "{reason}"),
            other => panic!("unexpected {other:?}"),
        }
        let future = today().saturating_add(jiff::Span::new().days(30));
        assert!(matches!(p.price_on(kr, &product("1"), future).await.unwrap(), DatedPrice::NoData { .. }));
    }

    #[tokio::test]
    async fn other_countries_and_bad_ids_are_refused_without_network() {
        let p = provider();
        let kr = KR;
        assert!(matches!(
            p.search(Country::DE, &SearchQuery::new("5600X", wmpcw_model::QueryKind::Model), ComponentKind::Cpu).await,
            Err(ProviderError::Unsupported(_))
        ));
        assert!(matches!(p.current(Country::DE, &product("1")).await, Err(ProviderError::Unsupported(_))));
        assert!(matches!(p.current(kr, &product("1/../x")).await, Err(ProviderError::NotFound)));
        assert!(
            p.search(kr, &SearchQuery::new("   ", wmpcw_model::QueryKind::Generic), ComponentKind::Cpu)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(matches!(p.history(kr, &product("1")).await, Err(ProviderError::Unsupported(_))));
    }
}
