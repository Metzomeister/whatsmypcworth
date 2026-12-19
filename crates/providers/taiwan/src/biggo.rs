//! BigGo (biggo.com.tw): server-rendered search page `/s/{query}`.
//!
//! The page embeds the full result list in its Next.js flight data
//! (`<script>self.__next_f.push([1,"..."])</script>`, a JSON string literal per chunk). The
//! chunks are decoded and joined; the `"list":[...]` array in there holds one object per shop
//! listing (`item_id`, `title`, `price`, `currency`, `purl`, `image`, `store.name` ...). Ads are
//! repeated at the head and tail of the list with the same `item_id`, so listings are
//! de-duplicated by `item_id`. Listings flagged `is_offline` are left out: for a drive that is
//! no longer sold (Samsung 970 EVO Plus, live check 2026-12-19) every listing carried it, and
//! the titles were years old, so it marks listings that are no longer on offer (the page also
//! reports an `offline_count` next to the list). A search without hits has an empty `"list":[]`.
//! The JSON-LD `AggregateOffer` of the page is not used: its
//! `highPrice` and `offerCount` include bundles (research/east-asia, verification).

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use wmpcw_core::extract::{balanced_json, decode_entities};
use wmpcw_core::{Http, Market, PriceProvider, ProviderError, ProviderInfo};
use wmpcw_model::{
    ComponentKind, Country, Currency, Date, DatedPrice, HistoryDepth, Money, PriceQuote, ProductCandidate, ProductRef,
    SearchQuery,
};

use crate::{
    Listing, OFFERS_TTL, SEARCH_TTL, SearchProduct, candidates, ensure_taiwan, fetch, json_price_cents, percent_decode,
    percent_encode, product_of, query_param, quote, split_url, today,
};

static MARKETS: [Market; 1] = [Market::new(*b"TW", *b"TWD")];

static INFO: ProviderInfo = ProviderInfo {
    id: "biggo",
    name: "BigGo",
    homepage: "https://biggo.com.tw/",
    markets: &MARKETS,
    history: HistoryDepth::None,
    searchable: true,
};

/// Start of a flight-data chunk that carries a string.
const FLIGHT_PUSH: &str = "self.__next_f.push([1,";

/// The BigGo provider.
pub struct Biggo {
    http: Http,
}

impl Biggo {
    pub fn new(http: Http) -> Self {
        Biggo { http }
    }

    /// The search page of `query` (path form; `/s/?q=` only redirects there).
    pub fn search_url(query: &str) -> String {
        format!("https://biggo.com.tw/s/{}", percent_encode(query))
    }

    fn product_ref(product: &SearchProduct) -> ProductRef {
        ProductRef { provider: INFO.id.to_string(), id: product.id(), url: Self::search_url(&product.query) }
    }

    async fn listings(&self, product: &SearchProduct, ttl: std::time::Duration) -> Result<Vec<Listing>, ProviderError> {
        // NOTE(terms): BigGo's terms of service were not reviewed (research/east-asia lists them
        // as untested). robots.txt allows `/s/`; the `/r/` affiliate redirects it disallows are
        // never requested - offers link to the shop's own page (`purl`).
        let response = fetch(&self.http, Self::search_url(&product.query), ttl).await?;
        parse_biggo_search(&response.text_as("utf-8"))
    }
}

/// Listings of a BigGo search page, de-duplicated by `item_id`, in the page's order.
///
/// Listings without title or positive price, in another currency than TWD, offline / not
/// found / expired / adult, or offering several variants at different prices are left out.
/// `Parse` when the page has no flight data or no listing array; an empty array is `Ok`.
pub fn parse_biggo_search(html: &str) -> Result<Vec<Listing>, ProviderError> {
    let flight = flight_text(html);
    if flight.is_empty() {
        return Err(ProviderError::parse("BigGo search page without Next.js flight data"));
    }
    let mut empty_list_seen = false;
    let mut from = 0;
    while let Some(pos) = flight.get(from..).and_then(|rest| rest.find("\"list\":[")) {
        let at = from + pos + "\"list\":".len();
        from = at;
        let Some(raw) = balanced_json(&flight, at) else { continue };
        let Ok(items) = serde_json::from_str::<Vec<Value>>(raw) else { continue };
        if items.is_empty() {
            empty_list_seen = true;
            continue;
        }
        if !items.iter().any(|v| v.get("item_id").is_some()) {
            continue;
        }
        let mut out: Vec<Listing> = Vec::new();
        for value in items {
            let Ok(item) = serde_json::from_value::<Item>(value) else { continue };
            if let Some(listing) = item.into_listing()
                && !out.iter().any(|l| l.key == listing.key)
            {
                out.push(listing);
            }
        }
        return Ok(out);
    }
    if empty_list_seen {
        Ok(Vec::new())
    } else {
        Err(ProviderError::parse("BigGo search page without a listing array"))
    }
}

