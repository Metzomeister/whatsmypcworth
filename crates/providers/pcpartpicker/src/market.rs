//! The PCPartPicker sites (US plus the regional sub-domains), product ids and product addresses.

use wmpcw_core::Market;
use wmpcw_model::{Country, Currency};

/// One PCPartPicker site.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Site {
    pub country: Country,
    pub currency: Currency,
    /// Exact host name (`pcpartpicker.com`, `de.pcpartpicker.com`, ...).
    pub host: &'static str,
    /// The value of the page's country selector (`<option value="de" selected>`): `us`, `de`, `uk`, ...
    pub code: &'static str,
}

const fn site(country: &[u8; 2], currency: &[u8; 3], host: &'static str, code: &'static str) -> Site {
    Site { country: Country::from_code(*country), currency: Currency::from_code(*currency), host, code }
}

/// The 24 live sites (research/pcpartpicker/NOTES.md section 2, enumerated 2026-12-19). The
/// currency is the one of the site, never derived from the price sign (`$` is ambiguous).
/// `in.`, `jp.`, `kw.`, `ae.` and `mx.` answer "Region Not Available"; there is no China, Japan or
/// India site.
pub(crate) static SITES: [Site; 24] = [
    site(b"US", b"USD", "pcpartpicker.com", "us"),
    site(b"AU", b"AUD", "au.pcpartpicker.com", "au"),
    site(b"AT", b"EUR", "at.pcpartpicker.com", "at"),
    site(b"BE", b"EUR", "be.pcpartpicker.com", "be"),
    site(b"CA", b"CAD", "ca.pcpartpicker.com", "ca"),
    site(b"CZ", b"CZK", "cz.pcpartpicker.com", "cz"),
    site(b"DK", b"DKK", "dk.pcpartpicker.com", "dk"),
    site(b"FI", b"EUR", "fi.pcpartpicker.com", "fi"),
    site(b"FR", b"EUR", "fr.pcpartpicker.com", "fr"),
    site(b"DE", b"EUR", "de.pcpartpicker.com", "de"),
    site(b"HU", b"HUF", "hu.pcpartpicker.com", "hu"),
    site(b"IE", b"EUR", "ie.pcpartpicker.com", "ie"),
    site(b"IT", b"EUR", "it.pcpartpicker.com", "it"),
    site(b"NL", b"EUR", "nl.pcpartpicker.com", "nl"),
    site(b"NZ", b"NZD", "nz.pcpartpicker.com", "nz"),
    site(b"NO", b"NOK", "no.pcpartpicker.com", "no"),
    site(b"PL", b"PLN", "pl.pcpartpicker.com", "pl"),
    site(b"PT", b"EUR", "pt.pcpartpicker.com", "pt"),
    site(b"RO", b"RON", "ro.pcpartpicker.com", "ro"),
    site(b"SA", b"SAR", "sa.pcpartpicker.com", "sa"),
    site(b"SK", b"EUR", "sk.pcpartpicker.com", "sk"),
    site(b"ES", b"EUR", "es.pcpartpicker.com", "es"),
    site(b"SE", b"SEK", "se.pcpartpicker.com", "se"),
    site(b"GB", b"GBP", "uk.pcpartpicker.com", "uk"),
];

/// [`SITES`] as the markets of `ProviderInfo` (same order).
pub(crate) static MARKETS: [Market; 24] = [
    Market::new(*b"US", *b"USD"),
    Market::new(*b"AU", *b"AUD"),
    Market::new(*b"AT", *b"EUR"),
    Market::new(*b"BE", *b"EUR"),
    Market::new(*b"CA", *b"CAD"),
    Market::new(*b"CZ", *b"CZK"),
    Market::new(*b"DK", *b"DKK"),
    Market::new(*b"FI", *b"EUR"),
    Market::new(*b"FR", *b"EUR"),
    Market::new(*b"DE", *b"EUR"),
    Market::new(*b"HU", *b"HUF"),
    Market::new(*b"IE", *b"EUR"),
    Market::new(*b"IT", *b"EUR"),
    Market::new(*b"NL", *b"EUR"),
    Market::new(*b"NZ", *b"NZD"),
    Market::new(*b"NO", *b"NOK"),
    Market::new(*b"PL", *b"PLN"),
    Market::new(*b"PT", *b"EUR"),
    Market::new(*b"RO", *b"RON"),
    Market::new(*b"SA", *b"SAR"),
    Market::new(*b"SK", *b"EUR"),
    Market::new(*b"ES", *b"EUR"),
    Market::new(*b"SE", *b"SEK"),
    Market::new(*b"GB", *b"GBP"),
];

