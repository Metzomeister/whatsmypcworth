//! Helpers for pulling product and price data out of HTML and text.
//!
//! These are deliberately small and regex/JSON based - no DOM tree is built, which keeps
//! parsing a 500 kB product page well under a millisecond-scale budget.
//!
//! CONTRACT: signatures are fixed; bodies marked `todo!()` are to be implemented.
//! Implementers may add further helpers.

use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;
use wmpcw_model::Currency;

/// Product data found by the generic extractors. Every field is optional.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GenericProduct {
    pub name: Option<String>,
    pub image_url: Option<String>,
    pub mpn: Option<String>,
    pub gtin: Option<String>,
    /// Lowest / single price in hundredths of the currency unit.
    pub low_cents: Option<i64>,
    pub high_cents: Option<i64>,
    pub currency: Option<Currency>,
    pub offer_count: Option<u32>,
    /// Which extractor produced the price: `"json-ld"`, `"microdata"`, `"opengraph"`.
    pub source: &'static str,
}

/// All JSON-LD blocks of a page (`<script type="application/ld+json">`, attributes in any
/// order, e.g. `<script async="" type=...>`), parsed. Blocks that are not valid JSON are
/// skipped; `@graph` arrays and top-level arrays are flattened into the result.
///
/// A block that only fails because of raw control characters inside strings (literal line
/// breaks, which several sites emit) is parsed after replacing them with spaces.
pub fn json_ld_blocks(html: &str) -> Vec<Value> {
    static LD_OPEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)<script\b[^>]*?\btype\s*=\s*["']?\s*application/ld\+json"#).expect("valid regex")
    });
    let mut out = Vec::new();
    for m in LD_OPEN.find_iter(html) {
        let Some(open_end) = tag_end(html, m.start()) else { continue };
        let content_start = open_end + 1;
        let Some(content_end) = find_ascii_ci(html, content_start, "</script") else { continue };
        let Some(raw) = html.get(content_start..content_end) else { continue };
        if let Some(value) = parse_json_lenient(unwrap_script_comment(raw)) {
            flatten_json_ld(value, &mut out);
        }
    }
    out
}

/// Removes `<!-- ... -->` and `<![CDATA[ ... ]]>` wrappers some sites put around inline JSON.
fn unwrap_script_comment(raw: &str) -> &str {
    let mut s = raw.trim();
    for (open, close) in [("<!--", "-->"), ("//<![CDATA[", "//]]>"), ("<![CDATA[", "]]>")] {
        if let Some(rest) = s.strip_prefix(open) {
            s = rest.trim_end().strip_suffix(close).unwrap_or(rest).trim();
        }
    }
    s
}

/// Parses JSON; on failure retries with raw control characters replaced by spaces.
fn parse_json_lenient(raw: &str) -> Option<Value> {
    if let Ok(v) = serde_json::from_str::<Value>(raw) {
        return Some(v);
    }
    if !raw.bytes().any(|b| b < 0x20) {
        return None;
    }
    let cleaned: String = raw.chars().map(|c| if (c as u32) < 0x20 { ' ' } else { c }).collect();
    serde_json::from_str::<Value>(&cleaned).ok()
}

fn flatten_json_ld(value: Value, out: &mut Vec<Value>) {
    match value {
        Value::Array(items) => {
            for item in items {
                flatten_json_ld(item, out);
            }
        }
        Value::Object(mut map) => match map.remove("@graph") {
            Some(graph) => {
                if map.keys().any(|k| k != "@context") {
                    out.push(Value::Object(map));
                }
                flatten_json_ld(graph, out);
            }
            None => out.push(Value::Object(map)),
        },
        other => out.push(other),
    }
}

