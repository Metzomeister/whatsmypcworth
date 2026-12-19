//! Parsers for Pangoly's HTML pages (browse results, product page) and its addresses.
//!
//! Pangoly renders its pages on the server (ASP.NET Core, UTF-8). The markup is regular and the
//! parsers read it with a few anchored regular expressions instead of a DOM.

use regex::Regex;
use std::fmt::Write as _;
use std::sync::LazyLock;
use wmpcw_core::ProviderError;
use wmpcw_core::extract::{decode_entities, meta_content, parse_price, strip_tags};

/// Compiles a regular expression that is part of this source file.
fn re(pattern: &str) -> Regex {
    // The patterns are constants of this file; a typo is caught by the unit tests at once.
    Regex::new(pattern).unwrap_or_else(|e| panic!("invalid built-in regex {pattern:?}: {e}"))
}

// ---------------------------------------------------------------------------------------------
// Browse (search) page

/// One product tile of the browse page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Tile {
    /// Pangoly's product GUID (`data-product`), needed for the price chart.
    pub guid: String,
    /// Last path segment of the product page address.
    pub slug: String,
    pub title: String,
    /// Pangoly's category code (`data-type`: `CPU`, `VGA`, `RAM`, `SSD`, ...).
    pub category: String,
    /// The displayed lowest price as written (`$140`, `CDN$ 179`, `€143`), entities decoded.
    pub price_text: Option<String>,
    /// The lowest price in hundredths (see [`parse_browse`]).
    pub price_cents: Option<i64>,
    /// Full-size product picture.
    pub image_url: Option<String>,
    /// Manufacturer part numbers, comma-separated as Pangoly lists them (`MZ-V7S1T0B/AM, MZ-V7S1T0BW`).
    pub aliases: Option<String>,
}

