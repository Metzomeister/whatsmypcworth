//! The product page: title, picture and the current offers of the shops.
//!
//! The offers are read from the `offerRows` of the page's flight data, not from the JSON-LD
//! `AggregateOffer`: its `lowPrice` can be a used or an unavailable offer and its `offerCount`
//! is capped. Discontinued products have `"offerRows":[]` and no `Product` JSON-LD at all.

use crate::rsc;
use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;
use wmpcw_core::ProviderError;
use wmpcw_core::extract::{json_ld_blocks, meta_content, strip_tags};
use wmpcw_model::{Currency, Money, Offer};

/// What the product page tells.
#[derive(Debug, PartialEq)]
pub(crate) struct ProductPage {
    /// Product name.
    pub title: Option<String>,
    /// Largest sensible picture (800 px box).
    pub image_url: Option<String>,
    /// New, orderable offers of the shops (used items, sold-out and member-only offers left out),
    /// one per shop (its cheapest), in page order.
    pub offers: Vec<Offer>,
}

/// Parses a product page.
///
/// `currency` is the site's currency; offers in another currency are ignored.
///
/// # Errors
/// [`ProviderError::Parse`] when the page carries no `offerRows` list at all (an empty list is
/// fine: the product has no offers).
pub(crate) fn parse_product_page(html: &str, currency: Currency) -> Result<ProductPage, ProviderError> {
    let flight = rsc::flight_text(html);
    let lists = rsc::arrays_named(&flight, "offerRows");
    if lists.is_empty() {
        return Err(ProviderError::parse("product page has no offerRows list"));
    }
    let rows = rsc::dedupe_rows(lists.into_iter().flatten().collect());
    // The flight data names a shop once; its further rows carry a back reference
    // (`"shop":"$8b:props:children:0:props:offerRows:0:shop"`), so names are looked up by shop id.
    let names: HashMap<u64, String> =
        rows.iter().filter_map(|row| Some((row.get("shopId")?.as_u64()?, shop_name(row)?))).collect();
    // Each shop once, with its cheapest offer (a marketplace such as eBay lists many), in page order.
    let mut offers: Vec<Offer> = Vec::new();
    let mut slot_of_shop: HashMap<u64, usize> = HashMap::new();
    for row in &rows {
        let Some(offer) = offer_from_row(row, currency, &names) else { continue };
        let shop = row.get("shopId").and_then(Value::as_u64);
        match shop.and_then(|id| slot_of_shop.get(&id)).and_then(|&slot| offers.get_mut(slot)) {
            Some(kept) => {
                if offer.price.cents < kept.price.cents {
                    *kept = offer;
                }
            }
            None => {
                if let Some(id) = shop {
                    slot_of_shop.insert(id, offers.len());
                }
                offers.push(offer);
            }
        }
    }
    Ok(ProductPage { title: title(html, &flight), image_url: image(html), offers })
}

