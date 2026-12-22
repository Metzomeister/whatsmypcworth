//! Price platform `canadacomputers`: Canada Computers (canadacomputers.com), a Canadian retailer.
//!
//! The shop's HTML search page is rendered by JavaScript, but the same search endpoint answers with
//! clean JSON when asked for it (`&ajaxtrue=1&onlyjson=1` plus `Accept: application/json`). That one
//! request serves everything this crate does:
//!
//! * [`search`](PriceProvider::search): `s=<text>`, first result page (12 products), open-box duplicates
//!   removed. The shop's search is fuzzy (a part number it does not list gives dozens of other products);
//!   the candidates are returned unfiltered with their MPN so that the engine's scoring can reject them
//!   (ARCHITECTURE 3.6: providers do not filter by relevance).
//! * [`current`](PriceProvider::current): `s=<id_product>` returns exactly that product; its price is the
//!   single offer of this retailer.
//! * History: the shop publishes none ([`HistoryDepth::None`]). `history` is unsupported and `price_on`
//!   answers only for today; for any other day it says "no data" so that the caller may try a web archive.
//!
//! The market is Canada (CAD) only. Prices are what a customer pays today before tax (instant rebates
//! included, member-only rebates not), as shown in the list.
//!
//! NOTE(terms): robots.txt allows all user agents (`Allow: /`) but carries
//! `Content-Signal: search=yes,ai-train=no,use=reference`; this crate only looks up single prices for the
//! user's own PC (reference use), with the honest user agent, one request per lookup, cached.

mod parse;

use async_trait::async_trait;
use parse::{Listing, Page, parse_page};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use wmpcw_core::stats::summarize_offers;
use wmpcw_core::{Http, Market, PriceProvider, ProviderError, ProviderInfo, Request};
use wmpcw_model::{
    ComponentKind, Country, Currency, Date, DatedPrice, HistoryDepth, Offer, PriceHistory, PriceQuote,
    ProductCandidate, ProductRef, QuoteBasis, SearchQuery,
};

/// Provider id, stable (saved in `ProductRef::provider`).
pub const ID: &str = "canadacomputers";

const BASE_URL: &str = "https://www.canadacomputers.com";
const MERCHANT: &str = "Canada Computers";
/// How many candidates a search returns at most.
const MAX_CANDIDATES: usize = 20;
/// Search answers are cached for 30 days, current offers for 6 hours (ARCHITECTURE 3.1).
const SEARCH_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
const CURRENT_TTL: Duration = Duration::from_secs(6 * 3600);

static MARKETS: [Market; 1] = [Market::new(*b"CA", *b"CAD")];

static INFO: ProviderInfo = ProviderInfo {
    id: ID,
    name: "Canada Computers",
    homepage: "https://www.canadacomputers.com/",
    markets: &MARKETS,
    history: HistoryDepth::None,
    searchable: true,
};

/// All providers of this crate, ready to use.
pub fn providers(http: &Http) -> Vec<Arc<dyn PriceProvider>> {
    vec![Arc::new(CanadaComputers::new(http.clone()))]
}

/// The Canada Computers price platform.
pub struct CanadaComputers {
    http: Http,
    base: String,
}

impl CanadaComputers {
    /// Provider talking to the real shop.
    pub fn new(http: Http) -> Self {
        Self::with_base_url(http, BASE_URL)
    }

    /// Provider talking to another server with the same API (used by tests with a local server).
    pub fn with_base_url(http: Http, base: impl Into<String>) -> Self {
        CanadaComputers { http, base: base.into().trim_end_matches('/').to_string() }
    }

    /// Address of the JSON search for `text`, first page.
    fn search_url(&self, text: &str) -> String {
        format!("{}/en/search?s={}&ajaxtrue=1&onlyjson=1&page=1", self.base, percent_encode(text))
    }

    async fn fetch_page(&self, text: &str, ttl: Duration) -> Result<Page, ProviderError> {
        let request = Request::get(self.search_url(text)).header("Accept", "application/json").cache_for(ttl);
        let response = self.http.send(request).await?.ok()?;
        parse_page(&response.body)
    }

    /// The shop's id of a product reference: `ProductRef::id`, or the id in its address.
    fn product_id(product: &ProductRef) -> Option<String> {
        let id = product.id.trim();
        if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
            return Some(id.to_string());
        }
        parse_product_url(&product.url).map(|(_, id)| id)
    }

    async fn quote_for(&self, product: &ProductRef) -> Result<PriceQuote, ProviderError> {
        let id = Self::product_id(product).ok_or(ProviderError::NotFound)?;
        let page = self.fetch_page(&id, CURRENT_TTL).await?;
        let listing = page.listings.into_iter().find(|l| l.id == id).ok_or(ProviderError::NotFound)?;
        quote_from_listing(&listing, today())
    }
}

/// Builds the one-offer quote for a listing.
fn quote_from_listing(listing: &Listing, date: Date) -> Result<PriceQuote, ProviderError> {
    let price = listing.price.ok_or(ProviderError::NoOffers)?;
    let offer =
        Offer { merchant: MERCHANT.to_string(), price, url: Some(listing.url.clone()), in_stock: listing.in_stock };
    let stats = summarize_offers(&[offer], 5).ok_or(ProviderError::NoOffers)?;
    Ok(PriceQuote {
        product: product_ref(listing),
        title: Some(listing.title.clone()),
        image_url: listing.image_full.clone(),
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

fn product_ref(listing: &Listing) -> ProductRef {
    ProductRef { provider: ID.to_string(), id: listing.id.clone(), url: listing.url.clone() }
}

fn candidate(listing: Listing) -> ProductCandidate {
    ProductCandidate {
        product: product_ref(&listing),
        title: listing.title,
        image_url: listing.image_url,
        price_hint: listing.price,
        mpn: listing.mpn,
        gtin: None,
        score: 0,
    }
}

/// Today's date in the local time zone.
fn today() -> Date {
    jiff::ZonedDateTime::now().date()
}

fn check_country(country: Country) -> Result<(), ProviderError> {
    if country.code() == "CA" { Ok(()) } else { Err(ProviderError::Unsupported("Canada Computers serves Canada only")) }
}

/// Percent-encodes a query value (UTF-8 bytes; unreserved characters stay, space becomes `+`).
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for &b in text.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(char::from(b)),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

static PRODUCT_URL: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"(?i)^https?://(?:www\.)?canadacomputers\.com/(?:en|fr)/[^/?#]+/(\d+)/[a-z0-9-]+\.html(?:[?#].*)?$",
    )
    .expect("valid regex")
});

