//! Parsers for kakaku.com pages: addresses, the search result list and the item page.
//!
//! All pages are Shift_JIS (CP932); callers decode them before parsing (prices are ASCII, so a
//! wrong decode would only garble names). Every function here is pure: no I/O.

use regex::Regex;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::LazyLock;
use wmpcw_core::extract::{decode_entities, json_ld_blocks, parse_price};
use wmpcw_model::{ComponentKind, Currency, Money, Offer, ProductCandidate, ProductRef};

/// Provider id used in every [`ProductRef`] of this crate.
pub const PROVIDER_ID: &str = "kakaku";
/// Currency of every kakaku.com price.
pub const JPY: Currency = Currency::JPY;
/// Charset of every kakaku.com page (the WHATWG `shift_jis` decoder is CP932).
pub const CHARSET: &str = "shift_jis";
/// Most candidates returned by a search.
pub const MAX_CANDIDATES: usize = 20;

/// Shop ids of the two marketplaces the research advises to leave out of the offer statistics
/// (`research/east-asia/NOTES.md`, item page correction): Amazon.co.jp and Rakuten Ichiba.
/// kakaku.com's own price history leaves Amazon out as well.
pub const EXCLUDED_SHOPS: [u32; 2] = [1208, 2930];

static ITEM_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:https?://)?(?:www\.|s\.)?kakaku\.com/item/(K\d{10})(?:[/?#]|$)").expect("valid regex")
});
static ITEM_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^K\d{10}$").expect("valid regex"));

/// The product page address of a kakaku.com catalog id.
pub fn item_url(id: &str) -> String {
    format!("https://kakaku.com/item/{id}/")
}

/// The price-history page address of a kakaku.com catalog id.
pub fn price_history_url(id: &str) -> String {
    format!("https://kakaku.com/item/{id}/pricehistory/")
}

/// The search address for `text` (path form, the only one the research verified).
///
/// ASCII letters, digits and `-._~` stay as they are, every other byte is percent-encoded;
/// non-ASCII text is encoded as Shift_JIS first, which is what the site expects. A `/` would
/// end the path segment, so it becomes a space (the search splits words on both).
pub fn search_url(text: &str) -> String {
    let cleaned: String = text.chars().map(|c| if c == '/' || c == '\\' { ' ' } else { c }).collect();
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    let joined = words.join(" ");
    let (bytes, _, _) = encoding_rs::SHIFT_JIS.encode(&joined);
    let mut out = String::with_capacity(bytes.len() * 3 + 32);
    out.push_str("https://search.kakaku.com/");
    for &b in bytes.iter() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out.push('/');
    out
}

/// Recognises a kakaku.com product address (`https://kakaku.com/item/K0001299539/`, also its
/// sub-pages such as `.../pricehistory/`, the `www.` and the smartphone host `s.kakaku.com`).
/// Returns the catalog id and the canonical product address.
pub fn parse_item_url(url: &str) -> Option<(String, String)> {
    let caps = ITEM_URL.captures(url.trim())?;
    let id = caps.get(1)?.as_str().to_ascii_uppercase();
    let url = item_url(&id);
    Some((id, url))
}

/// `true` for a well-formed catalog id (`K` and ten digits).
pub fn is_item_id(id: &str) -> bool {
    ITEM_ID.is_match(id)
}

/// The [`ProductRef`] of a catalog id.
pub fn product_ref(id: &str) -> ProductRef {
    ProductRef { provider: PROVIDER_ID.to_string(), id: id.to_string(), url: item_url(id) }
}

/// Address of a product picture in one of the sizes the image server offers
/// (`s`, `m`, `l`, `ll`, `fullscale`). Not every product has one: the address may answer 404.
pub fn picture_url(id: &str, size: &str) -> String {
    format!("https://img1.kakaku.k-img.com/images/productimage/{size}/{id}.jpg")
}

/// `true` for picture addresses that are placeholders rather than product pictures
/// (lazy-loading spinner, "now printing", "no image").
fn is_placeholder_picture(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("loading.gif") || lower.contains("nowprinting") || lower.contains("noimage") || lower.is_empty()
}

/// Adds `https:` to protocol-relative addresses; drops anything that is not http(s).
fn absolute_url(url: &str) -> Option<String> {
    let url = decode_entities(url.trim());
    if let Some(rest) = url.strip_prefix("//") {
        return Some(format!("https://{rest}"));
    }
    (url.starts_with("https://") || url.starts_with("http://")).then_some(url)
}

