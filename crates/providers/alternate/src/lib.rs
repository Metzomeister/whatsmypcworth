//! Price platform: ALTERNATE (alternate.de, alternate.at).
//!
//! ALTERNATE is a single German online retailer, not a price comparison site, so every product
//! has exactly one offer and the shop keeps no public price history:
//!
//! * [`PriceProvider::search`] reads the first page of `listing.xhtml?q=...` (one request, at most
//!   20 rows, in the shop's order, no scoring). The shop's search is a fuzzy full-text search that
//!   never says "nothing found" on alternate.de (an unrelated query still returns 24 rows), so
//!   judging a hit is the matcher's job, not this crate's. A query that names exactly one article
//!   (its shop number, seen live) is answered with that product page; it becomes the only row.
//! * [`PriceProvider::current`] reads the product page (one request) and takes price,
//!   availability, part number and picture from its `Product` JSON-LD block. The part number is
//!   reachable through [`Alternate::details`]; the shared `PriceQuote` has no field for it
//!   (see `docs/change-requests/alternate.md`).
//! * [`PriceProvider::history`] is [`ProviderError::Unsupported`]; [`PriceProvider::price_on`]
//!   answers today from the live page and every other day with `NoData`, because the platform has
//!   no history and this crate has no web-archive handle (history depth is `None`).
//!
//! alternate.at runs the same shop software; its pages parse identically. Prices are in EUR.
//!
//! // NOTE(terms): the shop's robots.txt allows `/listing.xhtml` and product pages for all agents
//! (`# access allowed`); the application identifies itself honestly and makes one request per call.

mod parse;

pub use parse::PageProduct;

use async_trait::async_trait;
use regex::Regex;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use wmpcw_core::stats::summarize_offers;
use wmpcw_core::{Http, Market, PriceProvider, ProviderError, ProviderInfo, Request};
use wmpcw_model::{
    ComponentKind, Country, Currency, Date, DatedPrice, HistoryDepth, Money, Offer, PriceQuote, ProductCandidate,
    ProductRef, QuoteBasis, SearchQuery,
};

/// How long a search page may be served from the cache (ARCHITECTURE 3.1).
const SEARCH_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
/// How long a product page may be served from the cache.
const OFFER_TTL: Duration = Duration::from_secs(6 * 3600);
/// Offers kept in a quote (the shop has one, but the rule is the same for every platform).
const KEEP_OFFERS: usize = 5;

static INFO: ProviderInfo = ProviderInfo {
    id: parse::PROVIDER_ID,
    name: "ALTERNATE",
    homepage: "https://www.alternate.de",
    markets: &[Market::new(*b"DE", *b"EUR"), Market::new(*b"AT", *b"EUR")],
    history: HistoryDepth::None,
    searchable: true,
};

/// `https://www.alternate.de/AMD/Ryzen-5-5600XT-Prozessor/html/product/100093986` (also the bare
/// `/html/product/<id>` form, and without `www.`).
static PRODUCT_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^https?://(?:www\.)?alternate\.(de|at)((?:/[^/?#]+)*/html/product/(\d+))/?(?:[?#].*)?$")
        .expect("valid regex")
});

/// The providers this crate offers.
pub fn providers(http: &Http) -> Vec<Arc<dyn PriceProvider>> {
    vec![Arc::new(Alternate::new(http.clone()))]
}

/// The ALTERNATE price platform.
pub struct Alternate {
    http: Http,
}

impl Alternate {
    /// Creates the provider on a shared HTTP handle.
    pub fn new(http: Http) -> Self {
        Alternate { http }
    }

    /// Reads the product page of `product` (one request, cached for 6 hours) and returns
    /// everything the page states, including the manufacturer part number and the EAN, which
    /// [`PriceQuote`] cannot carry.
    pub async fn details(&self, country: Country, product: &ProductRef) -> Result<PageProduct, ProviderError> {
        self.page(country, product).await.map(|(page, _)| page)
    }

    /// Fetches and parses the product page; also returns the address it was requested from.
    ///
    /// A product the shop no longer serves under its number (404/410, a redirect away from the
    /// product page, or a page of another article) is [`ProviderError::NotFound`].
    async fn page(&self, country: Country, product: &ProductRef) -> Result<(PageProduct, String), ProviderError> {
        let (base, url) = product_url(country, product)?;
        let (final_url, html) = self.fetch(Request::get(url.clone()).cache_for(OFFER_TTL)).await?;
        if !is_product_page_of(&final_url, &product.id) {
            return Err(ProviderError::NotFound);
        }
        let page = parse::parse_product(&html, base)?;
        check_sku(&page, product)?;
        Ok((page, url))
    }

