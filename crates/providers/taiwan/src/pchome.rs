//! PChome 24h: the JSON search of `ecshweb.pchome.com.tw` (`/search/v4.3/all/results`).
//!
//! Answer: `{"TotalRows":25,"TotalPage":2,"Prods":[{"Id":"DRAI79-A900KNRN0","Name":"...",
//! "Price":4980,"OriginPrice":4980,"PicS":"/items/...jpg","PicB":"/items/...jpg"}, ...]}`,
//! UTF-8; no hits is `TotalRows:0, Prods:[]`. Only the first page (20 rows) is read (rule R5).
//! `Price` is the selling price, `OriginPrice` the list price. Pictures live on
//! `https://cs-a.ecimg.tw` + `PicB`/`PicS`.
//!
//! The results are fuzzy (a search for `5600X` also lists the 7700, `970 EVO Plus 1TB` lists
//! helmets), so the title filter does all the work here.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use wmpcw_core::extract::decode_entities;
use wmpcw_core::{Http, Market, PriceProvider, ProviderError, ProviderInfo};
use wmpcw_model::{
    ComponentKind, Country, Currency, Date, DatedPrice, HistoryDepth, Money, PriceQuote, ProductCandidate, ProductRef,
    SearchQuery,
};

use crate::{
    Listing, OFFERS_TTL, SEARCH_TTL, SearchProduct, candidates, ensure_taiwan, fetch, json_price_cents, percent_encode,
    product_of, query_param, quote, split_url, today,
};

static MARKETS: [Market; 1] = [Market::new(*b"TW", *b"TWD")];

static INFO: ProviderInfo = ProviderInfo {
    id: "pchome",
    name: "PChome 24h",
    homepage: "https://24h.pchome.com.tw/",
    markets: &MARKETS,
    history: HistoryDepth::None,
    searchable: true,
};

/// Host of the product pictures.
const IMAGE_HOST: &str = "https://cs-a.ecimg.tw";

/// Merchant name of every offer (PChome is a single shop).
const MERCHANT: &str = "PChome 24h購物";

/// The PChome 24h provider.
pub struct Pchome {
    http: Http,
}

impl Pchome {
    pub fn new(http: Http) -> Self {
        Pchome { http }
    }

    /// The JSON search request of `query` (first page, sorted by sales as in the notes).
    pub fn search_api_url(query: &str) -> String {
        format!("https://ecshweb.pchome.com.tw/search/v4.3/all/results?q={}&page=1&sort=sale/dc", percent_encode(query))
    }

    /// The search page of `query` a person opens in a browser.
    pub fn search_page_url(query: &str) -> String {
        format!("https://24h.pchome.com.tw/search/?q={}", percent_encode(query))
    }

    fn product_ref(product: &SearchProduct) -> ProductRef {
        ProductRef { provider: INFO.id.to_string(), id: product.id(), url: Self::search_page_url(&product.query) }
    }

    async fn listings(&self, product: &SearchProduct, ttl: std::time::Duration) -> Result<Vec<Listing>, ProviderError> {
        // NOTE(terms): only the ecshweb v4.3 search is used, which robots.txt allows. The
        // `ecapi.pchome.com.tw` product API is closed to robots (`Disallow: /`) and is never called.
        let response = fetch(&self.http, Self::search_api_url(&product.query), ttl).await?;
        parse_pchome_search(&response.body)
    }
}

/// Answer of the search endpoint (only the fields used).
#[derive(Deserialize)]
struct SearchAnswer {
    #[serde(rename = "TotalRows", default)]
    total_rows: Value,
    #[serde(rename = "Prods", default)]
    prods: Option<Vec<Value>>,
}

#[derive(Deserialize)]
struct Prod {
    #[serde(rename = "Id")]
    id: Option<String>,
    #[serde(rename = "Name")]
    name: Option<String>,
    #[serde(rename = "Price", default)]
    price: Value,
    #[serde(rename = "PicB")]
    pic_big: Option<String>,
    #[serde(rename = "PicS")]
    pic_small: Option<String>,
}

/// Listings of a PChome search answer (raw JSON bytes), de-duplicated by product id, in the
/// answer's order. Rows without id, name or positive price are left out.
///
/// `Parse` when the body is not the expected JSON object; an answer without hits is `Ok(empty)`.
pub fn parse_pchome_search(body: &[u8]) -> Result<Vec<Listing>, ProviderError> {
    let body = body.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(body);
    let answer: SearchAnswer =
        serde_json::from_slice(body).map_err(|e| ProviderError::parse(format!("PChome search answer: {e}")))?;
    let prods = match answer.prods {
        Some(prods) => prods,
        // `Prods` missing or null: fine only when the answer says there are no rows.
        None if answer.total_rows.as_u64() == Some(0) => Vec::new(),
        None => return Err(ProviderError::parse("PChome search answer without Prods")),
    };
    let mut out: Vec<Listing> = Vec::new();
    for value in prods {
        let Ok(prod) = serde_json::from_value::<Prod>(value) else { continue };
        let Some(id) = prod.id.filter(|s| !s.is_empty()) else { continue };
        let Some(title) = prod.name.map(|n| decode_entities(n.trim())).filter(|n| !n.is_empty()) else { continue };
        let Some(cents) = json_price_cents(&prod.price) else { continue };
        if out.iter().any(|l| l.key == id) {
            continue;
        }
        let image_url = [prod.pic_big, prod.pic_small]
            .into_iter()
            .flatten()
            .find(|p| p.starts_with('/'))
            .map(|p| format!("{IMAGE_HOST}{p}"));
        out.push(Listing {
            url: Some(format!("https://24h.pchome.com.tw/prod/{id}")),
            key: id,
            title,
            price: Money::new(cents, Currency::TWD),
            image_url,
            merchant: MERCHANT.to_string(),
        });
    }
    Ok(out)
}