// ---------------------------------------------------------------------------------------------
// Search
// ---------------------------------------------------------------------------------------------

/// What the search page said.
#[derive(Clone, Debug, PartialEq)]
pub enum SearchPage {
    /// The list of hits (catalog products only, platform order).
    Hits(Vec<SearchHit>),
    /// The page says nothing was found (`p-resultNone`, served with HTTP 404).
    NoResults,
}

/// One catalog product of the search list.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchHit {
    pub id: String,
    /// Product name as listed, with the maker in front when the name does not contain it.
    pub title: String,
    pub maker: Option<String>,
    /// kakaku.com category name, e.g. `CPU`, `マザーボード`.
    pub category: Option<String>,
    /// Cheapest price shown in the list ("26,980～"), in hundredths.
    pub price_cents: Option<i64>,
    pub shop_count: Option<u32>,
    pub image_url: Option<String>,
}

static RESULT_ITEM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<div class="c-list1_cell p-resultItem[ "]"#).expect("valid regex"));
static ITEM_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)<p class="p-item_name">\s*<a\s+href="([^"]*)"[^>]*>(.*?)</a>"#).expect("valid regex")
});
static ITEM_MAKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<p class="p-item_maker">([^<]*)</p>"#).expect("valid regex"));
static ITEM_CATEGORY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<p class="p-item_category">([^<]*)</p>"#).expect("valid regex"));
static ITEM_PRICE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<em class="p-item_priceNum">([^<]*)</em>"#).expect("valid regex"));
static ITEM_SHOPS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"p-item_shopCounts_num[^"]*">\s*(\d+)\s*<"#).expect("valid regex"));
static ITEM_IMG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<img\s[^>]*class="p-item_visual_entity[^"]*"[^>]*>"#).expect("valid regex"));
static ATTR_DATA_SRC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\sdata-src="([^"]*)""#).expect("valid regex"));
static ATTR_SRC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\ssrc="([^"]*)""#).expect("valid regex"));
static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]*>").expect("valid regex"));