    /// Sends a request and returns the final address (after redirects) and the decoded body;
    /// 404 and 410 are [`ProviderError::NotFound`].
    async fn fetch(&self, request: Request) -> Result<(String, String), ProviderError> {
        let response = self.http.send(request).await?;
        if response.status == 404 || response.status == 410 {
            return Err(ProviderError::NotFound);
        }
        let response = response.ok()?;
        let text = response.text();
        Ok((response.url, text))
    }
}

#[async_trait]
impl PriceProvider for Alternate {
    fn info(&self) -> &ProviderInfo {
        &INFO
    }

    async fn search(
        &self,
        country: Country,
        query: &SearchQuery,
        _kind: ComponentKind,
    ) -> Result<Vec<ProductCandidate>, ProviderError> {
        let base = base_url(country)?;
        let text = query.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!("{base}/listing.xhtml?q={}", form_encode(&text));
        let (_, page) = self.fetch(Request::get(url).cache_for(SEARCH_TTL)).await?;
        parse::parse_listing(&page, base)
    }

    async fn current(&self, country: Country, product: &ProductRef) -> Result<PriceQuote, ProviderError> {
        let (page, url) = self.page(country, product).await?;
        let base = base_url(country)?;
        quote_from_page(&page, product, base, &url, today())
    }

    async fn history(
        &self,
        _country: Country,
        _product: &ProductRef,
    ) -> Result<wmpcw_model::PriceHistory, ProviderError> {
        Err(ProviderError::Unsupported("ALTERNATE is a single shop and publishes no price history"))
    }

    async fn price_on(&self, country: Country, product: &ProductRef, date: Date) -> Result<DatedPrice, ProviderError> {
        // A market the shop does not serve is unsupported on every day, not only today.
        base_url(country)?;
        let today = today();
        if date == today {
            return self.current(country, product).await.map(DatedPrice::Price);
        }
        let reason = if date > today {
            "the date is in the future".to_string()
        } else {
            "ALTERNATE keeps no price history, so only today's price is known".to_string()
        };
        Ok(DatedPrice::NoData { reason })
    }

    fn parse_url(&self, url: &str) -> Option<(Country, ProductRef)> {
        let caps = PRODUCT_URL.captures(url.trim())?;
        let country = if caps.get(1)?.as_str().eq_ignore_ascii_case("at") { Country::AT } else { Country::DE };
        let path = caps.get(2)?.as_str();
        let id = caps.get(3)?.as_str();
        let base = base_url(country).ok()?;
        Some((
            country,
            ProductRef { provider: parse::PROVIDER_ID.to_string(), id: id.to_string(), url: format!("{base}{path}") },
        ))
    }
}

/// Builds the quote from a parsed product page. `base` is the origin of the market asked for and
/// `url` the address the page was fetched from.
fn quote_from_page(
    page: &PageProduct,
    product: &ProductRef,
    base: &str,
    url: &str,
    date: Date,
) -> Result<PriceQuote, ProviderError> {
    // A page for a product that is listed but has no price (retired items) is "no offers": the
    // page exists, so the saved match stays.
    let price: Money = page.price.ok_or(ProviderError::NoOffers)?;
    if price.currency != Currency::EUR {
        return Err(ProviderError::parse(format!("offer price is in {}, not EUR", price.currency.code())));
    }
    // The page's own address is preferred (it carries the canonical slug), but only when it
    // belongs to the shop of the market asked for, so the link opens the right country.
    let offer_url = page.url.clone().filter(|u| u.starts_with(&format!("{base}/"))).unwrap_or_else(|| url.to_string());
    let offers =
        [Offer { merchant: page.merchant.clone(), price, url: Some(offer_url.clone()), in_stock: page.in_stock }];
    let stats = summarize_offers(&offers, KEEP_OFFERS)
        .ok_or_else(|| ProviderError::parse("the offer on the product page has no positive price"))?;
    Ok(PriceQuote {
        product: ProductRef { provider: product.provider.clone(), id: product.id.clone(), url: offer_url },
        title: Some(page.title.clone()),
        image_url: page.image_url.clone(),
        date,
        lowest: stats.lowest,
        average: Some(stats.average),
        offer_count: Some(stats.count),
        offers: stats.cheapest,
        basis: QuoteBasis::LiveOffers,
        conversion: None,
        platforms: Vec::new(),
    })
}

