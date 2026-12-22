//! Parsers for the two kinds of pages the price platform `price.enuri.com` serves to us:
//! the search result page and the product ("catalog") page.
//!
//! Both are server-rendered Next.js pages. Their data sits in two places:
//!
//! * plain `<script type="application/ld+json">` blocks in the HTML (catalog page: a `Product` with
//!   an `AggregateOffer`), and
//! * the React Server Components stream: `self.__next_f.push([1,"..."])` calls whose string
//!   arguments, once unescaped and concatenated, contain ordinary JSON objects (search page:
//!   `{"itemListElement":[...]}`, catalog page: the shop offer lists `"priceList":[...]`).
//!
//! Nothing here touches the network.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;
use wmpcw_core::ProviderError;
use wmpcw_core::extract::{balanced_json, json_ld_blocks, meta_content};
use wmpcw_model::{Currency, Money, Offer, ProductCandidate, ProductRef};

/// Provider id used in every [`ProductRef`].
pub(crate) const PROVIDER_ID: &str = "enuri";

/// Start of one chunk of the React Server Components stream inside the HTML.
const PUSH_START: &str = "self.__next_f.push([1,";

/// Start of the search result list inside the RSC text.
const ITEM_LIST_MARKER: &str = "{\"itemListElement\":[";

/// Start of a shop offer list inside the RSC text (the `[` is the last byte).
const PRICE_LIST_MARKER: &str = "\"priceList\":[";

/// Search hits are catalog products; single-shop marketplace listings point to a redirect instead.
const CATALOG_URL_PREFIX: &str = "https://price.enuri.com/catalog/";

/// `"total":422,"data":{"priceList"` - the shop count in front of the long offer list.
static TOTAL_BEFORE_LIST: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#""total":(\d+),"data":\{"priceList":\["#).ok());

/// The currency of the platform: South Korean won.
fn krw() -> Currency {
    Currency::KRW
}

/// A whole-won amount as [`Money`] (stored in hundredths, like every other currency).
pub(crate) fn won(amount: i64) -> Money {
    Money::new(amount.saturating_mul(100), krw())
}

/// Collapses runs of white space (the platform pads some names with double spaces) and trims.
pub(crate) fn clean_title(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A JSON number or numeric string as whole won (fractions are rounded).
fn as_won(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.round() as i64)),
        Value::String(s) => s.trim().replace(',', "").parse::<i64>().ok(),
        _ => None,
    }
}

/// An id-like JSON value (number or string) as text.
fn as_id(value: &Value) -> Option<String> {
    match value {
        Value::Number(n) => n.as_u64().map(|v| v.to_string()),
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    }
}

/// Unescapes every `self.__next_f.push([1,"..."])` string argument of the page and joins them.
///
/// The RSC stream may split one logical chunk over several `push` calls, so callers search the
/// joined text. Strings that are not valid JSON string literals are skipped.
pub(crate) fn rsc_text(html: &str) -> String {
    let mut out = String::new();
    let mut pos = 0;
    while let Some(found) = html.get(pos..).and_then(|rest| rest.find(PUSH_START)) {
        let literal_start = pos + found + PUSH_START.len();
        pos = literal_start;
        let Some(literal) = html.get(literal_start..).and_then(string_literal) else { continue };
        pos = literal_start + literal.len();
        if let Ok(text) = serde_json::from_str::<String>(literal) {
            out.push_str(&text);
        }
    }
    out
}