/// Text of an HTML fragment: tags removed, entities decoded, whitespace collapsed.
fn clean_text(html: &str) -> String {
    let no_tags = TAGS.replace_all(html, " ");
    decode_entities(&no_tags).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Parses a search result page (decoded text) and the HTTP status it came with.
///
/// Keeps only catalog products (`https://kakaku.com/item/K##########/`): advertisement rows
/// (`/ksearch/jump/...`, robots-disallowed marketplace links) and complete PCs (`J` ids) are
/// dropped here. Duplicate ids are dropped too. A 404 with the "nothing found" box is
/// [`SearchPage::NoResults`]; any other page without the result list is a parse error.
pub fn parse_search(status: u16, html: &str) -> Result<SearchPage, String> {
    let starts: Vec<usize> = RESULT_ITEM.find_iter(html).map(|m| m.start()).collect();
    if starts.is_empty() {
        if html.contains("p-resultNone") {
            return Ok(SearchPage::NoResults);
        }
        return Err(format!("search page (HTTP {status}) has neither a result list nor the no-result box"));
    }
    let mut hits = Vec::new();
    let mut seen = HashSet::new();
    for (i, &start) in starts.iter().enumerate() {
        let end = starts.get(i + 1).copied().unwrap_or(html.len());
        let Some(cell) = html.get(start..end) else { continue };
        let Some(hit) = parse_search_cell(cell) else { continue };
        if seen.insert(hit.id.clone()) {
            hits.push(hit);
        }
    }
    Ok(SearchPage::Hits(hits))
}

/// One result cell; `None` for advertisements and anything that is not a catalog product.
fn parse_search_cell(cell: &str) -> Option<SearchHit> {
    let name = ITEM_NAME.captures(cell)?;
    let href = decode_entities(name.get(1)?.as_str());
    let caps = ITEM_URL.captures(&href)?;
    // Only the exact catalog address, never a redirect that merely contains it.
    if !href.starts_with("https://kakaku.com/item/") && !href.starts_with("http://kakaku.com/item/") {
        return None;
    }
    let id = caps.get(1)?.as_str().to_string();
    let raw_name = clean_text(name.get(2)?.as_str());
    if raw_name.is_empty() {
        return None;
    }
    let maker =
        ITEM_MAKER.captures(cell).and_then(|c| c.get(1)).map(|m| clean_text(m.as_str())).filter(|m| !m.is_empty());
    let category =
        ITEM_CATEGORY.captures(cell).and_then(|c| c.get(1)).map(|m| clean_text(m.as_str())).filter(|c| !c.is_empty());
    let price_cents = ITEM_PRICE.captures(cell).and_then(|c| c.get(1)).and_then(|m| parse_price(m.as_str()));
    let shop_count = ITEM_SHOPS.captures(cell).and_then(|c| c.get(1)).and_then(|m| m.as_str().parse().ok());
    let image_url = ITEM_IMG.find(cell).and_then(|img| {
        let tag = img.as_str();
        [&ATTR_DATA_SRC, &ATTR_SRC]
            .iter()
            .filter_map(|re| re.captures(tag).and_then(|c| c.get(1)).map(|m| m.as_str()))
            .filter_map(absolute_url)
            .find(|u| !is_placeholder_picture(u))
    });
    let title = title_with_maker(maker.as_deref(), &raw_name);
    Some(SearchHit { id, title, maker, category, price_cents, shop_count, image_url })
}

/// `"Ryzen 5 5600X BOX"` with maker `"AMD"` becomes `"AMD Ryzen 5 5600X BOX"`. Japanese maker
/// names (`インテル`) are not added: they would not help anyone match an English part name.
fn title_with_maker(maker: Option<&str>, name: &str) -> String {
    match maker {
        Some(m) if m.is_ascii() && !name.to_ascii_lowercase().contains(&m.to_ascii_lowercase()) => {
            format!("{m} {name}")
        }
        _ => name.to_string(),
    }
}

/// kakaku.com category names of complete computers (never a component). `ミニPC・スティックPC`
/// is in the search samples (complete mini PCs sold with the searched CPU).
const PC_CATEGORIES: [&str; 4] = ["デスクトップパソコン", "ノートパソコン", "タブレットPC", "ミニPC・スティックPC"];

/// kakaku.com category names that belong to one component kind. Only used to drop hits of a
/// clearly different kind (a motherboard bundle when a CPU is searched); unknown names are kept.
fn categories_of(kind: ComponentKind) -> &'static [&'static str] {
    match kind {
        ComponentKind::Cpu => &["CPU"],
        ComponentKind::Gpu => &["グラフィックボード・ビデオカード"],
        ComponentKind::Motherboard => &["マザーボード"],
        ComponentKind::Memory => &["メモリー"],
        ComponentKind::Storage => {
            &["SSD", "ハードディスク・HDD(3.5インチ)", "ハードディスク・HDD(2.5インチ)", "外付けHDD・ハードディスク"]
        }
        ComponentKind::PowerSupply => &["電源ユニット"],
        ComponentKind::Cooler => &["CPUクーラー", "水冷・クーラー"],
        ComponentKind::Fan => &["ケースファン"],
        ComponentKind::SoundCard => &["サウンドカード・ユニット"],
        ComponentKind::OpticalDrive => &["ブルーレイドライブ", "DVDドライブ"],
        ComponentKind::NetworkCard | ComponentKind::ExpansionCard | ComponentKind::Other => &[],
    }
}

/// `false` for hits that are complete computers, or whose category is known to belong to a
/// different component kind than `kind` (only for kinds whose own categories are known).
pub fn fits_kind(hit: &SearchHit, kind: ComponentKind) -> bool {
    let Some(category) = hit.category.as_deref() else { return true };
    if PC_CATEGORIES.contains(&category) {
        return false;
    }
    let own = categories_of(kind);
    // Kinds without known categories (network cards, other parts) keep everything but PCs.
    if own.is_empty() || own.contains(&category) {
        return true;
    }
    !ComponentKind::ALL.iter().any(|&other| other != kind && categories_of(other).contains(&category))
}

