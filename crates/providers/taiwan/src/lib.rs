//! Price platforms of Taiwan: **BigGo** (`biggo`, a price-comparison search over PChome, momo,
//! Shopee, Yahoo and other shops) and **PChome 24h** (`pchome`, one large shop with a JSON
//! search). Both quote TWD and keep no price history that can be read without logging in.
//!
//! Neither platform has catalogue products: a search returns shop listings. A "product" of
//! this crate is therefore a *search*: [`wmpcw_model::ProductRef::id`] is
//! `"<component kind>:<normalised search text>"` (e.g. `cpu:Ryzen 5 5600X`), its `url` is the
//! platform's search page. [`PriceProvider::current`] runs that search again and summarises
//! the listings that pass the conservative title filter of [`TitleFilter`] (same model, no
//! bundles, no used items, no complete PCs); [`PriceProvider::search`] returns that summary as
//! a single candidate whose title and picture are those of the cheapest accepted listing.
//!
//! Past days: both platforms answer only for today (`HistoryDepth::None`);
//! [`PriceProvider::price_on`] returns the live price for today and `NoData` for earlier days.

mod biggo;
mod filter;
mod pchome;

use std::sync::Arc;
use std::time::Duration;

use wmpcw_core::stats::summarize_offers;
use wmpcw_core::{Http, PriceProvider, ProviderError, Request, Response};
use wmpcw_model::{ComponentKind, Country, Date, Money, Offer, PriceQuote, ProductCandidate, ProductRef, QuoteBasis};

pub use biggo::{Biggo, parse_biggo_search};
pub use filter::TitleFilter;
pub use pchome::{Pchome, parse_pchome_search};

/// All providers of this crate, ready to use: BigGo first (it aggregates many shops), then PChome.
pub fn providers(http: &Http) -> Vec<Arc<dyn PriceProvider>> {
    // Both hosts get the default page policy (one request at a time, 1.5 s apart); the notes
    // recommend nothing faster or slower.
    vec![Arc::new(Biggo::new(http.clone())), Arc::new(Pchome::new(http.clone()))]
}

/// Cache lifetime of a search used to find a product (ARCHITECTURE 3.1: search 30 d).
const SEARCH_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
/// Cache lifetime of the same search used for current prices (current offers 6 h).
const OFFERS_TTL: Duration = Duration::from_secs(6 * 3600);
/// How many offers a quote carries.
const KEEP_OFFERS: usize = 5;

/// One shop listing of a search result, before relevance filtering.
#[derive(Clone, Debug, PartialEq)]
pub struct Listing {
    /// The platform's id of the listing (BigGo `item_id`, PChome product id).
    pub key: String,
    pub title: String,
    pub price: Money,
    /// The listing's page at the shop.
    pub url: Option<String>,
    pub image_url: Option<String>,
    /// Shop name shown to the user.
    pub merchant: String,
}

/// A product of this crate: a search text plus the component kind it was searched for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchProduct {
    /// `None` for products pinned by address (the kind is unknown then).
    pub kind: Option<ComponentKind>,
    /// Search text with whitespace collapsed.
    pub query: String,
}

impl SearchProduct {
    /// A product for `query` searched as `kind`. `None` when the text is empty.
    pub fn new(query: &str, kind: Option<ComponentKind>) -> Option<Self> {
        let query = query.split_whitespace().collect::<Vec<_>>().join(" ");
        (!query.is_empty()).then_some(SearchProduct { kind, query })
    }

    /// Reads a [`ProductRef::id`] written by [`SearchProduct::id`].
    pub fn from_id(id: &str) -> Option<Self> {
        let (kind, query) = id.split_once(':')?;
        let kind = ComponentKind::from_key(kind)?;
        SearchProduct::new(query, (kind != ComponentKind::Other).then_some(kind))
    }

    /// `"<kind key>:<query>"`; an unknown kind is written as `other`.
    pub fn id(&self) -> String {
        format!("{}:{}", self.kind.unwrap_or(ComponentKind::Other).key(), self.query)
    }

