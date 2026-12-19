//! Parsers for the two kinds of ALTERNATE pages: the search listing and a product page.
//!
//! Both are pure functions over text, so they are tested against saved pages
//! (`tests/fixtures/`) and never touch the network.

use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;
use wmpcw_core::ProviderError;
use wmpcw_core::extract::{decode_entities, json_ld_blocks, parse_price, strip_tags};
use wmpcw_model::{Currency, Money, ProductCandidate, ProductRef};

/// Provider id used in every [`ProductRef`].
pub(crate) const PROVIDER_ID: &str = "alternate";

/// Most candidates `search` returns (ARCHITECTURE 3.6).
pub(crate) const MAX_CANDIDATES: usize = 20;

/// Opening tag of one result row of the listing.
static ROW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<a\s+href="(/[^"]*/html/product/(\d+))"[^>]*\bclass="[^"]*\bproductBox\b"#).expect("valid regex")
});
static ROW_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s)<div class="product-name[^"]*">(.*?)</div>"#).expect("valid regex"));
static ROW_SUB: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s)<span class="product-name-sub">(.*?)</span>"#).expect("valid regex"));
static ROW_PRICE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s)<span class="price\s*">(.*?)</span>"#).expect("valid regex"));
static ROW_IMAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<img\s+src="([^"]+)"[^>]*\bclass="[^"]*\bproductPicture\b"#).expect("valid regex"));

/// Text ALTERNATE.at shows instead of rows when a search finds nothing. ALTERNATE.de never shows
/// an empty state (it pads with unrelated rows), but the marker is harmless there.
const EMPTY_MARKER: &str = "erbrachte leider keine Ergebnisse";

/// Parses the rows of a listing page into candidates, in page order, at most [`MAX_CANDIDATES`].
///
/// `base` is the shop origin (`https://www.alternate.de`); it turns the page's relative links and
/// picture paths into absolute addresses. A page without any row is an empty result only when it
/// carries the shop's "no results" text. When the search was answered with a product page instead
/// of a listing (a shop may jump straight to an exact hit), that product is the single candidate.
/// Anything else means the page structure has changed.
pub(crate) fn parse_listing(html: &str, base: &str) -> Result<Vec<ProductCandidate>, ProviderError> {
    let starts: Vec<(usize, regex::Captures<'_>)> =
        ROW.captures_iter(html).filter_map(|c| c.get(0).map(|m| (m.start(), c))).collect();
    if starts.is_empty() {
        if html.contains(EMPTY_MARKER) {
            return Ok(Vec::new());
        }
        if let Some(candidate) = candidate_from_product_page(html, base) {
            return Ok(vec![candidate]);
        }
        return Err(ProviderError::parse("listing page has no product rows and no empty-result text"));
    }

    let mut out: Vec<ProductCandidate> = Vec::new();
    for (i, (start, caps)) in starts.iter().enumerate() {
        if out.len() >= MAX_CANDIDATES {
            break;
        }
        // A row is one `<a class="productBox">` element (anchors cannot nest), so it ends at the
        // first `</a>`; this keeps the last row from reaching into the page footer.
        let next = starts.get(i + 1).map_or(html.len(), |(next, _)| *next);
        let end = html.get(*start..next).and_then(|rest| rest.find("</a>")).map_or(next, |close| start + close);
        let Some(row) = html.get(*start..end) else { continue };
        let (Some(path), Some(id)) = (caps.get(1), caps.get(2)) else { continue };
        let id = id.as_str();
        if out.iter().any(|c| c.product.id == id) {
            continue;
        }
        let Some(name) = ROW_NAME.captures(row).and_then(|c| c.get(1)).map(|m| clean_text(m.as_str())) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let sub = ROW_SUB.captures(row).and_then(|c| c.get(1)).map(|m| clean_text(m.as_str())).unwrap_or_default();
        // The sub line ("Boxed-Version", "schwarz, F4-3200C16D-16GVKB, Ripjaws V") tells variants apart
        // and, for memory, carries the part number, so it stays part of the title.
        let title = if sub.is_empty() { name } else { format!("{name} | {sub}") };
        let price_hint = ROW_PRICE
            .captures(row)
            .and_then(|c| c.get(1))
            .and_then(|m| parse_price(&clean_text(m.as_str())))
            .filter(|cents| *cents > 0)
            .map(|cents| Money::new(cents, Currency::EUR));
        let image_url = ROW_IMAGE.captures(row).and_then(|c| c.get(1)).and_then(|m| absolute(m.as_str(), base));
        out.push(ProductCandidate {
            product: ProductRef {
                provider: PROVIDER_ID.to_string(),
                id: id.to_string(),
                url: format!("{base}{}", decode_entities(path.as_str())),
            },
            title,
            image_url,
            price_hint,
            // The part number is only on the product page (JSON-LD); search stays at one request.
            mpn: None,
            gtin: None,
            score: 0,
        });
    }
    if out.is_empty() {
        return Err(ProviderError::parse("listing rows without a product name"));
    }
    Ok(out)
}

/// The product of a product page as a search candidate, when the page states its shop number.
fn candidate_from_product_page(html: &str, base: &str) -> Option<ProductCandidate> {
    let page = parse_product(html, base).ok()?;
    let id = page.sku.filter(|sku| sku.bytes().all(|b| b.is_ascii_digit()))?;
    let url = page
        .url
        .filter(|u| u.starts_with(&format!("{base}/")) && u.ends_with(&format!("/html/product/{id}")))
        .unwrap_or_else(|| format!("{base}/html/product/{id}"));
    Some(ProductCandidate {
        product: ProductRef { provider: PROVIDER_ID.to_string(), id, url },
        title: page.title,
        image_url: page.image_url,
        price_hint: page.price.filter(|p| p.cents > 0),
        mpn: page.mpn,
        gtin: page.gtin,
        score: 0,
    })
}

/// What a product page says about its product.
#[derive(Clone, Debug, PartialEq)]
pub struct PageProduct {
    /// Shop product number (`sku`), when the page states one.
    pub sku: Option<String>,
    /// Brand and name as the listing shows them, e.g. `WD Blue 1 TB, Festplatte`.
    pub title: String,
    /// Picture (600x600 on the shop's CDN).
    pub image_url: Option<String>,
    /// Manufacturer part number, e.g. `WD10EARZ`.
    pub mpn: Option<String>,
    /// EAN / GTIN digits.
    pub gtin: Option<String>,
    /// Price including VAT, without shipping; `None` when the page lists no offer price.
    pub price: Option<Money>,
    /// `true` when the shop can deliver from stock, `false` when not, `None` when unstated.
    pub in_stock: Option<bool>,
    /// Seller named in the offer.
    pub merchant: String,
    /// Address of the product page as stated in the offer.
    pub url: Option<String>,
}

/// Reads the `Product` JSON-LD block of a product page. `base` is the shop origin.
///
/// A page without a `Product` block is a [`ProviderError::Parse`]; a `Product` without a price
/// yields `price: None` so the caller can tell "no offer" from "unreadable page".
pub(crate) fn parse_product(html: &str, base: &str) -> Result<PageProduct, ProviderError> {
    let blocks = json_ld_blocks(html);
    let product = blocks
        .iter()
        .find(|b| is_type(b, "Product"))
        .ok_or_else(|| ProviderError::parse("product page has no Product JSON-LD block"))?;

    let name = product.get("name").and_then(scalar).map(|n| clean_text(&n)).filter(|n| !n.is_empty());
    let brand = product
        .get("brand")
        .and_then(|b| b.get("name").and_then(scalar).or_else(|| scalar(b)))
        .map(|b| clean_text(&b))
        .filter(|b| !b.is_empty());
    let title = match (brand, name) {
        (Some(b), Some(n)) if starts_with_ci(&n, &b) => n,
        (Some(b), Some(n)) => format!("{b} {n}"),
        (None, Some(n)) => n,
        (Some(b), None) => b,
        (None, None) => return Err(ProviderError::parse("product JSON-LD has no name")),
    };

    let image_url = product.get("image").and_then(image_of).and_then(|u| absolute(&u, base));
    let mpn = product.get("mpn").and_then(scalar).map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
    let gtin = ["gtin13", "gtin", "gtin14", "gtin12", "gtin8"]
        .iter()
        .find_map(|k| product.get(*k).and_then(scalar))
        .map(|g| g.trim().to_string())
        .filter(|g| !g.is_empty() && g.bytes().all(|b| b.is_ascii_digit()));
    let sku = product.get("sku").and_then(scalar).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());

    let offer = product.get("offers").and_then(cheapest_offer);
    let (price, in_stock, merchant, url) = match offer {
        Some(o) => {
            let currency = o.get("priceCurrency").and_then(scalar).and_then(|c| Currency::parse(c.trim()));
            let cents =
                ["price", "lowPrice"].iter().find_map(|k| o.get(*k).and_then(scalar)).and_then(|p| cents_of(&p));
            let price = match (cents, currency) {
                (Some(cents), Some(currency)) => Some(Money::new(cents, currency)),
                (Some(_), None) => return Err(ProviderError::parse("offer has a price but no valid priceCurrency")),
                _ => None,
            };
            let mut in_stock = o.get("availability").and_then(scalar).and_then(|a| availability(&a));
            // "Nicht lagernd, ab Bestellung verfügbar" is marked OutOfStock in the data although the
            // article can still be ordered: with a cart button it is not "sold out".
            if in_stock == Some(false) && html.contains("In den Warenkorb") {
                in_stock = None;
            }
            let merchant = o
                .get("seller")
                .and_then(|s| s.get("name").and_then(scalar))
                .map(|s| clean_text(&s))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "ALTERNATE".to_string());
            let url = o.get("url").and_then(scalar).and_then(|u| absolute(&u, base));
            (price, in_stock, merchant, url)
        }
        None => (None, None, "ALTERNATE".to_string(), None),
    };
    Ok(PageProduct { sku, title, image_url, mpn, gtin, price, in_stock, merchant, url })
}