impl SearchHit {
    /// The hit as a [`ProductCandidate`] (score 0; the engine scores).
    pub fn into_candidate(self) -> ProductCandidate {
        ProductCandidate {
            product: product_ref(&self.id),
            title: self.title,
            image_url: self.image_url,
            price_hint: self.price_cents.filter(|c| *c > 0).map(|c| Money::new(c, JPY)),
            mpn: None,
            gtin: None,
            score: 0,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Item page
// ---------------------------------------------------------------------------------------------

/// What the item page says about a product.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemPage {
    pub id: String,
    /// Product name with the brand in front when the name does not contain it.
    pub title: Option<String>,
    /// Product picture (`None` when the product has none: kakaku shows a placeholder).
    pub image_url: Option<String>,
    /// JSON-LD `offers.lowPrice` in hundredths; absent when no shop lists the product.
    pub low_price_cents: Option<i64>,
    /// One entry per shop, in page order (cheapest first on the page).
    pub offers: Vec<ShopOffer>,
}

/// One shop's offer on the item page.
#[derive(Clone, Debug, PartialEq)]
pub struct ShopOffer {
    pub shop_id: u32,
    pub shop_name: String,
    /// Displayed price (tax included, without shipping), in hundredths.
    pub price_cents: i64,
    pub in_stock: Option<bool>,
    /// The shop's page on kakaku.com for this product (not the affiliate redirect).
    pub url: String,
}

static PRICE_LIST_ITEM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<li class="p-priceList_item[ "]"#).expect("valid regex"));
static OFFER_PRICE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<p class="p-priceList_price">\s*([0-9][0-9,]*)"#).expect("valid regex"));
static OFFER_SHOP_LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"href="(https://kakaku\.com/shop/(\d+)/[^"]*)""#).expect("valid regex"));
static OFFER_SHOP_H3: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)class="p-priceList_shopName[^"]*"[^>]*>.*?<h3>(.*?)</h3>"#).expect("valid regex")
});
/// `setCatalystValue('2552','PC-IDEA[kaago]','26900')`; some rows write the quotes as `&#39;`.
static OFFER_CATALYST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"setCatalystValue\((?:'|&#39;)(\d+)(?:'|&#39;),\s*(?:'|&#39;)(.{1,200}?)(?:'|&#39;)\s*,")
        .expect("valid regex")
});
static OFFER_STOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)p-priceList_data-promptDelivery">\s*<p class="p-priceList_txt">(.*?)</p>"#).expect("valid regex")
});
static SHOP_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\]]*\]\s*$").expect("valid regex"));

/// Longest stretch of page text one offer row is searched in (a row is about 3.5 kB).
const MAX_OFFER_ROW_BYTES: usize = 12_000;

/// Parses an item page (decoded text) of catalog id `id`.
///
/// The JSON-LD `Product` block gives name, picture and the lowest price; the shop rows
/// (`p-priceList_item`) give the offers. The page lists shops in up to three groups and then
/// once more in a "more shops" block, so offers are deduplicated by shop id (first row wins).
/// A page that has neither the product's JSON-LD nor shop rows is a parse error.
pub fn parse_item(id: &str, html: &str) -> Result<ItemPage, String> {
    let product = json_ld_product(html);
    if let Some(p) = &product
        && let Some(url) = p.get("url").and_then(Value::as_str)
        && let Some((page_id, _)) = parse_item_url(url)
        && page_id != id
    {
        return Err(format!("item page describes {page_id}, not {id}"));
    }
    let offers = parse_offers(html);
    if product.is_none() && offers.is_empty() {
        return Err("item page has no product JSON-LD and no shop list".into());
    }
    let name = product.as_ref().and_then(|p| p.get("name")).and_then(Value::as_str).map(clean_text);
    let brand = product
        .as_ref()
        .and_then(|p| p.get("brand"))
        .and_then(|b| b.get("name").and_then(Value::as_str).or_else(|| b.as_str()))
        .map(clean_text)
        .filter(|b| !b.is_empty());
    let title = name.filter(|n| !n.is_empty()).map(|n| title_with_maker(brand.as_deref(), &n));
    let image_url = product
        .as_ref()
        .and_then(|p| p.get("image"))
        .and_then(json_image)
        .and_then(|u| absolute_url(&u))
        .filter(|u| !is_placeholder_picture(u));
    let low_price_cents =
        product.as_ref().and_then(|p| p.get("offers")).and_then(|o| o.get("lowPrice")).and_then(json_price_cents);
    Ok(ItemPage { id: id.to_string(), title, image_url, low_price_cents, offers })
}

/// The first JSON-LD object whose `@type` is `Product`.
fn json_ld_product(html: &str) -> Option<Value> {
    json_ld_blocks(html).into_iter().find(|b| match b.get("@type") {
        Some(Value::String(t)) => t == "Product",
        Some(Value::Array(types)) => types.iter().any(|t| t.as_str() == Some("Product")),
        _ => false,
    })
}

/// `image` as a URL string, `ImageObject` or array.
fn json_image(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => items.iter().find_map(json_image),
        Value::Object(o) => o.get("url").or_else(|| o.get("contentUrl")).and_then(Value::as_str).map(str::to_string),
        _ => None,
    }
}

