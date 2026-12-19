//! Parsers for the three kinds of documents Zboží.cz delivers. No network, no I/O: every function
//! takes text or bytes and returns plain values, so they are tested against saved fixtures.
//!
//! * the search result page (HTML with a `__NEXT_DATA__` JSON block),
//! * the product JSON API (`/api/v3/product/{slug}/`),
//! * the price-trend JSON API (`/api/v3/pricetrend/product-v3/{id}`).
//!
//! All prices on Zboží.cz are integers in hellers (hundredths of a koruna), which is exactly the
//! unit of [`Money::cents`], so they are used unchanged.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use std::sync::LazyLock;
use wmpcw_core::ProviderError;
use wmpcw_model::{Currency, HistoryPoint, Money, Offer, ProductCandidate, ProductRef};

/// Provider id used in every [`ProductRef`].
pub(crate) const PROVIDER_ID: &str = "zbozi";

/// Site root, no trailing slash.
pub(crate) const SITE: &str = "https://www.zbozi.cz";

/// The most candidates a search returns.
pub(crate) const MAX_CANDIDATES: usize = 20;

/// Id attribute of the Next.js data block's `<script>` tag (matched alone, so the order of the
/// tag's attributes does not matter).
const NEXT_DATA_ID: &str = "id=\"__NEXT_DATA__\"";

/// Zboží.cz is a Czech site: its day boundaries are Prague's.
static PRAGUE: LazyLock<TimeZone> = LazyLock::new(|| TimeZone::get("Europe/Prague").unwrap_or(TimeZone::UTC));

/// A part number in parentheses at the end of a product name, e.g. `(100-100000065BOX)`.
static TRAILING_MPN: LazyLock<Regex> = LazyLock::new(|| {
    // Compile-time constant pattern; failing to compile it is a programming error caught by the tests.
    Regex::new(r"\(\s*([A-Za-z0-9][A-Za-z0-9\-/._+#]{3,39})\s*\)\s*$").expect("valid regex")
});

/// Calendar date of a Unix timestamp in Prague. `None` for out-of-range values.
pub(crate) fn date_from_unix(seconds: i64) -> Option<Date> {
    Some(Timestamp::from_second(seconds).ok()?.to_zoned_datetime(PRAGUE.clone()).date())
}

/// The current date in Prague.
pub(crate) fn today() -> Date {
    Timestamp::now().to_zoned_datetime(PRAGUE.clone()).date()
}

/// `true` when `slug` is a plausible `normalizedName` (so it is safe inside an address path).
///
/// It must start with a letter or digit: `.` and `..` would otherwise pass and, being dot
/// segments, turn `/api/v3/product/../` into a request for a different endpoint.
pub(crate) fn is_valid_slug(slug: &str) -> bool {
    slug.len() <= 200
        && slug.bytes().next().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'))
}

/// Product page for a slug.
pub(crate) fn product_url(slug: &str) -> String {
    format!("{SITE}/vyrobek/{slug}/")
}

/// The [`ProductRef`] of a slug.
pub(crate) fn product_ref(slug: &str) -> ProductRef {
    ProductRef { provider: PROVIDER_ID.to_string(), id: slug.to_string(), url: product_url(slug) }
}

/// Percent-encodes a query-string value (everything except the RFC 3986 unreserved characters).
pub(crate) fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Adds the scheme to protocol-relative picture addresses and drops empty ones.
fn picture_url(raw: Option<&str>) -> Option<String> {
    let raw = raw?.trim();
    if raw.is_empty() {
        None
    } else if let Some(rest) = raw.strip_prefix("//") {
        Some(format!("https://{rest}"))
    } else {
        Some(raw.to_string())
    }
}

