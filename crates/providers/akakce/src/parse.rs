//! Parsers for Akakçe pages. Pure functions over page text, so they can be tested on fixtures.
//!
//! * search page `/arama/?q=...`: the result list is the `props` attribute of the Astro island
//!   whose `component-export` is `SearchWrapper` (HTML-escaped JSON in Astro's `[type, value]`
//!   serialisation);
//! * product page `/<category>/en-ucuz-<slug>-fiyati,<id>.html`: a JSON-LD `Product` with an
//!   `AggregateOffer` (`lowPrice`, `highPrice`, `offerCount` and the ten cheapest offers) and the
//!   server-rendered price-change table `table.graph_table` covering about the last six months.

use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;
use wmpcw_core::ProviderError;
use wmpcw_core::extract::{decode_entities, json_ld_blocks, parse_price, strip_tags};
use wmpcw_model::{Currency, Date, HistoryPoint, Money, Offer, ProductCandidate, ProductRef};

/// Provider id used in every [`ProductRef`] of this crate.
pub const PROVIDER_ID: &str = "akakce";
/// Scheme and host of the Turkish site (the only country Akakçe serves).
pub const ORIGIN: &str = "https://www.akakce.com";
/// Turkish lira.
pub const TRY: Currency = Currency::from_code(*b"TRY");
/// Most candidates a search returns.
pub const MAX_CANDIDATES: usize = 20;

/// A product page address: optional `www.`, a category path (one to three segments), and `,<id>.html` at the end.
static PRODUCT_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:https?://)?(?:www\.)?akakce\.com((?:/[a-z0-9_-]+){1,3}/[^/?#\s]+,([0-9]{1,15})\.html)(?:[?#]\S*)?$",
    )
    .expect("valid regex")
});
/// The `props` attribute of the search result island.
static ASTRO_ISLAND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<astro-island\b[^>]*>").expect("valid regex"));
static SEARCH_EXPORT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\scomponent-export="SearchWrapper""#).expect("valid regex"));
static PROPS_ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\sprops="([^"]*)""#).expect("valid regex"));
/// The price-change table; `graph_table` may be one of several classes.
static GRAPH_TABLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)<table\b[^>]*\bclass="(?:[^"]*\s)?graph_table(?:\s[^"]*)?"[^>]*>(.*?)</table>"#)
        .expect("valid regex")
});
static TABLE_ROW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<tr\b[^>]*>(.*?)</tr>").expect("valid regex"));
static TABLE_CELL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<td\b[^>]*>(.*?)</td>").expect("valid regex"));
static DOTTED_DATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*([0-9]{1,2})\.([0-9]{1,2})\.([0-9]{4})\s*$").expect("valid regex"));
/// `Bugün (19.12.2026)` in the summary line under the table: the day the page was rendered.
static PAGE_TODAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)class="table_info"[^>]*>\s*Bugün\s*\(([0-9]{1,2})\.([0-9]{1,2})\.([0-9]{4})\)"#)
        .expect("valid regex")
});
/// HTML comments; React/Astro put empty ones (`<!-- -->`) between the parts of a price.
static COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").expect("valid regex"));
static CANONICAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<link\b[^>]*\brel="canonical"[^>]*\bhref="([^"]+)""#).expect("valid regex"));

/// Recognises an Akakçe product page address and returns `(id, canonical address)`.
///
/// The canonical address always uses `https://www.akakce.com` and drops query and fragment.
pub fn product_url(url: &str) -> Option<(String, String)> {
    let caps = PRODUCT_URL.captures(url.trim())?;
    let path = caps.get(1)?.as_str();
    let id = caps.get(2)?.as_str().trim_start_matches('0');
    if id.is_empty() {
        return None;
    }
    Some((id.to_string(), format!("{ORIGIN}{path}")))
}

/// The search address for a free-text query (form encoding: spaces become `+`).
pub fn search_url(text: &str) -> String {
    let mut url = String::with_capacity(ORIGIN.len() + 12 + text.len() * 3);
    url.push_str(ORIGIN);
    url.push_str("/arama/?q=");
    for byte in text.trim().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => url.push(char::from(byte)),
            b' ' => url.push('+'),
            other => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                url.push('%');
                url.push(char::from(HEX[usize::from(other >> 4)]));
                url.push(char::from(HEX[usize::from(other & 0x0f)]));
            }
        }
    }
    url
}