/// Finds product/offer data in JSON-LD values: the first object that has an `offers` member
/// (object or array; `Offer` or `AggregateOffer`), regardless of its own `@type`
/// (`Product`, `ProductModel`, ...). Prices may be numbers or strings.
///
/// The returned product may lack a price (e.g. an `AggregateOffer` without `lowPrice`).
pub fn product_from_json_ld(blocks: &[Value]) -> Option<GenericProduct> {
    let product = blocks.iter().find_map(|b| find_object_with_offers(b, 0))?;
    let mut out = GenericProduct {
        name: product.get("name").and_then(scalar_string).map(|n| clean_text(&n)).filter(|n| !n.is_empty()),
        image_url: product.get("image").and_then(|v| image_url(v, 0)),
        mpn: product.get("mpn").and_then(scalar_string),
        gtin: ["gtin13", "gtin", "gtin14", "gtin12", "gtin8"]
            .iter()
            .find_map(|k| product.get(*k).and_then(scalar_string)),
        source: "json-ld",
        ..GenericProduct::default()
    };
    if let Some(offers) = product.get("offers") {
        let summary = summarize_ld_offers(offers);
        out.low_cents = summary.low;
        out.high_cents = summary.high;
        out.currency = summary.currency;
        out.offer_count = summary.count;
    }
    Some(out)
}

/// Depth-first (pre-order) search for the first object with an `offers` object or array.
fn find_object_with_offers(value: &Value, depth: usize) -> Option<&Map<String, Value>> {
    if depth > 32 {
        return None;
    }
    match value {
        Value::Object(map) => {
            if matches!(map.get("offers"), Some(Value::Object(_) | Value::Array(_))) {
                return Some(map);
            }
            map.values().find_map(|v| find_object_with_offers(v, depth + 1))
        }
        Value::Array(items) => items.iter().find_map(|v| find_object_with_offers(v, depth + 1)),
        _ => None,
    }
}

#[derive(Default)]
struct LdOffers {
    low: Option<i64>,
    high: Option<i64>,
    currency: Option<Currency>,
    count: Option<u32>,
}

/// Reads an `offers` member: a single `Offer`, an `AggregateOffer` (possibly with nested
/// `offers`), or an array of offers.
fn summarize_ld_offers(offers: &Value) -> LdOffers {
    match offers {
        Value::Object(map) => {
            let mut out = LdOffers {
                low: map.get("lowPrice").and_then(json_price).or_else(|| offer_price(map)),
                high: map.get("highPrice").and_then(json_price),
                currency: offer_currency(map),
                count: map.get("offerCount").and_then(json_count),
            };
            let is_single_offer = map.get("@type").and_then(Value::as_str) == Some("Offer");
            if let Some(nested) = map.get("offers").map(summarize_offer_list) {
                if out.currency.is_none() {
                    out.currency = nested.currency;
                }
                // Nested prices only stand in when they are in the aggregate's currency.
                if nested.currency == out.currency {
                    out.low = out.low.or(nested.low);
                    out.high = out.high.or(nested.high);
                    out.count = out.count.or(nested.count);
                }
            } else if is_single_offer && out.low.is_some() && out.count.is_none() {
                out.count = Some(1);
            }
            out
        }
        Value::Array(_) => summarize_offer_list(offers),
        _ => LdOffers::default(),
    }
}

/// Lowest / highest price and number of priced offers in a list of offers. Only offers in the
/// currency of the first priced offer count.
fn summarize_offer_list(offers: &Value) -> LdOffers {
    let items: Vec<&Map<String, Value>> = match offers {
        Value::Array(items) => items.iter().filter_map(Value::as_object).collect(),
        Value::Object(map) => vec![map],
        _ => Vec::new(),
    };
    let mut out = LdOffers::default();
    let mut count = 0u32;
    for item in items {
        let Some(price) = item.get("lowPrice").and_then(json_price).or_else(|| offer_price(item)) else { continue };
        let currency = offer_currency(item);
        if count == 0 {
            out.currency = currency;
        } else if currency.is_some() && currency != out.currency {
            continue;
        }
        count = count.saturating_add(1);
        out.low = Some(out.low.map_or(price, |l| l.min(price)));
        let high = item.get("highPrice").and_then(json_price).unwrap_or(price);
        out.high = Some(out.high.map_or(high, |h| h.max(high)));
    }
    if count > 0 {
        out.count = Some(count);
    }
    out
}

/// `price` of an offer, or the price in its `priceSpecification`.
fn offer_price(map: &Map<String, Value>) -> Option<i64> {
    map.get("price").and_then(json_price).or_else(|| match map.get("priceSpecification")? {
        Value::Object(s) => s.get("price").and_then(json_price),
        Value::Array(list) => {
            list.iter().filter_map(Value::as_object).find_map(|s| s.get("price").and_then(json_price))
        }
        _ => None,
    })
}

