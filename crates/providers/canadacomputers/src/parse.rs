//! Parser for the Canada Computers search JSON (`/en/search?s=..&ajaxtrue=1&onlyjson=1`, sent with
//! `Accept: application/json`).
//!
//! Facts this parser relies on (research/north-america/NOTES.md, Canada Computers section and its
//! verification, checked again against every saved answer):
//!
//! * `products[]` carries `id_product`, `reference`, `name`, `description_short`, `url`,
//!   `pic_default.{url (250x250), origin_url (full size)}` and `stock_availability` - an **object** with
//!   the booleans `online` and `retail`, not a string.
//! * Prices (CAD): `final_price_amount` / `final_price` is what a customer pays today. `price_amount` /
//!   `price` is often the same, but during an instant rebate it is the regular price: the 990 EVO Plus 2TB
//!   in the saved answer has `price_amount` 789.99 and `final_price_amount` 499.99 (`has_discount`,
//!   `final_reduction_amount` "290.00"). A member-only rebate (`member_only_ir` set) is not a public
//!   price; then `price_amount` is used.
//! * Open-box duplicates are separate products: `reference` gets the suffix `OB` and the name the suffix
//!   `(Open Box)`. They are not "new" prices and are flagged here ([`Listing::open_box`]).
//! * The manufacturer part number is no field of its own; it is the tail of the URL slug and (usually)
//!   the last word of `description_short`.
//! * An empty result is `{"products": [], "pagination": {"total_items": null, ...}}`.
//!
//! Single products are read leniently (a field of an unexpected type is treated as missing); a product
//! without id, address or title is skipped.

use serde::Deserialize;
use serde_json::{Map, Value};
use std::sync::LazyLock;
use wmpcw_core::ProviderError;
use wmpcw_core::extract::{decode_entities, parse_price};
use wmpcw_model::{Currency, Money};

/// One product of a result page.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Listing {
    /// `id_product`, as text.
    pub id: String,
    /// Shop article number, e.g. `CPAMD00111` (`...OB` = open box).
    pub reference: String,
    /// Title without HTML entities.
    pub title: String,
    /// Product page.
    pub url: String,
    /// Small picture (250x250) or, when absent, the full-size one - for result lists.
    pub image_url: Option<String>,
    /// Full-size picture or, when absent, the small one - for the product itself.
    pub image_full: Option<String>,
    /// Price a customer pays today, in CAD.
    pub price: Option<Money>,
    /// `Some(true)` when buyable online or in a store, `Some(false)` when neither, `None` when unknown.
    pub in_stock: Option<bool>,
    /// Manufacturer part number derived from slug and description (see module docs).
    pub mpn: Option<String>,
    /// `true` for open-box duplicates of a product.
    pub open_box: bool,
}

/// A parsed result page.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Page {
    pub listings: Vec<Listing>,
    /// `pagination.total_items`; `None` for an empty result.
    pub total_items: Option<u64>,
}

#[derive(Deserialize)]
struct RawPage {
    products: Option<Vec<Value>>,
    pagination: Option<RawPagination>,
}

#[derive(Deserialize)]
struct RawPagination {
    total_items: Option<u64>,
}

/// Parses a response body of the search endpoint.
///
/// A body that is not JSON (typically the HTML page returned when `Accept: application/json` was
/// not honoured, or a block page) is a [`ProviderError::Parse`], never an empty result.
pub(crate) fn parse_page(body: &[u8]) -> Result<Page, ProviderError> {
    let raw: RawPage = serde_json::from_slice(body).map_err(|e| {
        let head = body.get(..body.len().min(64)).unwrap_or_default();
        if String::from_utf8_lossy(head).trim_start().starts_with('<') {
            ProviderError::parse("search answered with HTML instead of JSON")
        } else {
            ProviderError::parse(format!("search JSON not readable: {e}"))
        }
    })?;
    let products = raw.products.ok_or_else(|| ProviderError::parse("search JSON has no `products` list"))?;
    let total_items = raw.pagination.and_then(|p| p.total_items);
    let listings: Vec<Listing> = products.iter().filter_map(listing_from_value).collect();
    Ok(Page { listings, total_items })
}