/// Stock flag from the platform's availability word. Zboží.cz uses `in_stock`, `in_three_days`,
/// `in_week`, `week_or_more`, ...; only a clear "out of stock" is `Some(false)`, and only
/// `in_stock` is `Some(true)`. Delivery-time words stay unknown (`None`): the shop does sell it.
pub(crate) fn stock_flag(availability: Option<&str>) -> Option<bool> {
    match availability? {
        "in_stock" => Some(true),
        other if other.contains("out_of_stock") || other.contains("sold_out") || other == "unavailable" => Some(false),
        _ => None,
    }
}

/// Part number from a trailing parenthesis of a product name, if it looks like one
/// (4-40 characters, no spaces, at least one digit).
pub(crate) fn mpn_from_name(name: &str) -> Option<String> {
    let caps = TRAILING_MPN.captures(name.trim())?;
    let candidate = caps.get(1)?.as_str();
    candidate.bytes().any(|b| b.is_ascii_digit()).then(|| candidate.to_string())
}

// ----------------------------------------------------------------------------- search page

/// Returns the JSON text of the `__NEXT_DATA__` block of a page.
pub(crate) fn next_data(html: &str) -> Result<&str, ProviderError> {
    let tag = html.find(NEXT_DATA_ID).ok_or_else(|| ProviderError::parse("page has no __NEXT_DATA__ block"))?;
    let rest = html.get(tag..).unwrap_or_default();
    let open_end = rest.find('>').ok_or_else(|| ProviderError::parse("__NEXT_DATA__ tag is not closed"))?;
    let body = rest.get(open_end + 1..).unwrap_or_default();
    let close = body.find("</script>").ok_or_else(|| ProviderError::parse("__NEXT_DATA__ block is not closed"))?;
    Ok(body.get(..close).unwrap_or_default())
}

#[derive(Deserialize)]
struct NextData {
    props: NextProps,
}

#[derive(Deserialize)]
struct NextProps {
    #[serde(rename = "pageProps")]
    page_props: NextPageProps,
}

#[derive(Deserialize)]
struct NextPageProps {
    data: Option<SearchData>,
}

#[derive(Deserialize, Default)]
struct SearchData {
    #[serde(rename = "productsResults", default)]
    products_results: Option<ProductsResults>,
}

