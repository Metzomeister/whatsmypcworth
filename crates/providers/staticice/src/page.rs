//! Reading a StaticICE result page (live or an archived copy).
//!
//! Layout (see `research/rest-of-world/NOTES.md`, StaticICE): a header `search: <h1>q</h1> (showing a-b of n)`
//! (or `... no items were found`), then one `<tr valign="top"><td align="left">` per offer. Three shapes
//! of a row exist and all are read:
//!
//! * live / member shop: price in a link to `redirect.cgi?...&newurl=<shop address>`, shop name in
//!   `<b><font color="#0080CC">`;
//! * live / non-member shop: the same without the bold font (the name is the link text or the `name=` parameter);
//! * archived copies of the bare host: price and shop link are plain text, there is no `newurl`.
//!
//! `redirect.cgi` is never requested: the shop address is the decoded `newurl` (unwrapped when it is an
//! affiliate redirect, dropped when it cannot be unwrapped).

use crate::query::{decode_component, query_param};
use jiff::ToSpan;
use regex::Regex;
use std::sync::LazyLock;
use wmpcw_core::ProviderError;
use wmpcw_model::{Currency, Date, Money};

/// One offer row of a result page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub price: Money,
    pub title: String,
    pub shop: String,
    /// Address of the product page at the shop, when the row has a usable one.
    pub url: Option<String>,
    /// Day the shop's price was last seen (`updated: DD-MM-YYYY`).
    pub updated: Option<Date>,
}

/// A parsed result page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Page {
    pub rows: Vec<Row>,
    /// `showing first-last of total`; `None` when the page has no such text.
    pub shown: Option<Shown>,
}

/// The `showing 1-20 of 24` counter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shown {
    pub first: u32,
    pub last: u32,
    pub total: u32,
}

/// A row older than this (against the page / capture day) is a shop that stopped updating.
const STALE_AFTER_DAYS: i32 = 30;

/// Shop address hosts that are affiliate redirects; their addresses are never used as a product address.
const AFFILIATE_HOSTS: [&str; 10] = [
    "cfjump.",
    "clixgalore.",
    "awin1.",
    "linksynergy.",
    "jxhtmc.",
    "pjtra.",
    "prf.hn",
    "shareasale.",
    "tkqlhce.",
    "dpbolvw.",
];

static ROW_START: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)<tr\s+valign="top"\s*>\s*<td\s+align="left"\s*>"#).expect("row start pattern"));
static PRICE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?is)^\s*(?:<a\b([^>]*)>)?\s*(?:AU)?\$\s*([0-9][0-9,]*(?:\.[0-9]{1,2})?)\s*(?:</a>)?\s*<br\s*/?>\s*</td>",
    )
    .expect("price pattern")
});
static TITLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r##"(?is)<td\s+valign="bottom"\s*>(.*?)<br\s*/?>\s*<font color="#808080">"##).expect("title pattern")
});
static HREF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)\bhref="([^"]*)""#).expect("href pattern"));
static SHOP_PARAM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)[?&;]name=([^&"'>]+)"#).expect("shop param pattern"));
static SHOP_BOLD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r##"(?i)<b><font color="#0080CC">([^<]+)</font></b>"##).expect("shop bold pattern"));
static SHOP_LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)>([^<>]+)</a>\s*\(").expect("shop link pattern"));
static UPDATED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)updated:\s*(\d{1,2})-(\d{1,2})-(\d{4})").expect("updated pattern"));
static SHOWING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)showing\s+(\d+)\s*-\s*(\d+)\s+of\s+(\d+)").expect("showing pattern"));
static EMPTY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)no items were found").expect("empty pattern"));
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<[^>]*>").expect("tag pattern"));
static ENTITY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"&(#[xX][0-9a-fA-F]{1,6}|#[0-9]{1,7}|[a-zA-Z]{2,8});").expect("entity pattern"));

