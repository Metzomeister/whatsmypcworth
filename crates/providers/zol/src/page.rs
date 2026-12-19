//! Parsers for ZOL product pages: the overview `index<ID>.shtml` and the price comparison
//! `price.shtml`, live and as archived since 2019 (research/china/NOTES.md §1.5, §1.6, §2.2).
//!
//! ZOL serves GBK; pages are decoded as GB18030 (a superset) before they get here. The markup is
//! invalid HTML in places (nested duplicate `<a>`), so everything is read with regular
//! expressions scoped to the block it belongs to: a page-wide price regex would pick up prices of
//! related products from the side bars.
//!
//! Offer markup seen on the price page:
//! 1. current: `<div class="brand-seller--main brand-mol-jd ...">` with the shop name in
//!    `span.brand-name > a[title]` and the price after `<font>￥</font>`;
//! 2. current, opaque web-shop listing: `<div class="brand-seller--moudle" id="brand-seller-tmall">`
//!    without a `brand-mol-*` block (a Taobao search link covering several models) - not used;
//! 3. archived 2019-2022: `<div class="brand-seller--moudle" id="brand-seller-jd">` with
//!    `<span class="price">&yen;1399</span>` (also `suning`, ZOL's own `zol` shop).
//!
//! Beijing dealers are `div.merchant__item[data-mid]` blocks, each read on its own.

use crate::urls::{absolute, jd_item_url};
use regex::Regex;
use std::sync::LazyLock;
use wmpcw_core::ProviderError;
use wmpcw_core::extract::{decode_entities, parse_price, strip_tags};
use wmpcw_model::{Currency, Date, Money, Offer};

/// Decodes a ZOL page (GBK bytes) to text. GB18030 is a superset of GBK.
pub fn decode(bytes: &[u8]) -> String {
    let (text, _, _) = encoding_rs::GB18030.decode(bytes);
    text.into_owned()
}

/// ZOL's "参考报价" (reference price): a number or a status text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reference {
    /// Price in hundredths of a yuan.
    Price(i64),
    /// `概念产品` (announced), `即将上市` (coming soon), `停产` (discontinued), `价格面议`
    /// (price on request), `暂无报价` (no price) ...
    Status(String),
}

impl Reference {
    /// `true` for the statuses that say the product was not on sale yet.
    pub fn not_yet_on_sale(&self) -> bool {
        matches!(self, Reference::Status(s) if s.contains("概念产品") || s.contains("即将上市"))
    }

    pub fn price(&self) -> Option<i64> {
        match self {
            Reference::Price(cents) => Some(*cents),
            Reference::Status(_) => None,
        }
    }
}

/// A dated price from one of the series embedded in a price page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeriesPoint {
    pub date: Date,
    /// Hundredths of a yuan.
    pub cents: i64,
}

/// Everything read from one product page (overview or price page).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProductPage {
    /// `proId` of the page's `_PRO_` object.
    pub id: Option<u64>,
    /// Product name as ZOL shows it (UTF-8, Chinese kept).
    pub title: Option<String>,
    /// Product photo as the page names it (overview pages only).
    pub image_url: Option<String>,
    /// Category slug from the link to the overview page.
    pub category: Option<String>,
    /// Reference price (`参考报价` / `当地参考价`).
    pub reference: Option<Reference>,
    /// Nationwide dealer price range in hundredths (overview pages only).
    pub dealer_range: Option<(i64, i64)>,
    /// Nationwide number of dealers (overview pages only).
    pub dealer_count: Option<u32>,
    /// Web-shop offers (JD, Taobao, Suning, ZOL's shop).
    pub shop_offers: Vec<Offer>,
    /// Local dealer offers (price page, default city Beijing).
    pub dealer_offers: Vec<Offer>,
    /// `chartArr.prices`: ZOL's reference price on the days it was confirmed (at most 7 points).
    pub reference_series: Vec<SeriesPoint>,
    /// `jdBijiaJson`: JD's daily price (only on pages archived around 2019).
    pub jd_series: Vec<SeriesPoint>,
}

impl ProductPage {
    /// All offers, web shops first.
    pub fn offers(&self) -> Vec<Offer> {
        self.shop_offers.iter().chain(self.dealer_offers.iter()).cloned().collect()
    }
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid regex")
}