fn offer_currency(map: &Map<String, Value>) -> Option<Currency> {
    map.get("priceCurrency").and_then(Value::as_str).and_then(Currency::parse).or_else(|| {
        let spec = match map.get("priceSpecification")? {
            Value::Array(list) => list.first()?,
            other => other,
        };
        spec.get("priceCurrency").and_then(Value::as_str).and_then(Currency::parse)
    })
}

/// A JSON price (number or string) in hundredths; `None` unless positive.
fn json_price(value: &Value) -> Option<i64> {
    let cents = match value {
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.checked_mul(100)?,
            None => {
                let scaled = (n.as_f64()? * 100.0).round();
                if !scaled.is_finite() || scaled.abs() >= 9.0e15 {
                    return None;
                }
                scaled as i64
            }
        },
        Value::String(s) => machine_price(s)?,
        _ => return None,
    };
    (cents > 0).then_some(cents)
}

/// A machine-readable price (`"142.53"`, `"26980"`: schema.org style, `.` is the decimal
/// separator, three or more decimals are rounded); anything else is parsed as human-written
/// text with [`parse_price`].
fn machine_price(text: &str) -> Option<i64> {
    let t = text.trim();
    let (int_part, frac_part) = t.split_once('.').unwrap_or((t, ""));
    let machine = !int_part.is_empty()
        && int_part.len() <= 15
        && int_part.bytes().all(|b| b.is_ascii_digit())
        && frac_part.bytes().all(|b| b.is_ascii_digit())
        && !(t.contains('.') && frac_part.is_empty());
    if !machine {
        return parse_price(t);
    }
    let int: i64 = int_part.parse().ok()?;
    let mut digits = frac_part.bytes().map(|b| i64::from(b - b'0'));
    let d1 = digits.next().unwrap_or(0);
    let d2 = digits.next().unwrap_or(0);
    let round_up = digits.next().is_some_and(|d3| d3 >= 5);
    int.checked_mul(100)?.checked_add(d1 * 10 + d2 + i64::from(round_up))
}