/// Maps a schema.org availability to "can be bought from stock".
pub(crate) fn availability(value: &str) -> Option<bool> {
    let name = value.trim().rsplit('/').next().unwrap_or("");
    match name.to_ascii_lowercase().as_str() {
        "instock" | "limitedavailability" | "onlineonly" | "instoreonly" => Some(true),
        "outofstock" | "soldout" | "discontinued" | "preorder" | "presale" | "backorder" => Some(false),
        _ => None,
    }
}

/// Decimal text from machine-readable data (`"162.9"`, `149.9`, `"7.99"`) to hundredths, rounded
/// half up. Unlike `parse_price` this never treats a dot as a thousands separator.
pub(crate) fn cents_of(text: &str) -> Option<i64> {
    let t = text.trim();
    let (int_part, frac_part) = t.split_once('.').unwrap_or((t, ""));
    if int_part.is_empty() && frac_part.is_empty() {
        return None;
    }
    if !int_part.bytes().all(|b| b.is_ascii_digit()) || !frac_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let whole: i64 = if int_part.is_empty() { 0 } else { int_part.parse().ok()? };
    let mut digits = frac_part.bytes().map(|b| i64::from(b - b'0'));
    let tens = digits.next().unwrap_or(0);
    let ones = digits.next().unwrap_or(0);
    let round_up = i64::from(digits.next().unwrap_or(0) >= 5);
    whole.checked_mul(100)?.checked_add(tens * 10 + ones + round_up)
}