    fn filter(&self) -> TitleFilter {
        TitleFilter::new(&self.query, self.kind)
    }
}

/// Percent-encodes everything but the RFC 3986 unreserved characters (UTF-8 based, space as `%20`).
pub fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Decodes `%XX` escapes (and `+` as space when `plus_is_space`). `None` when the result is
/// not UTF-8 or an escape is malformed.
fn percent_decode(text: &str, plus_is_space: bool) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'%' => {
                // Exactly two hex digits (`from_str_radix` alone would also take `%+1`).
                let hex = text.get(i + 1..i + 3).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' if plus_is_space => {
                out.push(b' ');
                i += 1;
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// Splits an address into lower-case host, path and query string (scheme optional, fragment
/// dropped). `None` for anything that is not http(s).
fn split_url(url: &str) -> Option<(String, &str, &str)> {
    let url = url.trim();
    let rest = match url.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http") => rest,
        Some(_) => return None,
        None => url,
    };
    let rest = rest.split('#').next().unwrap_or_default();
    let (authority, path_query) = match rest.find(['/', '?']) {
        Some(i) => (rest.get(..i)?, rest.get(i..)?),
        None => (rest, ""),
    };
    let host = authority.rsplit('@').next()?.split(':').next()?.to_ascii_lowercase();
    let (path, query) = path_query.split_once('?').unwrap_or((path_query, ""));
    Some((host, path, query))
}

/// Value of the parameter `name` in a query string, decoded.
fn query_param(query: &str, name: &str) -> Option<String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(k, _)| *k == name)
        .and_then(|(_, v)| percent_decode(v, true))
}

/// Today's date on this computer.
fn today() -> Date {
    jiff::ZonedDateTime::now().date()
}

/// `Unsupported` unless `country` is Taiwan.
fn ensure_taiwan(country: Country) -> Result<(), ProviderError> {
    if country == Country::from_code(*b"TW") {
        Ok(())
    } else {
        Err(ProviderError::Unsupported("this platform only serves Taiwan"))
    }
}

/// Fetches a search answer through the shared client.
async fn fetch(http: &Http, url: String, ttl: Duration) -> Result<Response, ProviderError> {
    Ok(http.send(Request::get(url).cache_for(ttl)).await?.ok()?)
}

/// The accepted listings, the offer statistics over them, and the listing that carries the
/// lowest price (for title and picture).
struct Summary {
    stats: wmpcw_core::stats::OfferStats,
    representative: Listing,
    image_url: Option<String>,
}

/// Filters `listings` for `product` and summarises them. `None` when nothing is accepted.
fn summarise(listings: &[Listing], product: &SearchProduct) -> Option<Summary> {
    let filter = product.filter();
    let mut accepted: Vec<&Listing> = listings.iter().filter(|l| filter.accepts(&l.title)).collect();
    log::debug!("{} of {} listings accepted for {:?}", accepted.len(), listings.len(), product.query);
    accepted.sort_by_key(|l| l.price.cents);
    let offers: Vec<Offer> = accepted
        .iter()
        .map(|l| Offer { merchant: l.merchant.clone(), price: l.price, url: l.url.clone(), in_stock: None })
        .collect();
    let stats = summarize_offers(&offers, KEEP_OFFERS)?;
    let representative = accepted.iter().find(|l| l.price == stats.lowest).copied()?.clone();
    // Picture: the cheapest listing's, else that of the next dearer accepted listing that has
    // one (`accepted` is sorted by price; implausibly cheap listings are skipped).
    let image_url = representative
        .image_url
        .clone()
        .or_else(|| accepted.iter().filter(|l| l.price.cents >= stats.lowest.cents).find_map(|l| l.image_url.clone()));
    Some(Summary { stats, representative, image_url })
}