/// A JSON price (`"26980"` or `26980`) in hundredths; `None` unless positive.
fn json_price_cents(value: &Value) -> Option<i64> {
    let cents = match value {
        Value::String(s) => parse_price(s)?,
        Value::Number(n) => n.as_i64().map(|v| v.saturating_mul(100)).or_else(|| {
            let f = n.as_f64()?;
            f.is_finite().then(|| (f * 100.0).round() as i64)
        })?,
        _ => return None,
    };
    (cents > 0).then_some(cents)
}

/// All shop rows of the page, one per shop id, in page order.
fn parse_offers(html: &str) -> Vec<ShopOffer> {
    let starts: Vec<usize> = PRICE_LIST_ITEM.find_iter(html).map(|m| m.start()).collect();
    let mut seen = HashSet::new();
    let mut offers = Vec::new();
    for (i, &start) in starts.iter().enumerate() {
        let next = starts.get(i + 1).copied().unwrap_or(html.len());
        let mut end = next.min(start.saturating_add(MAX_OFFER_ROW_BYTES)).min(html.len());
        while !html.is_char_boundary(end) {
            end -= 1;
        }
        let Some(row) = html.get(start..end) else { continue };
        let Some(offer) = parse_offer_row(row) else { continue };
        if seen.insert(offer.shop_id) {
            offers.push(offer);
        }
    }
    offers
}

/// One shop row; `None` when its price or shop id is missing.
fn parse_offer_row(row: &str) -> Option<ShopOffer> {
    let price_cents = OFFER_PRICE.captures(row).and_then(|c| c.get(1)).and_then(|m| parse_price(m.as_str()))?;
    if price_cents <= 0 {
        return None;
    }
    let link = OFFER_SHOP_LINK.captures(row);
    let catalyst = OFFER_CATALYST.captures(row);
    let shop_id: u32 = link
        .as_ref()
        .and_then(|c| c.get(2))
        .or_else(|| catalyst.as_ref().and_then(|c| c.get(1)))
        .and_then(|m| m.as_str().parse().ok())?;
    let shop_name = OFFER_SHOP_H3
        .captures(row)
        .and_then(|c| c.get(1))
        .map(|m| clean_text(m.as_str()))
        .filter(|n| !n.is_empty())
        .or_else(|| {
            catalyst
                .as_ref()
                .and_then(|c| c.get(2))
                .map(|m| clean_text(&SHOP_SUFFIX.replace(m.as_str(), "")))
                .filter(|n| !n.is_empty())
        })
        .unwrap_or_else(|| format!("shop {shop_id}"));
    let url = link
        .as_ref()
        .and_then(|c| c.get(1))
        .map(|m| decode_entities(m.as_str()))
        .unwrap_or_else(|| format!("https://kakaku.com/shop/{shop_id}/"));
    let in_stock = OFFER_STOCK.captures(row).and_then(|c| c.get(1)).and_then(|m| stock_state(&clean_text(m.as_str())));
    Some(ShopOffer { shop_id, shop_name, price_cents, in_stock, url })
}

/// Stock column: `在庫あり` = in stock; sold-out wordings = not in stock; everything else
/// (`問合せ` "ask the shop", `3営業日以内` "ships within 3 business days", `取り寄せ`
/// "back-order") says nothing definite.
fn stock_state(text: &str) -> Option<bool> {
    if text.contains("在庫あり") {
        Some(true)
    } else if ["在庫なし", "在庫切れ", "品切れ", "完売", "販売終了", "入荷未定"].iter().any(|w| text.contains(w))
    {
        Some(false)
    } else {
        None
    }
}

impl ItemPage {
    /// The shop offers that count for the statistics: all shops except Amazon and Rakuten
    /// ([`EXCLUDED_SHOPS`]) - unless nothing else is left, then all of them (a product sold
    /// only there still has a price).
    pub fn counted_offers(&self) -> Vec<Offer> {
        let others: Vec<&ShopOffer> = self.offers.iter().filter(|o| !EXCLUDED_SHOPS.contains(&o.shop_id)).collect();
        let chosen: Vec<&ShopOffer> = if others.is_empty() { self.offers.iter().collect() } else { others };
        chosen
            .into_iter()
            .map(|o| Offer {
                merchant: o.shop_name.clone(),
                price: Money::new(o.price_cents, JPY),
                url: Some(o.url.clone()),
                in_stock: o.in_stock,
            })
            .collect()
    }
}