static H1: LazyLock<Regex> = LazyLock::new(|| re(r#"(?s)<h1 class="product-model__name"[^>]*>(.*?)</h1>"#));
static PRO_ID: LazyLock<Regex> = LazyLock::new(|| re(r#"(?s)var _PRO_\s*=\s*\{.{0,400}?proId\s*:\s*'(\d+)'"#));
/// The mobile alternate (`<meta http-equiv="mobile-agent" content="...url=https://wap.zol.com.cn/1343/1342305/index.html">`),
/// present on every product page, also where the `_PRO_` script block is missing.
static MOBILE_ALTERNATE: LazyLock<Regex> =
    LazyLock::new(|| re(r#"url=(https?://wap\.zol\.com\.cn/\d+/\d+/[a-z_0-9]+\.html)"#));
static META_IMAGE: LazyLock<Regex> = LazyLock::new(|| re(r#"<meta itemprop="image" content="([^"]+)""#));
static OVERVIEW_LINK: LazyLock<Regex> =
    LazyLock::new(|| re(r#"href="(?:https?:)?(?://detail\.zol\.com\.cn)?/([a-z_]+)/index(\d+)\.shtml""#));
static REFERENCE: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?s)(?:参考报价|当地参考价)：</strong>.{0,400}?class="price-type"[^>]*>([^<]*)<"#));
static LOCAL_PRICE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?s)id="_j_local_price".{0,1200}?</dd>"#));
static RANGE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?:&yen;|￥|¥)\s*([\d,]+)(?:\s*-\s*([\d,]+))?</a>"#));
static DEALER_COUNT: LazyLock<Regex> = LazyLock::new(|| re(r"（共<em>(\d+)</em>家经销商）"));
static B2C_BLOCK: LazyLock<Regex> = LazyLock::new(|| re(r#"(?s)class="[^"]*price__b2c[^"]*".*?</ul>"#));
static HREF: LazyLock<Regex> = LazyLock::new(|| re(r#"(?:data-)?href="([^"]+)""#));
static M_NAME: LazyLock<Regex> = LazyLock::new(|| re(r#"class="m-name">([^<]+)<span class="m-price[^"]*">([^<]*)<"#));
static OLD_B2C_NAME: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?s)class="name"[^>]*>(?:\s*<img[^>]*>)?\s*([^<]+?)\s*</a>"#));
static OLD_B2C_PRICE: LazyLock<Regex> = LazyLock::new(|| re(r#"class="price"\s*>\s*((?:&yen;|￥|¥)\s*[\d,]+)"#));
static LI_CLASS: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s*class="b2c-([a-z]+)""#));
static SELLER_NAME: LazyLock<Regex> = LazyLock::new(|| re(r#"class="brand-name"><a [^>]*title="([^"]*)""#));
static SELLER_PRICE: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?s)class="price"[^>]*>\s*<font>\s*(?:￥|&yen;|¥)\s*</font>\s*([\d,]+)"#));
static MOUDLE: LazyLock<Regex> =
    LazyLock::new(|| re(r#"<div class="brand-seller--moudle[^"]*" id="brand-seller-([a-z]+)""#));
static MOUDLE_PRICE: LazyLock<Regex> = LazyLock::new(|| re(r#"<span class="price">\s*((?:&yen;|￥|¥)\s*[\d,]+)"#));
static MERCHANT_NAME: LazyLock<Regex> = LazyLock::new(|| re(r#"<h3><a href="([^"]*)"[^>]*title="([^"]*)""#));
static MERCHANT_PRICE: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?s)class="merchant__price".{0,600}?(?:￥|&yen;|¥)\s*([\d,]+)"#));
static CHART: LazyLock<Regex> = LazyLock::new(|| re(r"var chartArr\s*=\s*(\{.*?\});"));
static JD_BIJIA: LazyLock<Regex> = LazyLock::new(|| re(r"jdBijiaJson\s*=\s*(\{[^}]*\})"));

/// Longest stretch of a block scanned after its start marker.
const BLOCK_LIMIT: usize = 6000;

/// Reads an overview or price page. Fails only when the page has no product name at all
/// (then it is not a product page); every other field is optional.
pub fn parse_product_page(html: &str) -> Result<ProductPage, ProviderError> {
    let title = H1
        .captures(html)
        .and_then(|c| c.get(1))
        .map(|m| clean_title(m.as_str()))
        .filter(|t| !t.is_empty())
        .ok_or_else(|| ProviderError::parse("ZOL product page without h1.product-model__name"))?;
    let id = PRO_ID.captures(html).and_then(|c| c.get(1)).and_then(|m| m.as_str().parse::<u64>().ok()).or_else(|| {
        MOBILE_ALTERNATE
            .captures(html)
            .and_then(|c| c.get(1))
            .and_then(|m| crate::urls::parse_product_address(m.as_str()))
            .map(|a| a.id)
    });
    let category = category_link(html, id);
    let image_url =
        META_IMAGE.captures(html).and_then(|c| c.get(1)).and_then(|m| absolute(&decode_entities(m.as_str())));
    let reference = REFERENCE.captures(html).and_then(|c| c.get(1)).and_then(|m| reference_of(m.as_str()));

    let (dealer_range, dealer_count) = dealer_summary(html);
    let mut shop_offers = brand_seller_offers(html);
    if shop_offers.is_empty() {
        shop_offers = quick_shop_offers(html);
    }
    Ok(ProductPage {
        id,
        title: Some(title),
        image_url,
        category,
        reference,
        dealer_range,
        dealer_count,
        shop_offers,
        dealer_offers: dealer_offers(html),
        reference_series: chart_series(html),
        jd_series: jd_series(html),
    })
}

/// Name text: tags removed, entities decoded, whitespace collapsed, the price page's
/// decorations removed: "比价" (price comparison), and on pages archived around 2019 the city
/// before and "报价" (quotes) after the name (`北京三星970 EVO Plus NVMe M.2（1TB）报价`).
fn clean_title(html: &str) -> String {
    let text = strip_tags(html);
    let mut text = text.trim();
    for suffix in ["比价", "报价"] {
        text = text.strip_suffix(suffix).unwrap_or(text).trim_end();
    }
    if let Some(rest) = text.strip_prefix("北京")
        && !rest.trim().is_empty()
    {
        text = rest;
    }
    text.trim().to_string()
}

/// Category of the page's own product, from a link to its overview page.
fn category_link(html: &str, id: Option<u64>) -> Option<String> {
    let id = id?;
    OVERVIEW_LINK
        .captures_iter(html)
        .find(|c| c.get(2).and_then(|m| m.as_str().parse::<u64>().ok()) == Some(id))
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

fn reference_of(text: &str) -> Option<Reference> {
    let text = decode_entities(text);
    let text = text.trim().trim_start_matches(['￥', '¥']).trim();
    if text.is_empty() {
        return None;
    }
    if text.chars().all(|c| c.is_ascii_digit() || c == ',' || c == '.') {
        return yuan(text).map(Reference::Price);
    }
    Some(Reference::Status(text.to_string()))
}

/// A price text such as `1510`, `&yen;1,399`, `￥899` in hundredths of a yuan; `None` without
/// digits or for zero.
pub fn yuan(text: &str) -> Option<i64> {
    let text = text.replace("&yen;", "");
    parse_price(&text).filter(|&cents| cents > 0)
}

fn cny(cents: i64) -> Money {
    Money::new(cents, Currency::CNY)
}

/// The text from `start` up to `limit` bytes further, cut back to a character boundary (a cut
/// inside a Chinese character must not lose the whole block). `start` is a match position.
fn window(html: &str, start: usize, limit: usize) -> &str {
    let mut end = start.saturating_add(limit).min(html.len());
    while end > start && !html.is_char_boundary(end) {
        end -= 1;
    }
    html.get(start..end).unwrap_or("")
}

/// Nationwide dealer range and count from the overview's `商家报价` line.
fn dealer_summary(html: &str) -> (Option<(i64, i64)>, Option<u32>) {
    let Some(block) = LOCAL_PRICE.find(html).map(|m| m.as_str()) else { return (None, None) };
    let range = RANGE.captures(block).and_then(|c| {
        let low = yuan(c.get(1)?.as_str())?;
        let high = c.get(2).and_then(|m| yuan(m.as_str())).unwrap_or(low);
        Some((low.min(high), low.max(high)))
    });
    let count = DEALER_COUNT.captures(block).and_then(|c| c.get(1)?.as_str().parse().ok());
    (range, count)
}

/// Web-shop offers of the price page (markup variants 1 and 3, see the module docs).
fn brand_seller_offers(html: &str) -> Vec<Offer> {
    let Some(start) = html.find("section brand-seller") else { return Vec::new() };
    // The section ends where the next page section starts (dealers, related products).
    let rest = html.get(start + 20..).unwrap_or("");
    let end = rest.find(r#"<div class="section "#).or_else(|| rest.find(r#"<div class="section""#));
    let section = match end {
        Some(end) => rest.get(..end).unwrap_or(rest),
        None => window(rest, 0, 40_000),
    };

    let mut offers = Vec::new();
    // Variant 1: one block per shop.
    let marker = r#"<div class="brand-seller--main brand-mol-"#;
    let starts: Vec<usize> = section.match_indices(marker).map(|(i, _)| i).collect();
    for (n, &at) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(section.len());
        let block = window(section, at, end.saturating_sub(at).min(BLOCK_LIMIT));
        let Some(cents) = SELLER_PRICE.captures(block).and_then(|c| yuan(c.get(1)?.as_str())) else { continue };
        let merchant = SELLER_NAME
            .captures(block)
            .and_then(|c| c.get(1))
            .map(|m| decode_entities(m.as_str()).trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| shop_name(block_kind(block)).to_string());
        let url = offer_url(block);
        offers.push(Offer { merchant, price: cny(cents), url, in_stock: None });
    }
    if !offers.is_empty() {
        return offers;
    }
    // Variant 3 (archived): one module per web shop with its id in the element id.
    let modules: Vec<(usize, String)> = MOUDLE
        .captures_iter(section)
        .filter_map(|c| Some((c.get(0)?.start(), c.get(1)?.as_str().to_string())))
        .collect();
    for (n, (at, shop)) in modules.iter().enumerate() {
        let end = modules.get(n + 1).map(|(i, _)| *i).unwrap_or(section.len());
        let block = window(section, *at, end.saturating_sub(*at).min(BLOCK_LIMIT));
        // Taobao/Tmall modules link a search over several models: no price for this product.
        if !matches!(shop.as_str(), "jd" | "suning" | "zol") || block.contains("brand-mol-") {
            continue;
        }
        let Some(cents) = MOUDLE_PRICE.captures(block).and_then(|c| yuan(c.get(1)?.as_str())) else { continue };
        offers.push(Offer {
            merchant: shop_name(shop).to_string(),
            price: cny(cents),
            url: offer_url(block),
            in_stock: None,
        });
    }
    offers
}

/// `jd`, `taobao` ... from a variant-1 block's class.
fn block_kind(block: &str) -> &str {
    block
        .strip_prefix(r#"<div class="brand-seller--main brand-mol-"#)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_alphanumeric()).next())
        .unwrap_or("")
}

fn shop_name(kind: &str) -> &'static str {
    match kind {
        "jd" => "京东",
        "taobao" => "淘宝",
        "tmall" => "天猫",
        "suning" => "苏宁易购",
        "zol" => "Z商城",
        _ => "网店",
    }
}

/// Link of an offer: the JD item page when the block links one, else the block's first link.
fn offer_url(block: &str) -> Option<String> {
    let first = HREF.captures(block).and_then(|c| c.get(1)).map(|m| decode_entities(m.as_str()));
    match first.as_deref().and_then(jd_item_url).or_else(|| jd_item_url(block)) {
        Some(jd) => Some(jd),
        None => first.and_then(|h| absolute(&h)),
    }
}

/// The overview's quick web-shop prices (`在售电商`), current and 2021 markup.
fn quick_shop_offers(html: &str) -> Vec<Offer> {
    let Some(block) = B2C_BLOCK.find(html).map(|m| m.as_str()) else { return Vec::new() };
    let mut offers = Vec::new();
    for item in block.split("<li ").skip(1) {
        let url = offer_url(item);
        if let Some(c) = M_NAME.captures(item) {
            let merchant = c.get(1).map(|m| decode_entities(m.as_str()).trim().to_string()).unwrap_or_default();
            // "预约抢购" (pre-order) and similar texts carry no price.
            let Some(cents) = c.get(2).and_then(|m| yuan(m.as_str())) else { continue };
            offers.push(Offer { merchant, price: cny(cents), url, in_stock: None });
            continue;
        }
        let Some(cents) = OLD_B2C_PRICE.captures(item).and_then(|c| yuan(c.get(1)?.as_str())) else { continue };
        let kind = LI_CLASS.captures(item).and_then(|c| c.get(1)).map(|m| m.as_str()).unwrap_or("");
        let merchant = OLD_B2C_NAME
            .captures(item)
            .and_then(|c| c.get(1))
            .map(|m| decode_entities(m.as_str()).trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| shop_name(kind).to_string());
        offers.push(Offer { merchant, price: cny(cents), url, in_stock: None });
    }
    offers
}

/// Local dealer offers of the price page, each read inside its own `merchant__item` block.
fn dealer_offers(html: &str) -> Vec<Offer> {
    let Some(list_start) = html.find("js_merchantList") else { return Vec::new() };
    let list = html.get(list_start..).unwrap_or("");
    // The dealer list ends with its section; later sections hold other products' prices.
    let list = match list.find(r#"class="section-header""#) {
        Some(end) => list.get(..end).unwrap_or(list),
        None => window(list, 0, 60_000),
    };
    let marker = "merchant__item";
    let starts: Vec<usize> = list.match_indices(marker).map(|(i, _)| i).collect();
    let mut offers = Vec::new();
    for (n, &at) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(list.len());
        let block = window(list, at, end.saturating_sub(at).min(BLOCK_LIMIT));
        if !block.contains("data-mid=") {
            continue;
        }
        let Some(cents) = MERCHANT_PRICE.captures(block).and_then(|c| yuan(c.get(1)?.as_str())) else { continue };
        let (url, merchant) = match MERCHANT_NAME.captures(block) {
            Some(c) => (
                c.get(1).and_then(|m| absolute(m.as_str())),
                c.get(2).map(|m| decode_entities(m.as_str()).trim().to_string()).unwrap_or_default(),
            ),
            None => (None, String::new()),
        };
        let merchant = if merchant.is_empty() { "经销商".to_string() } else { merchant };
        offers.push(Offer { merchant, price: cny(cents), url, in_stock: None });
    }
    offers
}

/// `chartArr.prices` (missing on most live pages; `hits` is a popularity index and ignored).
fn chart_series(html: &str) -> Vec<SeriesPoint> {
    let Some(json) = CHART.captures(html).and_then(|c| c.get(1)) else { return Vec::new() };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json.as_str()) else { return Vec::new() };
    series_of(value.get("prices"))
}

/// `jdBijiaJson` (JD's daily price; only on pages archived around 2019).
fn jd_series(html: &str) -> Vec<SeriesPoint> {
    let Some(json) = JD_BIJIA.captures(html).and_then(|c| c.get(1)) else { return Vec::new() };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json.as_str()) else { return Vec::new() };
    series_of(Some(&value))
}

fn series_of(value: Option<&serde_json::Value>) -> Vec<SeriesPoint> {
    let Some(map) = value.and_then(|v| v.as_object()) else { return Vec::new() };
    let mut points: Vec<SeriesPoint> = map
        .iter()
        .filter_map(|(day, price)| {
            let date: Date = day.parse().ok()?;
            let cents = match price {
                serde_json::Value::Number(n) => n
                    .as_i64()
                    .and_then(|v| v.checked_mul(100))
                    .or_else(|| n.as_f64().map(|f| (f * 100.0).round() as i64))?,
                serde_json::Value::String(s) => yuan(s)?,
                _ => return None,
            };
            (cents > 0).then_some(SeriesPoint { date, cents })
        })
        .collect();
    points.sort_by_key(|p| p.date);
    points.dedup_by_key(|p| p.date);
    points
}