/// The shop name a row spells out itself (`shop.name`), if any.
fn shop_name(row: &Value) -> Option<String> {
    let name = row.get("shop")?.get("name")?.as_str()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// One `offerRows` entry as an [`Offer`]; `None` for rows that do not count as a current price.
/// `names` maps shop ids to names for rows that only refer to their shop.
fn offer_from_row(row: &Value, currency: Currency, names: &HashMap<u64, String>) -> Option<Offer> {
    if !row.get("condition")?.as_str()?.eq_ignore_ascii_case("new") {
        return None;
    }
    let in_stock = match row.get("stockStatus").and_then(Value::as_str) {
        Some("OutOfStock") => return None,
        Some("InStock") => Some(true),
        _ => None,
    };
    if row.get("isPaidMembership").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let price = row.get("price")?;
    if price.get("currency")?.as_str()? != currency.code() {
        return None;
    }
    let amount = price.get("amount")?.as_f64()?;
    if !amount.is_finite() || amount <= 0.0 {
        return None;
    }
    let shop_id = row.get("shopId").and_then(Value::as_u64);
    let merchant = shop_name(row)
        .or_else(|| shop_id.and_then(|id| names.get(&id).cloned()))
        .unwrap_or_else(|| format!("shop {}", shop_id.unwrap_or(0)));
    Some(Offer { merchant, price: Money::from_major(amount, currency), url: None, in_stock })
}

/// Product name: JSON-LD `Product`, else the summary's `productName`, else the page title.
fn title(html: &str, flight: &str) -> Option<String> {
    static PRODUCT_NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""productName":"((?:[^"\\]|\\.)*)""#).expect("valid regex"));
    if let Some(name) = ld_product(html).and_then(|p| p.get("name").and_then(Value::as_str).map(str::to_string)) {
        return clean(&name);
    }
    if let Some(caps) = PRODUCT_NAME.captures(flight)
        && let Some(raw) = caps.get(1)
        && let Ok(name) = serde_json::from_str::<String>(&format!("\"{}\"", raw.as_str()))
    {
        return clean(&name);
    }
    meta_content(html, "og:title").and_then(|t| clean(&t))
}

/// Picture: the 800 px `og:image`, else the JSON-LD `Product.image`.
fn image(html: &str) -> Option<String> {
    meta_content(html, "og:image").filter(|u| u.starts_with("https://")).or_else(|| {
        let product = ld_product(html)?;
        match product.get("image")? {
            Value::String(url) => Some(url.clone()),
            Value::Array(urls) => urls.iter().find_map(|u| u.as_str().map(str::to_string)),
            _ => None,
        }
    })
}

/// The JSON-LD object of `@type` `Product`, if the page has one.
fn ld_product(html: &str) -> Option<Value> {
    json_ld_blocks(html).into_iter().find(|b| b.get("@type").and_then(Value::as_str) == Some("Product"))
}

fn clean(text: &str) -> Option<String> {
    let text = strip_tags(text);
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const UK_5600X: &str = include_str!("../tests/fixtures/product_gb_5588360.html");
    const SE_5600X: &str = include_str!("../tests/fixtures/product_se_5588360.html");
    const DK_5600X: &str = include_str!("../tests/fixtures/product_dk_5588360.html");
    const UK_MX500: &str = include_str!("../tests/fixtures/product_gb_mx500_4644069.html");
    const UK_DISCONTINUED: &str = include_str!("../tests/fixtures/product_gb_discontinued_5667793.html");
    const CHALLENGE: &str = include_str!("../tests/fixtures/challenge_ledenicheur_fr.html");
    const NZ_5600X: &str = include_str!("../tests/fixtures/product_nz_5588360.html");

    #[test]
    fn uk_page_gives_new_offers_title_and_picture() {
        let page = parse_product_page(UK_5600X, Currency::GBP).expect("page");
        assert_eq!(page.title.as_deref(), Some("AMD Ryzen 5 5600X 3.7GHz Socket AM4 Box"));
        assert_eq!(
            page.image_url.as_deref(),
            Some("https://media.pji.nu/d95598fb-f144-4231-97d1-476325bfd22e.webp?width=800&height=800")
        );
        // 16 rows in the page: two used offers (eBay 109.11, CeX 135) are gone, and eBay (8 new
        // offers) and OnBuy (3) count once each with their cheapest offer. Their later rows only
        // refer to the shop object of an earlier row; the name is still resolved.
        let got: Vec<(&str, i64)> = page.offers.iter().map(|o| (o.merchant.as_str(), o.price.cents)).collect();
        assert_eq!(
            got,
            vec![
                ("AWD-IT", 12_399),
                ("Box.co.uk", 13_499),
                ("Amazon Marketplace", 14_049),
                ("eBay", 17_583),
                ("OnBuy", 23_000)
            ]
        );
        assert!(page.offers.iter().all(|o| o.price.currency == Currency::GBP && o.in_stock == Some(true)));
        assert!(page.offers.iter().all(|o| !o.merchant.starts_with("shop ")));
    }

    #[test]
    fn swedish_page_skips_sold_out_offers_and_keeps_sale_prices() {
        let page = parse_product_page(SE_5600X, Currency::SEK).expect("page");
        assert!(page.title.as_deref().is_some_and(|t| t.contains("Ryzen 5 5600X")));
        // 14 rows: 2 sold out and 2 member-only, 10 usable (two of them sale prices).
        assert_eq!(page.offers.len(), 10);
        assert!(page.offers.iter().all(|o| o.price.currency == Currency::SEK));
        assert!(page.offers.iter().all(|o| o.in_stock == Some(true)));
    }

    #[test]
    fn unknown_stock_is_kept_without_a_claim() {
        let page = parse_product_page(DK_5600X, Currency::DKK).expect("page");
        // 12 rows, CDON three times: 10 shops.
        assert_eq!(page.offers.len(), 10);
        assert_eq!(page.offers.iter().filter(|o| o.in_stock.is_none()).count(), 2);
        let cdon: Vec<i64> = page.offers.iter().filter(|o| o.merchant == "CDON").map(|o| o.price.cents).collect();
        assert_eq!(cdon, vec![137_400]);
    }

    #[test]
    fn only_a_sold_out_new_offer_and_a_used_one_means_no_current_offer() {
        let page = parse_product_page(UK_MX500, Currency::GBP).expect("page");
        assert!(page.offers.is_empty());
        assert!(page.title.is_some());
        let nz = parse_product_page(NZ_5600X, Currency::NZD).expect("page");
        assert!(nz.offers.is_empty(), "all four offers are out of stock");
    }

    #[test]
    fn discontinued_product_has_an_empty_list_and_no_json_ld_product() {
        let page = parse_product_page(UK_DISCONTINUED, Currency::GBP).expect("page");
        assert!(page.offers.is_empty());
        assert!(page.title.is_some(), "title falls back to the summary or the page title");
    }

    #[test]
    fn offers_in_another_currency_are_ignored() {
        let page = parse_product_page(UK_5600X, Currency::EUR).expect("page");
        assert!(page.offers.is_empty());
    }

    #[test]
    fn a_page_without_offer_rows_is_a_parse_error() {
        assert!(matches!(
            parse_product_page("<html><title>x</title></html>", Currency::GBP),
            Err(ProviderError::Parse(_))
        ));
        // The Cloudflare challenge of ledenicheur.fr must not be mistaken for an empty product.
        assert!(matches!(parse_product_page(CHALLENGE, Currency::EUR), Err(ProviderError::Parse(_))));
    }

    #[test]
    fn rows_are_judged_one_by_one() {
        let row = |extra: &str| -> Value {
            serde_json::from_str(&format!(
                r#"{{"shopId":1,"shopOfferId":"a","price":{{"amount":10.5,"currency":"GBP"}},"condition":"New","stockStatus":"InStock","shop":{{"name":"S"}}{extra}}}"#
            ))
            .expect("json")
        };
        let ok = offer_from_row(&row(""), Currency::GBP, &HashMap::new()).expect("offer");
        assert_eq!((ok.price.cents, ok.merchant.as_str()), (1050, "S"));
        assert!(offer_from_row(&row(r#","isPaidMembership":true"#), Currency::GBP, &HashMap::new()).is_none());
        assert!(offer_from_row(&row(r#","condition":"Used""#), Currency::GBP, &HashMap::new()).is_none());
        let refurbished: Value =
            serde_json::from_str(r#"{"price":{"amount":1,"currency":"GBP"},"condition":"Refurbished"}"#).expect("json");
        assert!(offer_from_row(&refurbished, Currency::GBP, &HashMap::new()).is_none());
        let zero: Value =
            serde_json::from_str(r#"{"price":{"amount":0,"currency":"GBP"},"condition":"New"}"#).expect("json");
        assert!(offer_from_row(&zero, Currency::GBP, &HashMap::new()).is_none());
        let undefined: Value = serde_json::from_str(r#"{"price":"$undefined","condition":"New"}"#).expect("json");
        assert!(offer_from_row(&undefined, Currency::GBP, &HashMap::new()).is_none());
        // A row that only refers to its shop takes the name known for its shop id.
        let reference: Value = serde_json::from_str(
            r#"{"shopId":7,"price":{"amount":2,"currency":"GBP"},"condition":"New","shop":"$8b:props:children:0:props:offerRows:0:shop"}"#,
        )
        .expect("json");
        let names = HashMap::from([(7, "eBay".to_string())]);
        assert_eq!(offer_from_row(&reference, Currency::GBP, &names).expect("offer").merchant, "eBay");
        assert_eq!(offer_from_row(&reference, Currency::GBP, &HashMap::new()).expect("offer").merchant, "shop 7");
    }
}