/// Parses a result page. `Ok` with no rows means the platform found nothing.
///
/// `Err(Parse)` when the page is neither a result list nor the "no items were found" page, or when
/// rows are there but none can be read (the layout changed).
pub(crate) fn parse_page(html: &str) -> Result<Page, ProviderError> {
    let shown = SHOWING.captures(html).and_then(|c| {
        let number = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<u32>().ok());
        Some(Shown { first: number(1)?, last: number(2)?, total: number(3)? })
    });
    let chunks: Vec<&str> = ROW_START.split(html).skip(1).collect();
    let rows: Vec<Row> = chunks.iter().filter_map(|chunk| parse_row(chunk)).collect();
    if rows.is_empty() {
        if !chunks.is_empty() {
            return Err(ProviderError::parse("result rows found but none has a readable price and title"));
        }
        if EMPTY.is_match(html) {
            return Ok(Page { rows, shown: None });
        }
        return Err(ProviderError::parse("neither result rows nor the 'no items were found' text"));
    }
    Ok(Page { rows, shown })
}

/// One row; `None` when the price or the title cannot be read.
fn parse_row(chunk: &str) -> Option<Row> {
    // The last row of a page is followed by the footer: stop at the end of the row.
    let chunk = chunk.split("</tr>").next().unwrap_or(chunk);
    let price_match = PRICE.captures(chunk)?;
    let price = parse_aud(price_match.get(2)?.as_str())?;
    let title_match = TITLE.captures(chunk)?;
    let title = clean_text(title_match.get(1)?.as_str());
    if title.is_empty() {
        return None;
    }
    let tail = chunk.get(title_match.get(0)?.end()..).unwrap_or("");
    let url = price_match.get(1).and_then(|attrs| shop_address(attrs.as_str()));
    let updated = UPDATED.captures(tail).and_then(|c| {
        let part = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<i16>().ok());
        let (day, month, year) = (part(1)?, part(2)?, part(3)?);
        Date::new(year, i8::try_from(month).ok()?, i8::try_from(day).ok()?).ok()
    });
    Some(Row { price, title, shop: shop_name(tail), url, updated })
}

/// `1,099.00` -> 109900 cents. `None` for zero or absurd amounts.
fn parse_aud(text: &str) -> Option<Money> {
    let digits = text.replace(',', "");
    let (major, minor) = digits.split_once('.').unwrap_or((digits.as_str(), ""));
    let major: i64 = major.parse().ok()?;
    let minor: i64 = match minor.len() {
        0 => 0,
        1 => minor.parse::<i64>().ok()?.checked_mul(10)?,
        _ => minor.get(..2)?.parse().ok()?,
    };
    let cents = major.checked_mul(100)?.checked_add(minor)?;
    (cents > 0 && cents < 100_000_000).then(|| Money::new(cents, Currency::AUD))
}

/// Shop name of a row: the `name=` of its links, else the bold member name, else the link text before the states.
fn shop_name(tail: &str) -> String {
    let from_param =
        SHOP_PARAM.captures(tail).and_then(|c| c.get(1)).map(|m| clean_text(&decode_component(m.as_str(), true)));
    let found = from_param
        .filter(|s| !s.is_empty())
        .or_else(|| SHOP_BOLD.captures(tail).and_then(|c| c.get(1)).map(|m| clean_text(m.as_str())))
        .or_else(|| SHOP_LINK.captures(tail).and_then(|c| c.get(1)).map(|m| clean_text(m.as_str())))
        .filter(|s| !s.is_empty());
    found.unwrap_or_else(|| "(unknown shop)".to_string())
}

/// The shop's product address from the attributes of the price link: its `newurl`, unwrapped from affiliate redirects.
fn shop_address(anchor_attrs: &str) -> Option<String> {
    let href = HREF.captures(anchor_attrs)?.get(1)?.as_str().to_string();
    // `query_param` already decodes the value once (`newurl=https%3A%2F%2F...`).
    let target = query_param(&href, "newurl")?;
    // Affiliate redirects carry the shop address in a nested `Url=` parameter.
    let address = if is_affiliate(&target) { query_param(&target, "url")? } else { target };
    let address = address.trim();
    (!is_affiliate(address) && host_of(address).is_some_and(|h| h.contains('.'))).then(|| address.to_string())
}