fn json_count(value: &Value) -> Option<u32> {
    match value {
        Value::Number(n) => n.as_u64().and_then(|c| u32::try_from(c).ok()),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// A string or number as trimmed text (`None` when empty).
fn scalar_string(value: &Value) -> Option<String> {
    let s = match value {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    (!s.is_empty()).then_some(s)
}

/// `image` may be a URL, an `ImageObject`, or an array of either.
fn image_url(value: &Value, depth: usize) -> Option<String> {
    if depth > 4 {
        return None;
    }
    match value {
        Value::String(s) => Some(decode_entities(s.trim())).filter(|s| !s.is_empty()),
        Value::Array(items) => items.iter().find_map(|v| image_url(v, depth + 1)),
        Value::Object(map) => {
            ["url", "contentUrl"].iter().find_map(|k| map.get(*k).and_then(|v| image_url(v, depth + 1)))
        }
        _ => None,
    }
}

/// Decodes entities and collapses whitespace.
fn clean_text(text: &str) -> String {
    decode_entities(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Generic extraction in order of trust: JSON-LD, then schema.org microdata
/// (`itemprop="lowPrice" | "price" | "priceCurrency" | "offerCount"`, value in `content=` or
/// element text), then OpenGraph / product meta tags (`og:price:amount`,
/// `product:price:amount`, `og:price:currency`, `og:title`, `og:image`).
/// Fields missing from the winning source are filled from the later ones.
/// Returns `None` when no price was found.
///
/// The winning source is the first one with a price. Name, picture, MPN, GTIN and currency are
/// filled from the other sources; the highest price and the offer count only from a source
/// that reports the same lowest price (or none).
pub fn extract_generic(html: &str) -> Option<GenericProduct> {
    let sources = [product_from_json_ld(&json_ld_blocks(html)), microdata(html), opengraph(html)];
    let winner_index = sources.iter().position(|s| s.as_ref().is_some_and(|p| p.low_cents.is_some()))?;
    let mut winner = sources.get(winner_index)?.clone()?;
    for (i, other) in sources.iter().enumerate() {
        let Some(other) = other else { continue };
        if i == winner_index {
            continue;
        }
        winner.name = winner.name.or_else(|| other.name.clone());
        winner.image_url = winner.image_url.or_else(|| other.image_url.clone());
        winner.mpn = winner.mpn.or_else(|| other.mpn.clone());
        winner.gtin = winner.gtin.or_else(|| other.gtin.clone());
        winner.currency = winner.currency.or(other.currency);
        if other.low_cents.is_none() || other.low_cents == winner.low_cents {
            winner.high_cents = winner.high_cents.or(other.high_cents);
            winner.offer_count = winner.offer_count.or(other.offer_count);
        }
    }
    Some(winner)
}

/// schema.org microdata: price fields plus image / mpn / gtin (not `name`, which is shared with
/// breadcrumbs and ratings). `None` when none of these properties occurs.
fn microdata(html: &str) -> Option<GenericProduct> {
    static ITEMPROP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)\bitemprop\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#).expect("valid regex"));
    let mut out = GenericProduct { source: "microdata", ..GenericProduct::default() };
    let mut price = None;
    let mut found = false;
    for caps in ITEMPROP.captures_iter(html) {
        let Some(whole) = caps.get(0) else { continue };
        let props = caps.get(1).or_else(|| caps.get(2)).or_else(|| caps.get(3)).map_or("", |m| m.as_str());
        for prop in props.split_whitespace() {
            let prop = prop.to_ascii_lowercase();
            if !matches!(
                prop.as_str(),
                "lowprice"
                    | "price"
                    | "highprice"
                    | "pricecurrency"
                    | "offercount"
                    | "image"
                    | "mpn"
                    | "gtin13"
                    | "gtin"
            ) {
                continue;
            }
            let Some(tag_start) = html.get(..whole.start()).and_then(|h| h.rfind('<')) else { continue };
            let Some(end) = tag_end(html, tag_start) else { continue };
            let Some(tag) = html.get(tag_start..=end) else { continue };
            let attrs = parse_attributes(tag);
            let attr = |name: &str| attrs.iter().find(|(n, _)| n == name).map(|(_, v)| decode_entities(v));
            found = true;
            if prop == "image" {
                if out.image_url.is_none() {
                    out.image_url =
                        attr("content").or_else(|| attr("src")).or_else(|| attr("href")).filter(|s| !s.is_empty());
                }
                continue;
            }
            // `content=` holds a machine-readable value; element text is human-written.
            let (value, machine) = match attr("content") {
                Some(v) => (v, true),
                None => (element_text(html, tag_start, end), false),
            };
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            let as_price = |v: &str| if machine { machine_price(v) } else { parse_price(v) }.filter(|c| *c > 0);
            match prop.as_str() {
                "lowprice" if out.low_cents.is_none() => out.low_cents = as_price(value),
                "price" if price.is_none() => price = as_price(value),
                "highprice" if out.high_cents.is_none() => out.high_cents = as_price(value),
                "pricecurrency" if out.currency.is_none() => out.currency = Currency::parse(value),
                "offercount" if out.offer_count.is_none() => out.offer_count = value.parse().ok(),
                "mpn" if out.mpn.is_none() => out.mpn = Some(value.to_string()),
                "gtin13" | "gtin" if out.gtin.is_none() => out.gtin = Some(value.to_string()),
                _ => {}
            }
        }
    }
    out.low_cents = out.low_cents.or(price);
    found.then_some(out)
}

/// Text of the element whose start tag spans `tag_start..=tag_end`: up to its closing tag, at
/// most 400 bytes. Void elements (`<meta>`, `<link>`, `<img>` ...) and self-closed tags have no
/// text: what follows them belongs to other elements.
fn element_text(html: &str, tag_start: usize, tag_end: usize) -> String {
    let name: String = html
        .get(tag_start + 1..)
        .unwrap_or("")
        .chars()
        .take_while(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase();
    let self_closed = html.get(..tag_end).is_some_and(|h| h.ends_with('/'));
    if self_closed
        || matches!(
            name.as_str(),
            "meta" | "link" | "img" | "input" | "br" | "hr" | "source" | "area" | "base" | "col" | "embed" | "wbr"
        )
    {
        return String::new();
    }
    let from = tag_end + 1;
    let close = find_ascii_ci(html, from, &format!("</{name}")).unwrap_or(html.len());
    let mut to = close.min(from.saturating_add(400)).min(html.len());
    while to > from && !html.is_char_boundary(to) {
        to -= 1;
    }
    html.get(from..to).map(strip_tags).unwrap_or_default()
}

/// OpenGraph / product meta tags. `None` when none of them is present.
fn opengraph(html: &str) -> Option<GenericProduct> {
    let amount = meta_content(html, "og:price:amount").or_else(|| meta_content(html, "product:price:amount"));
    let currency = meta_content(html, "og:price:currency").or_else(|| meta_content(html, "product:price:currency"));
    let name = meta_content(html, "og:title").map(|t| clean_text(&t)).filter(|t| !t.is_empty());
    let image = ["og:image", "og:image:secure_url", "og:image:url"]
        .iter()
        .find_map(|p| meta_content(html, p))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if amount.is_none() && currency.is_none() && name.is_none() && image.is_none() {
        return None;
    }
    Some(GenericProduct {
        name,
        image_url: image,
        low_cents: amount.as_deref().and_then(machine_price).filter(|c| *c > 0),
        currency: currency.as_deref().and_then(Currency::parse),
        source: "opengraph",
        ..GenericProduct::default()
    })
}

/// Content of `<meta property="..." content="...">` or `<meta name="..." content="...">`
/// (attribute order and quote style may vary). HTML entities are decoded.
///
/// The property name is compared case-insensitively; the first matching tag wins.
pub fn meta_content(html: &str, property: &str) -> Option<String> {
    static META: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<meta\b").expect("valid regex"));
    let property = property.trim();
    let wanted = property.to_ascii_lowercase();
    for m in META.find_iter(html) {
        let Some(end) = tag_end(html, m.start()) else { continue };
        let Some(tag) = html.get(m.start()..=end) else { continue };
        if !tag.to_ascii_lowercase().contains(&wanted) {
            continue;
        }
        let attrs = parse_attributes(tag);
        let is_match =
            attrs.iter().any(|(n, v)| (n == "property" || n == "name") && v.trim().eq_ignore_ascii_case(property));
        if is_match && let Some((_, content)) = attrs.iter().find(|(n, _)| n == "content") {
            return Some(decode_entities(content));
        }
    }
    None
}

/// Attributes of one start tag (`<meta a="1" b='2' c=3 d>`): names lower-cased, values raw.
fn parse_attributes(tag: &str) -> Vec<(String, String)> {
    static ATTR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"([^\s=/<>"']+)\s*(?:=\s*(?:"([^"]*)"|'([^']*)'|([^\s>"']+)))?"#).expect("valid regex")
    });
    let body = tag.trim_start_matches('<');
    // Skip the tag name.
    let body = body.find(|c: char| c.is_whitespace() || c == '/' || c == '>').and_then(|i| body.get(i..)).unwrap_or("");
    ATTR.captures_iter(body)
        .filter_map(|c| {
            let name = c.get(1)?.as_str().to_ascii_lowercase();
            let value = c.get(2).or_else(|| c.get(3)).or_else(|| c.get(4)).map_or("", |m| m.as_str());
            Some((name, value.to_string()))
        })
        .collect()
}

/// Byte index of the `>` that closes the tag starting at `start`; quoted attribute values
/// (a quote right after `=`) may contain `>`.
fn tag_end(html: &str, start: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    let mut last_non_space = 0u8;
    for (i, &b) in html.as_bytes().iter().enumerate().skip(start) {
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                    last_non_space = b;
                }
            }
            None => {
                if b == b'>' {
                    return Some(i);
                }
                if (b == b'"' || b == b'\'') && last_non_space == b'=' {
                    quote = Some(b);
                }
                if !b.is_ascii_whitespace() {
                    last_non_space = b;
                }
            }
        }
    }
    None
}

/// ASCII-case-insensitive search for the ASCII `needle` in `haystack` from byte offset `from`.
fn find_ascii_ci(haystack: &str, from: usize, needle: &str) -> Option<usize> {
    let hay = haystack.as_bytes().get(from..)?;
    let needle = needle.as_bytes();
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w.eq_ignore_ascii_case(needle)).map(|i| from + i)
}

/// Parses a human-written price into hundredths: `"1.234,56 €"`, `"$1,234.56"`, `"1 234,56"`,
/// `"¥45,980"`, `"1'234.50"`, `"279,-"`, `"279"`, `"4,674元"`. The decimal separator is
/// inferred: a `.` or `,` followed by exactly 1-2 digits at the end is the decimal separator,
/// everything else is grouping. Returns `None` when there are no digits.
///
/// Grouping by spaces (also U+00A0, U+202F, U+2009) and apostrophes is only accepted before a
/// group of exactly three digits; full-width digits are understood; `".99"` means 0.99. Only
/// the first number in the text is read; signs are ignored.
pub fn parse_price(text: &str) -> Option<i64> {
    let chars: Vec<char> = text.chars().map(fullwidth_to_ascii).collect();
    let first = chars.iter().position(char::is_ascii_digit)?;
    let mut token: Vec<char> = Vec::with_capacity(24);
    // ".99" / ",50" without an integer part.
    if let Some(sep @ ('.' | ',')) = first.checked_sub(1).and_then(|i| chars.get(i)).copied() {
        let before = first.checked_sub(2).and_then(|i| chars.get(i));
        if !before.is_some_and(char::is_ascii_digit) {
            token.push('0');
            token.push(sep);
        }
    }
    let mut i = first;
    while let Some(&c) = chars.get(i) {
        if c.is_ascii_digit() {
            token.push(c);
            i += 1;
            continue;
        }
        if !is_price_separator(c) {
            break;
        }
        let run = chars.iter().skip(i + 1).take_while(|d| d.is_ascii_digit()).count();
        if run == 0 {
            break;
        }
        if c == '.' || c == ',' {
            token.push(c);
            token.extend(chars.iter().skip(i + 1).take(run));
            i += 1 + run;
            // Another `.`/`,` group follows (`1,23,456.00`): this one was grouping too.
            let more = matches!(chars.get(i), Some('.' | ',')) && chars.get(i + 1).is_some_and(char::is_ascii_digit);
            if run != 3 && !more {
                // A decimal part (or an unusual group): the number ends here.
                break;
            }
            continue;
        }
        // Space-like or apostrophe: only a thousands separator before exactly three digits.
        if run != 3 {
            break;
        }
        token.push(c);
        i += 1;
    }

    let decimal_at = token
        .iter()
        .rposition(|c| !c.is_ascii_digit())
        .filter(|&p| matches!(token.get(p), Some('.' | ',')) && (1..=2).contains(&(token.len() - p - 1)));
    let (int_part, frac_part) = match decimal_at {
        Some(p) => (token.get(..p).unwrap_or(&[]), token.get(p + 1..).unwrap_or(&[])),
        None => (&token[..], &[][..]),
    };
    let mut int: i64 = 0;
    for d in int_part.iter().filter_map(|c| c.to_digit(10)) {
        int = int.checked_mul(10)?.checked_add(i64::from(d))?;
    }
    let mut frac: i64 = 0;
    for (n, d) in frac_part.iter().filter_map(|c| c.to_digit(10)).enumerate() {
        frac += i64::from(d) * if n == 0 { 10 } else { 1 };
    }
    int.checked_mul(100)?.checked_add(frac)
}

fn is_price_separator(c: char) -> bool {
    matches!(c, '.' | ',' | '\'' | '\u{2019}' | ' ' | '\u{a0}' | '\u{202f}' | '\u{2009}')
}

fn fullwidth_to_ascii(c: char) -> char {
    match c {
        '\u{ff10}'..='\u{ff19}' => char::from_u32(c as u32 - 0xff10 + u32::from(b'0')).unwrap_or(c),
        '\u{ff0c}' => ',',
        '\u{ff0e}' => '.',
        _ => c,
    }
}

/// Decodes the HTML entities that occur in titles and attributes
/// (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&#39;`, `&apos;`, `&nbsp;`, `&euro;`, numeric `&#NNN;` / `&#xHH;`).
///
/// Further named entities of HTML 4 (Latin-1 letters such as `&uuml;`, typographic punctuation)
/// are decoded as well; unknown entities and entities without `;` are left as they are.
pub fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(rest.get(..amp).unwrap_or(""));
        let after = rest.get(amp + 1..).unwrap_or("");
        let end = after.char_indices().take(33).find(|&(_, c)| c == ';' || c == '&' || c.is_whitespace());
        let decoded = match end {
            Some((end, ';')) => after.get(..end).and_then(decode_entity).map(|c| (c, end + 1)),
            _ => None,
        };
        match decoded {
            Some((c, consumed)) => {
                out.push(c);
                rest = after.get(consumed..).unwrap_or("");
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// One entity body without `&` and `;` (`amp`, `#39`, `#x2714`).
fn decode_entity(name: &str) -> Option<char> {
    if let Some(num) = name.strip_prefix('#') {
        let code = match num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => num.parse::<u32>().ok()?,
        };
        return Some(numeric_char(code));
    }
    let c = match name {
        "amp" | "AMP" => '&',
        "lt" | "LT" => '<',
        "gt" | "GT" => '>',
        "quot" | "QUOT" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "euro" => '\u{20ac}',
        "yen" => '\u{a5}',
        "pound" => '\u{a3}',
        "cent" => '\u{a2}',
        "curren" => '\u{a4}',
        "copy" => '\u{a9}',
        "reg" => '\u{ae}',
        "trade" => '\u{2122}',
        "hellip" => '\u{2026}',
        "ndash" => '\u{2013}',
        "mdash" => '\u{2014}',
        "lsquo" => '\u{2018}',
        "rsquo" => '\u{2019}',
        "sbquo" => '\u{201a}',
        "ldquo" => '\u{201c}',
        "rdquo" => '\u{201d}',
        "bdquo" => '\u{201e}',
        "laquo" => '\u{ab}',
        "raquo" => '\u{bb}',
        "lsaquo" => '\u{2039}',
        "rsaquo" => '\u{203a}',
        "bull" => '\u{2022}',
        "middot" => '\u{b7}',
        "deg" => '\u{b0}',
        "plusmn" => '\u{b1}',
        "micro" => '\u{b5}',
        "para" => '\u{b6}',
        "sect" => '\u{a7}',
        "shy" => '\u{ad}',
        "iexcl" => '\u{a1}',
        "iquest" => '\u{bf}',
        "brvbar" => '\u{a6}',
        "uml" => '\u{a8}',
        "ordf" => '\u{aa}',
        "not" => '\u{ac}',
        "macr" => '\u{af}',
        "sup1" => '\u{b9}',
        "sup2" => '\u{b2}',
        "sup3" => '\u{b3}',
        "acute" => '\u{b4}',
        "cedil" => '\u{b8}',
        "ordm" => '\u{ba}',
        "frac14" => '\u{bc}',
        "frac12" => '\u{bd}',
        "frac34" => '\u{be}',
        "ensp" => '\u{2002}',
        "emsp" => '\u{2003}',
        "thinsp" => '\u{2009}',
        "zwnj" => '\u{200c}',
        "zwj" => '\u{200d}',
        "lrm" => '\u{200e}',
        "rlm" => '\u{200f}',
        "dagger" => '\u{2020}',
        "Dagger" => '\u{2021}',
        "permil" => '\u{2030}',
        "prime" => '\u{2032}',
        "Prime" => '\u{2033}',
        "larr" => '\u{2190}',
        "uarr" => '\u{2191}',
        "rarr" => '\u{2192}',
        "darr" => '\u{2193}',
        "harr" => '\u{2194}',
        "lArr" => '\u{21d0}',
        "rArr" => '\u{21d2}',
        "hArr" => '\u{21d4}',
        "OElig" => '\u{152}',
        "oelig" => '\u{153}',
        "Scaron" => '\u{160}',
        "scaron" => '\u{161}',
        "Yuml" => '\u{178}',
        "fnof" => '\u{192}',
        "circ" => '\u{2c6}',
        "tilde" => '\u{2dc}',
        _ => {
            let index = LATIN1_LETTERS.iter().position(|n| *n == name)?;
            return char::from_u32(0xc0 + u32::try_from(index).ok()?);
        }
    };
    Some(c)
}

/// Entity names of U+00C0..=U+00FF in order.
const LATIN1_LETTERS: [&str; 64] = [
    "Agrave", "Aacute", "Acirc", "Atilde", "Auml", "Aring", "AElig", "Ccedil", "Egrave", "Eacute", "Ecirc", "Euml",
    "Igrave", "Iacute", "Icirc", "Iuml", "ETH", "Ntilde", "Ograve", "Oacute", "Ocirc", "Otilde", "Ouml", "times",
    "Oslash", "Ugrave", "Uacute", "Ucirc", "Uuml", "Yacute", "THORN", "szlig", "agrave", "aacute", "acirc", "atilde",
    "auml", "aring", "aelig", "ccedil", "egrave", "eacute", "ecirc", "euml", "igrave", "iacute", "icirc", "iuml",
    "eth", "ntilde", "ograve", "oacute", "ocirc", "otilde", "ouml", "divide", "oslash", "ugrave", "uacute", "ucirc",
    "uuml", "yacute", "thorn", "yuml",
];

/// A numeric character reference with the HTML5 replacements: C1 controls are read as
/// windows-1252 (`&#128;` is the euro sign); NUL, surrogates and out-of-range values become U+FFFD.
fn numeric_char(code: u32) -> char {
    const C1: [char; 32] = [
        '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}', '\u{2021}', '\u{2c6}',
        '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}', '\u{17d}', '\u{8f}', '\u{90}', '\u{2018}', '\u{2019}',
        '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}', '\u{2014}', '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}',
        '\u{153}', '\u{9d}', '\u{17e}', '\u{178}',
    ];
    match code {
        0 => '\u{fffd}',
        0x80..=0x9f => C1.get((code - 0x80) as usize).copied().unwrap_or('\u{fffd}'),
        _ => char::from_u32(code).unwrap_or('\u{fffd}'),
    }
}

/// Removes tags, decodes entities and collapses whitespace: `"<b>Ryzen&nbsp;5</b> 5600X"` -> `"Ryzen 5 5600X"`.
///
/// Comments and the contents of `<script>` / `<style>` elements are removed too; block-level
/// tags (`<br>`, `<p>`, `<div>`, `<td>`, `<li>` ...) separate words.
pub fn strip_tags(html: &str) -> String {
    static INVISIBLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?is)<!--.*?-->|<script\b.*?</script\s*>|<style\b.*?</style\s*>").expect("valid regex")
    });
    let visible = INVISIBLE.replace_all(html, " ");
    let mut text = String::with_capacity(visible.len());
    let mut i = 0;
    while let Some(rest) = visible.get(i..) {
        let Some(c) = rest.chars().next() else { break };
        let starts_tag = c == '<'
            && rest.as_bytes().get(1).is_some_and(|&b| b.is_ascii_alphabetic() || b == b'/' || b == b'!' || b == b'?');
        if starts_tag && let Some(end) = tag_end(&visible, i) {
            let name: String = rest
                .chars()
                .skip(1)
                .skip_while(|&c| c == '/')
                .take_while(char::is_ascii_alphanumeric)
                .collect::<String>()
                .to_ascii_lowercase();
            if is_block_tag(&name) {
                text.push(' ');
            }
            i = end + 1;
            continue;
        }
        text.push(c);
        i += c.len_utf8();
    }
    clean_text(&text)
}

fn is_block_tag(name: &str) -> bool {
    matches!(
        name,
        "br" | "p"
            | "div"
            | "td"
            | "th"
            | "tr"
            | "li"
            | "ul"
            | "ol"
            | "dl"
            | "dt"
            | "dd"
            | "table"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "nav"
            | "aside"
            | "main"
            | "hr"
            | "option"
            | "title"
            | "head"
            | "body"
            | "html"
            | "form"
            | "button"
            | "label"
            | "select"
            | "textarea"
            | "blockquote"
            | "pre"
            | "figure"
            | "figcaption"
            | "img"
    )
}

/// Returns the balanced JSON value (object or array) that starts at the first `{` or `[`
/// at or after byte offset `start`, honouring strings and escapes. Useful for
/// `var chart_data = {...};` and `offers: [...]` inside inline scripts.
///
/// Single-quoted strings (JavaScript object literals) are honoured too. Returns `None` when the
/// value is not closed or its brackets do not match.
pub fn balanced_json(text: &str, start: usize) -> Option<&str> {
    let bytes = text.as_bytes();
    let open = start + bytes.get(start..)?.iter().position(|&b| b == b'{' || b == b'[')?;
    let mut stack: Vec<u8> = Vec::new();
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate().skip(open) {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'{' => stack.push(b'}'),
            b'[' => stack.push(b']'),
            b'}' | b']' => {
                if stack.pop() != Some(b) {
                    return None;
                }
                if stack.is_empty() {
                    return text.get(open..=i);
                }
            }
            _ => {}
        }
    }
    None
}