/// The tile's opening tag; `\bproductItem\b` does not match `productItemBase` or `productItemLink`.
static TILE_START: LazyLock<Regex> = LazyLock::new(|| re(r#"<div\s+class="[^"]*\bproductItem\b[^"]*"[^>]*>"#));
static DATA_ATTR: LazyLock<Regex> = LazyLock::new(|| re(r#"\bdata-([a-z-]+)="([^"]*)""#));
static TILE_PRICE: LazyLock<Regex> = LazyLock::new(|| re(r#"<span\s+title="Price">([^<]*)</span>"#));
static TILE_LINK: LazyLock<Regex> = LazyLock::new(|| re(r#"<a\s+class="productItemLink"\s+href="([^"]+)""#));
static TILE_IMG: LazyLock<Regex> = LazyLock::new(|| re(r#"<img\b[^>]*\bclass="image"[^>]*>"#));
static TILE_HEADER: LazyLock<Regex> = LazyLock::new(|| re(r"<header>([^<]*)"));
static ATTR_SRC: LazyLock<Regex> = LazyLock::new(|| re(r#"\bsrc="([^"]*)""#));
static ATTR_ALT: LazyLock<Regex> = LazyLock::new(|| re(r#"\balt="([^"]*)""#));
static ATTR_HREF: LazyLock<Regex> = LazyLock::new(|| re(r#"\bhref="([^"]*)""#));
/// "3 Products" / "1 Product" above and below the result list.
static RESULT_COUNT: LazyLock<Regex> = LazyLock::new(|| re(r"<strong>\s*([\d,.]+)\s+Products?\s*</strong>"));

/// Parses the browse page (`/en/browse?q=..`): its product tiles in page order.
///
/// An empty list is returned for a page that says "0 Products". A page that has neither tiles nor
/// a result count is not a browse page (Pangoly redirects unknown paths to its home page) and is
/// reported as [`ProviderError::Parse`].
///
/// The tile shows the price rounded to whole units; its `data-counter` attribute holds the same
/// price in hundredths (`13999.0` for `$140`). The exact value is used when both agree.
pub(crate) fn parse_browse(html: &str) -> Result<Vec<Tile>, ProviderError> {
    let starts: Vec<(usize, usize)> = TILE_START.find_iter(html).map(|m| (m.start(), m.end())).collect();
    if starts.is_empty() {
        return match RESULT_COUNT.captures(html).and_then(|c| c.get(1)) {
            Some(count) if count.as_str().trim_start_matches('0').is_empty() => Ok(Vec::new()),
            Some(count) => Err(ProviderError::parse(format!(
                "browse page says {} products but has no product tile",
                count.as_str()
            ))),
            None => Err(ProviderError::parse("no product tiles and no result count (not a browse page)")),
        };
    }
    let mut tiles = Vec::with_capacity(starts.len());
    for (i, &(start, tag_end)) in starts.iter().enumerate() {
        let end = starts.get(i + 1).map_or(html.len(), |&(next, _)| next);
        let (Some(tag), Some(body)) = (html.get(start..tag_end), html.get(tag_end..end)) else { continue };
        if let Some(tile) = parse_tile(tag, body) {
            tiles.push(tile);
        }
    }
    if tiles.is_empty() {
        return Err(ProviderError::parse("product tiles found, but none had an id and a product link"));
    }
    Ok(tiles)
}

/// One tile; `None` when it lacks the product id or the product link (not a product).
fn parse_tile(tag: &str, body: &str) -> Option<Tile> {
    let mut guid = None;
    let mut category = String::new();
    let mut counter = None;
    for c in DATA_ATTR.captures_iter(tag) {
        let (Some(name), Some(value)) = (c.get(1), c.get(2)) else { continue };
        match name.as_str() {
            "product" => guid = Some(value.as_str().trim().to_string()).filter(|g| is_guid(g)),
            "type" => category = decode_entities(value.as_str()).trim().to_string(),
            "counter" => counter = parse_counter(value.as_str()),
            _ => {}
        }
    }
    let guid = guid?;
    let url = TILE_LINK.captures(body).and_then(|c| c.get(1)).map(|m| decode_entities(m.as_str()))?;
    let slug = slug_from_product_url(&url)?;
    let title = TILE_HEADER
        .captures(body)
        .and_then(|c| c.get(1))
        .map(|m| collapse_ws(&decode_entities(m.as_str())))
        .filter(|t| !t.is_empty())?;
    let price_text = TILE_PRICE
        .captures(body)
        .and_then(|c| c.get(1))
        .map(|m| collapse_ws(&decode_entities(m.as_str())))
        .filter(|t| t.bytes().any(|b| b.is_ascii_digit()));
    let shown = price_text.as_deref().and_then(parse_price).filter(|&c| c > 0);
    // `data-counter` is exact; trust it only when it rounds to the displayed whole units.
    let price_cents = match (shown, counter) {
        (Some(shown), Some(exact)) if (exact - shown).abs() <= 50 => Some(exact),
        (shown, _) => shown,
    };
    let img = TILE_IMG.find(body).map(|m| m.as_str());
    let image_url = img
        .and_then(|tag| ATTR_SRC.captures(tag))
        .and_then(|c| c.get(1))
        .map(|m| decode_entities(m.as_str()))
        .filter(|u| u.starts_with("http"));
    let aliases = img
        .and_then(|tag| ATTR_ALT.captures(tag))
        .and_then(|c| c.get(1))
        .map(|m| collapse_ws(&decode_entities(m.as_str())))
        .filter(|a| !a.is_empty());
    Some(Tile { guid, slug, title, category, price_text, price_cents, image_url, aliases })
}

/// `data-counter="13999.0"` -> 13999 (hundredths); `0` means "no price".
fn parse_counter(value: &str) -> Option<i64> {
    let v: f64 = value.trim().parse().ok()?;
    (1.0..1e12).contains(&v).then(|| v.round() as i64)
}

/// Pangoly's GUIDs: 36 characters, hex digits and dashes.
pub(crate) fn is_guid(s: &str) -> bool {
    s.len() == 36 && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

// ---------------------------------------------------------------------------------------------
// Product page

/// What the product page tells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProductPage {
    /// Short product name (`<h1>`), else the long one (`<h2>`).
    pub title: Option<String>,
    /// The product's GUID (`data-pid` of its compare button).
    pub guid: Option<String>,
    /// Full-size picture.
    pub image_url: Option<String>,
    /// Offer rows in page order, only rows with a price.
    pub offers: Vec<RawOffer>,
}

/// One row of the offer table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RawOffer {
    /// Pangoly's store code (`data-st`: `Newegg`, `US` = Amazon.com, `BHPhotoVideo`, `VuugoCA`, ...).
    pub store: String,
    /// Store name as shown (logo `alt`), else the store code.
    pub merchant: String,
    /// The price as written (`$134.00`, `CDN$ 179.99`), entities decoded.
    pub price_text: String,
    pub price_cents: i64,
    /// `Some(true)` "In Stock", `Some(false)` "Out of Stock", `None` when the row says nothing.
    pub in_stock: Option<bool>,
    /// The retailer's product address (affiliate wrappers removed), when the row links to it.
    pub url: Option<String>,
}

static H1: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)<h1>(.*?)</h1>"));
static H2: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)<h2>(.*?)</h2>"));
static COMPARE_PID: LazyLock<Regex> =
    LazyLock::new(|| re(r#"<button\b[^>]*\bbtn-compare\b[^>]*\bdata-pid="([0-9a-fA-F-]{36})""#));
static IMG_RESPONSIVE: LazyLock<Regex> =
    LazyLock::new(|| re(r#"<img\s+class="img-responsive"\s+src="(https://media\.pangoly\.com/[^"]+)""#));
static IMG_THUMB: LazyLock<Regex> = LazyLock::new(|| re(r#"<img\b[^>]*\bsrc="([^"]+)"[^>]*\bclass="thumb-p\b"#));
static PRICE_TABLE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?s)<table\s+class="table table-prices">(.*?)</table>"#));
static ROW: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)<tr\b[^>]*>(.*?)</tr>"));
static PURCHASE_LINK: LazyLock<Regex> = LazyLock::new(|| re(r#"<a\b[^>]*\bclass="detail-purchase[^"]*"[^>]*>"#));
static STORE_CODE: LazyLock<Regex> = LazyLock::new(|| re(r#"\bdata-st="([^"]*)""#));
static STORE_LOGO: LazyLock<Regex> = LazyLock::new(|| re(r#"<img\s+class="am-logo"\s+alt="([^"]*)""#));
static ROW_PRICE: LazyLock<Regex> =
    LazyLock::new(|| re(r#"<a\b[^>]*\bclass="detail-purchase"[^>]*>\s*<strong>([^<]+)</strong>"#));

/// Parses the product page (`/en/product/{slug}`).
///
/// A page without a title and without a product id is not a product page ([`ProviderError::Parse`]).
/// A product page without an offer table yields no offers. Rows without a price (Amazon often
/// shows `-`) and the info rows below an offer (promo codes, "Last updated") are skipped;
/// out-of-stock rows are kept with `in_stock = Some(false)` - they still show a price.
pub(crate) fn parse_product(html: &str) -> Result<ProductPage, ProviderError> {
    let title = [&H1, &H2].iter().find_map(|r| {
        r.captures(html).and_then(|c| c.get(1)).map(|m| strip_tags(m.as_str())).filter(|t| !t.is_empty())
    });
    let guid = COMPARE_PID.captures(html).and_then(|c| c.get(1)).map(|m| m.as_str().to_ascii_lowercase());
    if title.is_none() && guid.is_none() {
        return Err(ProviderError::parse("no product title and no product id (not a product page)"));
    }
    let image_url = meta_content(html, "og:image")
        .filter(|u| u.starts_with("https://media.pangoly.com/"))
        .or_else(|| IMG_RESPONSIVE.captures(html).and_then(|c| c.get(1)).map(|m| decode_entities(m.as_str())))
        .or_else(|| {
            IMG_THUMB
                .captures(html)
                .and_then(|c| c.get(1))
                .map(|m| decode_entities(m.as_str()).replace("_thumb.", "."))
                .filter(|u| u.starts_with("http"))
        });
    let offers = match PRICE_TABLE.captures(html).and_then(|c| c.get(1)) {
        Some(table) => {
            ROW.captures_iter(table.as_str()).filter_map(|c| c.get(1)).filter_map(|r| parse_row(r.as_str())).collect()
        }
        None => Vec::new(),
    };
    Ok(ProductPage { title, guid, image_url, offers })
}

/// One offer row; `None` for info rows and rows without a price.
fn parse_row(row: &str) -> Option<RawOffer> {
    if row.contains("offer-row") {
        return None;
    }
    let link = PURCHASE_LINK.find(row)?.as_str();
    let store = STORE_CODE.captures(link).and_then(|c| c.get(1)).map(|m| decode_entities(m.as_str()))?;
    let price_text =
        ROW_PRICE.captures(row).and_then(|c| c.get(1)).map(|m| collapse_ws(&decode_entities(m.as_str())))?;
    let price_cents = parse_price(&price_text).filter(|&c| c > 0)?;
    let merchant = STORE_LOGO
        .captures(row)
        .and_then(|c| c.get(1))
        .map(|m| collapse_ws(&decode_entities(m.as_str())))
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| store.clone());
    let in_stock = if row.contains("label-danger") {
        Some(false)
    } else if row.contains("label-success") {
        Some(true)
    } else {
        None
    };
    let url = ATTR_HREF.captures(link).and_then(|c| c.get(1)).and_then(|m| merchant_url(&decode_entities(m.as_str())));
    Some(RawOffer { store, merchant, price_text, price_cents, in_stock, url })
}

// ---------------------------------------------------------------------------------------------
// Addresses

static BH_AFFILIATE_SUFFIX: LazyLock<Regex> = LazyLock::new(|| re(r"/BI/\d+/KBID/\d+/?$"));

/// The retailer's own product address behind an offer link.
///
/// Pangoly wraps the links (research notes, verification 1): Newegg rows go through
/// `click.linksynergy.com/...&murl=<encoded url>`, Best Buy and Corsair/MSI through tracking hosts
/// with `u=<encoded url>`, B&H links carry a `/BI/../KBID/..` suffix and Amazon links a `tag=`
/// parameter. The wrapper is removed; any other http(s) link is returned as it is.
// NOTE(terms): this drops Pangoly's affiliate parameters from the shop links shown to the user.
// The links are used to identify the shop's product (and for web-archive look-ups); review whether
// the application should rather keep Pangoly's links when it opens a shop page for the user.
pub(crate) fn merchant_url(href: &str) -> Option<String> {
    let href = href.trim();
    if !(href.starts_with("https://") || href.starts_with("http://")) {
        return None;
    }
    for key in ["murl", "u"] {
        if let Some(inner) = query_param(href, key).map(|v| percent_decode(&v))
            && (inner.starts_with("https://") || inner.starts_with("http://"))
        {
            return Some(inner);
        }
    }
    if let Some(m) = BH_AFFILIATE_SUFFIX.find(href)
        && href.contains("bhphotovideo.com/")
    {
        return href.get(..m.start()).map(str::to_string);
    }
    if host_of(href).is_some_and(|h| h.contains("amazon.")) {
        return Some(remove_query_param(href, "tag"));
    }
    Some(href.to_string())
}

/// Host part of an absolute http(s) address, lower-case.
fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    rest.get(..end).map(|h| h.to_ascii_lowercase())
}

/// Raw (still percent-encoded) value of a query parameter.
fn query_param(url: &str, key: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    let query = query.split('#').next().unwrap_or(query);
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then(|| v.to_string())
    })
}

/// The address without the query parameter `key` (and without a `?` left alone).
fn remove_query_param(url: &str, key: &str) -> String {
    let Some((base, query)) = url.split_once('?') else { return url.to_string() };
    let kept: Vec<&str> = query.split('&').filter(|p| p.split('=').next() != Some(key) && !p.is_empty()).collect();
    if kept.is_empty() { base.to_string() } else { format!("{base}?{}", kept.join("&")) }
}

/// Decodes `%XX` escapes and `+` (as space). Invalid escapes are kept as they are; invalid UTF-8
/// becomes U+FFFD.
pub(crate) fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'%' => {
                let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok());
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(v) => {
                        out.push(v);
                        i += 3;
                        continue;
                    }
                    None => out.push(b'%'),
                }
            }
            b'+' => out.push(b' '),
            _ => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Encodes text for a query parameter (`application/x-www-form-urlencoded`: space as `+`).
pub(crate) fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for &b in text.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(char::from(b)),
            b' ' => out.push('+'),
            // Writing to a String cannot fail.
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

/// A Pangoly product or price-history page address: `https://pangoly.com/{lang}/product/{slug}`
/// or `.../price-history/{slug}`, optional scheme (addresses are often copied without it),
/// optional `www.`, optional query (`?r=US`) and fragment.
static PRODUCT_URL: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(?:https?://)?(?:www\.)?pangoly\.com/(?:[a-z]{2}/)?(?:product|price-history)/([^/?#\s]+)/?(?:\?([^#\s]*))?(?:#\S*)?$",
    )
});

/// What a Pangoly product address names: the slug and the region code of its `r=` parameter.
pub(crate) fn parse_product_url(url: &str) -> Option<(String, Option<String>)> {
    let caps = PRODUCT_URL.captures(url.trim())?;
    let slug = percent_decode(caps.get(1)?.as_str());
    if !is_slug(&slug) {
        return None;
    }
    let region = caps.get(2).and_then(|q| {
        q.as_str().split('&').find_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            (k.eq_ignore_ascii_case("r")).then(|| v.trim().to_ascii_uppercase())
        })
    });
    Some((slug, region))
}

/// The slug of an absolute product address (`.../product/{slug}`), else `None`.
fn slug_from_product_url(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next()?;
    let (_, slug) = path.trim_end_matches('/').rsplit_once("/product/")?;
    let slug = percent_decode(slug);
    is_slug(&slug).then_some(slug)
}

/// Product slugs: `amd-ryzen-5-5600x`. Anything that would change the address structure is refused,
/// including `.` and `..` (path segments that a server resolves to another address).
pub(crate) fn is_slug(s: &str) -> bool {
    s.len() <= 200
        && s.bytes().any(|b| b != b'.')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

// ---------------------------------------------------------------------------------------------
// Text helpers

/// Collapses runs of whitespace into single spaces and trims.
fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The currency marker of a displayed price: `$134.00` -> `$`, `CDN$ 179.99` -> `CDN$`,
/// `€143` -> `€`. Digits, separators and spaces are removed.
pub(crate) fn currency_marker(price_text: &str) -> String {
    price_text
        .chars()
        .filter(|c| !c.is_ascii_digit() && !c.is_whitespace() && !matches!(c, ',' | '.' | '\'' | '\u{202f}' | '-'))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    #[test]
    fn browse_single_ssd_us() {
        let tiles = parse_browse(&fixture("browse_mz-v7s1t0bw_us.html")).unwrap();
        assert_eq!(
            tiles,
            [Tile {
                guid: "6e2ebb4d-c178-e911-a947-000d3a0da064".into(),
                slug: "samsung-970-evo-plus-1tb".into(),
                title: "Samsung 970 EVO Plus 1TB".into(),
                category: "SSD".into(),
                price_text: Some("$140".into()),
                price_cents: Some(13_999),
                image_url: Some(
                    "https://media.pangoly.com/img/4/6/9/e/469ec78b-e8e8-4112-a39e-eb5ffcc10d6c.jpg".into()
                ),
                aliases: Some("MZ-V7S1T0B/AM, MZ-V7S1T0BW".into()),
            }]
        );
    }

    #[test]
    fn browse_ryzen_de_with_euro_entity_and_missing_price() {
        let tiles = parse_browse(&fixture("browse_5600x_de.html")).unwrap();
        let summary: Vec<(&str, &str, Option<&str>, Option<i64>)> = tiles
            .iter()
            .map(|t| (t.slug.as_str(), t.category.as_str(), t.price_text.as_deref(), t.price_cents))
            .collect();
        assert_eq!(
            summary,
            [
                ("amd-ryzen-5-5600x", "CPU", Some("€143"), Some(14_253)),
                ("noctua-nh-p1", "CPUCooler", Some("€120"), Some(11_990)),
                ("noctua-nh-u12a-chromax-black", "CPUCooler", None, None),
            ]
        );
        // The performance bar inside <header> is not part of the title.
        assert_eq!(tiles[0].title, "AMD Ryzen 5 5600X");
        assert_eq!(tiles[0].guid, "1263985b-811f-eb11-828f-12c3a5b6f281");
        assert_eq!(tiles[0].aliases.as_deref(), Some("100-100000065BOX"));
        assert_eq!(currency_marker(tiles[0].price_text.as_deref().unwrap()), "€");
    }

    #[test]
    fn browse_ambiguous_results_keep_page_order() {
        // Tomahawk: the MAX WIFI (no price) comes first, the plain board second.
        let tiles = parse_browse(&fixture("browse_tomahawk_us.html")).unwrap();
        assert_eq!(tiles.len(), 2);
        assert_eq!(tiles[0].slug, "msi-mag-b550-tomahawk-max-wifi");
        assert_eq!((tiles[0].price_text.as_deref(), tiles[0].price_cents), (None, None));
        assert_eq!(tiles[1].slug, "msi-mag-b550-tomahawk");
        assert_eq!(tiles[1].price_cents, Some(15_999));
        assert_eq!(tiles[1].aliases.as_deref(), Some("MAG B550 TOMAHAWK, B550TMHWK, 7C91-001R"));

        // B550-F (trimmed to the first 10 tiles, which the page holds in full).
        let tiles = parse_browse(&fixture("browse_b550f_us_head.html")).unwrap();
        assert_eq!(tiles.len(), 10);
        assert_eq!(tiles[0].slug, "asus-rog-strix-b550-f-gaming");
        assert!(tiles.iter().all(|t| is_guid(&t.guid) && !t.title.is_empty()));

        // i5-12400F also returns an unrelated board; the parser does not filter.
        let tiles = parse_browse(&fixture("browse_i5_12400f_us.html")).unwrap();
        let categories: Vec<&str> = tiles.iter().map(|t| t.category.as_str()).collect();
        assert!(categories.contains(&"CPU") && categories.contains(&"Motherboard"), "{categories:?}");
    }

    #[test]
    fn browse_ram_price_counter() {
        let tiles = parse_browse(&fixture("browse_cmk16_us.html")).unwrap();
        let first = tiles.first().unwrap();
        assert_eq!(first.slug, "corsair-vengeance-lpx-16gb-2-x-8gb-ddr4-3200");
        assert_eq!((first.price_text.as_deref(), first.price_cents), (Some("$40"), Some(3_999)));
        assert_eq!(first.category, "RAM");
    }

    #[test]
    fn browse_home_page_is_an_error_and_zero_is_empty() {
        let err = parse_browse(&fixture("chart_noxhr_home_head.html")).unwrap_err();
        assert!(matches!(err, ProviderError::Parse(_)), "{err}");
        let empty = "<h4 class=\"subpage-title hidden-xs\">x</h4><strong>0 Products</strong>";
        assert_eq!(parse_browse(empty).unwrap(), []);
        assert!(parse_browse("<strong>3 Products</strong>").is_err());
    }

    #[test]
    fn product_page_us_offers() {
        let page = parse_product(&fixture("product_5600x_us_head.html")).unwrap();
        assert_eq!(page.title.as_deref(), Some("AMD Ryzen 5 5600X"));
        assert_eq!(page.guid.as_deref(), Some("1263985b-811f-eb11-828f-12c3a5b6f281"));
        assert_eq!(
            page.image_url.as_deref(),
            Some("https://media.pangoly.com/img/0/2/d/f/02dfc1c1-5980-4600-bf95-0555875a16f8.jpg")
        );
        let rows: Vec<(&str, &str, i64, Option<bool>)> =
            page.offers.iter().map(|o| (o.store.as_str(), o.merchant.as_str(), o.price_cents, o.in_stock)).collect();
        assert_eq!(
            rows,
            [
                ("Newegg", "Newegg", 13_400, Some(true)),
                ("US", "Amazon.com", 15_980, Some(true)),
                ("NeweggSellers", "Newegg Sellers", 17_800, Some(true)),
                ("BHPhotoVideo", "B&H Photo Video", 29_900, Some(true)),
                ("BestBuy", "BestBuy", 35_368, Some(true)),
            ]
        );
        let urls: Vec<&str> = page.offers.iter().filter_map(|o| o.url.as_deref()).collect();
        assert_eq!(urls[0], "https://www.newegg.com/Product/Product.aspx?Item=N82E16819113666&ignorebbr=1");
        assert_eq!(urls[1], "https://www.amazon.com/dp/B08166SLDF");
        assert_eq!(
            urls[3],
            "https://www.bhphotovideo.com/c/product/1598377-REG/amd_100_100000065box_ryzen_5_5600x_3_7.html"
        );
        assert!(urls[4].starts_with("https://www.bestbuy.com/product/amd-ryzen-5-5600x"), "{}", urls[4]);
        assert!(page.offers.iter().all(|o| currency_marker(&o.price_text) == "$"));
    }

    #[test]
    fn product_page_ca_offers() {
        let page = parse_product(&fixture("product_5600x_ca_head.html")).unwrap();
        let mut prices: Vec<i64> = page.offers.iter().map(|o| o.price_cents).collect();
        prices.sort_unstable();
        assert_eq!(prices, [17_296, 17_985, 17_999, 17_999]);
        assert!(page.offers.iter().all(|o| currency_marker(&o.price_text) == "CDN$"), "{:?}", page.offers);
        assert!(page.offers.iter().any(|o| o.store == "VuugoCA"));
    }

    #[test]
    fn product_pages_gb_and_de() {
        // Fetched live on 2026-12-19 with r=UK and r=DE.
        let gb = parse_product(&fixture("product_5600x_gb_head.html")).unwrap();
        assert_eq!(gb.offers.len(), 7);
        assert!(gb.offers.iter().all(|o| currency_marker(&o.price_text) == "£"));
        assert_eq!(gb.offers.iter().map(|o| o.price_cents).min(), Some(13_499));
        assert_eq!(gb.offers.iter().filter(|o| o.in_stock == Some(false)).count(), 1);
        let de = parse_product(&fixture("product_5600x_de_head.html")).unwrap();
        assert_eq!(de.offers.len(), 9);
        assert!(de.offers.iter().all(|o| currency_marker(&o.price_text) == "€"));
        assert_eq!(de.offers.first().map(|o| o.price_cents), Some(14_253));
        let tiles = parse_browse(&fixture("browse_5600x_gb.html")).unwrap();
        assert_eq!(tiles.first().map(|t| (t.price_text.as_deref(), t.price_cents)), Some((Some("£139"), Some(13_900))));
    }

    #[test]
    fn product_page_out_of_stock_and_priceless_rows() {
        let page = parse_product(&fixture("product_rm750x_us_head.html")).unwrap();
        assert_eq!(page.title.as_deref(), Some("Corsair RM750x 2021"));
        // Six priced rows, all out of stock; the Amazon row without a price is skipped.
        assert_eq!(page.offers.len(), 6);
        assert!(page.offers.iter().all(|o| o.in_stock == Some(false)));
        assert!(!page.offers.iter().any(|o| o.store == "US"));
        let corsair = page.offers.iter().find(|o| o.store == "Corsair").unwrap();
        assert!(corsair.url.as_deref().is_some_and(|u| u.contains("corsair.com")), "{corsair:?}");

        let page = parse_product(&fixture("product_3060ti_us_head.html")).unwrap();
        assert_eq!(page.offers.len(), 1);
        assert_eq!((page.offers[0].price_cents, page.offers[0].in_stock), (49_999, Some(false)));
    }

    #[test]
    fn home_page_is_not_a_product_page() {
        // The home page has an <h1>, but no compare button: still parsed leniently, without offers.
        let html = "<html><body><p>nothing</p></body></html>";
        assert!(parse_product(html).is_err());
        let page = parse_product(&fixture("chart_noxhr_home_head.html"));
        if let Ok(page) = page {
            assert!(page.offers.is_empty() && page.guid.is_none());
        }
    }

    #[test]
    fn merchant_urls() {
        assert_eq!(merchant_url("/en/aff/x"), None);
        assert_eq!(
            merchant_url("https://go.corsair.com/c/1/2/3?u=https%3A%2F%2Fwww.corsair.com%2Fus%2Fen%2Fp%2Fx").as_deref(),
            Some("https://www.corsair.com/us/en/p/x")
        );
        assert_eq!(
            merchant_url("https://www.amazon.ca/dp/B08166SLDF?tag=pangoly0b-20&th=1").as_deref(),
            Some("https://www.amazon.ca/dp/B08166SLDF?th=1")
        );
        assert_eq!(merchant_url("https://www.vuugo.com/p/1").as_deref(), Some("https://www.vuugo.com/p/1"));
    }

    #[test]
    fn product_urls() {
        assert_eq!(
            parse_product_url("https://pangoly.com/en/product/amd-ryzen-5-5600x?r=US"),
            Some(("amd-ryzen-5-5600x".into(), Some("US".into())))
        );
        assert_eq!(
            parse_product_url("https://www.pangoly.com/en/price-history/amd-ryzen-5-5600x/#chart"),
            Some(("amd-ryzen-5-5600x".into(), None))
        );
        assert_eq!(
            parse_product_url("http://pangoly.com/it/product/samsung-970-evo-plus-1tb?x=1&r=uk"),
            Some(("samsung-970-evo-plus-1tb".into(), Some("UK".into())))
        );
        assert_eq!(parse_product_url("https://pangoly.com/en/browse?q=5600x"), None);
        assert_eq!(parse_product_url("https://pangoly.com.evil.example/en/product/x"), None);
        assert_eq!(parse_product_url("https://pangoly.com/en/product/a/b"), None);
        // Without the scheme (copied from an address bar), but still anchored to Pangoly's host.
        assert_eq!(
            parse_product_url(" www.pangoly.com/en/product/amd-ryzen-5-5600x "),
            Some(("amd-ryzen-5-5600x".into(), None))
        );
        assert_eq!(parse_product_url("notpangoly.com/en/product/x"), None);
        // Dot segments are not slugs (the server would resolve them to another page).
        assert_eq!(parse_product_url("https://pangoly.com/en/product/.."), None);
        assert_eq!(parse_product_url("https://pangoly.com/en/product/%2E%2E?r=US"), None);
        assert!(is_slug("intel-core-i5-14600k") && is_slug("a.b") && !is_slug(".") && !is_slug(""));
    }

    #[test]
    fn percent_coding() {
        assert_eq!(percent_encode("ryzen 5 5600x"), "ryzen+5+5600x");
        assert_eq!(percent_encode("MZ-V7S1T0B/AM & co"), "MZ-V7S1T0B%2FAM+%26+co");
        assert_eq!(percent_decode("a%2fb%2Fc+d%zz%"), "a/b/c d%zz%");
    }

    #[test]
    fn markers() {
        assert_eq!(currency_marker("$1,299.00"), "$");
        assert_eq!(currency_marker("CDN$ 179.99"), "CDN$");
        assert_eq!(currency_marker("£89.99"), "£");
        assert_eq!(currency_marker("1.234,56 €"), "€");
    }
}
