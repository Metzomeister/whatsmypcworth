//! The product page (`/<slug>-a<id>.html`, current 2026 layout).
//!
//! The page inlines the product as a JavaScript object literal (research/geizhals/NOTES.md,
//! Verification D):
//!
//! ```text
//! product: {
//! id: 2659495,
//! name: 'Intel Core i5\u002d12400F, 6P/12T, 2.50\u002d4.40GHz, boxed',
//! url: 'https://geizhals.eu/intel\u002dcore\u002di5\u002d12400f\u002dbx8071512400f\u002da2659495.html',
//! images: [{"t":"jpg","u":"https://gzhls.at/pix/5e/e1/5ee193c8532a881e-l.webp","w":1393,"h":1500,"s":0}, ...],
//! mpn: 'BX8071512400F', gtin: '', highPrice: 199.9, lowPrice: 139.05, offerCount: 81,
//! offers: [{"merchant_name":"Mindfactory","raw_price":139.05,"ampel":2, ...}, ...],
//! currency: 'EUR', ...
//! }
//! ```
//!
//! The same page also holds dozens of click-tracking objects `product: { id: '2659495', ... }`
//! (id quoted, no offers); only the block with a numeric id is the product. The `offers` array
//! is valid JSON, holds at most 30 offers (fewer than `offerCount` on popular products) and its
//! prices exclude shipping.

use regex::Regex;
use std::sync::LazyLock;
use wmpcw_core::ProviderError;
use wmpcw_core::extract::{balanced_json, decode_entities, parse_price, strip_tags};
use wmpcw_model::{Currency, Money, Offer};

use crate::script::{js_string, json_cents, object_fields};
use crate::site;

/// What the product page says about one product.
#[derive(Clone, Debug, PartialEq)]
pub struct ProductPage {
    /// Product id of the data block (normally the id that was asked for).
    pub id: String,
    pub title: Option<String>,
    /// Page path as Geizhals writes it, e.g. `/amd-ryzen-5-5600x-100-000000065-a2392521.html`.
    pub slug_path: Option<String>,
    /// Main picture in the largest size the page offers (`-l.webp` on `gzhls.at`).
    pub image_url: Option<String>,
    pub mpn: Option<String>,
    pub gtin: Option<String>,
    pub currency: Currency,
    /// The cheapest price the page states (`lowPrice`), in hundredths.
    pub low_price: Option<i64>,
    /// Number of offers the page states (`offerCount`); may exceed `offers.len()`.
    pub offer_count: Option<u32>,
    /// Offers of the inline list, in page order.
    pub offers: Vec<Offer>,
}

/// Parses a product page. `wanted_id` is the id that was requested: when the page holds
/// several numeric product blocks, the one with that id wins; otherwise the first one is used
/// (Geizhals may redirect a merged product to its successor).
pub fn parse_product_page(html: &str, wanted_id: &str) -> Result<ProductPage, ProviderError> {
    static BLOCK_START: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"product:\s*\{\s*id:\s*([0-9]{1,10})\s*,").expect("valid regex"));

    let mut chosen: Option<(usize, String)> = None;
    for caps in BLOCK_START.captures_iter(html) {
        let (Some(all), Some(id)) = (caps.get(0), caps.get(1)) else { continue };
        let brace = all.start() + all.as_str().find('{').unwrap_or(0);
        let is_wanted = id.as_str() == wanted_id;
        if chosen.is_none() || is_wanted {
            chosen = Some((brace, id.as_str().to_string()));
        }
        if is_wanted {
            break;
        }
    }
    let (brace, id) = chosen
        .ok_or_else(|| ProviderError::parse("product data block (`product: { id: <number>, ... }`) not found"))?;
    let block = balanced_json(html, brace).ok_or_else(|| ProviderError::parse("product data block is not closed"))?;
    let fields =
        object_fields(block).ok_or_else(|| ProviderError::parse("product data block is not a readable object"))?;
    let field = |name: &str| fields.iter().find(|(k, _)| k == name).map(|(_, v)| *v);
    let text_field = |name: &str| field(name).and_then(js_string).map(|s| clean_text(&s)).filter(|s| !s.is_empty());

    let currency = text_field("currency").and_then(|c| Currency::parse(&c)).unwrap_or(Currency::EUR);
    let slug_path = text_field("url").and_then(|u| site::slug_path_of(&u, &id));
    let image_url = field("images").and_then(best_image);
    let low_price = field("lowPrice").and_then(crate::script::decimal_to_cents).filter(|c| *c > 0);
    let offer_count = field("offerCount").and_then(|v| v.trim().parse::<u32>().ok());
    let offers = match field("offers") {
        Some(raw) => parse_offers(raw, currency)?,
        None => Vec::new(),
    };
    Ok(ProductPage {
        title: text_field("name"),
        mpn: text_field("mpn"),
        gtin: text_field("gtin").filter(|g| g.bytes().all(|c| c.is_ascii_digit()) && (8..=14).contains(&g.len())),
        id,
        slug_path,
        image_url,
        currency,
        low_price,
        offer_count,
        offers,
    })
}

