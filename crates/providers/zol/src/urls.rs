//! Addresses on `detail.zol.com.cn`, `zol-img.com.cn` and the Wayback Machine.
//!
//! ZOL product ids are plain numbers. Every product has two pages that matter here:
//!
//! * the overview `https://detail.zol.com.cn/<category>/index<ID>.shtml` (name, picture,
//!   reference price, nationwide dealer range, one quick price per web shop);
//! * the price comparison `https://detail.zol.com.cn/<B>/<ID>/price.shtml` with
//!   `B = ID / 1000 + 1` (web-shop offers, Beijing dealers, a short reference-price series).
//!
//! The price page needs only the id; the overview needs the category slug (`cpu`, `vga`,
//! `motherboard`, `memory`, `solid_state_drive`, `hard_drives`, `power`, `cooling_product` ...).
//! robots.txt allows both forms (`Disallow: /*/*/index` does not match `/cpu/index1.shtml`).

use regex::Regex;
use std::sync::LazyLock;
use wmpcw_model::Date;

/// Host of the product library.
pub const HOST: &str = "detail.zol.com.cn";
/// Base address of the product library.
pub const BASE: &str = "https://detail.zol.com.cn";

/// The "bucket" directory of a product id used by the price and spec pages.
pub fn bucket(id: u64) -> u64 {
    id / 1000 + 1
}

/// Overview page of a product.
pub fn index_url(category: &str, id: u64) -> String {
    format!("{BASE}/{category}/index{id}.shtml")
}

/// Price comparison page of a product (default province: Beijing).
pub fn price_url(id: u64) -> String {
    format!("{BASE}/{}/{id}/price.shtml", bucket(id))
}

/// The address a product is best opened at: the overview when the category is known,
/// otherwise the price page (which links to the overview).
pub fn product_url(category: Option<&str>, id: u64) -> String {
    match category {
        Some(category) => index_url(category, id),
        None => price_url(id),
    }
}

/// A manufacturer / filter / category listing page, e.g. `/vga/msi/s8467/`.
pub fn list_url(path: &str) -> String {
    format!("{BASE}/{}/", path.trim_matches('/'))
}

/// What a ZOL product address tells about the product.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedAddress {
    pub id: u64,
    /// Category slug, when the address is an overview page.
    pub category: Option<String>,
}

static OVERVIEW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?i:https?://)?(?i:detail\.zol\.com\.cn)/([a-z_]+)/index(\d{1,9})\.shtml(?:[?#].*)?$")
        .expect("valid regex")
});
static SUBPAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?i:https?://)?(?i:detail\.zol\.com\.cn)/(\d{1,7})/(\d{1,9})/[a-z_0-9]+\.shtml(?:[?#].*)?$")
        .expect("valid regex")
});
static MOBILE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?i:https?://)?(?i:wap\.zol\.com\.cn)/(\d{1,7})/(\d{1,9})/[a-z_0-9]+\.html(?:[?#].*)?$")
        .expect("valid regex")
});

/// Reads a ZOL product address: the overview (`/<category>/index<ID>.shtml`), any page of the
/// product below its bucket (`/<B>/<ID>/price.shtml`, `param.shtml`, `price_<province>.shtml`
/// ...) or the mobile page (`wap.zol.com.cn/<B>/<ID>/index.html`). The bucket must fit the id.
pub fn parse_product_address(url: &str) -> Option<ParsedAddress> {
    let url = url.trim();
    if let Some(c) = OVERVIEW.captures(url) {
        let category = c.get(1)?.as_str().to_ascii_lowercase();
        let id = c.get(2)?.as_str().parse().ok().filter(|&id| id > 0)?;
        return Some(ParsedAddress { id, category: Some(category) });
    }
    let c = SUBPAGE.captures(url).or_else(|| MOBILE.captures(url))?;
    let b: u64 = c.get(1)?.as_str().parse().ok()?;
    let id: u64 = c.get(2)?.as_str().parse().ok().filter(|&id| id > 0)?;
    (bucket(id) == b).then_some(ParsedAddress { id, category: None })
}

/// Turns a protocol-relative or site-relative address from a ZOL page into an absolute one.
pub fn absolute(href: &str) -> Option<String> {
    let href = href.trim();
    if href.starts_with("https://") || href.starts_with("http://") {
        Some(href.to_string())
    } else if let Some(rest) = href.strip_prefix("//") {
        Some(format!("https://{rest}"))
    } else if href.starts_with('/') {
        Some(format!("{BASE}{href}"))
    } else {
        None
    }
}

static IMAGE_SIZE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(https?://[a-z0-9]+\.zol-img\.com\.cn/product/\d+)_\d+x\d+(/.+)$").expect("valid regex")
});

/// The largest picture size ZOL serves for product photos (`1200x900` answers with a redirect).
pub const LARGE_IMAGE_SIZE: &str = "800x600";

/// The same product photo in [`LARGE_IMAGE_SIZE`]: the size token of
/// `https://2c.zol-img.com.cn/product/220_280x210/748/ceAFZXHup6qN6.jpg` is swapped, the group
/// prefix (`220`) is kept. `None` for addresses that are not ZOL product photos.
pub fn large_image_url(url: &str) -> Option<String> {
    let c = IMAGE_SIZE.captures(url.trim())?;
    let large = format!("{}_{LARGE_IMAGE_SIZE}{}", c.get(1)?.as_str(), c.get(2)?.as_str());
    (large != url.trim()).then_some(large)
}

/// The JD.com item page of an offer link. ZOL wraps JD links in affiliate redirects of two
/// shapes: `...sem.php?...&to=http://item.jd.com/<sku>.html` and `.../jdc?e=jd_<sku>&p=...`.
pub fn jd_item_url(href: &str) -> Option<String> {
    static SKU: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:item\.jd\.com/|[?&]e=jd_)(\d{4,20})").expect("valid regex"));
    let sku = SKU.captures(href)?.get(1)?.as_str();
    Some(format!("https://item.jd.com/{sku}.html"))
}

/// Address of the Wayback Machine's nearest-capture lookup for `original` around `date`
/// (`https://web.archive.org/web/<YYYYMMDD>120000id_/<original>`). Asked without following
/// redirects, the archive answers `302` with the nearest capture in its `location` header.
pub fn wayback_lookup_url(original: &str, date: Date) -> String {
    format!("https://web.archive.org/web/{:04}{:02}{:02}120000id_/{original}", date.year(), date.month(), date.day())
}

/// A capture named by a Wayback replay address: 14-digit timestamp and the original address.
pub fn parse_wayback_location(location: &str) -> Option<(String, Date, String)> {
    static LOCATION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:https?://web\.archive\.org)?/web/(\d{14})(?:id_|if_|im_)?/(.+)$").expect("valid regex")
    });
    let c = LOCATION.captures(location.trim())?;
    let timestamp = c.get(1)?.as_str().to_string();
    let date = timestamp_date(&timestamp)?;
    Some((timestamp, date, c.get(2)?.as_str().to_string()))
}

/// The day of a 14-digit Wayback timestamp.
pub fn timestamp_date(timestamp: &str) -> Option<Date> {
    let year: i16 = timestamp.get(0..4)?.parse().ok()?;
    let month: i8 = timestamp.get(4..6)?.parse().ok()?;
    let day: i8 = timestamp.get(6..8)?.parse().ok()?;
    Date::new(year, month, day).ok()
}

/// The form of a ZOL address the archive was fed with (`http://detail.zol.com.cn/...`).
pub fn archived_form(url: &str) -> String {
    let rest = url.trim().trim_start_matches("https://").trim_start_matches("http://");
    format!("http://{rest}")
}