/// Undoes Astro's prop serialisation: every value is `[type, value]`; type 0 is a plain value
/// (objects hold serialised values again), type 1 an array of serialised values. Other types
/// (dates, maps, URLs ...) are returned as their raw inner value.
pub fn astro_decode(value: &Value) -> Value {
    match value {
        Value::Array(pair) if pair.len() == 2 => match (pair.first().and_then(Value::as_u64), pair.get(1)) {
            (Some(0), Some(Value::Object(map))) => {
                Value::Object(map.iter().map(|(k, v)| (k.clone(), astro_decode(v))).collect())
            }
            (Some(0), Some(plain)) => plain.clone(),
            (Some(1), Some(Value::Array(items))) => Value::Array(items.iter().map(astro_decode).collect()),
            (Some(_), Some(raw)) => raw.clone(),
            _ => value.clone(),
        },
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), astro_decode(v))).collect()),
        other => other.clone(),
    }
}

/// Parses the search result page into at most [`MAX_CANDIDATES`] candidates in the platform's
/// order. Entries that are not product pages (single marketplace listings without an address)
/// are left out. A page that reports no results gives an empty list.
pub fn parse_search(html: &str) -> Result<Vec<ProductCandidate>, ProviderError> {
    // The attributes of the island tag may come in any order.
    let props = ASTRO_ISLAND
        .find_iter(html)
        .map(|tag| tag.as_str())
        .filter(|tag| SEARCH_EXPORT.is_match(tag))
        .find_map(|tag| PROPS_ATTRIBUTE.captures(tag).and_then(|c| c.get(1)))
        .ok_or_else(|| ProviderError::parse("akakce search: no SearchWrapper island"))?;
    let json: Value = serde_json::from_str(&decode_entities(props.as_str()))
        .map_err(|e| ProviderError::Parse(format!("akakce search: island props are not JSON ({e})")))?;
    let data = astro_decode(&json);
    let search_data = data
        .get("searchData")
        .filter(|v| v.is_object())
        .ok_or_else(|| ProviderError::parse("akakce search: no searchData"))?;
    // "No results" pages carry only `metadata`.
    let Some(list) = search_data.get("productList") else {
        return Ok(Vec::new());
    };
    let Some(products) = list.get("products").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    // Entries with a price chart (`hasGraph`) are real catalogue products; the ones without are mostly
    // assembled PCs and marketplace listings that mention the component. A stable sort puts the
    // charted ones first, so that they are not pushed out by the cap; the platform's order stays
    // within each group.
    let mut found: Vec<(bool, ProductCandidate)> = products
        .iter()
        .filter_map(|item| {
            let has_graph = item.get("hasGraph").and_then(Value::as_bool).unwrap_or(false);
            candidate(item).map(|c| (has_graph, c))
        })
        .collect();
    found.sort_by_key(|(has_graph, _)| !*has_graph);
    Ok(found.into_iter().map(|(_, c)| c).take(MAX_CANDIDATES).collect())
}