/// Rejects a page that belongs to another product than the one asked for: a redirect to a
/// substitute article would otherwise be priced as the original. The article asked for is then
/// no longer sold under its number, which is [`ProviderError::NotFound`].
fn check_sku(page: &PageProduct, product: &ProductRef) -> Result<(), ProviderError> {
    match &page.sku {
        Some(sku) if *sku != product.id => Err(ProviderError::NotFound),
        _ => Ok(()),
    }
}

/// `true` when `url` (the address a product request ended at) is the product page of `id`. The
/// shop sends retired articles elsewhere (search, category or start page).
fn is_product_page_of(url: &str, id: &str) -> bool {
    PRODUCT_URL.captures(url).and_then(|c| c.get(3)).is_some_and(|m| m.as_str() == id)
}

/// Shop origin of a market.
fn base_url(country: Country) -> Result<&'static str, ProviderError> {
    if country == Country::DE {
        Ok("https://www.alternate.de")
    } else if country == Country::AT {
        Ok("https://www.alternate.at")
    } else {
        Err(ProviderError::Unsupported("ALTERNATE serves Germany and Austria only"))
    }
}

/// Origin and product-page address for `product` in `country`. The shop redirects the bare
/// `/html/product/<id>` form to the full address, so a reference without a usable URL still works.
fn product_url(country: Country, product: &ProductRef) -> Result<(&'static str, String), ProviderError> {
    let base = base_url(country)?;
    if product.id.is_empty() || !product.id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ProviderError::NotFound);
    }
    let path = PRODUCT_URL
        .captures(&product.url)
        .and_then(|c| c.get(2))
        .map(|m| m.as_str())
        .filter(|path| path.ends_with(&format!("/html/product/{}", product.id)));
    let url = match path {
        Some(path) => format!("{base}{path}"),
        None => format!("{base}/html/product/{}", product.id),
    };
    Ok((base, url))
}

/// Today's date in the local time zone.
fn today() -> Date {
    jiff::ZonedDateTime::now().date()
}