/// Strips tags, decodes entities and collapses white space.
fn clean_text(html: &str) -> String {
    let text = decode_entities(&strip_tags(html));
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Makes a link absolute against the shop origin. Only `http(s)`, protocol-relative (`//host/..`,
/// read as https) and root-relative links qualify.
fn absolute(link: &str, base: &str) -> Option<String> {
    let link = decode_entities(link.trim());
    if link.starts_with("https://") || link.starts_with("http://") {
        Some(link)
    } else if let Some(rest) = link.strip_prefix("//") {
        (!rest.is_empty()).then(|| format!("https://{rest}"))
    } else if link.starts_with('/') {
        Some(format!("{base}{link}"))
    } else {
        None
    }
}

fn starts_with_ci(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// JSON strings and numbers as text.
fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// `image` may be a string, a list or an `ImageObject`.
fn image_of(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => items.iter().find_map(image_of),
        Value::Object(map) => map.get("url").and_then(scalar),
        _ => None,
    }
}

/// `@type` is a string or a list of strings.
fn is_type(value: &Value, wanted: &str) -> bool {
    match value.get("@type") {
        Some(Value::String(s)) => s == wanted,
        Some(Value::Array(items)) => items.iter().any(|t| t.as_str() == Some(wanted)),
        _ => false,
    }
}

/// The offer object to read the price from: the object itself, or the cheapest of a list.
fn cheapest_offer(offers: &Value) -> Option<&Value> {
    match offers {
        Value::Object(_) => Some(offers),
        Value::Array(items) => items.iter().filter(|o| o.is_object()).min_by_key(|o| {
            ["price", "lowPrice"]
                .iter()
                .find_map(|k| o.get(*k).and_then(scalar))
                .and_then(|p| cents_of(&p))
                .unwrap_or(i64::MAX)
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DE: &str = "https://www.alternate.de";
    const AT: &str = "https://www.alternate.at";

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).expect("fixture")
    }

    #[test]
    fn listing_rows_of_a_de_page() {
        let rows = parse_listing(&fixture("search_ryzen5_5600x.html"), DE).expect("rows");
        assert_eq!(rows.len(), 6);
        let first = &rows[0];
        assert_eq!(first.product.provider, "alternate");
        assert_eq!(first.product.id, "100093986");
        assert_eq!(first.product.url, "https://www.alternate.de/AMD/Ryzen-5-5600XT-Prozessor/html/product/100093986");
        // The shop writes the trade mark sign (U+2122) after "Ryzen" in its listing.
        assert_eq!(first.title, "AMD Ryzen\u{2122} 5 5600XT, Prozessor | Boxed-Version");
        assert_eq!(first.price_hint, Some(Money::new(14_990, Currency::EUR)));
        assert_eq!(
            first.image_url.as_deref(),
            Some("https://www.alternate.de/p/200x200/6/8/AMD_Ryzen__5_5600XT__Prozessor@@100093986.jpg")
        );
        assert_eq!((first.mpn.as_deref(), first.gtin.as_deref(), first.score), (None, None, 0));
        // Thousands separators in the price.
        assert!(rows.iter().any(|r| r.price_hint.is_some_and(|p| p.cents >= 100_000)));
        // Every row has everything the matcher needs, and ids are unique.
        let mut ids: Vec<&str> = rows.iter().map(|r| r.product.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), rows.len());
        assert!(rows.iter().all(|r| r.price_hint.is_some() && r.image_url.is_some() && !r.title.is_empty()));
    }

    #[test]
    fn listing_rows_of_an_at_page_use_the_at_origin() {
        let rows = parse_listing(&fixture("search_at_ryzen5_5600x.html"), AT).expect("rows");
        assert_eq!(rows.len(), 8, "the fixture keeps the first 8 of the 24 rows");
        assert!(rows.iter().all(|r| r.product.url.starts_with("https://www.alternate.at/")));
        assert!(
            rows.iter().all(|r| r.image_url.as_deref().is_some_and(|u| u.starts_with("https://www.alternate.at/p/")))
        );
        assert_eq!(rows[0].product.id, "100093986");
    }

    #[test]
    fn listing_availability_variants_do_not_hide_rows_or_prices() {
        let rows = parse_listing(&fixture("search_mixed_availability.html"), DE).expect("rows");
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|r| r.price_hint.is_some_and(|p| p.cents > 0)));
    }

    #[test]
    fn at_empty_state_is_an_empty_list() {
        assert_eq!(parse_listing(&fixture("search_at_empty.html"), AT).expect("empty"), Vec::new());
    }

    #[test]
    fn unrecognised_listing_is_a_parse_error() {
        let err = parse_listing("<html><body><h1>Wartung</h1></body></html>", DE).expect_err("no rows");
        assert!(matches!(err, ProviderError::Parse(_)));
        assert!(matches!(parse_listing("", DE), Err(ProviderError::Parse(_))));
    }

    #[test]
    fn listing_is_capped_and_deduplicated() {
        let row = |id: u32| {
            format!(
                r#"<a href="/X/Y/html/product/{id}" class="card productBox x"><img src="/p/{id}.jpg" class="productPicture"/>
                <div class="product-name font-weight-bold"><span>Brand</span> Part {id}</div>
                <span class="price ">&euro; 1.{id:03},50</span></a>"#
            )
        };
        let mut html = String::new();
        for id in 0..30 {
            html.push_str(&row(id % 25));
        }
        let rows = parse_listing(&html, DE).expect("rows");
        assert_eq!(rows.len(), MAX_CANDIDATES);
        assert_eq!(rows[3].title, "Brand Part 3");
        assert_eq!(rows[3].price_hint, Some(Money::new(100_350, Currency::EUR)));
        assert_eq!(rows[3].image_url.as_deref(), Some("https://www.alternate.de/p/3.jpg"));
    }

    #[test]
    fn memory_rows_keep_the_part_number_of_the_sub_line() {
        let rows = parse_listing(&fixture("search_ram_gskill_ripjaws.html"), DE).expect("rows");
        let titles: Vec<&str> = rows.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "G.Skill DIMM 16 GB DDR4-3200 (2x 8 GB) Dual-Kit, Arbeitsspeicher | schwarz, F4-3200C16D-16GVKB, Ripjaws V, INTEL XMP",
                "G.Skill DIMM 16 GB DDR4-3200 (2x 8 GB) Dual-Kit, Arbeitsspeicher | grau, F4-3200C16D-16GVGB, Ripjaws V, INTEL XMP",
            ]
        );
        assert_eq!(rows[0].product.id, "1227030");
        assert_eq!(rows[0].price_hint, Some(Money::new(13_090, Currency::EUR)));
        assert_eq!(rows[1].product.id, "1236466");
        assert_eq!(rows[1].price_hint, Some(Money::new(11_990, Currency::EUR)));
    }

    #[test]
    fn same_name_different_drives_stay_apart() {
        // Two different drives share the name "WD Blue 1 TB, Festplatte" (matching notes,
        // verification item 4); only the sub line tells them apart.
        let rows = parse_listing(&fixture("search_wd_blue_same_title.html"), DE).expect("rows");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].product.id, "1891752");
        assert_eq!(rows[0].title, "WD Blue 1 TB, Festplatte | SATA 6 Gb/s, 3,5\"");
        assert_eq!(rows[0].price_hint, Some(Money::new(16_290, Currency::EUR)));
        assert_eq!(rows[1].product.id, "1651019");
        assert!(rows[1].title.starts_with("WD Blue 1 TB, Festplatte | SMR"), "{}", rows[1].title);
        assert_eq!(rows[1].price_hint, Some(Money::new(12_190, Currency::EUR)));
    }

    #[test]
    fn last_row_does_not_reach_into_the_footer() {
        let html = r#"<a href="/A/B/html/product/7" class="card productBox"><div class="product-name font-weight-bold">Thing</div></a>
            <footer><img src="/p/logo.jpg" class="productPicture"/><span class="price ">&euro; 9,99</span></footer>"#;
        let rows = parse_listing(html, DE).expect("rows");
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].price_hint, rows[0].image_url.as_deref()), (None, None));
    }

    #[test]
    fn a_product_page_answering_a_search_is_one_candidate() {
        let rows = parse_listing(&fixture("product_ryzen_5600xt_instock.html"), DE).expect("candidate");
        assert_eq!(rows.len(), 1);
        let c = &rows[0];
        assert_eq!(c.product.id, "100093986");
        assert_eq!(c.product.url, "https://www.alternate.de/AMD/Ryzen-5-5600XT-Prozessor/html/product/100093986");
        assert_eq!(c.title, "AMD Ryzen\u{2122} 5 5600XT, Prozessor");
        assert_eq!(c.price_hint, Some(Money::new(14_990, Currency::EUR)));
        assert!(c.mpn.is_some());
        assert_eq!(c.score, 0);
        // A product block without a shop number cannot become a candidate.
        let page = r#"<script type="application/ld+json">{"@type":"Product","name":"X","offers":{"price":"1","priceCurrency":"EUR"}}</script>"#;
        assert!(matches!(parse_listing(page, DE), Err(ProviderError::Parse(_))));
    }

    #[test]
    fn links_are_made_absolute() {
        assert_eq!(absolute("/p/a.jpg", DE).as_deref(), Some("https://www.alternate.de/p/a.jpg"));
        assert_eq!(absolute("//cdn.example/a.jpg", DE).as_deref(), Some("https://cdn.example/a.jpg"));
        assert_eq!(absolute("https://x/a.jpg", DE).as_deref(), Some("https://x/a.jpg"));
        assert_eq!(absolute("a.jpg", DE), None);
        assert_eq!(absolute("//", DE), None);
        assert_eq!(absolute("javascript:alert(1)", DE), None);
    }

    #[test]
    fn row_without_price_or_picture_keeps_the_rest() {
        let html = r#"<a href="/A/B/html/product/7" class="card productBox"><div class="product-name font-weight-bold">Thing</div></a>"#;
        let rows = parse_listing(html, DE).expect("rows");
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].price_hint, rows[0].image_url.as_deref()), (None, None));
    }

    #[test]
    fn product_page_out_of_stock() {
        let p = parse_product(&fixture("product_wd_blue_outofstock.html"), DE).expect("page");
        assert_eq!(p.title, "WD Blue 1 TB, Festplatte");
        assert_eq!(p.mpn.as_deref(), Some("WD10EARZ"));
        assert_eq!(p.gtin.as_deref(), Some("0718037899831"));
        assert_eq!(p.sku.as_deref(), Some("1891752"));
        assert_eq!(p.price, Some(Money::new(16_290, Currency::EUR)));
        assert_eq!(p.in_stock, Some(false));
        assert_eq!(p.merchant, "ALTERNATE GmbH");
        assert_eq!(
            p.image_url.as_deref(),
            Some("https://www.alternate.de/p/600x600/2/5/WD_Blue_1_TB__Festplatte@@1891752.jpg")
        );
        assert_eq!(p.url.as_deref(), Some("https://www.alternate.de/WD/Blue-1-TB-Festplatte/html/product/1891752"));
    }

    #[test]
    fn out_of_stock_with_cart_button_is_still_orderable() {
        let html = fixture("product_wd_blue_outofstock.html");
        let with_button = html.replace("</body>", "<button>In den Warenkorb</button></body>");
        assert_ne!(html, with_button, "fixture has a body end tag");
        let p = parse_product(&with_button, DE).expect("page");
        assert_eq!(p.in_stock, None);
    }

    #[test]
    fn product_page_mainboard_part_number() {
        let p = parse_product(&fixture("product_msi_b550_outofstock.html"), DE).expect("page");
        assert_eq!(p.mpn.as_deref(), Some("7C91-069R"));
        assert_eq!(p.price, Some(Money::new(15_690, Currency::EUR)));
        assert!(p.title.starts_with("MSI "), "{}", p.title);
    }

    #[test]
    fn product_page_in_stock() {
        let p = parse_product(&fixture("product_ryzen_5600xt_instock.html"), DE).expect("page");
        assert_eq!(p.price, Some(Money::new(14_990, Currency::EUR)));
        assert_eq!(p.in_stock, Some(true));
        assert!(p.mpn.is_some(), "the shop states a part number for this product");
    }

    #[test]
    fn product_page_variants() {
        let page = |ld: &str| format!(r#"<html><head><script type="application/ld+json">{ld}</script></head></html>"#);
        // Numeric price, offer list (cheapest wins), brand already in the name, image object.
        let p = parse_product(
            &page(
                r#"{"@type":"Product","name":"Intel Core i5","brand":{"name":"Intel"},"image":{"url":"/p/a.jpg"},
                "gtin13":"5032037260077","mpn":" BX8071514600K ",
                "offers":[{"price":349.9,"priceCurrency":"EUR","availability":"https://schema.org/InStock"},
                          {"price":"329.95","priceCurrency":"EUR","availability":"LimitedAvailability",
                           "seller":{"name":"Shop"}}]}"#,
            ),
            AT,
        )
        .expect("page");
        assert_eq!(p.title, "Intel Core i5");
        assert_eq!(p.price, Some(Money::new(32_995, Currency::EUR)));
        assert_eq!(p.in_stock, Some(true));
        assert_eq!(p.merchant, "Shop");
        assert_eq!(p.mpn.as_deref(), Some("BX8071514600K"));
        assert_eq!(p.image_url.as_deref(), Some("https://www.alternate.at/p/a.jpg"));

        // Product without offers: parsed, no price.
        let p = parse_product(&page(r#"{"@type":"Product","name":"Old thing","offers":{"@type":"Offer"}}"#), DE)
            .expect("page");
        assert_eq!((p.price, p.in_stock), (None, None));

        // A price without a currency cannot be trusted.
        let err = parse_product(&page(r#"{"@type":"Product","name":"X","offers":{"price":"1.5"}}"#), DE);
        assert!(matches!(err, Err(ProviderError::Parse(_))));

        // No Product block at all (e.g. a block page or a changed layout).
        assert!(matches!(parse_product("<html></html>", DE), Err(ProviderError::Parse(_))));
        assert!(matches!(
            parse_product(&page(r#"{"@type":"BreadcrumbList","itemListElement":[]}"#), DE),
            Err(ProviderError::Parse(_))
        ));
    }

    #[test]
    fn decimal_prices() {
        assert_eq!(cents_of("162.9"), Some(16_290));
        assert_eq!(cents_of("7.99"), Some(799));
        assert_eq!(cents_of("1299"), Some(129_900));
        assert_eq!(cents_of("1299.999"), Some(130_000));
        assert_eq!(cents_of("0.5"), Some(50));
        assert_eq!(cents_of(".5"), Some(50));
        assert_eq!(cents_of(" 12.345 "), Some(1_235));
        assert_eq!(cents_of(""), None);
        assert_eq!(cents_of("."), None);
        assert_eq!(cents_of("-5"), None);
        assert_eq!(cents_of("1,5"), None);
        assert_eq!(cents_of("1e5"), None);
        assert_eq!(cents_of("99999999999999999999"), None);
    }

    #[test]
    fn availability_names() {
        assert_eq!(availability("https://schema.org/InStock"), Some(true));
        assert_eq!(availability("InStock"), Some(true));
        assert_eq!(availability("http://schema.org/OutOfStock"), Some(false));
        assert_eq!(availability("PreOrder"), Some(false));
        assert_eq!(availability("SomethingNew"), None);
        assert_eq!(availability(""), None);
    }
}