/// One search entry, `None` when it is not a product page.
fn candidate(item: &Value) -> Option<ProductCandidate> {
    let id = match item.get("code")? {
        Value::Number(n) => n.as_u64()?.to_string(),
        Value::String(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => s.clone(),
        _ => return None,
    };
    let path = item.get("url")?.as_str()?;
    // Marketplace listings have no `url`; links elsewhere are no product pages either.
    let (url_id, url) = product_url(&format!("{ORIGIN}{path}"))?;
    if url_id != id {
        return None;
    }
    let title = clean_text(item.get("name")?.as_str()?);
    if title.is_empty() {
        return None;
    }
    let offers = item.get("countOfPrices").and_then(Value::as_u64).unwrap_or(0);
    let price_hint = item
        .get("price")
        .and_then(json_cents)
        .filter(|&cents| cents > 0 && offers > 0)
        .map(|cents| Money::new(cents, TRY));
    let image_url =
        item.get("imageUrl").and_then(Value::as_str).filter(|u| u.starts_with("https://")).map(String::from);
    Some(ProductCandidate {
        product: ProductRef { provider: PROVIDER_ID.to_string(), id, url },
        title,
        image_url,
        price_hint,
        mpn: None,
        gtin: None,
        score: 0,
    })
}

/// Everything read from a product page.
#[derive(Clone, Debug, PartialEq)]
pub struct ProductPage {
    /// Akakçe product id (`sku` of the JSON-LD product, else from the canonical address).
    pub id: Option<String>,
    /// Product name.
    pub title: Option<String>,
    /// Largest product picture.
    pub image_url: Option<String>,
    /// `lowPrice` of the aggregate offer.
    pub low_price: Option<Money>,
    /// `offerCount` of the aggregate offer: how many offers the platform lists in total.
    pub offer_count: Option<u32>,
    /// The new-condition offers listed in the JSON-LD (the platform's cheapest ones).
    pub offers: Vec<Offer>,
    /// Price-change table, oldest first, one point per day.
    pub history: Vec<HistoryPoint>,
    /// The page has a price-change table whose rows could not be read (layout change). The
    /// current price is still usable; the history is not.
    pub history_unreadable: bool,
    /// The day the page was rendered (`Bugün (...)` under the table).
    pub rendered_on: Option<Date>,
}

/// Parses a product page. Fails when the page has no JSON-LD product (not a product page, or the
/// layout changed). The history table is optional (products without a chart have none).
pub fn parse_product(html: &str) -> Result<ProductPage, ProviderError> {
    let blocks = json_ld_blocks(html);
    let product = blocks
        .iter()
        .find(|b| b.get("@type").and_then(Value::as_str) == Some("Product"))
        .ok_or_else(|| ProviderError::parse("akakce product: no JSON-LD Product"))?;

    let id = product
        .get("sku")
        .and_then(|v| match v {
            Value::String(s) => Some(s.trim().to_string()),
            Value::Number(n) => n.as_u64().map(|n| n.to_string()),
            _ => None,
        })
        .filter(|s| !s.is_empty())
        .or_else(|| {
            CANONICAL.captures(html).and_then(|c| c.get(1)).and_then(|m| product_url(m.as_str())).map(|(id, _)| id)
        });
    let title = product.get("name").and_then(Value::as_str).map(clean_text).filter(|t| !t.is_empty());
    let image_url = product_image(product.get("image"));

    let aggregate = product.get("offers");
    let currency_ok = |v: &Value| v.get("priceCurrency").and_then(Value::as_str).is_none_or(|c| c == "TRY");
    let low_price = aggregate
        .filter(|a| currency_ok(a))
        .and_then(|a| a.get("lowPrice").or_else(|| a.get("price")))
        .and_then(json_cents)
        .filter(|&c| c > 0)
        .map(|c| Money::new(c, TRY));
    let offer_count = aggregate.and_then(|a| a.get("offerCount")).and_then(|v| match v {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    });
    let offer_count = offer_count.and_then(|n| u32::try_from(n).ok());
    let offers = match aggregate.and_then(|a| a.get("offers")) {
        Some(Value::Array(items)) => items.iter().filter_map(json_ld_offer).collect(),
        Some(single @ Value::Object(_)) => json_ld_offer(single).into_iter().collect(),
        _ => match aggregate {
            // A single `Offer` instead of an `AggregateOffer`.
            Some(offer) if offer.get("@type").and_then(Value::as_str) == Some("Offer") => {
                json_ld_offer(offer).into_iter().collect()
            }
            _ => Vec::new(),
        },
    };

    // A table that cannot be read must not cost the current price: flag it instead of failing.
    let (history, history_unreadable) = match parse_history(html) {
        Ok(points) => (points, false),
        Err(e) => {
            log::warn!("akakce: {e}");
            (Vec::new(), true)
        }
    };
    let rendered_on = PAGE_TODAY.captures(html).and_then(|c| dotted_date(c.get(1)?, c.get(2)?, c.get(3)?));
    Ok(ProductPage { id, title, image_url, low_price, offer_count, offers, history, history_unreadable, rendered_on })
}

/// The picture of a JSON-LD `image` (string, `ImageObject`, or an array of either; from an
/// array the first Akakçe picture, else the first one).
fn product_image(image: Option<&Value>) -> Option<String> {
    let url = match image? {
        Value::String(s) => Some(s.as_str()),
        Value::Object(o) => o.get("contentUrl").or_else(|| o.get("url")).and_then(Value::as_str),
        // Akakçe's own pictures (`cdn.akakce.com`) before shop pictures.
        Value::Array(items) => {
            let mut urls = items.iter().filter_map(|i| product_image(Some(i)));
            let first = urls.next()?;
            if first.starts_with("https://cdn.akakce.com/") {
                return Some(first);
            }
            return Some(urls.find(|u| u.starts_with("https://cdn.akakce.com/")).unwrap_or(first));
        }
        _ => None,
    }?;
    let url = url.trim();
    if url.starts_with("https://") {
        Some(url.to_string())
    } else {
        url.strip_prefix("//").map(|rest| format!("https://{rest}"))
    }
}

/// One JSON-LD offer, `None` for used/refurbished items, other currencies and missing prices.
fn json_ld_offer(offer: &Value) -> Option<Offer> {
    if let Some(condition) = offer.get("itemCondition").and_then(Value::as_str)
        && !condition.ends_with("NewCondition")
    {
        return None;
    }
    if offer.get("priceCurrency").and_then(Value::as_str).is_some_and(|c| c != "TRY") {
        return None;
    }
    let cents = offer.get("price").and_then(json_cents).filter(|&c| c > 0)?;
    let merchant = offer
        .get("seller")
        .and_then(|s| s.get("name"))
        .and_then(Value::as_str)
        .map(clean_text)
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "?".to_string());
    let url = offer.get("url").and_then(Value::as_str).filter(|u| u.starts_with("https://")).map(String::from);
    let in_stock = offer.get("availability").and_then(Value::as_str).and_then(|a| {
        if a.ends_with("/InStock") || a == "InStock" {
            Some(true)
        } else if a.ends_with("OutOfStock") || a.ends_with("SoldOut") || a.ends_with("Discontinued") {
            Some(false)
        } else {
            None
        }
    });
    Some(Offer { merchant, price: Money::new(cents, TRY), url, in_stock })
}