/// The JSON string literal (with both quotes) at the start of `text`, if it is closed.
fn string_literal(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'"') {
        return None;
    }
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate().skip(1) {
        if escaped {
            escaped = false;
        } else if b == b'\\' {
            escaped = true;
        } else if b == b'"' {
            return text.get(..=i);
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Search page
// ---------------------------------------------------------------------------------------------

/// Reads the search result page. Single-shop marketplace listings (which have no catalog page)
/// are dropped, duplicates removed, and at most `max` candidates returned in the platform's order.
///
/// An empty vector means the platform found nothing. A page without any result list that does not
/// look like a search page is a [`ProviderError::Parse`].
pub(crate) fn parse_search(html: &str, max: usize) -> Result<Vec<ProductCandidate>, ProviderError> {
    let text = rsc_text(html);
    let mut list: Option<Value> = None;
    for (at, _) in text.match_indices(ITEM_LIST_MARKER) {
        if let Some(json) = balanced_json(&text, at)
            && let Ok(value) = serde_json::from_str::<Value>(json)
            && value.get("itemListElement").is_some_and(Value::is_array)
        {
            list = Some(value);
            break;
        }
    }
    let Some(list) = list else {
        return if looks_like_empty_search(html) {
            Ok(Vec::new())
        } else {
            Err(ProviderError::parse("enuri search page without result list"))
        };
    };
    let elements = list.get("itemListElement").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();

    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for element in elements {
        if out.len() >= max {
            break;
        }
        let Some(item) = element.get("item") else { continue };
        let Some(url) = item.get("url").and_then(Value::as_str) else { continue };
        let Some(id) = url.strip_prefix(CATALOG_URL_PREFIX).and_then(leading_digits) else { continue };
        let Some(title) = item.get("name").and_then(Value::as_str).map(clean_title).filter(|t| !t.is_empty()) else {
            continue;
        };
        if seen.iter().any(|s| s == id) {
            continue;
        }
        seen.push(id.to_string());
        let offers = item.get("offers");
        let price_hint = offers
            .and_then(|o| o.get("lowPrice").or_else(|| o.get("price")))
            .and_then(as_won)
            .filter(|p| *p > 0)
            .map(won);
        let image_url = item.get("image").and_then(Value::as_str).filter(|s| s.starts_with("http")).map(str::to_string);
        out.push(ProductCandidate {
            product: ProductRef { provider: PROVIDER_ID.to_string(), id: id.to_string(), url: catalog_url(id) },
            title,
            image_url,
            price_hint,
            mpn: None,
            gtin: None,
            score: 0,
        });
    }
    Ok(out)
}

/// `true` for the page the platform serves when a keyword has no hit: a normal search page
/// (title "... 검색 ...") whose RSC data carries an `itemListElement` that is an empty list,
/// or no list at all but the search title and the "no result" wording.
fn looks_like_empty_search(html: &str) -> bool {
    let text = rsc_text(html);
    if text.contains("{\"itemListElement\":[]") {
        return true;
    }
    let title = html
        .find("<title>")
        .and_then(|a| html.get(a + 7..))
        .and_then(|rest| rest.find("</title>").and_then(|b| rest.get(..b)))
        .unwrap_or_default();
    title.contains("검색") && html.contains("검색결과가 없") && !text.contains(ITEM_LIST_MARKER)
}

// ---------------------------------------------------------------------------------------------
// Catalog page
// ---------------------------------------------------------------------------------------------

/// What the catalog page tells about one product.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Catalog {
    /// Product name (JSON-LD, else the `<title>` without the site suffix).
    pub title: Option<String>,
    /// Largest picture offered by the page.
    pub image_url: Option<String>,
    /// `lowPrice` of the JSON-LD aggregate (whole won).
    pub ld_low: Option<i64>,
    /// Number of shops offering the product, as stated by the page.
    pub offer_count: Option<u32>,
    /// The listed shop offers (platform order; advertisements removed).
    pub offers: Vec<Offer>,
}

/// Reads a catalog page.
///
/// Prices come from the shop list when it is present, otherwise only the JSON-LD aggregate is
/// available. A page that describes the product but has neither is [`ProviderError::NoOffers`]
/// (discontinued or sold out); without a product block it is a [`ProviderError::Parse`].
pub(crate) fn parse_catalog(html: &str) -> Result<Catalog, ProviderError> {
    let blocks = json_ld_blocks(html);
    let product = blocks.iter().find(|b| b.get("@type").and_then(Value::as_str) == Some("Product"));
    let title = product
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
        .map(clean_title)
        .filter(|t| !t.is_empty())
        .or_else(|| title_from_head(html));
    let image_url = product
        .and_then(|p| p.get("image"))
        .and_then(|i| match i {
            Value::String(s) => Some(s.as_str()),
            Value::Array(a) => a.first().and_then(Value::as_str),
            _ => None,
        })
        .map(str::to_string)
        .or_else(|| meta_content(html, "og:image"))
        .filter(|s| s.starts_with("http"));
    let aggregate = product.and_then(|p| p.get("offers"));
    let ld_low = aggregate.and_then(|o| o.get("lowPrice")).and_then(as_won).filter(|p| *p > 0);
    let ld_count = aggregate.and_then(|o| o.get("offerCount")).and_then(as_won).and_then(|n| u32::try_from(n).ok());

    let text = rsc_text(html);
    let (offers, list_total) = shop_offers(&text);
    if offers.is_empty() && ld_low.is_none() {
        if product.is_some_and(|p| p.get("name").and_then(Value::as_str).is_some_and(|n| !n.trim().is_empty())) {
            return Err(ProviderError::NoOffers);
        }
        return Err(ProviderError::parse("enuri catalog page without prices (no priceList, no JSON-LD lowPrice)"));
    }
    Ok(Catalog { title, image_url, ld_low, offer_count: list_total.or(ld_count), offers })
}

/// Page title without the site suffix.
fn title_from_head(html: &str) -> Option<String> {
    let start = html.find("<title>")? + "<title>".len();
    let rest = html.get(start..)?;
    let raw = rest.get(..rest.find("</title>")?)?;
    let name = raw.rsplit_once(" - ").map_or(raw, |(name, _)| name);
    Some(clean_title(name)).filter(|t| !t.is_empty())
}

/// The shop offers inside the RSC text and the total shop count the page announces.
///
/// The page carries two lists: a short one (`initCatalogLowestPrice`, with shop links) and a long
/// one (the first page of the full list, up to 20 offers, cheapest first). The longest list is
/// used and the shop links of the short one are attached by offer number.
fn shop_offers(text: &str) -> (Vec<Offer>, Option<u32>) {
    let mut lists: Vec<Vec<Value>> = Vec::new();
    for (at, marker) in text.match_indices(PRICE_LIST_MARKER) {
        let bracket = at + marker.len() - 1;
        if let Some(json) = balanced_json(text, bracket)
            && let Ok(Value::Array(items)) = serde_json::from_str::<Value>(json)
        {
            lists.push(items);
        }
    }
    let mut links: HashMap<String, String> = HashMap::new();
    for item in lists.iter().flatten() {
        if let (Some(plno), Some(link)) =
            (item.get("plno").and_then(as_id), item.get("bridgePageLink").and_then(Value::as_str))
        {
            links.entry(plno).or_insert_with(|| link.to_string());
        }
    }
    // First longest list wins (ties: document order).
    let mut best: &[Value] = &[];
    for list in &lists {
        if list.len() > best.len() {
            best = list;
        }
    }
    let offers = best
        .iter()
        .filter(|item| item.get("isAd").and_then(Value::as_bool) != Some(true))
        // A "cardLowest" entry is the price with one particular credit card, not a price anybody pays.
        .filter(|item| item.get("type").and_then(Value::as_str) != Some("cardLowest"))
        .filter_map(|item| {
            let price = item.get("price").and_then(as_won).filter(|p| *p > 0)?;
            let merchant = item.get("shopName").and_then(Value::as_str).map(clean_title).unwrap_or_default();
            let url = item.get("plno").and_then(as_id).and_then(|plno| links.get(&plno).cloned());
            Some(Offer { merchant, price: won(price), url, in_stock: None })
        })
        .collect();
    let total = TOTAL_BEFORE_LIST
        .as_ref()
        .and_then(|re| re.captures(text))
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<u32>().ok());
    (offers, total)
}