#[derive(Deserialize, Default)]
struct ProductsResults {
    /// Kept as raw values so one odd entry cannot spoil the whole list.
    #[serde(default)]
    products: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchProduct {
    name: Option<String>,
    normalized_name: Option<String>,
    url: Option<String>,
    image: Option<String>,
    min_price: Option<i64>,
    #[serde(rename = "type")]
    kind: Option<String>,
}

/// Parses a search result page into at most [`MAX_CANDIDATES`] product candidates.
///
/// A page that says nothing was found has no `productsResults`; that is an empty list, not an
/// error. A page without the `__NEXT_DATA__` block or without `props.pageProps.data` is not a
/// result page at all and gives [`ProviderError::Parse`].
pub(crate) fn parse_search(html: &str) -> Result<Vec<ProductCandidate>, ProviderError> {
    let json = next_data(html)?;
    let data: NextData = serde_json::from_str(json)
        .map_err(|e| ProviderError::parse(format!("__NEXT_DATA__ is not the expected JSON: {e}")))?;
    let data = data.props.page_props.data.ok_or_else(|| ProviderError::parse("pageProps.data is missing"))?;
    let products = data.products_results.unwrap_or_default().products;

    let mut out = Vec::new();
    for raw in products {
        if out.len() >= MAX_CANDIDATES {
            break;
        }
        let Ok(item) = serde_json::from_value::<SearchProduct>(raw) else { continue };
        if item.kind.as_deref().is_some_and(|k| k != "product") {
            continue;
        }
        let (Some(slug), Some(title)) = (item.normalized_name.as_deref(), item.name.as_deref()) else { continue };
        let on_product_page = item.url.as_deref().is_none_or(|u| u.starts_with("/vyrobek/"));
        let title = title.trim();
        if !is_valid_slug(slug) || !on_product_page || title.is_empty() {
            continue;
        }
        out.push(ProductCandidate {
            product: product_ref(slug),
            title: title.to_string(),
            image_url: picture_url(item.image.as_deref()),
            price_hint: item.min_price.filter(|p| *p > 0).map(|p| Money::new(p, Currency::CZK)),
            mpn: mpn_from_name(title),
            gtin: None,
            score: 0,
        });
    }
    Ok(out)
}

// ----------------------------------------------------------------------------- product API

#[derive(Deserialize)]
struct ProductEnvelope {
    product: Option<RawProduct>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct RawProduct {
    id: Option<u64>,
    display_name: Option<String>,
    image: Option<String>,
    images: Vec<String>,
    #[serde(rename = "releaseDateUTC")]
    release_date_utc: Option<i64>,
    cheapest_offers: Option<RawOffers>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawOffers {
    count: Option<u32>,
    offers: Vec<Value>,
}

#[derive(Deserialize)]
struct RawOffer {
    id: Option<String>,
    price: Option<i64>,
    availability: Option<String>,
    shop: Option<RawShop>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawShop {
    display_name: Option<String>,
}

/// What `current` needs from the product API.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ParsedProduct {
    /// Numeric product id (used by the price-trend API).
    pub id: u64,
    pub title: Option<String>,
    pub image_url: Option<String>,
    /// First listing day, when the platform states it.
    pub release: Option<Date>,
    /// Every offer with a positive price, in the platform's order (cheapest first).
    pub offers: Vec<Offer>,
    /// Number of offers the platform claims; informational.
    pub claimed_offer_count: Option<u32>,
}

fn parse_envelope(body: &[u8]) -> Result<RawProduct, ProviderError> {
    let envelope: ProductEnvelope = serde_json::from_slice(body)
        .map_err(|e| ProviderError::parse(format!("product response is not the expected JSON: {e}")))?;
    envelope.product.ok_or_else(|| ProviderError::parse("product response has no `product` object"))
}

/// Parses the full product response (`filterFields=$all$`).
///
/// A response with a product but without any offer gives an empty `offers` list (the caller
/// decides what that means); a response without `product.id` is [`ProviderError::Parse`].
pub(crate) fn parse_product(body: &[u8]) -> Result<ParsedProduct, ProviderError> {
    let product = parse_envelope(body)?;
    let id = product.id.ok_or_else(|| ProviderError::parse("product.id is missing"))?;

    let mut offers = Vec::new();
    let raw_offers = product.cheapest_offers.unwrap_or_default();
    for raw in raw_offers.offers {
        let Ok(offer) = serde_json::from_value::<RawOffer>(raw) else { continue };
        let Some(price) = offer.price.filter(|p| *p > 0) else { continue };
        let merchant = offer.shop.and_then(|s| s.display_name).filter(|n| !n.trim().is_empty());
        offers.push(Offer {
            merchant: merchant.unwrap_or_else(|| "unknown shop".to_string()),
            price: Money::new(price, Currency::CZK),
            url: offer
                .id
                .filter(|i| i.bytes().all(|b| b.is_ascii_alphanumeric()))
                .map(|i| format!("{SITE}/nabidka/{i}/")),
            in_stock: stock_flag(offer.availability.as_deref()),
        });
    }

    Ok(ParsedProduct {
        id,
        title: product.display_name.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()),
        image_url: picture_url(product.image.as_deref())
            .or_else(|| picture_url(product.images.first().map(String::as_str))),
        release: product.release_date_utc.filter(|s| *s > 0).and_then(date_from_unix),
        offers,
        claimed_offer_count: raw_offers.count,
    })
}

/// The light product response (no `filterFields`): numeric id and first listing day.
pub(crate) fn parse_product_light(body: &[u8]) -> Result<(u64, Option<Date>), ProviderError> {
    let product = parse_envelope(body)?;
    let id = product.id.ok_or_else(|| ProviderError::parse("product.id is missing"))?;
    Ok((id, product.release_date_utc.filter(|s| *s > 0).and_then(date_from_unix)))
}

// ----------------------------------------------------------------------------- price trend API

#[derive(Deserialize)]
struct TrendResponse {
    #[serde(rename = "pricePoints")]
    price_points: Option<Vec<Value>>,
}

#[derive(Deserialize)]
struct TrendPoint {
    #[serde(rename = "minPriceHa")]
    min_price_ha: Option<i64>,
    date: Option<i64>,
}

/// Parses the price-trend response into history points (cheapest price, ascending by date, one
/// point per day). Points without a date or with a non-positive price are dropped.
///
/// Older months carry one averaged value only (min = median = max); that value is still the
/// best available "lowest" for the month.
pub(crate) fn parse_trend(body: &[u8]) -> Result<Vec<HistoryPoint>, ProviderError> {
    let response: TrendResponse = serde_json::from_slice(body)
        .map_err(|e| ProviderError::parse(format!("price trend is not the expected JSON: {e}")))?;
    let raw = response.price_points.ok_or_else(|| ProviderError::parse("price trend has no `pricePoints`"))?;
    let mut points: Vec<HistoryPoint> = raw
        .into_iter()
        .filter_map(|value| {
            let point: TrendPoint = serde_json::from_value(value).ok()?;
            let price = point.min_price_ha.filter(|p| *p > 0)?;
            Some(HistoryPoint { date: date_from_unix(point.date?)?, lowest: Money::new(price, Currency::CZK) })
        })
        .collect();
    points.sort_by_key(|p| p.date);
    points.dedup_by_key(|p| p.date);
    Ok(points)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    const SEARCH: &str = include_str!("../tests/fixtures/search_rm750x.html");
    const SEARCH_EMPTY: &str = include_str!("../tests/fixtures/search_empty.html");
    const PRODUCT: &str = include_str!("../tests/fixtures/product_5600x.json");
    const LIGHT: &str = include_str!("../tests/fixtures/product_light.json");
    const TREND: &str = include_str!("../tests/fixtures/pricetrend_72m.json");

    #[test]
    fn search_lists_products_only() {
        let found = parse_search(SEARCH).unwrap();
        assert_eq!(found.len(), 2, "loose offers are not products");
        let first = &found[0];
        assert_eq!(first.title, "Corsair RM750x ( CP-9020285-EU)");
        assert_eq!(first.product.provider, "zbozi");
        assert_eq!(first.product.id, "corsair-rm750x-cp-9020285-eu");
        assert_eq!(first.product.url, "https://www.zbozi.cz/vyrobek/corsair-rm750x-cp-9020285-eu/");
        assert_eq!(first.price_hint, Some(Money::new(319_000, Currency::CZK)));
        assert_eq!(first.mpn.as_deref(), Some("CP-9020285-EU"));
        assert!(first.image_url.as_deref().unwrap().starts_with("https://"));
        assert_eq!(first.score, 0);
        assert_eq!(found[1].product.id, "corsair-rm750e-cp-9020295-eu");
    }

    #[test]
    fn search_without_results_is_empty_not_an_error() {
        assert!(parse_search(SEARCH_EMPTY).unwrap().is_empty());
    }

    #[test]
    fn search_page_without_data_is_a_parse_error() {
        assert!(matches!(parse_search("<html>Just a moment...</html>"), Err(ProviderError::Parse(_))));
        let no_data = r#"<script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{}}}</script>"#;
        assert!(matches!(parse_search(no_data), Err(ProviderError::Parse(_))));
        let broken = r#"<script id="__NEXT_DATA__" type="application/json">{"props":"#;
        assert!(matches!(parse_search(broken), Err(ProviderError::Parse(_))));
    }

    #[test]
    fn search_skips_bad_entries_and_caps_at_twenty() {
        let mut items = vec![
            r#"{"type":"offer","name":"Loose offer","normalizedName":"loose","url":"/nabidka/x/"}"#.to_string(),
            r#"{"type":"product","name":"No slug"}"#.to_string(),
            r#"{"type":"product","name":"Bad slug","normalizedName":"../etc","url":"/vyrobek/x/"}"#.to_string(),
            r#"{"type":"product","name":"Wrong page","normalizedName":"ok","url":"/kategorie/x/"}"#.to_string(),
            r#"{"type":"product","name":5,"normalizedName":"num"}"#.to_string(),
        ];
        for i in 0..30 {
            items.push(format!(
                r#"{{"type":"product","name":"Thing {i}","normalizedName":"thing-{i}","url":"/vyrobek/thing-{i}/","minPrice":-1}}"#
            ));
        }
        let page = format!(
            r#"<script id="__NEXT_DATA__" type="application/json">{{"props":{{"pageProps":{{"data":{{"productsResults":{{"products":[{}]}}}}}}}}}}</script>"#,
            items.join(",")
        );
        let found = parse_search(&page).unwrap();
        assert_eq!(found.len(), MAX_CANDIDATES);
        assert_eq!(found[0].product.id, "thing-0");
        assert_eq!(found[0].price_hint, None, "negative hint is dropped");
    }

    #[test]
    fn product_offers_are_in_hellers_with_shops() {
        let p = parse_product(PRODUCT.as_bytes()).unwrap();
        assert_eq!(p.id, 6_564_785);
        assert_eq!(p.title.as_deref(), Some("AMD Ryzen 5 5600X (100-100000065BOX)"));
        assert_eq!(p.image_url.as_deref(), Some("https://d25-a.sdn.cz/d_25/c_img_gW_c/qUysv5.jpeg"));
        assert_eq!(p.release, Some(date(2020, 11, 6)));
        assert_eq!(p.claimed_offer_count, Some(27));
        assert_eq!(p.offers.len(), 10);
        let first = &p.offers[0];
        assert_eq!(first.merchant, "shop.ekok.cz");
        assert_eq!(first.price, Money::new(345_900, Currency::CZK));
        assert_eq!(first.in_stock, None, "delivery in three days is not 'in stock'");
        assert_eq!(p.offers[1].in_stock, Some(true));
        assert!(first.url.as_deref().unwrap().starts_with("https://www.zbozi.cz/nabidka/"));
        assert!(p.offers.windows(2).all(|w| w[0].price.cents <= w[1].price.cents));
    }

    #[test]
    fn product_without_offers_and_odd_offers() {
        let body = br#"{"product":{"id":7,"cheapestOffers":{"count":0,"offers":[]}}}"#;
        let p = parse_product(body).unwrap();
        assert!(p.offers.is_empty());
        assert_eq!((p.title, p.image_url, p.release), (None, None, None));

        let body = br#"{"product":{"id":7,"image":"//d25-a.sdn.cz/a.jpeg","cheapestOffers":{"offers":[
            {"id":"abc","price":0,"shop":{"displayName":"Zero"}},
            {"id":"def","price":1000,"availability":"out_of_stock","shop":{"displayName":"  "}},
            {"id":"x/y","price":2000},
            {"price":"oops"}]}}}"#;
        let p = parse_product(body).unwrap();
        assert_eq!(p.image_url.as_deref(), Some("https://d25-a.sdn.cz/a.jpeg"));
        assert_eq!(p.offers.len(), 2);
        assert_eq!(p.offers[0].merchant, "unknown shop");
        assert_eq!(p.offers[0].in_stock, Some(false));
        assert_eq!(p.offers[1].url, None, "ids with odd characters give no link");
    }

    #[test]
    fn product_errors_are_parse_errors() {
        assert!(matches!(parse_product(b""), Err(ProviderError::Parse(_))));
        assert!(matches!(parse_product(b"{}"), Err(ProviderError::Parse(_))));
        assert!(matches!(parse_product(br#"{"product":{}}"#), Err(ProviderError::Parse(_))));
        assert!(matches!(parse_product(b"<html>captcha</html>"), Err(ProviderError::Parse(_))));
    }

    #[test]
    fn light_product_gives_id_and_release_day() {
        let (id, release) = parse_product_light(LIGHT.as_bytes()).unwrap();
        assert_eq!(id, 6_564_785);
        assert_eq!(release, Some(date(2020, 11, 6)));
        let (id, release) = parse_product_light(br#"{"product":{"id":9}}"#).unwrap();
        assert_eq!((id, release), (9, None));
    }

    #[test]
    fn trend_points_are_dated_in_prague_and_sorted() {
        let points = parse_trend(TREND.as_bytes()).unwrap();
        assert_eq!(points.len(), 120);
        assert_eq!(points[0].date, date(2024, 3, 1));
        assert_eq!(points[0].lowest, Money::new(329_000, Currency::CZK));
        assert_eq!(points[1].date, date(2024, 4, 1));
        let last = points.last().unwrap();
        assert_eq!(last.date, date(2026, 12, 18));
        assert_eq!(last.lowest, Money::new(345_900, Currency::CZK));
        assert!(points.windows(2).all(|w| w[0].date < w[1].date));
    }

    #[test]
    fn trend_drops_bad_points_and_rejects_foreign_documents() {
        let body = br#"{"pricePoints":[
            {"minPriceHa":0,"date":1709251200},
            {"minPriceHa":500,"date":1711929600},
            {"minPriceHa":600,"date":1711929600},
            {"minPriceHa":700},
            {"minPriceHa":400,"date":1709251200}]}"#;
        let points = parse_trend(body).unwrap();
        assert_eq!(points.len(), 2);
        assert_eq!(points[0].date, date(2024, 3, 1));
        assert_eq!(points[0].lowest.cents, 400);
        assert_eq!(parse_trend(br#"{"pricePoints":[]}"#).unwrap().len(), 0);
        assert!(matches!(parse_trend(b"{}"), Err(ProviderError::Parse(_))));
        assert!(matches!(parse_trend(b""), Err(ProviderError::Parse(_))));
    }

    #[test]
    fn prague_midnight_belongs_to_the_prague_day() {
        // 2020-11-05 23:00 UTC is 2020-11-06 00:00 in Prague (CET); 2025-07-31 22:00 UTC is 08-01 (CEST).
        assert_eq!(date_from_unix(1_604_617_200), Some(date(2020, 11, 6)));
        assert_eq!(date_from_unix(1_753_999_200), Some(date(2025, 8, 1)));
        assert_eq!(date_from_unix(i64::MAX), None);
    }

    #[test]
    fn helpers() {
        assert_eq!(percent_encode("ryzen 5 5600X"), "ryzen%205%205600X");
        assert_eq!(percent_encode("Kč&=/"), "K%C4%8D%26%3D%2F");
        assert!(is_valid_slug("amd-ryzen-5-5600x-100-100000065box"));
        assert!(!is_valid_slug(""));
        assert!(!is_valid_slug("a/b"));
        assert!(!is_valid_slug("Upper"));
        assert!(!is_valid_slug(".."), "dot segments would escape the product path");
        assert!(!is_valid_slug("."));
        assert!(!is_valid_slug("-x"));
        assert!(is_valid_slug("x.."));
        assert_eq!(mpn_from_name("Seagate BarraCuda 2 TB (ST2000DM008)").as_deref(), Some("ST2000DM008"));
        assert_eq!(mpn_from_name("Thing (2 TB)"), None);
        assert_eq!(mpn_from_name("Thing (pro)"), None);
        assert_eq!(mpn_from_name("No parenthesis 1234"), None);
        assert_eq!(stock_flag(Some("in_stock")), Some(true));
        assert_eq!(stock_flag(Some("in_week")), None);
        assert_eq!(stock_flag(Some("out_of_stock")), Some(false));
        assert_eq!(stock_flag(None), None);
    }

    #[test]
    fn today_is_a_plausible_date() {
        assert!(today().year() >= 2025);
    }
}