/// The site serving `country`.
pub(crate) fn site_for(country: Country) -> Option<&'static Site> {
    SITES.iter().find(|s| s.country == country)
}

/// The site with exactly this host name (lower case).
pub(crate) fn site_for_host(host: &str) -> Option<&'static Site> {
    SITES.iter().find(|s| s.host == host)
}

/// `true` for a PCPartPicker product id: six ASCII letters or digits, case-sensitive (`g94BD3`).
pub(crate) fn is_product_id(id: &str) -> bool {
    id.len() == 6 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The product page of `id` on `site`, the address a browser should open.
pub(crate) fn product_url(site: &Site, id: &str) -> String {
    format!("https://{}/product/{id}/", site.host)
}

/// The product page with the longest price history the site offers (730 days; other values of
/// `history_days` than 60/120/180/365/730 silently fall back to 120 days).
pub(crate) fn product_history_url(site: &Site, id: &str) -> String {
    format!("https://{}/product/{id}/?history_days=730", site.host)
}

/// Recognises a product page address of any PCPartPicker site:
/// `https://de.pcpartpicker.com/product/g94BD3/amd-ryzen-5-5600x-...`, with or without scheme,
/// `www.`, slug, trailing slash, query or fragment (also review pages of the product).
pub(crate) fn parse_product_url(url: &str) -> Option<(&'static Site, &str)> {
    let rest = strip_scheme(url.trim());
    let (host, path) = match rest.find(['/', '?', '#']) {
        Some(i) => (rest.get(..i)?, rest.get(i..)?),
        None => (rest, ""),
    };
    let site = site_for_host(&bare_host(host))?;
    let path = path.split(['?', '#']).next().unwrap_or("");
    let id = path.strip_prefix("/product/")?.split('/').next()?;
    is_product_id(id).then_some((site, id))
}

/// A host as written in an address, lower case, without `www.` and without the default ports
/// `:80` / `:443` (the archive index records 2016 captures as `http://pcpartpicker.com:80/...`).
fn bare_host(host: &str) -> String {
    let host = host.to_ascii_lowercase();
    let host = host.strip_suffix(":80").or_else(|| host.strip_suffix(":443")).unwrap_or(&host);
    host.strip_prefix("www.").unwrap_or(host).to_string()
}

/// `url` without a leading `http://` / `https://` (any letter case).
fn strip_scheme(url: &str) -> &str {
    for scheme in ["https://", "http://"] {
        if let Some(head) = url.get(..scheme.len())
            && head.eq_ignore_ascii_case(scheme)
        {
            return url.get(scheme.len()..).unwrap_or("");
        }
    }
    url
}

/// Is `original` (an archived address) the product page of `id` on `site` itself?
///
/// The archive index folds letter case, but ids are case-sensitive (`bpvZxr` and `BpvZxr` are
/// different products), and it holds plenty of junk addresses: review pages, `?history_days=`,
/// Cloudflare challenge tokens and links with text glued on (`...-100-100000065box)%3C/a%3E`).
/// Accepted: `http(s)://[www.]{host}/product/{id}` followed by nothing, `/`, or a slug of lower
/// case letters, digits and dashes with an optional trailing `/`.
pub(crate) fn is_archived_product_page(original: &str, site: &Site, id: &str) -> bool {
    let rest = strip_scheme(original);
    let Some(slash) = rest.find('/') else { return false };
    let (Some(host), Some(path)) = (rest.get(..slash), rest.get(slash..)) else { return false };
    if bare_host(host) != site.host {
        return false;
    }
    let Some(tail) = path.strip_prefix("/product/").and_then(|p| p.strip_prefix(id)) else { return false };
    let slug = tail.strip_prefix('/').unwrap_or(tail);
    if tail == slug && !tail.is_empty() {
        // Something glued to the id itself (a longer id, junk).
        return false;
    }
    let slug = slug.strip_suffix('/').unwrap_or(slug);
    slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