/// `application/x-www-form-urlencoded` for a query value: spaces become `+`, everything but
/// unreserved ASCII is percent-encoded as UTF-8 bytes.
fn form_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(char::from(b)),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmpcw_model::QueryKind;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).expect("fixture")
    }

    fn date(y: i16, m: i8, d: i8) -> Date {
        Date::new(y, m, d).expect("date")
    }

    #[test]
    fn form_encoding() {
        assert_eq!(form_encode("Intel Core i5-14600K"), "Intel+Core+i5-14600K");
        assert_eq!(form_encode("Crucial MX500 1TB"), "Crucial+MX500+1TB");
        assert_eq!(form_encode("Ä&b/c=d+e"), "%C3%84%26b%2Fc%3Dd%2Be");
    }

    #[test]
    fn info_is_consistent() {
        let alt = Alternate::new(Http::new(wmpcw_core::HttpConfig::default()).expect("http"));
        assert_eq!(alt.info().id, "alternate");
        assert_eq!(alt.info().history, HistoryDepth::None);
        assert_eq!(alt.currency(Country::DE), Some(Currency::EUR));
        assert_eq!(alt.currency(Country::AT), Some(Currency::EUR));
        assert_eq!(alt.currency(Country::US), None);
    }

    #[test]
    fn parse_url_accepts_both_countries_and_forms() {
        let alt = Alternate::new(Http::new(wmpcw_core::HttpConfig::default()).expect("http"));
        let (country, product) = alt
            .parse_url("https://www.alternate.de/AMD/Ryzen-5-5600XT-Prozessor/html/product/100093986?campaign=x#top")
            .expect("de url");
        assert_eq!(country, Country::DE);
        assert_eq!(product.id, "100093986");
        assert_eq!(product.provider, "alternate");
        assert_eq!(product.url, "https://www.alternate.de/AMD/Ryzen-5-5600XT-Prozessor/html/product/100093986");

        let (country, product) = alt.parse_url("http://alternate.at/html/product/1891752").expect("at url");
        assert_eq!(country, Country::AT);
        assert_eq!(product.url, "https://www.alternate.at/html/product/1891752");

        assert!(alt.parse_url("https://www.alternate.de/listing.xhtml?q=ryzen").is_none());
        assert!(alt.parse_url("https://www.alternate.nl/html/product/123").is_none());
        assert!(alt.parse_url("https://evil.example/www.alternate.de/html/product/123").is_none());
        assert!(alt.parse_url("https://www.alternate.de.evil.example/html/product/123").is_none());
        assert!(alt.parse_url("https://www.geizhals.de/x-a1.html").is_none());
    }

    #[test]
    fn product_url_uses_the_requested_country() {
        let product = ProductRef {
            provider: "alternate".into(),
            id: "100093986".into(),
            url: "https://www.alternate.de/AMD/Ryzen-5-5600XT-Prozessor/html/product/100093986".into(),
        };
        let (base, url) = product_url(Country::AT, &product).expect("at");
        assert_eq!(base, "https://www.alternate.at");
        assert_eq!(url, "https://www.alternate.at/AMD/Ryzen-5-5600XT-Prozessor/html/product/100093986");

        let bare = ProductRef { url: String::new(), ..product.clone() };
        assert_eq!(product_url(Country::DE, &bare).expect("de").1, "https://www.alternate.de/html/product/100093986");

        // A URL whose id differs from the reference's id is not trusted.
        let mismatch = ProductRef { id: "5".into(), ..product.clone() };
        assert_eq!(product_url(Country::DE, &mismatch).expect("de").1, "https://www.alternate.de/html/product/5");

        let junk = ProductRef { id: "5/../../x".into(), ..product };
        assert!(matches!(product_url(Country::DE, &junk), Err(ProviderError::NotFound)));
        assert!(matches!(product_url(Country::US, &bare), Err(ProviderError::Unsupported(_))));
    }

    const DE: &str = "https://www.alternate.de";
    const AT: &str = "https://www.alternate.at";

    #[test]
    fn quote_from_in_stock_page() {
        let page = parse::parse_product(&fixture("product_ryzen_5600xt_instock.html"), DE).expect("page");
        let product = ProductRef {
            provider: "alternate".into(),
            id: "100093986".into(),
            url: "https://www.alternate.de/AMD/Ryzen-5-5600XT-Prozessor/html/product/100093986".into(),
        };
        let quote = quote_from_page(&page, &product, DE, &product.url, date(2026, 12, 19)).expect("quote");
        assert_eq!(quote.lowest, Money::new(14_990, Currency::EUR));
        assert_eq!(quote.average, Some(Money::new(14_990, Currency::EUR)));
        assert_eq!(quote.offer_count, Some(1));
        assert_eq!(quote.basis, QuoteBasis::LiveOffers);
        assert_eq!(quote.date, date(2026, 12, 19));
        assert_eq!(quote.offers.len(), 1);
        assert_eq!(quote.offers[0].in_stock, Some(true));
        assert_eq!(quote.offers[0].merchant, "ALTERNATE GmbH");
        // The shop writes "Ryzen\u{2122}" (trade mark sign) on this page.
        assert_eq!(quote.title.as_deref(), Some("AMD Ryzen\u{2122} 5 5600XT, Prozessor"));
        assert_eq!(
            quote.image_url.as_deref(),
            Some("https://www.alternate.de/p/600x600/6/8/AMD_Ryzen__5_5600XT__Prozessor@@100093986.jpg")
        );
        assert_eq!(quote.product.url, product.url);
        assert!(quote.platforms.is_empty() && quote.conversion.is_none());
        assert!(check_sku(&page, &product).is_ok());
    }

    #[test]
    fn quote_keeps_out_of_stock_price_flagged() {
        let page = parse::parse_product(&fixture("product_wd_blue_outofstock.html"), DE).expect("page");
        let product = ProductRef { provider: "alternate".into(), id: "1891752".into(), url: String::new() };
        let quote =
            quote_from_page(&page, &product, DE, "https://www.alternate.de/html/product/1891752", date(2026, 12, 19))
                .expect("quote");
        assert_eq!(quote.lowest.cents, 16_290);
        assert_eq!(quote.offers[0].in_stock, Some(false));
        // The page's canonical address replaces the bare one, and the reference's own id stays.
        assert_eq!(quote.product.id, "1891752");
        assert_eq!(quote.product.url, "https://www.alternate.de/WD/Blue-1-TB-Festplatte/html/product/1891752");
    }

    #[test]
    fn quote_link_stays_in_the_market_asked_for() {
        // The page states an alternate.de address; an Austrian quote must still open alternate.at.
        let page = parse::parse_product(&fixture("product_wd_blue_outofstock.html"), AT).expect("page");
        let product = ProductRef { provider: "alternate".into(), id: "1891752".into(), url: String::new() };
        let fetched = "https://www.alternate.at/html/product/1891752";
        let quote = quote_from_page(&page, &product, AT, fetched, date(2026, 12, 19)).expect("quote");
        assert_eq!(quote.product.url, fetched);
        assert_eq!(quote.offers[0].url.as_deref(), Some(fetched));
    }

    #[test]
    fn quote_in_a_foreign_currency_is_refused() {
        let mut page = parse::parse_product(&fixture("product_wd_blue_outofstock.html"), DE).expect("page");
        page.price = Some(Money::new(16_290, Currency::CHF));
        let product = ProductRef { provider: "alternate".into(), id: "1891752".into(), url: String::new() };
        let quote = quote_from_page(&page, &product, DE, "u", date(2026, 12, 19));
        assert!(matches!(quote, Err(ProviderError::Parse(_))));
    }

    #[test]
    fn page_of_another_product_is_not_found() {
        let page = parse::parse_product(&fixture("product_wd_blue_outofstock.html"), DE).expect("page");
        let other = ProductRef { provider: "alternate".into(), id: "42".into(), url: String::new() };
        assert!(matches!(check_sku(&page, &other), Err(ProviderError::NotFound)));
    }

    #[test]
    fn redirects_away_from_the_product_page_are_recognised() {
        let id = "1891752";
        assert!(is_product_page_of("https://www.alternate.de/WD/Blue-1-TB-Festplatte/html/product/1891752", id));
        assert!(is_product_page_of("https://www.alternate.at/html/product/1891752?campaign=x", id));
        assert!(!is_product_page_of("https://www.alternate.de/html/product/18917520", id));
        assert!(!is_product_page_of("https://www.alternate.de/listing.xhtml?q=1891752", id));
        assert!(!is_product_page_of("https://www.alternate.de/", id));
        assert!(!is_product_page_of("https://www.alternate.de/Festplatten/HDD", id));
    }

    #[test]
    fn page_without_price_is_not_found() {
        let page = PageProduct {
            sku: None,
            title: "X".into(),
            image_url: None,
            mpn: None,
            gtin: None,
            price: None,
            in_stock: None,
            merchant: "ALTERNATE".into(),
            url: None,
        };
        let product = ProductRef { provider: "alternate".into(), id: "1".into(), url: String::new() };
        assert!(matches!(quote_from_page(&page, &product, DE, "u", date(2026, 12, 19)), Err(ProviderError::NoOffers)));
    }

    #[tokio::test]
    async fn history_and_other_days_are_honest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let http =
            Http::new(wmpcw_core::HttpConfig { cache_dir: Some(dir.path().to_path_buf()), ..Default::default() })
                .expect("http");
        let alt = Alternate::new(http.clone());
        let product = ProductRef { provider: "alternate".into(), id: "1891752".into(), url: String::new() };
        assert!(matches!(alt.history(Country::DE, &product).await, Err(ProviderError::Unsupported(_))));
        // Neither a past nor a future day touches the network.
        for day in [date(2025, 1, 1), date(2999, 1, 1)] {
            assert!(matches!(alt.price_on(Country::DE, &product, day).await, Ok(DatedPrice::NoData { .. })));
            assert!(matches!(alt.price_on(Country::US, &product, day).await, Err(ProviderError::Unsupported(_))));
        }
        // Unsupported countries and empty queries are answered without a request.
        let query = SearchQuery::new("ryzen", QueryKind::Model);
        assert!(matches!(
            alt.search(Country::US, &query, ComponentKind::Cpu).await,
            Err(ProviderError::Unsupported(_))
        ));
        let blank = SearchQuery::new("   ", QueryKind::Model);
        assert_eq!(alt.search(Country::DE, &blank, ComponentKind::Cpu).await.expect("empty"), Vec::new());
        assert_eq!(http.stats().network_requests, 0);
    }
}