/// Recognises a product page address: `https://www.canadacomputers.com/(en|fr)/<category>/<id>/<slug>.html`.
/// Returns the address without query and fragment (it opens the product page as given) and the product id.
fn parse_product_url(url: &str) -> Option<(String, String)> {
    let caps = PRODUCT_URL.captures(url.trim())?;
    let id = caps.get(1)?.as_str().to_string();
    let clean = url.trim().split(['?', '#']).next()?.to_string();
    Some((clean, id))
}

#[async_trait]
impl PriceProvider for CanadaComputers {
    fn info(&self) -> &ProviderInfo {
        &INFO
    }

    fn currency(&self, country: Country) -> Option<Currency> {
        (country.code() == "CA").then_some(Currency::CAD)
    }

    async fn search(
        &self,
        country: Country,
        query: &SearchQuery,
        _kind: ComponentKind,
    ) -> Result<Vec<ProductCandidate>, ProviderError> {
        check_country(country)?;
        let text = query.text.trim();
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let page = self.fetch_page(text, SEARCH_TTL).await?;
        let candidates =
            page.listings.into_iter().filter(|l| !l.open_box).take(MAX_CANDIDATES).map(candidate).collect();
        Ok(candidates)
    }

    async fn current(&self, country: Country, product: &ProductRef) -> Result<PriceQuote, ProviderError> {
        check_country(country)?;
        self.quote_for(product).await
    }

    /// Canada Computers publishes no price history.
    async fn history(&self, _country: Country, _product: &ProductRef) -> Result<PriceHistory, ProviderError> {
        Err(ProviderError::Unsupported("price history"))
    }

    /// Today: the live price. Any other day: [`DatedPrice::NoData`] (no history exists, and this
    /// platform has no evidence about when a product was first sold).
    async fn price_on(&self, country: Country, product: &ProductRef, date: Date) -> Result<DatedPrice, ProviderError> {
        check_country(country)?;
        if date == today() {
            return Ok(DatedPrice::Price(self.quote_for(product).await?));
        }
        Ok(DatedPrice::NoData { reason: "Canada Computers keeps no price history; only today's price is known".into() })
    }

    fn parse_url(&self, url: &str) -> Option<(Country, ProductRef)> {
        let (clean, id) = parse_product_url(url)?;
        Some((Country::parse("CA")?, ProductRef { provider: ID.to_string(), id, url: clean }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encoding() {
        assert_eq!(percent_encode("ryzen 5 5600X"), "ryzen+5+5600X");
        assert_eq!(percent_encode("MZ-V9P1T0B/AM"), "MZ-V9P1T0B%2FAM");
        assert_eq!(percent_encode("Ü&=#"), "%C3%9C%26%3D%23");
    }

    #[test]
    fn product_urls() {
        let url = "https://www.canadacomputers.com/en/amd-desktop-processors/183432/amd-ryzen-5-5600x-6-core-12-thread-7nm-zen-3-processor-wraith-stealth-100-100000065box.html";
        let (clean, id) = parse_product_url(&format!("{url}?utm=x#top")).unwrap();
        assert_eq!((clean.as_str(), id.as_str()), (url, "183432"));
        assert!(parse_product_url(&url.replace("/en/", "/fr/")).is_some());
        assert!(parse_product_url("https://www.canadacomputers.com/en/search?s=5600x").is_none());
        assert!(parse_product_url("https://www.example.com/en/c/1/x.html").is_none());
        assert!(parse_product_url("https://www.canadacomputers.com.evil.com/en/c/1/x.html").is_none());
    }

    #[test]
    fn info_is_canada_only_without_history() {
        assert_eq!(INFO.id, "canadacomputers");
        assert_eq!(INFO.history, HistoryDepth::None);
        assert_eq!(MARKETS[0].currency, Currency::CAD);
        assert_eq!(MARKETS[0].country.code(), "CA");
    }

    #[test]
    fn product_id_from_ref_or_url() {
        let r = |id: &str, url: &str| ProductRef { provider: ID.into(), id: id.into(), url: url.into() };
        assert_eq!(CanadaComputers::product_id(&r("183432", "")), Some("183432".into()));
        assert_eq!(
            CanadaComputers::product_id(&r("", "https://www.canadacomputers.com/en/c/42/x-1.html")),
            Some("42".into())
        );
        assert_eq!(CanadaComputers::product_id(&r("CPAMD00111", "")), None);
    }

    #[test]
    fn listing_without_price_is_no_offers() {
        let listing = Listing {
            id: "42".into(),
            reference: "CPAMD00111".into(),
            title: "Test CPU".into(),
            url: "https://www.canadacomputers.com/en/c/42/x.html".into(),
            image_url: None,
            image_full: None,
            price: None,
            in_stock: None,
            mpn: None,
            open_box: false,
        };
        let result = quote_from_listing(&listing, today());
        assert!(matches!(result, Err(ProviderError::NoOffers)), "{result:?}");
    }
}
