//! Parser for PCPartPicker product pages: live pages and web-archive copies (2019 to today).
//!
//! Everything comes from the server-rendered HTML (research/pcpartpicker/NOTES.md, section 3):
//! the first `<title>` (`"{name} ({mpn}) - PCPartPicker"`; the inline SVG sprite later holds
//! about 50 more `<title>` elements), the picture list `var images = [...]` (`carousel_images`
//! before 2019-04), the country selector, the offers table in `div#prices` and the inline
//! price chart (see [`crate::chart`]).

use crate::chart::Chart;
use regex::Regex;
use std::sync::LazyLock;
use wmpcw_core::extract::{balanced_json, decode_entities, meta_content, strip_tags};

/// What kind of page this is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PageKind {
    /// A product page (title ends with ` - PCPartPicker`).
    Product,
    /// `Page Not Found - PCPartPicker` (unknown id; served with status 404).
    NotFound,
    /// `Region Not Available - PCPartPicker` (served with status 200 by retired sub-domains).
    RegionNotAvailable,
    /// PCPartPicker's own block page: `<title>Unavailable</title> ... PCPartPicker is unavailable. Refcode: ...`.
    Unavailable,
    /// Anything else (a challenge page, an empty body, a different site).
    Other,
}

/// One row of the offers table.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RawOffer {
    /// Shop name (`img alt`, entities decoded), else its tag.
    pub merchant: String,
    /// Item price in hundredths: base price minus promotion, without shipping and tax (the value
    /// the price chart records). Falls back to the total when the base price is missing.
    pub item_cents: i64,
    /// The total (base - promo + shipping + tax) in hundredths.
    pub total_cents: Option<i64>,
    /// `false` when the total ends with `+` (shipping or tax unknown).
    pub total_complete: bool,
    /// `Some(true)` "In stock", `Some(false)` out of stock or not yet deliverable ("Available
    /// soon"), `None` when the cell is empty.
    pub in_stock: Option<bool>,
    /// The shop link (absolute).
    pub url: Option<String>,
}

/// Everything read from one product page.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProductPage {
    pub kind: PageKind,
    /// Product name as shown, with the part number in brackets.
    pub title: Option<String>,
    /// The largest picture (`.1600.jpg`), absolute `https://` address.
    pub image_url: Option<String>,
    /// The site the page was rendered for (`us`, `de`, `uk`, ...).
    pub region: Option<String>,
    pub offers: Vec<RawOffer>,
    /// The price-history chart, `None` when the page has none.
    pub chart: Option<Chart>,
}

static TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<title[^>]*>(.*?)</title>").expect("valid regex"));
static REGION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"<option value="([a-z]{2})" selected"#).expect("valid regex"));
static IMAGES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"var (?:images|carousel_images)\s*=\s*\[").expect("valid regex"));
static IMAGE_SRC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\bsrc\s*:\s*"([^"]+)""#).expect("valid regex"));
static CHART: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"var (?:chart_data|phistmulti)\s*=\s*\[").expect("valid regex"));
static CHART_WINDOW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"init_price_history_chart\(\s*'#price_history'\s*,\s*'[^']*'\s*,\s*chart_data\s*,\s*(\d+)\s*,\s*(\d+)")
        .expect("valid regex")
});
static ROW_START: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<tr[\s>]").expect("valid regex"));
static CELL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)<td class="([^"]*)"[^>]*>(.*?)</td>"#).expect("valid regex"));
static ALT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\balt="([^"]*)""#).expect("valid regex"));
static HREF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\bhref="([^"]+)""#).expect("valid regex"));
static MERCHANT_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"data-merchant-tag="([^"]+)"|href="/mr/([A-Za-z0-9_-]+)/"#).expect("valid regex"));
static AMOUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d[\d,]*)(?:\.(\d{1,2}))?").expect("valid regex"));

/// Parses a product page. `host` is the site the page belongs to (for relative shop links).
///
/// Never fails: what is missing stays empty, and [`ProductPage::kind`] says what the page is.
pub(crate) fn parse_page(html: &str, host: &str) -> ProductPage {
    let raw_title = TITLE.captures(html).and_then(|c| c.get(1)).map(|m| clean(m.as_str())).unwrap_or_default();
    let kind = page_kind(&raw_title, html);
    let title = match kind {
        PageKind::Product => raw_title.strip_suffix("- PCPartPicker").map(|t| t.trim().to_string()),
        _ => None,
    }
    .filter(|t| !t.is_empty());
    if kind != PageKind::Product {
        return ProductPage { kind, title, image_url: None, region: None, offers: Vec::new(), chart: None };
    }
    ProductPage {
        kind,
        title,
        image_url: image_url(html),
        region: REGION.captures(html).and_then(|c| c.get(1)).map(|m| m.as_str().to_string()),
        offers: offers(html, host),
        chart: chart(html),
    }
}

fn page_kind(title: &str, html: &str) -> PageKind {
    // The first 2 kB, cut at a character boundary (`get` would give `None` inside a multi-byte
    // character and the check would silently see nothing).
    let mut cut = html.len().min(2048);
    while !html.is_char_boundary(cut) {
        cut = cut.saturating_sub(1);
    }
    let head = html.get(..cut).unwrap_or("");
    if title.eq_ignore_ascii_case("Unavailable") || head.contains("PCPartPicker is unavailable") {
        return PageKind::Unavailable;
    }
    match title.strip_suffix("- PCPartPicker").map(str::trim) {
        Some("Page Not Found") => PageKind::NotFound,
        Some("Region Not Available") => PageKind::RegionNotAvailable,
        Some(_) => PageKind::Product,
        None => PageKind::Other,
    }
}

/// Entities decoded, whitespace collapsed.
fn clean(text: &str) -> String {
    decode_entities(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The largest product picture: the first `src` of the picture list that is a PCPartPicker
/// product picture (older pages also list Amazon pictures), else the first one, else
/// `og:image` / microdata `image` (256 px).
fn image_url(html: &str) -> Option<String> {
    let listed: Vec<&str> = IMAGES
        .find(html)
        .and_then(|m| html.get(m.end().saturating_sub(1)..))
        .and_then(|rest| rest.find(']').and_then(|end| rest.get(..end)))
        .map(|list| IMAGE_SRC.captures_iter(list).filter_map(|c| c.get(1).map(|m| m.as_str())).collect())
        .unwrap_or_default();
    let own = listed.iter().find(|src| src.contains("pcpartpicker.com/static/forever/images/product/"));
    if let Some(src) = own.or(listed.first()) {
        return absolute_image(src);
    }
    meta_content(html, "og:image").and_then(|src| absolute_image(&src)).or_else(|| microdata_image(html))
}

fn microdata_image(html: &str) -> Option<String> {
    static ITEMPROP_IMAGE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"<meta itemprop="image" content="([^"]+)""#).expect("valid regex"));
    ITEMPROP_IMAGE.captures(html).and_then(|c| c.get(1)).and_then(|m| absolute_image(m.as_str()))
}

/// `//cdna...` and `http://cdna...` become `https://cdna...` (the CDN serves https); other
/// absolute addresses are kept.
fn absolute_image(src: &str) -> Option<String> {
    let src = decode_entities(src.trim());
    let url = if let Some(rest) = src.strip_prefix("//") {
        format!("https://{rest}")
    } else if let Some(rest) = src.strip_prefix("http://")
        && rest.split('/').next().is_some_and(|host| host.ends_with("pcpartpicker.com"))
    {
        format!("https://{rest}")
    } else if src.starts_with("https://") || src.starts_with("http://") {
        src
    } else {
        return None;
    };
    Some(url)
}

/// The inline chart (`chart_data`, or `phistmulti` before 2019-04) with its window.
fn chart(html: &str) -> Option<Chart> {
    let start = CHART.find(html)?.end().saturating_sub(1);
    let json = balanced_json(html, start)?;
    let window = CHART_WINDOW.captures(html).and_then(|c| {
        let from = c.get(1)?.as_str().parse::<i64>().ok()?;
        let to = c.get(2)?.as_str().parse::<i64>().ok()?;
        Some((from, to))
    });
    match Chart::from_json(json, window) {
        Ok(chart) => Some(chart),
        Err(message) => {
            log::debug!("pcpartpicker: {message}");
            None
        }
    }
}

/// The rows of the offers table in `div#prices` (current layout, 2020 onwards). Rows without a
/// shop cell (headers, promotion notes, the Amazon "last updated" note) are skipped, as are rows
/// without a readable price.
fn offers(html: &str, host: &str) -> Vec<RawOffer> {
    let Some(block_start) = html.find(r#"id="prices""#) else { return Vec::new() };
    let Some(block) = html.get(block_start..) else { return Vec::new() };
    let block = block.find("</table>").and_then(|end| block.get(..end)).unwrap_or(block);
    let starts: Vec<usize> = ROW_START.find_iter(block).map(|m| m.start()).collect();
    starts
        .iter()
        .enumerate()
        .filter_map(|(i, &from)| {
            let to = starts.get(i + 1).copied().unwrap_or(block.len());
            offer_row(block.get(from..to)?, host)
        })
        .collect()
}

fn offer_row(row: &str, host: &str) -> Option<RawOffer> {
    let mut logo = None;
    let (mut base, mut promo, mut total, mut availability) = (None, None, None, None);
    for cell in CELL.captures_iter(row) {
        let (Some(class), Some(content)) = (cell.get(1), cell.get(2)) else { continue };
        let class = class.as_str();
        let content = content.as_str();
        match class.split_whitespace().next().unwrap_or("") {
            "td__logo" => logo = Some(content),
            "td__base" => base = Some(content),
            "td__promo" => promo = Some(content),
            "td__finalPrice" => total = Some(content),
            "td__availability" => availability = Some((class, content)),
            _ => {}
        }
    }
    let logo = logo?;
    let tag = MERCHANT_TAG.captures(row).and_then(|c| c.get(1).or_else(|| c.get(2))).map(|m| m.as_str().to_string());
    let merchant =
        ALT.captures(logo).and_then(|c| c.get(1)).map(|m| clean(m.as_str())).filter(|m| !m.is_empty()).or(tag)?;
    let total_text = total.map(strip_tags).unwrap_or_default();
    let total_cents = parse_amount(&total_text);
    let item_cents = match (base.map(strip_tags).as_deref().and_then(parse_amount), promo.map(strip_tags)) {
        (Some(base), promo) => {
            let promo = promo.as_deref().and_then(parse_amount).unwrap_or(0);
            base.checked_sub(promo).filter(|v| *v > 0).or(total_cents)
        }
        (None, _) => total_cents,
    }
    .filter(|v| *v > 0)?;
    let url = HREF.captures(logo).and_then(|c| c.get(1)).map(|m| absolute_link(&decode_entities(m.as_str()), host));
    Some(RawOffer {
        merchant,
        item_cents,
        total_cents,
        total_complete: !total_text.trim_end().ends_with('+'),
        in_stock: availability.and_then(|(class, text)| stock(class, &strip_tags(text))),
        url,
    })
}

/// Availability from the cell class and text: "In stock" is `true`; "Out of stock" and
/// anything else that is announced ("Available soon", "Preorder", ...) is `false`; an empty cell
/// is unknown.
fn stock(class: &str, text: &str) -> Option<bool> {
    let text = text.trim();
    if class.contains("--outOfStock") {
        return Some(false);
    }
    if text.is_empty() {
        return None;
    }
    Some(text.eq_ignore_ascii_case("In stock"))
}

/// Shop links on archived pages are relative (`/mr/walmart/g94BD3`).
fn absolute_link(href: &str, host: &str) -> String {
    if href.starts_with("https://") || href.starts_with("http://") {
        href.to_string()
    } else if let Some(rest) = href.strip_prefix("//") {
        format!("https://{rest}")
    } else {
        format!("https://{host}/{}", href.trim_start_matches('/'))
    }
}

/// A PCPartPicker price in hundredths. All sites write `.` as the decimal separator and no
/// grouping (`$2024.49`, `kr1679.00`, `1189.00kr`, `695.00zł`, `1000.74RON`); a `,` is read as
/// grouping just in case. The sign of a promotion (`-$45.00`) is ignored.
pub(crate) fn parse_amount(text: &str) -> Option<i64> {
    let caps = AMOUNT.captures(text)?;
    let whole: String = caps.get(1)?.as_str().chars().filter(char::is_ascii_digit).collect();
    let whole: i64 = whole.parse().ok()?;
    let fraction = match caps.get(2).map(|m| m.as_str()) {
        Some(f) if f.len() == 1 => f.parse::<i64>().ok()? * 10,
        Some(f) => f.parse::<i64>().ok()?,
        None => 0,
    };
    whole.checked_mul(100)?.checked_add(fraction)
}