/// The main picture (`"s":0`, else the first) of an `images` array.
fn best_image(raw: &str) -> Option<String> {
    let images: Vec<serde_json::Value> = serde_json::from_str(raw).ok()?;
    let url_of = |img: &serde_json::Value| {
        img.get("u")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
            .map(str::to_string)
    };
    images
        .iter()
        .filter(|img| img.get("s").and_then(serde_json::Value::as_i64) == Some(0))
        .chain(images.iter())
        .find_map(url_of)
}

/// Reads the `offers` JSON array.
fn parse_offers(raw: &str, currency: Currency) -> Result<Vec<Offer>, ProviderError> {
    let items: Vec<serde_json::Value> =
        serde_json::from_str(raw).map_err(|e| ProviderError::parse(format!("offers list is not JSON: {e}")))?;
    Ok(items.iter().filter_map(|item| parse_offer(item, currency)).collect())
}

fn parse_offer(item: &serde_json::Value, currency: Currency) -> Option<Offer> {
    let cents = item
        .get("raw_price")
        .and_then(json_cents)
        .or_else(|| item.get("price_orig").and_then(json_cents))
        .or_else(|| {
            item.get("price_el").and_then(serde_json::Value::as_str).and_then(|el| parse_price(&strip_tags(el)))
        })
        .filter(|c| *c > 0)?;
    let merchant = item
        .get("merchant_name")
        .and_then(serde_json::Value::as_str)
        .map(clean_text)
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "?".to_string());
    // NOTE(terms): the offer link is Geizhals' own `/redir/...` click-out address, which its
    // robots.txt disallows for crawlers. It is only handed to the user's browser when they click
    // an offer; this crate never requests it.
    let url = item
        .get("merchant_link_data")
        .and_then(|d| d.get("url"))
        .and_then(serde_json::Value::as_str)
        .filter(|u| u.starts_with("https://"))
        .map(str::to_string);
    Some(Offer { merchant, price: Money::new(cents, currency), url, in_stock: availability(item.get("ampel")) })
}

/// The availability light of an offer: 2 = in stock at the shop (green). 1 = deliverable at
/// short notice (yellow) and 0 = not in stock but orderable with a delivery time make no claim
/// (`None`): the data has no clear "not available" marker, so `Some(false)` is never reported.
fn availability(ampel: Option<&serde_json::Value>) -> Option<bool> {
    match ampel.and_then(serde_json::Value::as_i64) {
        Some(2) => Some(true),
        _ => None,
    }
}

/// Decodes entities a JavaScript string may still carry and collapses whitespace.
fn clean_text(text: &str) -> String {
    decode_entities(text).split_whitespace().collect::<Vec<_>>().join(" ")
}