/// Reads the price-change table (`Tarih`, `En Ucuz Fiyat`, ...). Rows are days on which the
/// cheapest price changed, newest first; the result is oldest first with one point per day.
/// No table gives an empty list; a table without a single readable row is a parse error.
pub fn parse_history(html: &str) -> Result<Vec<HistoryPoint>, ProviderError> {
    let Some(table) = GRAPH_TABLE.captures(html).and_then(|c| c.get(1)) else {
        return Ok(Vec::new());
    };
    let mut rows = 0usize;
    let mut points: Vec<HistoryPoint> = Vec::new();
    for row in TABLE_ROW.captures_iter(table.as_str()) {
        let Some(row) = row.get(1) else { continue };
        let mut cells = TABLE_CELL.captures_iter(row.as_str()).filter_map(|c| c.get(1));
        let (Some(date_cell), Some(price_cell)) = (cells.next(), cells.next()) else {
            continue; // header row (`<th>`) or a layout row
        };
        rows += 1;
        let date = DOTTED_DATE
            .captures(&cell_text(date_cell.as_str()))
            .and_then(|c| dotted_date(c.get(1)?, c.get(2)?, c.get(3)?));
        let cents = parse_price(&cell_text(price_cell.as_str())).filter(|&c| c > 0);
        match (date, cents) {
            (Some(date), Some(cents)) => points.push(HistoryPoint { date, lowest: Money::new(cents, TRY) }),
            _ => log::debug!("akakce: unreadable history row skipped"),
        }
    }
    if rows > 0 && points.is_empty() {
        return Err(ProviderError::parse("akakce product: price history rows without date or price"));
    }
    // Newest first on the page. The stable sort keeps a day's newest entry first among that
    // day's entries; `dedup` then keeps exactly that one.
    points.sort_by_key(|p| p.date);
    points.dedup_by_key(|p| p.date);
    Ok(points)
}

/// Text of a table cell. Comments are removed without leaving a gap, so that
/// `5.791<i>,<!-- -->20 TL</i>` reads as `5.791,20 TL`.
fn cell_text(html: &str) -> String {
    strip_tags(&COMMENT.replace_all(html, ""))
}

fn dotted_date(day: regex::Match<'_>, month: regex::Match<'_>, year: regex::Match<'_>) -> Option<Date> {
    let day: i8 = day.as_str().parse().ok()?;
    let month: i8 = month.as_str().parse().ok()?;
    let year: i16 = year.as_str().parse().ok()?;
    Date::new(year, month, day).ok()
}

/// A machine-format number (`6577`, `6935.75`, `"6577.00"`) in hundredths. JSON numbers are
/// read through their shortest decimal representation, never through float arithmetic.
pub fn json_cents(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => decimal_cents(&n.to_string()),
        Value::String(s) => decimal_cents(s.trim()),
        _ => None,
    }
}

/// `"6935.75"` -> 693575, `"16562.6"` -> 1656260, `"6577"` -> 657700, `"1.005"` -> 101 (half up).
/// Only plain decimals with a `.` separator are accepted.
fn decimal_cents(text: &str) -> Option<i64> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty() || !whole.bytes().all(|b| b.is_ascii_digit()) || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let whole: i64 = whole.parse().ok()?;
    let mut digits = fraction.bytes().map(|b| i64::from(b - b'0'));
    let tens = digits.next().unwrap_or(0);
    let ones = digits.next().unwrap_or(0);
    let round_up = digits.next().is_some_and(|d| d >= 5);
    whole.checked_mul(100)?.checked_add(tens * 10 + ones + i64::from(round_up))
}

/// Entity-decoded, whitespace-collapsed text.
fn clean_text(text: &str) -> String {
    decode_entities(text).split_whitespace().collect::<Vec<_>>().join(" ")
}