/// Lower-case host of an absolute `http(s)` address.
fn host_of(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = rest.get(..end)?.to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

fn is_affiliate(url: &str) -> bool {
    host_of(url).is_some_and(|host| AFFILIATE_HOSTS.iter().any(|a| host.contains(a)))
}

/// Strips tags, decodes entities, collapses white space, drops the "..." the site appends to cut titles.
pub(crate) fn clean_text(raw: &str) -> String {
    let without_tags = TAG.replace_all(raw, "");
    let decoded =
        ENTITY.replace_all(&without_tags, |c: &regex::Captures<'_>| decode_entity(c.get(1).map_or("", |m| m.as_str())));
    let collapsed = decoded.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.trim_end_matches("...").trim_end().to_string()
}

fn decode_entity(name: &str) -> String {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => number.parse::<u32>().ok(),
        };
        return code.and_then(char::from_u32).map_or_else(|| format!("&{name};"), |c| c.to_string());
    }
    let text = match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => " ",
        "bullet" => "\u{2022}",
        "copy" => "\u{a9}",
        "reg" => "\u{ae}",
        "trade" => "\u{2122}",
        "ndash" => "\u{2013}",
        "mdash" => "\u{2014}",
        "hellip" => "\u{2026}",
        "deg" => "\u{b0}",
        "times" => "\u{d7}",
        _ => return format!("&{name};"),
    };
    text.to_string()
}