fn listing_from_value(value: &Value) -> Option<Listing> {
    let Some(p) = value.as_object() else {
        log::warn!("canadacomputers: skipping a product entry that is no object");
        return None;
    };
    let id = match p.get("id_product")? {
        Value::Number(n) => n.as_u64()?.to_string(),
        Value::String(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => s.clone(),
        _ => return None,
    };
    let url = text(p, "url").filter(|u| !u.is_empty())?;
    let title = decode_entities(&text(p, "name").unwrap_or_default()).split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return None;
    }
    let reference = text(p, "reference").unwrap_or_default();
    let description = decode_entities(&text(p, "description_short").unwrap_or_default());
    let open_box = is_open_box(&reference, &title);
    let mpn = mpn_from(&title, &description, &url);
    let price = selling_price(p);
    let picture = p.get("pic_default");
    let small = picture.and_then(|v| text_of(v, "url"));
    let full = picture.and_then(|v| text_of(v, "origin_url"));
    let (image_url, image_full) = (small.clone().or(full.clone()), full.or(small));
    let in_stock = p.get("stock_availability").and_then(stock_from);
    Some(Listing { id, reference, title, url, image_url, image_full, price, in_stock, mpn, open_box })
}

/// A non-empty text field of an object (numbers are accepted as text).
fn text_of(value: &Value, key: &str) -> Option<String> {
    value.as_object().and_then(|o| text(o, key))
}

fn text(object: &Map<String, Value>, key: &str) -> Option<String> {
    match object.get(key)? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The price a customer pays today (see module docs for the fields).
fn selling_price(p: &Map<String, Value>) -> Option<Money> {
    let member_only = p.get("member_only_ir").is_some_and(truthy);
    let keys: &[&str] = if member_only {
        &["price_amount", "price"]
    } else {
        &["final_price_amount", "final_price", "price_amount", "price"]
    };
    keys.iter().filter_map(|k| p.get(*k)).find_map(amount_to_money)
}

/// `true` for a set flag or amount: `true`, a non-zero number, a text other than "" / "0".
fn truthy(value: &Value) -> bool {
    match value {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !matches!(s.trim(), "" | "0" | "0.00" | "false"),
        _ => false,
    }
}

/// `true` for the open-box twin of a product: article number ending in `OB` after a digit
/// (`CPAMD00111OB`) or a title containing "(Open Box)".
pub(crate) fn is_open_box(reference: &str, title: &str) -> bool {
    let r = reference.trim().as_bytes();
    let by_reference = match r {
        [.., digit, o, b] => digit.is_ascii_digit() && o.eq_ignore_ascii_case(&b'O') && b.eq_ignore_ascii_case(&b'B'),
        _ => false,
    };
    by_reference || title.to_lowercase().contains("open box")
}

fn amount_to_money(value: &Value) -> Option<Money> {
    let cents = match value {
        Value::Number(n) => {
            let amount = n.as_f64()?;
            if !amount.is_finite() || amount <= 0.0 || amount > 1.0e7 {
                return None;
            }
            // `as` saturates; the range check above keeps the value far inside i64.
            (amount * 100.0).round() as i64
        }
        Value::String(s) => price_from_text(s)?.cents,
        _ => return None,
    };
    (cents > 0).then(|| Money::new(cents, Currency::CAD))
}

fn price_from_text(text: &str) -> Option<Money> {
    let cleaned: String = text.chars().filter(|c| c.is_ascii_digit() || matches!(c, '.' | ',')).collect();
    parse_price(&cleaned).filter(|c| *c > 0).map(|c| Money::new(c, Currency::CAD))
}

fn stock_from(value: &Value) -> Option<bool> {
    let object = value.as_object()?;
    let online = object.get("online").and_then(Value::as_bool);
    let retail = object.get("retail").and_then(Value::as_bool);
    match (online, retail) {
        (None, None) => None,
        (a, b) => Some(a == Some(true) || b == Some(true)),
    }
}

/// Lower-cases and keeps letters and digits only: `MZ-V9P1T0B/AM` -> `mzv9p1t0bam`.
fn normalize(text: &str) -> String {
    text.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect()
}

/// `"Samsung 990 Pro 1TB (x)"` -> `"samsung-990-pro-1tb-x"`.
fn slugify(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

static SLUG: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"/\d+/([a-z0-9-]+)\.html(?:[?#].*)?$").expect("valid regex"));