// ---------------------------------------------------------------------------------------------
// Addresses and ids
// ---------------------------------------------------------------------------------------------

/// The digits at the start of `text` (`None` when there are none).
fn leading_digits(text: &str) -> Option<&str> {
    let end = text.bytes().position(|b| !b.is_ascii_digit()).unwrap_or(text.len());
    text.get(..end).filter(|d| !d.is_empty())
}

/// `true` when `id` is a catalog number (digits only, so it cannot alter the address built from it).
pub(crate) fn is_catalog_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 12 && id.bytes().all(|b| b.is_ascii_digit())
}

/// The catalog page of a product.
pub(crate) fn catalog_url(id: &str) -> String {
    format!("{CATALOG_URL_PREFIX}{id}")
}

/// The search page for `keyword` (UTF-8, percent-encoded).
pub(crate) fn search_url(keyword: &str) -> String {
    format!("https://price.enuri.com/search?keyword={}", percent_encode(keyword))
}

/// Percent-encodes everything but the RFC 3986 unreserved characters.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for &b in text.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Catalog number of an enuri product page address, `None` for any other address.
///
/// Accepted: `https://price.enuri.com/catalog/<id>` (also with `www.`/`m.` hosts, query and
/// fragment) and the older `.../detail.jsp?modelno=<id>` form on `enuri.com` hosts.
pub(crate) fn catalog_id_from_url(url: &str) -> Option<String> {
    let url = url.trim();
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).unwrap_or(url);
    let (host_and_path, fragmentless) = rest.split_once('#').map_or((rest, ""), |(a, b)| (a, b));
    let _ = fragmentless;
    let (before_query, query) = host_and_path.split_once('?').unwrap_or((host_and_path, ""));
    let (host, path) = before_query.split_once('/').map_or((before_query, ""), |(h, p)| (h, p));
    let host = host.split(':').next().unwrap_or_default().to_ascii_lowercase();
    if host != "enuri.com" && !host.ends_with(".enuri.com") {
        return None;
    }
    let path = path.trim_end_matches('/');
    let segments: Vec<&str> = path.split('/').collect();
    // .../catalog/<id>
    if let Some(i) = segments.iter().position(|s| s.eq_ignore_ascii_case("catalog"))
        && let Some(id) = segments.get(i + 1).and_then(|s| leading_digits(s))
        && segments.get(i + 1).is_some_and(|s| s.len() == id.len())
    {
        return Some(id.to_string());
    }
    // .../detail.jsp?modelno=<id>
    if segments.last().is_some_and(|s| s.eq_ignore_ascii_case("detail.jsp")) {
        for pair in query.split('&') {
            if let Some((key, value)) = pair.split_once('=')
                && key.eq_ignore_ascii_case("modelno")
                && let Some(id) = leading_digits(value)
                && id.len() == value.len()
            {
                return Some(id.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEARCH_5600X: &str = include_str!("../tests/fixtures/search_5600x.html");
    const SEARCH_12400F: &str = include_str!("../tests/fixtures/search_12400f.html");
    const SEARCH_EMPTY: &str = include_str!("../tests/fixtures/search_empty.html");
    const CATALOG_5600X: &str = include_str!("../tests/fixtures/catalog_102088523.html");
    const CATALOG_12400F: &str = include_str!("../tests/fixtures/catalog_79194188.html");

    #[test]
    fn search_keeps_only_catalog_products() {
        let hits = parse_search(SEARCH_5600X, 20).unwrap();
        // The page lists 40 entries: 23 catalog products, then single-shop marketplace listings.
        assert_eq!(hits.len(), 20);
        let first = &hits[0];
        assert_eq!(first.product.provider, "enuri");
        assert_eq!(first.product.id, "102088523");
        assert_eq!(first.product.url, "https://price.enuri.com/catalog/102088523");
        assert_eq!(first.title, "AMD 라이젠5-4세대 5600X (버미어)");
        assert_eq!(first.price_hint, Some(won(191_240)));
        assert_eq!(
            first.image_url.as_deref(),
            Some("https://photo3.enuri.info/data/images/service/dnw/master/102088000/102088523.jpg")
        );
        assert_eq!(first.score, 0);
        assert!(first.mpn.is_none() && first.gtin.is_none());
        // Double spaces in the platform's names are collapsed.
        assert_eq!(hits[1].title, "AMD 라이젠5-5세대 5600X");
        assert_eq!(hits[1].price_hint, Some(won(294_900)));
        assert!(hits.iter().all(|h| h.product.url.starts_with("https://price.enuri.com/catalog/")));
    }

    #[test]
    fn search_limit_and_all_catalog_entries() {
        assert_eq!(parse_search(SEARCH_5600X, 3).unwrap().len(), 3);
        // 23 catalog entries in the fixture; the marketplace offers (positions 24-40) are not products.
        let all = parse_search(SEARCH_5600X, 100).unwrap();
        assert_eq!(all.len(), 23);
        assert!(all.iter().all(|h| h.product.id.bytes().all(|b| b.is_ascii_digit())));
        assert!(all.iter().all(|h| !h.title.contains("[오늘출발]")));
    }

    #[test]
    fn search_12400f_first_hit_is_the_cpu() {
        let hits = parse_search(SEARCH_12400F, 20).unwrap();
        assert_eq!(hits[0].product.id, "79194188");
        assert_eq!(hits[0].title, "인텔 코어i5-12세대 12400F (엘더레이크)");
        assert_eq!(hits[0].price_hint, Some(won(128_040)));
        // Hangul names do not contain the Latin model, the model token stays inside the name.
        assert!(hits[0].title.contains("12400F"));
    }

    #[test]
    fn search_without_list_is_parse_error_or_empty() {
        assert!(matches!(parse_search("<html><body>hello</body></html>", 20), Err(ProviderError::Parse(_))));
        let empty = r#"<html><head><title>zzzz 검색 - 에누리 가격비교</title></head><body><script>self.__next_f.push([1,"5:{\"itemListElement\":[],\"@type\":\"ItemList\"}\n"])</script></body></html>"#;
        assert!(parse_search(empty, 20).unwrap().is_empty());
        let none =
            r#"<html><head><title>zzzz 검색 - 에누리 가격비교</title></head><body>검색결과가 없습니다</body></html>"#;
        assert!(parse_search(none, 20).unwrap().is_empty());
    }

    #[test]
    fn real_no_hit_page_is_an_empty_list() {
        // The page enuri really serves for a keyword nobody sells (extract of a live answer).
        assert!(parse_search(SEARCH_EMPTY, 20).unwrap().is_empty());
        // The same words on a page without the search title are not accepted as "no hit".
        let other = SEARCH_EMPTY.replace("검색 - 에누리", "- 에누리");
        assert!(matches!(parse_search(&other, 20), Err(ProviderError::Parse(_))));
    }

    #[test]
    fn search_survives_a_list_split_over_several_pushes() {
        let split = r#"<script>self.__next_f.push([1,"9:{\"itemListElement\":[{\"item\":{\"offers\":{\"lowPrice\":1000,"])</script>
<script>self.__next_f.push([1,"\"offerCount\":2},\"image\":\"https://x/y.jpg\",\"name\":\"A  B\",\"sku\":\"5\",\"url\":\"https://price.enuri.com/catalog/5\"},\"position\":1}]}\n"])</script>"#;
        let hits = parse_search(split, 20).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "A B");
        assert_eq!(hits[0].price_hint, Some(won(1000)));
        assert_eq!(hits[0].image_url.as_deref(), Some("https://x/y.jpg"));
    }

    #[test]
    fn catalog_5600x() {
        let c = parse_catalog(CATALOG_5600X).unwrap();
        assert_eq!(c.title.as_deref(), Some("AMD 라이젠5-4세대 5600X (버미어) [해외구매]"));
        assert_eq!(
            c.image_url.as_deref(),
            Some("https://img.danuri.io/catalog-image/324/872/012/599fdc01d9b44a40b86c4d43f7eacfef.jpg")
        );
        assert_eq!(c.ld_low, Some(191_240));
        assert_eq!(c.offer_count, Some(422));
        assert_eq!(c.offers.len(), 20);
        assert_eq!(c.offers[0].merchant, "G마켓");
        assert_eq!(c.offers[0].price, won(191_240));
        assert_eq!(c.offers[2].merchant, "11번가");
        assert_eq!(c.offers[2].price, won(193_550));
        // Shop links come from the short list.
        assert!(c.offers[0].url.as_deref().is_some_and(|u| u.contains("pl_no=28413017755")));
        assert!(c.offers.iter().all(|o| o.price.currency == Currency::KRW && o.price.cents % 100 == 0));
    }

    #[test]
    fn catalog_12400f_cheapest_shop_matches_json_ld_low() {
        let c = parse_catalog(CATALOG_12400F).unwrap();
        assert_eq!(c.ld_low, Some(128_040));
        assert_eq!(c.offer_count, Some(125));
        assert_eq!(c.offers.len(), 20);
        let cheapest = c.offers.iter().map(|o| o.price.cents).min().unwrap();
        // The 127,870 of the short list is a credit-card price and must never show up.
        assert_eq!(cheapest, 128_040 * 100);
    }

    #[test]
    fn card_prices_are_dropped_even_when_only_the_short_list_exists() {
        let html = r#"<script>self.__next_f.push([1,"1:{\"priceList\":[{\"plno\":\"1\",\"price\":90,\"shopName\":\"A\",\"type\":\"cardLowest\"},{\"plno\":\"2\",\"price\":100,\"shopName\":\"B\",\"type\":\"lowest\"}]}"])</script>"#;
        let (offers, total) = shop_offers(&rsc_text(html));
        assert_eq!(total, None);
        assert_eq!(offers.len(), 1);
        assert_eq!(offers[0].merchant, "B");
    }

    #[test]
    fn catalog_without_shop_list_falls_back_to_json_ld() {
        let html = r#"<html><head><title>X - 에누리 가격비교</title><script type="application/ld+json">{"@context":"https://schema.org","@type":"Product","name":"X  Y","image":["https://i/x.jpg"],"offers":{"@type":"AggregateOffer","offerCount":7,"priceCurrency":"KRW","lowPrice":55000,"highPrice":60000}}</script></head></html>"#;
        let c = parse_catalog(html).unwrap();
        assert!(c.offers.is_empty());
        assert_eq!(c.ld_low, Some(55_000));
        assert_eq!(c.offer_count, Some(7));
        assert_eq!(c.title.as_deref(), Some("X Y"));
        assert_eq!(c.image_url.as_deref(), Some("https://i/x.jpg"));
    }

    #[test]
    fn catalog_title_and_picture_fall_back_to_head_and_og_image() {
        let html = r#"<html><head><title>Name  Z - 에누리 가격비교</title><meta property="og:image" content="https://i/o.jpg"/></head><body><script>self.__next_f.push([1,"1:{\"total\":3,\"data\":{\"priceList\":[{\"plno\":7,\"price\":500,\"shopName\":\"S\"}]}}"])</script></body></html>"#;
        let c = parse_catalog(html).unwrap();
        assert_eq!(c.title.as_deref(), Some("Name Z"));
        assert_eq!(c.image_url.as_deref(), Some("https://i/o.jpg"));
        assert_eq!(c.ld_low, None);
        assert_eq!(c.offer_count, Some(3));
        assert_eq!(c.offers.len(), 1);
        assert_eq!(c.offers[0].price, won(500));
        assert!(c.offers[0].url.is_none());
    }

    #[test]
    fn catalog_without_prices_is_a_parse_error() {
        assert!(matches!(parse_catalog("<html><head><title>X</title></head></html>"), Err(ProviderError::Parse(_))));
        // The product is described, but nobody sells it.
        let unsold = r#"<script type="application/ld+json">{"@type":"Product","name":"AMD Ryzen 5"}</script>"#;
        assert!(matches!(parse_catalog(unsold), Err(ProviderError::NoOffers)));
    }

    #[test]
    fn advertisements_and_free_prices_are_dropped() {
        let html = r#"<script>self.__next_f.push([1,"1:{\"total\":9,\"data\":{\"priceList\":[{\"plno\":1,\"price\":100,\"shopName\":\"A\",\"isAd\":true},{\"plno\":2,\"price\":0,\"shopName\":\"B\"},{\"plno\":3,\"price\":\"1,200\",\"shopName\":\"C\"}]}}"])</script>"#;
        let (offers, total) = shop_offers(&rsc_text(html));
        assert_eq!(total, Some(9));
        assert_eq!(offers.len(), 1);
        assert_eq!(offers[0].merchant, "C");
        assert_eq!(offers[0].price, won(1200));
    }

    #[test]
    fn addresses() {
        for url in [
            "https://price.enuri.com/catalog/102088523",
            "http://price.enuri.com/catalog/102088523/",
            "https://price.enuri.com/catalog/102088523?from=search#top",
            "https://www.enuri.com/detail.jsp?modelno=102088523",
            "https://m.enuri.com/m/detail.jsp?modelno=102088523&x=1",
            "price.enuri.com/catalog/102088523",
        ] {
            assert_eq!(catalog_id_from_url(url).as_deref(), Some("102088523"), "{url}");
        }
        for url in [
            "https://price.enuri.com/search?keyword=5600X",
            "https://price.enuri.com/catalog/abc",
            "https://price.enuri.com/catalog/12ab",
            "https://notenuri.com/catalog/102088523",
            "https://enuri.com.evil.example/catalog/1",
            "https://www.danawa.com/catalog/102088523",
            "",
        ] {
            assert_eq!(catalog_id_from_url(url), None, "{url}");
        }
    }

    #[test]
    fn urls_and_ids() {
        assert_eq!(search_url("5600X"), "https://price.enuri.com/search?keyword=5600X");
        assert_eq!(
            search_url("라이젠 5600X"),
            "https://price.enuri.com/search?keyword=%EB%9D%BC%EC%9D%B4%EC%A0%A0%205600X"
        );
        assert_eq!(search_url("a&b=c#d"), "https://price.enuri.com/search?keyword=a%26b%3Dc%23d");
        assert!(is_catalog_id("102088523"));
        assert!(!is_catalog_id(""));
        assert!(!is_catalog_id("1/../2"));
        assert!(!is_catalog_id("1234567890123"));
    }

    #[test]
    fn won_is_stored_in_hundredths() {
        assert_eq!(won(294_900).cents, 29_490_000);
        assert_eq!(won(1).currency, Currency::KRW);
    }
}