impl Row {
    /// The shop's price is current against `reference` (the page's day, or the capture day).
    pub(crate) fn is_fresh(&self, reference: Date) -> bool {
        match self.updated.and_then(|u| u.checked_add(STALE_AFTER_DAYS.days()).ok()) {
            Some(limit) => limit >= reference,
            None => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixtures are ISO-8859-1 pages; ASCII is all the tests look at.
    fn fixture(name: &str) -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        bytes.iter().map(|&b| char::from(b)).collect()
    }

    fn aud(cents: i64) -> Money {
        Money::new(cents, Currency::AUD)
    }

    #[test]
    fn live_member_rows() {
        let page = parse_page(&fixture("staticice_search_5600x.html")).expect("page");
        assert_eq!(page.shown, Some(Shown { first: 1, last: 20, total: 24 }));
        assert_eq!(page.rows.len(), 20);
        let first = &page.rows[0];
        assert_eq!(first.price, aud(16400));
        assert_eq!(first.shop, "PLE Computers");
        assert_eq!(
            first.title,
            "AMD Ryzen 5 5600X 6 Core 12 Thread Up To 4.6Ghz AM4 - With Wraith Stealth Cooler (100-100000065BOX)"
        );
        assert_eq!(
            first.url.as_deref(),
            Some(
                "https://www.ple.com.au/products/643561/amd-ryzen-5-5600x-6-core-12-thread-up-to-46ghz-am4-with-wraith-stealth-cooler"
            )
        );
        assert_eq!(first.updated, Some(Date::constant(2026, 12, 19)));
        // Ascending by price, as `spos=3` promises.
        assert!(page.rows.windows(2).all(|w| w[0].price.cents <= w[1].price.cents));
        assert!(page.rows.iter().all(|r| r.price.currency == Currency::AUD && !r.shop.is_empty()));
    }

    #[test]
    fn non_member_shop_and_affiliate_address() {
        let page = parse_page(&fixture("verify_staticice_search_i5-12400f_nonmember_shop_affiliate_newurl.html"))
            .expect("page");
        assert_eq!(page.rows.len(), 5);
        // Entities in names: "Computer &amp; Parts Land".
        assert_eq!(page.rows[0].shop, "Computer & Parts Land");
        assert_eq!(page.rows[0].price, aud(20500));
        // Affiliate wrapper with a nested `Url=`: the shop address comes out.
        assert_eq!(page.rows[1].shop, "JW Computers");
        assert_eq!(
            page.rows[1].url.as_deref(),
            Some("https://www.jw.com.au/product/intel-core-i5-12400f-2-5ghz-lga1700-desktop-processor")
        );
        // Non-member shop without the bold member font, stale row (`updated: 03-11-2026`).
        assert_eq!(page.rows[2].shop, "JB Hi-Fi");
        assert_eq!(page.rows[2].updated, Some(Date::constant(2026, 11, 3)));
        assert!(page.rows[2].url.as_deref().is_some_and(|u| u.contains("variant=40426840883401")));
        // Truncated titles lose their "...".
        assert_eq!(page.rows[0].title, "Intel BX8071512400F Core i5-12400F LGA1700 Processor (18M Cache, up to 4.40");
    }

    #[test]
    fn archived_plain_rows_have_no_address() {
        let page = parse_page(&fixture("verify_staticice_wayback_20230324_ct1000mx500ssd1_start21_plainrows.html"))
            .expect("page");
        assert_eq!(page.shown, Some(Shown { first: 21, last: 22, total: 22 }));
        assert_eq!(page.rows.len(), 2);
        let first = &page.rows[0];
        assert_eq!(first.price, aud(15000));
        assert_eq!(first.shop, "Photech Computers");
        assert_eq!(first.url, None);
        assert_eq!(first.updated, Some(Date::constant(2023, 3, 23)));
        assert_eq!(page.rows[1].shop, "Dick Smith");
        assert_eq!(page.rows[1].price, aud(15431));
    }

    #[test]
    fn archived_linked_rows() {
        let page = parse_page(&fixture("verify_staticice_wayback_20210624_3060ti_page1.html")).expect("page");
        assert_eq!(page.shown, Some(Shown { first: 1, last: 20, total: 66 }));
        assert_eq!(page.rows.len(), 20);
        assert_eq!(page.rows[0].price, aud(109_900), "the cheapest RTX 3060 Ti of June 2021 was AU$1,099");
        let early = parse_page(&fixture("staticice_wayback_20210307_5600x.html")).expect("page");
        assert_eq!(early.shown, Some(Shown { first: 1, last: 20, total: 38 }));
        assert!(early.rows.iter().all(|r| r.updated.is_some_and(|d| d.year() >= 2020)));
    }

    #[test]
    fn small_result_pages() {
        let ssd = parse_page(&fixture("staticice_search_ssd_mzv7s1t0bw.html")).expect("page");
        assert_eq!(ssd.shown, Some(Shown { first: 1, last: 3, total: 3 }));
        assert_eq!(ssd.rows.len(), 3);
        let ram = parse_page(&fixture("staticice_search_ram_cmk16gx4m2b3200c16.html")).expect("page");
        assert_eq!(ram.rows.len(), 4);
        let gpu = parse_page(&fixture("staticice_search_gpu_rtx3070_trio.html")).expect("page");
        assert_eq!(gpu.rows.len(), 2);
    }

    #[test]
    fn empty_page_is_not_an_error() {
        for name in ["staticice_search_empty.html", "staticice_search_mobo_b550f.html"] {
            let page = parse_page(&fixture(name)).expect("page");
            assert!(page.rows.is_empty(), "{name}");
            assert_eq!(page.shown, None);
        }
    }

    #[test]
    fn unknown_pages_are_parse_errors() {
        assert!(matches!(parse_page("<html><body>Just a moment...</body></html>"), Err(ProviderError::Parse(_))));
        assert!(matches!(parse_page(""), Err(ProviderError::Parse(_))));
        // Rows are there but the price cell changed shape.
        let broken = r##"<tr valign="top"><td align="left">price on request<br></td><td valign="bottom">x<br><font color="#808080">"##;
        assert!(matches!(parse_page(broken), Err(ProviderError::Parse(_))));
    }

    #[test]
    fn prices() {
        assert_eq!(parse_aud("1,099.00"), Some(aud(109_900)));
        assert_eq!(parse_aud("164.00"), Some(aud(16_400)));
        assert_eq!(parse_aud("99.5"), Some(aud(9_950)));
        assert_eq!(parse_aud("12"), Some(aud(1_200)));
        assert_eq!(parse_aud("0.00"), None);
        assert_eq!(parse_aud("99999999999999999999"), None);
    }

    #[test]
    fn text_cleaning() {
        assert_eq!(clean_text("A&nbsp;&amp;&nbsp;B &#8211; <b>C</b> &#x41;&bogus; ..."), "A & B \u{2013} C A&bogus;");
        assert_eq!(clean_text("  two\n  lines "), "two lines");
    }

    /// A live-shaped row; `tail` follows the title cell.
    fn row_html(price: &str, title: &str, tail: &str) -> String {
        format!(
            r##"<tr valign="top"><td align="left"><a href="/cgi-bin/redirect.cgi?name=Shop&newurl=https%3A%2F%2Fwww.shop.com.au%2Fp%2F1" target="_blank">{price}</a><br></td><td valign="bottom">{title}<br><font color="#808080">{tail}</td>
</tr>"##
        )
    }

    #[test]
    fn synthetic_rows_and_layout_changes() {
        let good = row_html(
            "$1,299",
            "Caf\u{e9} &amp; Co RTX 4070 12GB",
            "<a href=\"https://www.shop.com.au\">Shop One</a> (NSW) | updated: 5-1-2027",
        );
        let no_date = row_html("$20.5", "Cable", "<a href=\"https://www.shop.com.au\">Shop Two</a> (VIC)");
        // A page cut off in the middle of the last row (no closing tags) still gives the complete rows.
        let page = format!("(showing 1-3 of 3) {good}{no_date}<tr valign=\"top\"><td align=\"left\">$5");
        let parsed = parse_page(&page).expect("page");
        assert_eq!(parsed.rows.len(), 2);
        assert_eq!(parsed.shown, Some(Shown { first: 1, last: 3, total: 3 }));
        assert_eq!(parsed.rows[0].price, aud(129_900));
        assert_eq!(parsed.rows[0].title, "Caf\u{e9} & Co RTX 4070 12GB");
        assert_eq!(parsed.rows[0].shop, "Shop One");
        assert_eq!(parsed.rows[1].shop, "Shop Two");
        assert_eq!(parsed.rows[0].updated, Some(Date::constant(2027, 1, 5)));
        assert_eq!(parsed.rows[0].url.as_deref(), Some("https://www.shop.com.au/p/1"));
        assert_eq!(parsed.rows[1].price, aud(2_050));
        assert_eq!(parsed.rows[1].updated, None);
        // An impossible date is no date (the row stays, as a row of unknown age).
        let bad_date = row_html("$9.00", "Thing", "x | updated: 31-02-2026");
        assert_eq!(parse_page(&bad_date).expect("page").rows[0].updated, None);
        // A table row that is not an offer (no price) is skipped, the rest is read.
        let junk = r##"<tr valign="top"><td align="left">Sponsored<br></td><td valign="bottom">Ad<br><font color="#808080">x</td></tr>"##;
        assert_eq!(parse_page(&format!("{junk}{good}")).expect("page").rows.len(), 1);
    }

    #[test]
    fn freshness() {
        let row = |updated| Row { price: aud(100), title: "t".into(), shop: "s".into(), url: None, updated };
        let today = Date::constant(2026, 12, 19);
        assert!(row(Some(Date::constant(2026, 12, 19))).is_fresh(today));
        assert!(row(Some(Date::constant(2026, 11, 19))).is_fresh(today), "exactly 30 days");
        assert!(!row(Some(Date::constant(2026, 11, 18))).is_fresh(today));
        assert!(row(None).is_fresh(today), "unknown age is kept");
        assert!(row(Some(Date::constant(2027, 1, 1))).is_fresh(today));
    }

    #[test]
    fn affiliate_addresses_are_never_used() {
        let anchor = |newurl: &str| {
            format!(r#" href="/cgi-bin/redirect.cgi?name=S&linkid=2&newurl={newurl}&query=q" target="_blank""#)
        };
        assert_eq!(shop_address(&anchor("https%3A%2F%2Ft.cfjump.com%2F19520%2Ft%2F76331")), None);
        assert_eq!(shop_address(&anchor("http%3A%2F%2Fwww.clixGalore.com%2FPSale.aspx%3Fx%3D1")), None);
        assert_eq!(shop_address(&anchor("javascript%3Aalert(1)")), None);
        assert_eq!(
            shop_address(&anchor("https%3A%2F%2Fwww.umart.com.au%2Fp%2F1")).as_deref(),
            Some("https://www.umart.com.au/p/1")
        );
        // A shop's own `url=` parameter is not an affiliate wrapper.
        assert_eq!(
            shop_address(&anchor("https%3A%2F%2Fwww.shop.com.au%2Fp%3Furl%3Dabc")).as_deref(),
            Some("https://www.shop.com.au/p?url=abc")
        );
    }
}