/// The decoded string chunks of the page's flight data, joined in page order.
fn flight_text(html: &str) -> String {
    let mut out = String::new();
    let mut from = 0;
    while let Some(pos) = html.get(from..).and_then(|rest| rest.find(FLIGHT_PUSH)) {
        let start = from + pos + FLIGHT_PUSH.len();
        from = start;
        let Some(literal) = string_literal(html, start) else { continue };
        from = start + literal.len();
        match serde_json::from_str::<String>(literal) {
            Ok(text) => out.push_str(&text),
            Err(e) => log::debug!("skipping undecodable BigGo flight chunk: {e}"),
        }
    }
    out
}

/// The JSON string literal (with its quotes) that starts at byte `start`.
fn string_literal(text: &str, start: usize) -> Option<&str> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut escaped = false;
    for (offset, &b) in bytes.get(start + 1..)?.iter().enumerate() {
        match b {
            _ if escaped => escaped = false,
            b'\\' => escaped = true,
            b'"' => return text.get(start..start + offset + 2),
            _ => {}
        }
    }
    None
}

/// One element of the `list` array (only the fields used).
#[derive(Deserialize)]
struct Item {
    item_id: Option<String>,
    title: Option<String>,
    #[serde(default)]
    price: Value,
    currency: Option<String>,
    purl: Option<String>,
    image: Option<String>,
    origin_image: Option<String>,
    #[serde(default)]
    is_offline: Option<bool>,
    #[serde(default)]
    is_notfound: Option<bool>,
    #[serde(default)]
    is_expired: Option<bool>,
    #[serde(default)]
    is_adult: Option<bool>,
    #[serde(default)]
    is_multiple_product: Option<bool>,
    #[serde(default)]
    price_range_min: Value,
    #[serde(default)]
    price_range_max: Value,
    store: Option<Named>,
    shop: Option<Named>,
}

#[derive(Deserialize)]
struct Named {
    name: Option<String>,
}

impl Item {
    fn into_listing(self) -> Option<Listing> {
        let flagged = [self.is_offline, self.is_notfound, self.is_expired, self.is_adult, self.is_multiple_product]
            .contains(&Some(true));
        if flagged {
            return None;
        }
        if self.currency.as_deref().is_some_and(|c| c != "TWD") {
            return None;
        }
        // A listing with several variants at different prices: its `price` is not the product's.
        if let (Some(min), Some(max)) =
            (json_price_cents(&self.price_range_min), json_price_cents(&self.price_range_max))
            && min != max
        {
            return None;
        }
        let key = self.item_id.filter(|s| !s.is_empty())?;
        let title = decode_entities(self.title?.trim());
        if title.is_empty() {
            return None;
        }
        let price = Money::new(json_price_cents(&self.price)?, Currency::TWD);
        let store = self.store.and_then(|s| s.name).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let shop = self.shop.and_then(|s| s.name).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let merchant = match (store, shop) {
            (Some(store), Some(shop)) if shop != store => format!("{store} ({shop})"),
            (Some(store), _) => store,
            (None, Some(shop)) => shop,
            (None, None) => "BigGo".to_string(),
        };
        let https = |u: String| (u.starts_with("https://") || u.starts_with("http://")).then_some(u);
        Some(Listing {
            key,
            title,
            price,
            url: self.purl.and_then(https),
            image_url: self.origin_image.and_then(https).or_else(|| self.image.and_then(https)),
            merchant,
        })
    }
}

#[async_trait]
impl PriceProvider for Biggo {
    fn info(&self) -> &ProviderInfo {
        &INFO
    }

    async fn search(
        &self,
        country: Country,
        query: &SearchQuery,
        kind: ComponentKind,
    ) -> Result<Vec<ProductCandidate>, ProviderError> {
        ensure_taiwan(country)?;
        let Some(product) = SearchProduct::new(&query.text, Some(kind)) else { return Ok(Vec::new()) };
        let listings = self.listings(&product, SEARCH_TTL).await?;
        Ok(candidates(&listings, &product, Self::product_ref(&product)))
    }