/// Derives the manufacturer part number.
///
/// The product slug is `slug(title) + "-" + slug(mpn)`; the part of the slug behind the title is the
/// MPN with `/` turned into `-`. When the last word of the description (usually in parentheses) is the
/// same MPN in its original spelling (`MZ-V9P1T0B/AM`), that spelling is returned; otherwise the slug
/// remainder in upper case. `None` when the slug does not follow the pattern.
pub(crate) fn mpn_from(title: &str, description: &str, url: &str) -> Option<String> {
    let slug = SLUG.captures(&url.to_ascii_lowercase())?.get(1)?.as_str().to_string();
    let prefix = format!("{}-", slugify(title));
    let rest = slug.strip_prefix(&prefix)?;
    if rest.is_empty() || !rest.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    let wanted = normalize(rest);
    let last_word = description.split_whitespace().next_back().map(|w| w.trim_matches(|c: char| "()[],;.".contains(c)));
    match last_word {
        Some(word) if normalize(word) == wanted => Some(word.to_ascii_uppercase()),
        _ => Some(rest.to_ascii_uppercase()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIVE: &[u8] = include_bytes!("../tests/fixtures/search_5600x.json");
    const MZ: &[u8] = include_bytes!("../tests/fixtures/search_mz_v7s1t0bw.json");
    const EMPTY: &[u8] = include_bytes!("../tests/fixtures/search_empty.json");
    const RM: &[u8] = include_bytes!("../tests/fixtures/search_rm750x.json");
    const BY_ID: &[u8] = include_bytes!("../tests/fixtures/search_by_id_183432.json");

    fn find<'a>(page: &'a Page, id: &str) -> &'a Listing {
        page.listings.iter().find(|l| l.id == id).unwrap_or_else(|| panic!("listing {id} missing"))
    }

    #[test]
    fn ryzen_page_new_and_open_box() {
        let page = parse_page(FIVE).unwrap();
        assert_eq!(page.total_items, Some(3));
        assert_eq!(page.listings.len(), 3);
        let new = find(&page, "183432");
        assert_eq!(new.reference, "CPAMD00111");
        assert!(!new.open_box);
        assert_eq!(new.price, Some(Money::new(17_999, Currency::CAD)));
        assert_eq!(new.in_stock, Some(true));
        assert_eq!(new.mpn.as_deref(), Some("100-100000065BOX"));
        assert_eq!(
            new.image_url.as_deref(),
            Some("https://ccimg1.canadacomputers.com/Products/250x250/240/381/183432/50656.jpg")
        );
        assert_eq!(
            new.image_full.as_deref(),
            Some("https://ccimg1.canadacomputers.com/Products/240/381/183432/50656.jpg")
        );
        assert_eq!(new.title, "AMD Ryzen 5 5600X 6-Core/12-Thread 7nm ZEN 3 Processor Wraith Stealth");
        let open = find(&page, "201528");
        assert_eq!(open.reference, "CPAMD00111OB");
        assert!(open.open_box);
        assert_eq!(open.price, Some(Money::new(17_099, Currency::CAD)));
        // The open-box twin is sold out online in the sample but may still be in a store: the flag
        // follows `online || retail`.
        assert_eq!(open.in_stock, Some(open_stock_in_sample()));
    }

    fn open_stock_in_sample() -> bool {
        let v: Value = serde_json::from_slice(FIVE).unwrap();
        let s = &v["products"][1]["stock_availability"];
        s["online"].as_bool().unwrap() || s["retail"].as_bool().unwrap()
    }

    #[test]
    fn stock_availability_is_an_object() {
        let v: Value = serde_json::from_slice(FIVE).unwrap();
        assert!(v["products"][0]["stock_availability"].is_object());
        assert_eq!(stock_from(&serde_json::json!({"online": false, "retail": false})), Some(false));
        assert_eq!(stock_from(&serde_json::json!({"online": false, "retail": true})), Some(true));
        assert_eq!(stock_from(&serde_json::json!({"online": true})), Some(true));
        assert_eq!(stock_from(&serde_json::json!({})), None);
        assert_eq!(stock_from(&serde_json::json!("In Stock")), None);
    }

    #[test]
    fn empty_result_has_null_total() {
        let page = parse_page(EMPTY).unwrap();
        assert!(page.listings.is_empty());
        assert_eq!(page.total_items, None);
    }

    #[test]
    fn mpn_with_slash_is_restored_from_description() {
        let page = parse_page(MZ).unwrap();
        assert_eq!(page.total_items, Some(43));
        let pro = find(&page, "233285");
        assert_eq!(pro.title, "Samsung 990 Pro 1TB M.2 NVMe PCIe 4.0 Solid State Drive");
        assert_eq!(pro.mpn.as_deref(), Some("MZ-V9P1T0B/AM"));
        assert_eq!(pro.price.map(|m| m.currency), Some(Currency::CAD));
        assert!(pro.price.is_some_and(|m| m.cents > 0));
        // double spaces in the title ("Evo Plus  2TB") must not break the slug match
        let evo = find(&page, "265362");
        assert_eq!(evo.title, "Samsung 990 Evo Plus 2TB M.2 NVMe PCIe 4.0 Solid State Drive");
        assert!(evo.mpn.as_deref().is_some_and(|m| normalize(m) == "mzv9s2t0bam"));
    }

    #[test]
    fn requested_mpn_is_not_among_fuzzy_hits() {
        // The 970 EVO Plus (MZ-V7S1T0BW) is no longer listed; the 43 fuzzy hits must not claim its MPN,
        // and every hit carries its own MPN so that the engine can tell them apart.
        let page = parse_page(MZ).unwrap();
        assert_eq!(page.listings.len(), 12);
        assert!(page.listings.iter().all(|l| l.mpn.as_deref().is_some_and(|m| normalize(m) != "mzv7s1t0bw")));
    }

    #[test]
    fn instant_rebate_gives_the_final_price_not_the_regular_one() {
        // Saved answer: 990 EVO Plus 2TB, `price_amount` 789.99 (regular), `final_price_amount` 499.99.
        let page = parse_page(MZ).unwrap();
        assert_eq!(find(&page, "265362").price, Some(Money::new(49_999, Currency::CAD)));
        // Without a rebate both fields agree.
        assert_eq!(find(&page, "233285").price, Some(Money::new(43_999, Currency::CAD)));
        // 5600X: `price_amount` is already the sale price (regular 439.00), the final price agrees.
        assert_eq!(find(&parse_page(FIVE).unwrap(), "183432").price, Some(Money::new(17_999, Currency::CAD)));
    }

    #[test]
    fn member_only_rebate_is_not_the_public_price() {
        let body =
            br#"{"products":[{"id_product":7,"url":"https://www.canadacomputers.com/en/c/7/x-ab12.html","name":"X",
            "price_amount":100.0,"final_price_amount":80.0,"member_only_ir":1},
            {"id_product":8,"url":"https://www.canadacomputers.com/en/c/8/y-ab12.html","name":"Y",
            "price_amount":100.0,"final_price_amount":80.0,"member_only_ir":0},
            {"id_product":9,"url":"https://www.canadacomputers.com/en/c/9/z-ab12.html","name":"Z",
            "price_amount":"oops","final_price":"$1,234.50"}]}"#;
        let page = parse_page(body).unwrap();
        assert_eq!(find(&page, "7").price, Some(Money::new(10_000, Currency::CAD)));
        assert_eq!(find(&page, "8").price, Some(Money::new(8_000, Currency::CAD)));
        assert_eq!(find(&page, "9").price, Some(Money::new(123_450, Currency::CAD)));
    }

    #[test]
    fn odd_field_types_do_not_drop_the_product() {
        // A picture `false`, a numeric reference, a price given only as number text: still one product.
        let body = br#"{"products":[{"id_product":"42","reference":12345,"url":"https://www.canadacomputers.com/en/c/42/w-q9.html",
            "name":"W &amp; Co","pic_default":false,"stock_availability":"In Stock","price":"$5.00","description_short":null}]}"#;
        let page = parse_page(body).unwrap();
        let l = find(&page, "42");
        assert_eq!((l.reference.as_str(), l.title.as_str()), ("12345", "W & Co"));
        assert_eq!((l.image_url.as_deref(), l.image_full.as_deref(), l.in_stock), (None, None, None));
        assert_eq!(l.price, Some(Money::new(500, Currency::CAD)));
    }

    #[test]
    fn every_saved_answer_parses_with_prices_and_pictures() {
        for body in [FIVE, MZ, RM, BY_ID] {
            let page = parse_page(body).unwrap();
            assert!(!page.listings.is_empty());
            for l in &page.listings {
                assert!(l.price.is_some_and(|m| m.cents > 0 && m.currency == Currency::CAD), "{}", l.title);
                assert!(l.image_full.as_deref().is_some_and(|u| u.starts_with("https://ccimg")), "{}", l.title);
                assert!(l.in_stock.is_some(), "{}", l.title);
            }
        }
    }

    #[test]
    fn rm750x_page_parses() {
        let page = parse_page(RM).unwrap();
        // New PSU and its open-box twin have their own ids but the same slug; only the article number
        // (and the title suffix) tells them apart.
        let new = find(&page, "263831");
        assert!(!new.open_box);
        assert_eq!(new.mpn.as_deref(), Some("CP-9020285-NA"));
        assert_eq!(new.price, Some(Money::new(16_499, Currency::CAD)));
        let open = find(&page, "266057");
        assert!(open.open_box);
        assert!(!page.listings.is_empty());
        for l in &page.listings {
            assert!(!l.id.is_empty() && l.url.starts_with("https://www.canadacomputers.com/"));
            assert!(l.price.is_some(), "{} has no price", l.title);
        }
    }

    #[test]
    fn search_by_id_returns_exactly_the_new_product() {
        let page = parse_page(BY_ID).unwrap();
        assert_eq!(page.total_items, Some(1));
        assert_eq!(page.listings.len(), 1);
        assert_eq!(page.listings[0].id, "183432");
    }

    #[test]
    fn html_instead_of_json_is_a_parse_error() {
        let err = parse_page(b"<!doctype html><html lang=\"en-US\"><head>").unwrap_err();
        assert!(matches!(err, ProviderError::Parse(ref m) if m.contains("HTML")), "{err}");
        assert!(matches!(parse_page(b"").unwrap_err(), ProviderError::Parse(_)));
        assert!(matches!(parse_page(b"{\"result\":{}}").unwrap_err(), ProviderError::Parse(_)));
    }

    #[test]
    fn broken_items_are_skipped_not_fatal() {
        let body = br#"{"products":[{"id_product":1},{"id_product":2,"reference":"X1","url":"https://www.canadacomputers.com/en/c/2/foo-bar-ab12.html","name":"Foo Bar","price":"$1,299.00"},"junk"]}"#;
        let page = parse_page(body).unwrap();
        assert_eq!(page.listings.len(), 1);
        let l = &page.listings[0];
        assert_eq!(l.price, Some(Money::new(129_900, Currency::CAD)));
        assert_eq!(l.mpn.as_deref(), Some("AB12"));
        assert_eq!(l.in_stock, None);
    }

    #[test]
    fn open_box_detection() {
        assert!(is_open_box("HDSEA00144OB", "Seagate"));
        assert!(is_open_box("hdsea00144ob", "Seagate"));
        assert!(!is_open_box("HDSEA00144", "Seagate"));
        assert!(is_open_box("HDSEA00144", "Seagate (Open Box)"));
        assert!(!is_open_box("OB", "x"));
        assert!(!is_open_box("COB", "x"));
        assert!(!is_open_box("", "x"));
        assert!(!is_open_box("ÜÖB", "x"));
        assert!(is_open_box("PSCOI00307OB ", "CORSAIR RMx Series RM750x"));
    }

    #[test]
    fn prices_become_exact_cents() {
        assert_eq!(amount_to_money(&serde_json::json!(179.99)), Some(Money::new(17_999, Currency::CAD)));
        assert_eq!(amount_to_money(&serde_json::json!(1099.1)), Some(Money::new(109_910, Currency::CAD)));
        assert_eq!(amount_to_money(&serde_json::json!(0)), None);
        assert_eq!(amount_to_money(&serde_json::json!(-4.0)), None);
        assert_eq!(amount_to_money(&serde_json::json!("12.50")), Some(Money::new(1_250, Currency::CAD)));
        assert_eq!(price_from_text("$1,299.00"), Some(Money::new(129_900, Currency::CAD)));
        assert_eq!(price_from_text("n/a"), None);
    }

    #[test]
    fn mpn_derivation_edge_cases() {
        let url = "https://www.canadacomputers.com/en/x/1/some-title-ab-12-c.html";
        assert_eq!(mpn_from("Some Title", "no mpn here", url).as_deref(), Some("AB-12-C"));
        // slug without part number
        assert_eq!(mpn_from("Some Title", "", "https://www.canadacomputers.com/en/x/1/some-title.html"), None);
        // remainder without any digit is no part number
        assert_eq!(mpn_from("Some", "", "https://www.canadacomputers.com/en/x/1/some-extra-words.html"), None);
        // not a product url
        assert_eq!(mpn_from("Some", "", "https://example.com/"), None);
    }

    #[test]
    fn normalize_and_slugify() {
        assert_eq!(normalize("MZ-V9P1T0B/AM"), "mzv9p1t0bam");
        assert_eq!(slugify("Samsung 990 Evo Plus  2TB M.2"), "samsung-990-evo-plus-2tb-m-2");
        assert_eq!(slugify("  (Open Box) "), "open-box");
    }
}