/// The single search candidate for `product` (empty when no listing is accepted).
fn candidates(listings: &[Listing], product: &SearchProduct, product_ref: ProductRef) -> Vec<ProductCandidate> {
    match summarise(listings, product) {
        Some(s) => vec![ProductCandidate {
            product: product_ref,
            title: s.representative.title,
            image_url: s.image_url,
            price_hint: Some(s.stats.lowest),
            mpn: None,
            gtin: None,
            score: 0,
        }],
        None => Vec::new(),
    }
}

/// The live quote for `product`; `NotFound` when no listing is accepted.
fn quote(listings: &[Listing], product: &SearchProduct, product_ref: ProductRef) -> Result<PriceQuote, ProviderError> {
    let s = summarise(listings, product).ok_or(ProviderError::NotFound)?;
    Ok(PriceQuote {
        product: product_ref,
        title: Some(s.representative.title),
        image_url: s.image_url,
        date: today(),
        lowest: s.stats.lowest,
        average: Some(s.stats.average),
        offer_count: Some(s.stats.count),
        offers: s.stats.cheapest,
        basis: QuoteBasis::LiveOffers,
        conversion: None,
        platforms: Vec::new(),
    })
}

/// Reads the product behind a [`ProductRef`] of `provider`.
fn product_of(provider: &str, product: &ProductRef) -> Result<SearchProduct, ProviderError> {
    if product.provider != provider {
        return Err(ProviderError::parse(format!("product of {} given to {provider}", product.provider)));
    }
    SearchProduct::from_id(&product.id).ok_or_else(|| ProviderError::parse(format!("bad product id {:?}", product.id)))
}