#[async_trait]
impl PriceProvider for Pchome {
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
        Ok(DatedPrice::NoData { reason: "PChome 24h shows current prices only".to_string() })
    }

    /// The search page `https://24h.pchome.com.tw/search/?q={query}`. Single product pages
    /// (`/prod/{id}`) are not accepted: their data is only served by the robots-closed product API.
    fn parse_url(&self, url: &str) -> Option<(Country, ProductRef)> {
        let (host, path, query) = split_url(url)?;
        if host != "24h.pchome.com.tw" || path.trim_end_matches('/') != "/search" {
            return None;
        }
        let product = SearchProduct::new(&query_param(query, "q")?, None)?;
        Some((Country::from_code(*b"TW"), Self::product_ref(&product)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CPU: &[u8] = include_bytes!("../tests/fixtures/pchome_search_5600x.json");
    const SSD: &[u8] = include_bytes!("../tests/fixtures/pchome_search_ssd.json");
    const GPU: &[u8] = include_bytes!("../tests/fixtures/pchome_search_3070.json");
    const BOARD: &[u8] = include_bytes!("../tests/fixtures/pchome_search_mb.json");

    #[test]
    fn parses_rows() {
        let listings = parse_pchome_search(CPU).unwrap();
        assert_eq!(listings.len(), 20);
        let first = &listings[0];
        assert_eq!(first.key, "DRAI79-A900KNRN0");
        assert_eq!(first.title, "AMD 超微 Ryzen 5 5600X MPK【6核/12緒】AM4中央處理器 代理商貨");
        assert_eq!(first.price, Money::new(498_000, Currency::TWD));
        assert_eq!(first.url.as_deref(), Some("https://24h.pchome.com.tw/prod/DRAI79-A900KNRN0"));
        assert_eq!(
            first.image_url.as_deref(),
            Some("https://cs-a.ecimg.tw/items/DRAI79A900KNRN0/000001_1793789243.jpg")
        );
        // Selling price, not list price.
        let discounted = listings.iter().find(|l| l.key == "DRAI7H-1900JWQZZ").unwrap();
        assert_eq!(discounted.price, Money::new(1_500_000, Currency::TWD));
    }

    #[test]
    fn quote_for_the_5600x() {
        let listings = parse_pchome_search(CPU).unwrap();
        let product = SearchProduct::new("AMD Ryzen 5 5600X", Some(ComponentKind::Cpu)).unwrap();
        let q = quote(&listings, &product, Pchome::product_ref(&product)).unwrap();
        assert_eq!(q.offer_count, Some(2));
        assert_eq!(q.lowest, Money::new(429_000, Currency::TWD));
        assert_eq!(q.average, Some(Money::new(463_500, Currency::TWD)));
        assert_eq!(q.product.url, "https://24h.pchome.com.tw/search/?q=AMD%20Ryzen%205%205600X");
        assert_eq!(q.title.as_deref(), Some("AMD 超微 Ryzen 5 5600X MPK 6核/12緒 處理器《3.7GHz/35M/65W/AM4》"));
        assert_eq!(q.offers[0].merchant, MERCHANT);
    }

    #[test]
    fn noisy_results_do_not_match() {
        // `970 EVO Plus 1TB` finds helmets, TVs and the 990 EVO Plus - none of them is the drive.
        let ssd = parse_pchome_search(SSD).unwrap();
        let product = SearchProduct::new("Samsung 970 EVO Plus 1TB", Some(ComponentKind::Storage)).unwrap();
        assert!(candidates(&ssd, &product, Pchome::product_ref(&product)).is_empty());
        // `RTX 3070` finds complete PCs only.
        let gpu = parse_pchome_search(GPU).unwrap();
        assert_eq!(gpu.len(), 7);
        let product = SearchProduct::new("RTX 3070", Some(ComponentKind::Gpu)).unwrap();
        assert!(matches!(quote(&gpu, &product, Pchome::product_ref(&product)), Err(ProviderError::NoOffers)));
        // `B550-F` finds B550M boards: other models.
        let boards = parse_pchome_search(BOARD).unwrap();
        let product = SearchProduct::new("ASUS ROG STRIX B550-F", Some(ComponentKind::Motherboard)).unwrap();
        assert!(candidates(&boards, &product, Pchome::product_ref(&product)).is_empty());
        let product = SearchProduct::new("ASUS PRIME B550M-K WIFI", Some(ComponentKind::Motherboard)).unwrap();
        let c = candidates(&boards, &product, Pchome::product_ref(&product));
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].price_hint, Some(Money::new(289_000, Currency::TWD)));
    }

    #[test]
    fn live_answers() {
        // Fetched 2026-12-19 with the honest user agent.
        let cpu = parse_pchome_search(include_bytes!("../tests/fixtures/pchome_search_5600x_live.json")).unwrap();
        let product = SearchProduct::new("Ryzen 5 5600X", Some(ComponentKind::Cpu)).unwrap();
        let q = quote(&cpu, &product, Pchome::product_ref(&product)).unwrap();
        assert_eq!(q.offer_count, Some(3));
        assert_eq!(q.lowest, Money::new(429_000, Currency::TWD));
        assert_eq!(q.average, Some(Money::new(475_333, Currency::TWD)));
        // Only the 990 EVO Plus is sold now.
        let ssd = parse_pchome_search(include_bytes!("../tests/fixtures/pchome_search_970evoplus_live.json")).unwrap();
        assert_eq!(ssd.len(), 2);
        let product = SearchProduct::new("Samsung 970 EVO Plus 1TB", Some(ComponentKind::Storage)).unwrap();
        assert!(candidates(&ssd, &product, Pchome::product_ref(&product)).is_empty());
    }

    #[test]
    fn empty_and_broken_answers() {
        let empty = br#"{"QTime":5,"TotalRows":0,"TotalPage":0,"Prods":[]}"#;
        assert_eq!(parse_pchome_search(empty).unwrap(), Vec::new());
        let null = br#"{"TotalRows":0,"Prods":null}"#;
        assert_eq!(parse_pchome_search(null).unwrap(), Vec::new());
        assert!(matches!(parse_pchome_search(br#"{"TotalRows":5}"#), Err(ProviderError::Parse(_))));
        assert!(matches!(parse_pchome_search(b"<html>busy</html>"), Err(ProviderError::Parse(_))));
    }

    #[test]
    fn bundles_and_computers_are_left_out_of_the_12400f() {
        // research/east-asia/verify/pc_12400f.json: 2 plain CPUs, 17 CPU + board bundles, 1 PC.
        let rows = parse_pchome_search(include_bytes!("../tests/fixtures/pchome_search_12400f.json")).unwrap();
        assert_eq!(rows.len(), 20);
        let product = SearchProduct::new("Intel Core i5-12400F", Some(ComponentKind::Cpu)).unwrap();
        let q = quote(&rows, &product, Pchome::product_ref(&product)).unwrap();
        assert_eq!(q.offer_count, Some(2));
        assert_eq!(q.lowest, Money::new(499_000, Currency::TWD));
        assert_eq!(q.average, Some(Money::new(507_000, Currency::TWD)));
        let keys: Vec<&str> = q.offers.iter().filter_map(|o| o.url.as_deref()).collect();
        assert_eq!(
            keys,
            ["https://24h.pchome.com.tw/prod/DRAI3X-1900JV47T", "https://24h.pchome.com.tw/prod/DSBC0B-A900IW7RX"]
        );
    }

    #[test]
    fn part_number_queries_that_find_junk() {
        // A memory kit and a power supply series: PChome answers with paper cutters and car parts.
        let ram = parse_pchome_search(include_bytes!("../tests/fixtures/pchome_search_ram.json")).unwrap();
        let product = SearchProduct::new("CMK16GX4M2B3200C16", Some(ComponentKind::Memory)).unwrap();
        assert!(candidates(&ram, &product, Pchome::product_ref(&product)).is_empty());
        let psu = parse_pchome_search(include_bytes!("../tests/fixtures/pchome_search_psu.json")).unwrap();
        assert_eq!(psu.len(), 20);
        let product = SearchProduct::new("be quiet! Straight Power 11 750W", Some(ComponentKind::PowerSupply)).unwrap();
        assert!(candidates(&psu, &product, Pchome::product_ref(&product)).is_empty());
        // A live "no hits" answer (CT1000MX500SSD1, research/east-asia/verify/pc_rm.json).
        let none = parse_pchome_search(include_bytes!("../tests/fixtures/pchome_search_empty.json")).unwrap();
        assert!(none.is_empty());
    }

    #[test]
    fn parse_url_forms() {
        let pchome = Pchome::new(Http::new(wmpcw_core::HttpConfig::default()).unwrap());
        let (_, product) = pchome.parse_url("https://24h.pchome.com.tw/search/?q=Ryzen%205%205600X").unwrap();
        assert_eq!(product.id, "other:Ryzen 5 5600X");
        assert_eq!(product.provider, "pchome");
        assert!(pchome.parse_url("https://24h.pchome.com.tw/prod/DRAI79-A900KNRN0").is_none());
        assert!(pchome.parse_url("https://ecapi.pchome.com.tw/search/?q=x").is_none());
    }
}