    async fn current(&self, country: Country, product: &ProductRef) -> Result<PriceQuote, ProviderError> {
        ensure_taiwan(country)?;
        let search = product_of(INFO.id, product)?;
        let listings = self.listings(&search, OFFERS_TTL).await?;
        quote(&listings, &search, Self::product_ref(&search))
    }

    async fn price_on(&self, country: Country, product: &ProductRef, date: Date) -> Result<DatedPrice, ProviderError> {
        ensure_taiwan(country)?;
        if date >= today() {
            return Ok(DatedPrice::Price(self.current(country, product).await?));
        }
        Ok(DatedPrice::NoData {
            reason: "BigGo shows current listings only; its price history needs a login".to_string(),
        })
    }

    /// `https://biggo.com.tw/s/{query}` (also `/s/?q={query}`).
    fn parse_url(&self, url: &str) -> Option<(Country, ProductRef)> {
        let (host, path, query) = split_url(url)?;
        if host != "biggo.com.tw" && host != "www.biggo.com.tw" {
            return None;
        }
        let path = path.trim_end_matches('/');
        let text = match path.strip_prefix("/s/") {
            Some(encoded) if !encoded.is_empty() && !encoded.contains('/') => percent_decode(encoded, false)?,
            _ if path == "/s" => query_param(query, "q")?,
            _ => return None,
        };
        let product = SearchProduct::new(&text, None)?;
        Some((Country::from_code(*b"TW"), Self::product_ref(&product)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = include_str!("../tests/fixtures/biggo_search_5600x.html");

    #[test]
    fn parses_the_listing_and_dedupes_ads() {
        let listings = parse_biggo_search(PAGE).unwrap();
        // 30 entries: 5 are ad repeats of the same item_id, 7 are `is_offline` (among them the
        // bundles at 15990, 21990 and 22990), 3 offer several variants.
        assert_eq!(listings.len(), 15);
        assert!(listings.iter().all(|l| ![1_599_000, 2_199_000, 2_299_000].contains(&l.price.cents)));
        let first = &listings[0];
        assert_eq!(first.key, "tw_mall_iopenmall:P0201818162418");
        assert_eq!(first.title, "~協明~ AMD 超微 Ryzen 5 5600X MPK 6核/12緒 處理器《3.7GHz/35M/65W/AM4》");
        assert_eq!(first.price, Money::new(479_000, Currency::TWD));
        assert_eq!(first.merchant, "iOPEN Mall (協明網路商店)");
        assert_eq!(
            first.url.as_deref(),
            Some("https://mall.iopenmall.tw/002018/index.php?action=product_detail&prod_no=P0201818162418")
        );
        assert!(first.image_url.as_deref().unwrap().starts_with("https://mall.iopenmall.tw/website/uploads_product/"));
        let pchome = listings.iter().find(|l| l.key == "tw_ec_pchome24h:DRAI79-A900K8CEB").unwrap();
        assert_eq!(pchome.price, Money::new(429_000, Currency::TWD));
        assert_eq!(pchome.merchant, "PChome 24h購物");
        assert!(listings.iter().all(|l| l.url.as_deref().is_none_or(|u| !u.contains("/r/?"))));
    }

    #[test]
    fn summary_of_the_5600x_page() {
        let listings = parse_biggo_search(PAGE).unwrap();
        let product = SearchProduct::new("Ryzen 5 5600X", Some(ComponentKind::Cpu)).unwrap();
        let q = quote(&listings, &product, Biggo::product_ref(&product)).unwrap();
        // The two online bundles (7488) and the X370 board "支援Ryzen 5 5600X" (3146) are out.
        assert_eq!(q.lowest, Money::new(399_000, Currency::TWD));
        assert_eq!(q.offer_count, Some(12));
        // Mean of 3990, 4290, 4290, 4290, 4390.
        assert_eq!(q.average, Some(Money::new(425_000, Currency::TWD)));
        assert_eq!(q.offers.len(), 5);
        assert!(q.offers.windows(2).all(|w| w[0].price.cents <= w[1].price.cents));
        assert_eq!(q.basis, wmpcw_model::QuoteBasis::LiveOffers);
        assert_eq!(q.product.id, "cpu:Ryzen 5 5600X");
        assert_eq!(q.product.url, "https://biggo.com.tw/s/Ryzen%205%205600X");
        assert!(q.title.unwrap().contains("5600X"));
        assert!(q.image_url.is_some());

        let c = candidates(&listings, &product, Biggo::product_ref(&product));
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].price_hint, Some(Money::new(399_000, Currency::TWD)));
        assert_eq!(c[0].score, 0);

        let other = SearchProduct::new("Ryzen 5 5600XT", Some(ComponentKind::Cpu)).unwrap();
        assert!(matches!(quote(&listings, &other, Biggo::product_ref(&other)), Err(ProviderError::NotFound)));
    }

    #[test]
    fn summary_of_the_12400f_page() {
        // research/east-asia/verify/b_12400f.html: 30 entries, 25 unique, 2 multi-variant;
        // 12 CPU + board bundles ("+", 組合包, C+M超值組) are not the CPU.
        let page = include_str!("../tests/fixtures/biggo_search_12400f.html");
        let listings = parse_biggo_search(page).unwrap();
        assert_eq!(listings.len(), 23);
        let product = SearchProduct::new("Intel Core i5-12400F", Some(ComponentKind::Cpu)).unwrap();
        let q = quote(&listings, &product, Biggo::product_ref(&product)).unwrap();
        assert_eq!(q.offer_count, Some(11));
        assert_eq!(q.lowest, Money::new(499_000, Currency::TWD));
        // Mean of 4990, 4990, 5100, 5150, 5199.
        assert_eq!(q.average, Some(Money::new(508_580, Currency::TWD)));
        assert!(q.offers.iter().all(|o| o.price.cents < 600_000));
        let title = q.title.unwrap();
        assert!(title.contains("i5-12400F") && !title.contains('+'), "{title}");
    }

    #[test]
    fn offline_listings_are_ignored() {
        // Live answer for "Samsung 970 EVO Plus 1TB": the drive is no longer sold, every
        // listing is `is_offline` (several also `is_multiple_product`).
        let page = include_str!("../tests/fixtures/biggo_search_970evoplus_live.html");
        assert_eq!(parse_biggo_search(page).unwrap(), Vec::new());
    }

    #[test]
    fn pages_without_listing_data() {
        assert!(matches!(parse_biggo_search("<html><body>nothing</body></html>"), Err(ProviderError::Parse(_))));
        let empty = r#"<script>self.__next_f.push([1,"{\"total\":0,\"list\":[]}"])</script>"#;
        assert_eq!(parse_biggo_search(empty).unwrap(), Vec::new());
        let no_list = r#"<script>self.__next_f.push([1,"{\"total\":0}"])</script>"#;
        assert!(matches!(parse_biggo_search(no_list), Err(ProviderError::Parse(_))));
        // A real search without hits (live, 2026-12-19) carries an empty `list`: no hits, not an error.
        let no_hits = include_str!("../tests/fixtures/biggo_search_no_hits_live.html");
        assert_eq!(parse_biggo_search(no_hits).unwrap(), Vec::new());
    }

    #[test]
    fn flight_chunks_are_joined_before_searching() {
        // The array may straddle two chunks.
        let html = concat!(
            r#"<script>self.__next_f.push([1,"{\"list\":[{\"item_id\":\"x:1\",\"title\":\"A"])</script>"#,
            r#"<script>self.__next_f.push([1," B\",\"price\":100,\"currency\":\"TWD\"}]}"])</script>"#,
        );
        let listings = parse_biggo_search(html).unwrap();
        assert_eq!(listings.len(), 1);
        assert_eq!(listings[0].title, "A B");
        assert_eq!(listings[0].merchant, "BigGo");
    }

    #[test]
    fn parse_url_forms() {
        let biggo = Biggo::new(Http::new(wmpcw_core::HttpConfig::default()).unwrap());
        let (country, product) = biggo.parse_url("https://biggo.com.tw/s/Ryzen%205%205600X/").unwrap();
        assert_eq!(country, Country::from_code(*b"TW"));
        assert_eq!(product.id, "other:Ryzen 5 5600X");
        assert_eq!(product.url, "https://biggo.com.tw/s/Ryzen%205%205600X");
        let (_, product) = biggo.parse_url("biggo.com.tw/s/?q=970+EVO+Plus").unwrap();
        assert_eq!(product.id, "other:970 EVO Plus");
        assert!(biggo.parse_url("https://biggo.com.tw/r/?i=x").is_none());
        assert!(biggo.parse_url("https://biggo.com/s/x").is_none());
        assert!(biggo.parse_url("https://biggo.com.tw/s/").is_none());
    }
}