/// Price in hundredths from a JSON number or string; `None` unless positive.
fn json_price_cents(value: &serde_json::Value) -> Option<i64> {
    let cents = match value {
        serde_json::Value::Number(n) => match n.as_i64() {
            Some(whole) => whole.checked_mul(100)?,
            None => wmpcw_core::extract::parse_price(&n.to_string())?,
        },
        serde_json::Value::String(s) => wmpcw_core::extract::parse_price(s)?,
        _ => return None,
    };
    (cents > 0).then_some(cents)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmpcw_model::Currency;

    #[test]
    fn product_ids_round_trip() {
        let p = SearchProduct::new("  Ryzen 5   5600X ", Some(ComponentKind::Cpu)).unwrap();
        assert_eq!(p.id(), "cpu:Ryzen 5 5600X");
        assert_eq!(SearchProduct::from_id(&p.id()), Some(p));
        let pinned = SearchProduct::new("a:b", None).unwrap();
        assert_eq!(pinned.id(), "other:a:b");
        assert_eq!(SearchProduct::from_id("other:a:b"), Some(pinned));
        assert_eq!(SearchProduct::from_id("nokind"), None);
        assert_eq!(SearchProduct::from_id("cpu:   "), None);
    }

    #[test]
    fn percent_coding() {
        assert_eq!(percent_encode("Ryzen 5 5600X"), "Ryzen%205%205600X");
        assert_eq!(percent_encode("三星/1TB"), "%E4%B8%89%E6%98%9F%2F1TB");
        assert_eq!(percent_decode("%E4%B8%89%E6%98%9F+1TB", true).as_deref(), Some("三星 1TB"));
        assert_eq!(percent_decode("a+b", false).as_deref(), Some("a+b"));
        assert_eq!(percent_decode("%E4%B8", false), None);
        assert_eq!(percent_decode("%G1", false), None);
        assert_eq!(percent_decode("%+1", false), None);
        assert_eq!(percent_decode("%", false), None);
        // An escape cut inside a multi-byte character must not panic.
        assert_eq!(percent_decode("%三星", false), None);
    }

    #[test]
    fn url_splitting() {
        let (host, path, query) = split_url("https://BigGo.com.tw/s/Ryzen%205?x=1#top").unwrap();
        assert_eq!((host.as_str(), path, query), ("biggo.com.tw", "/s/Ryzen%205", "x=1"));
        assert_eq!(split_url("ftp://biggo.com.tw/s/x"), None);
        assert_eq!(query_param("a=1&q=Ryzen+5%205600X", "q").as_deref(), Some("Ryzen 5 5600X"));
    }

    #[test]
    fn json_prices() {
        assert_eq!(json_price_cents(&serde_json::json!(4980)), Some(498_000));
        assert_eq!(json_price_cents(&serde_json::json!("4,980")), Some(498_000));
        assert_eq!(json_price_cents(&serde_json::json!(0)), None);
        assert_eq!(json_price_cents(&serde_json::json!(null)), None);
    }

    #[test]
    fn summary_uses_only_accepted_listings() {
        let l = |key: &str, title: &str, twd: i64| Listing {
            key: key.into(),
            title: title.into(),
            price: Money::new(twd * 100, Currency::TWD),
            url: None,
            image_url: Some(format!("https://img/{key}")),
            merchant: "shop".into(),
        };
        let listings = [
            l("a", "AMD Ryzen 5 5600X MPK", 4290),
            l("b", "AMD Ryzen 5 5600X + B550 主機板 組合", 7488),
            l("c", "AMD Ryzen 5 5600X", 4990),
            l("d", "AMD Ryzen 5 5600XT", 3500),
        ];
        let product = SearchProduct::new("Ryzen 5 5600X", Some(ComponentKind::Cpu)).unwrap();
        let s = summarise(&listings, &product).unwrap();
        assert_eq!(s.stats.count, 2);
        assert_eq!(s.stats.lowest, Money::new(429_000, Currency::TWD));
        assert_eq!(s.stats.average, Money::new(464_000, Currency::TWD));
        assert_eq!(s.representative.key, "a");
        assert_eq!(s.image_url.as_deref(), Some("https://img/a"));
        let none = SearchProduct::new("Ryzen 9 9950X", Some(ComponentKind::Cpu)).unwrap();
        assert!(summarise(&listings, &none).is_none());
    }

    #[test]
    fn provider_list() {
        let http = Http::new(wmpcw_core::HttpConfig::default()).unwrap();
        let list = providers(&http);
        let ids: Vec<&str> = list.iter().map(|p| p.info().id).collect();
        assert_eq!(ids, ["biggo", "pchome"]);
        for p in &list {
            assert_eq!(p.currency(Country::from_code(*b"TW")), Some(Currency::TWD));
            assert_eq!(p.currency(Country::DE), None);
            assert_eq!(p.info().history, wmpcw_model::HistoryDepth::None);
            assert!(p.info().searchable);
        }
    }

    /// Calls that must be answered without any request (the client has no cache and would
    /// otherwise go to the network).
    #[tokio::test]
    async fn answers_without_network() {
        let http = Http::new(wmpcw_core::HttpConfig::default()).unwrap();
        let tw = Country::from_code(*b"TW");
        for p in providers(&http) {
            let query = wmpcw_model::SearchQuery::new("Ryzen 5 5600X", wmpcw_model::QueryKind::Model);
            let other_country = p.search(Country::DE, &query, ComponentKind::Cpu).await;
            assert!(matches!(other_country, Err(ProviderError::Unsupported(_))));
            let blank = wmpcw_model::SearchQuery::new("  ", wmpcw_model::QueryKind::Model);
            assert_eq!(p.search(tw, &blank, ComponentKind::Cpu).await.unwrap(), Vec::new());
            let product =
                ProductRef { provider: p.info().id.to_string(), id: "cpu:Ryzen 5 5600X".into(), url: String::new() };
            let past: Date = "2021-06-18".parse().unwrap();
            assert!(matches!(p.price_on(tw, &product, past).await, Ok(wmpcw_model::DatedPrice::NoData { .. })));
            let foreign = ProductRef { provider: "geizhals".into(), ..product };
            assert!(matches!(p.current(tw, &foreign).await, Err(ProviderError::Parse(_))));
            assert_eq!(http.stats().network_requests, 0);
        }
    }
}
