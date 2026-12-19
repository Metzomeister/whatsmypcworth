//! Which Geizhals site serves which country, and product page addresses.

use regex::Regex;
use std::sync::LazyLock;
use wmpcw_core::Market;
use wmpcw_model::{Country, ProductRef};

use crate::PROVIDER_ID;

/// One Geizhals site: the host requests go to and the merchant region (`loc`) its listing,
/// its search and its price history are filtered by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Site {
    pub host: &'static str,
    pub loc: &'static str,
}

/// Germany: German merchants, `geizhals.de`.
pub const DE: Site = Site { host: "geizhals.de", loc: "de" };
/// Austria: Austrian merchants, `geizhals.at`.
pub const AT: Site = Site { host: "geizhals.at", loc: "at" };
/// The EU-wide listing (merchants from AT, DE, PL, ... that ship across the EU), `geizhals.eu`.
///
/// NOTE(terms): `https://geizhals.eu/robots.txt` starts with `User-agent: *` / `Disallow: /`
/// (research/geizhals/NOTES.md, Verification A). The `.de`/`.at` robots files do not close the
/// product pages, `/acs` or `/api/`, but only `geizhals.eu` serves the EU-wide offer list, so the
/// euro countries other than DE/AT depend on a host whose robots.txt asks generic bots to stay
/// away. Review before shipping; dropping [`EU_COUNTRIES`] from the markets switches it off.
pub const EU: Site = Site { host: "geizhals.eu", loc: "eu" };

/// Euro countries priced from the EU-wide listing.
pub const EU_COUNTRIES: [[u8; 2]; 16] = [
    *b"BE", *b"NL", *b"LU", *b"FR", *b"IT", *b"ES", *b"PT", *b"IE", *b"FI", *b"GR", *b"SK", *b"SI", *b"EE", *b"LV",
    *b"LT", *b"HR",
];

/// Every market Geizhals serves (all in EUR): DE, AT, then the EU-wide listing countries.
pub static MARKETS: [Market; 18] = [
    Market::new(*b"DE", *b"EUR"),
    Market::new(*b"AT", *b"EUR"),
    Market::new(EU_COUNTRIES[0], *b"EUR"),
    Market::new(EU_COUNTRIES[1], *b"EUR"),
    Market::new(EU_COUNTRIES[2], *b"EUR"),
    Market::new(EU_COUNTRIES[3], *b"EUR"),
    Market::new(EU_COUNTRIES[4], *b"EUR"),
    Market::new(EU_COUNTRIES[5], *b"EUR"),
    Market::new(EU_COUNTRIES[6], *b"EUR"),
    Market::new(EU_COUNTRIES[7], *b"EUR"),
    Market::new(EU_COUNTRIES[8], *b"EUR"),
    Market::new(EU_COUNTRIES[9], *b"EUR"),
    Market::new(EU_COUNTRIES[10], *b"EUR"),
    Market::new(EU_COUNTRIES[11], *b"EUR"),
    Market::new(EU_COUNTRIES[12], *b"EUR"),
    Market::new(EU_COUNTRIES[13], *b"EUR"),
    Market::new(EU_COUNTRIES[14], *b"EUR"),
    Market::new(EU_COUNTRIES[15], *b"EUR"),
];

/// All hosts this crate sends requests to.
pub const HOSTS: [&str; 3] = [DE.host, AT.host, EU.host];

/// The site whose listing is used for `country`; `None` when Geizhals does not serve it.
pub fn site_for(country: Country) -> Option<Site> {
    if country == Country::DE {
        Some(DE)
    } else if country == Country::AT {
        Some(AT)
    } else if EU_COUNTRIES.iter().any(|c| country.code().as_bytes() == c) {
        Some(EU)
    } else {
        None
    }
}

/// `true` when `id` looks like a Geizhals product id (digits only, no leading zero).
pub fn is_product_id(id: &str) -> bool {
    (1..=10).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_digit()) && !id.starts_with('0')
}

/// A product reference whose address opens the product on `site`.
///
/// `slug_path` is the page path as Geizhals writes it (`/amd-ryzen-5-5600x-...-a2392524.html`).
/// Without it the bare-id address `/<id>` is used: it is the address Geizhals' own search box
/// opens for a hit (its autocomplete script links `base_url + "/" + id`), and the site redirects
/// it to the full product page. (In the live check `/a<id>.html` was answered with a 403
/// challenge by `geizhals.de` and `geizhals.at`, while slug addresses were served.)
pub fn product_ref(site: Site, id: &str, slug_path: Option<&str>) -> ProductRef {
    let path = slug_path.map(str::to_string).unwrap_or_else(|| short_path(id));
    ProductRef { provider: PROVIDER_ID.to_string(), id: id.to_string(), url: format!("https://{}{}", site.host, path) }
}

/// The page path of a Geizhals product address if it belongs to product `id`
/// (`https://geizhals.de/amd-...-a2392524.html?hloc=de` -> `/amd-...-a2392524.html`).
pub fn slug_path_of(url: &str, id: &str) -> Option<String> {
    let parsed = parse(url)?;
    (parsed.id == id).then_some(parsed.path)
}

/// A recognised Geizhals product address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    pub site: Site,
    pub id: String,
    /// Page path (`/slug-a123.html`, or `/123` for addresses without a slug), without query and
    /// fragment.
    pub path: String,
}

/// Recognises a product page address on `geizhals.de`, `geizhals.at` or `geizhals.eu`
/// (with or without `www.`, `http`/`https`): `/<slug>-a<id>.html`, `/a<id>.html`, `/<id>`, the
/// old `/eu/a<id>.html` form and `/?a=<id>`. Variant groups (`-v<id>.html`), categories and
/// searches are not products. Addresses without a slug are normalised to `/<id>`.
pub fn parse(url: &str) -> Option<ParsedUrl> {
    static PATH_ID: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(/(?:[^/?#]*/)*([a-z0-9._%~+-]*-)?a([1-9][0-9]{0,9})\.html?)$").expect("valid regex")
    });
    static BARE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/([1-9][0-9]{0,9})/?$").expect("valid regex"));
    static QUERY_ID: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:^|&)a=([1-9][0-9]{0,9})(?:&|$)").expect("valid regex"));

    let url = url.trim();
    let rest = strip_prefix_ignore_case(url, "https://").or_else(|| strip_prefix_ignore_case(url, "http://"))?;
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = rest.get(..host_end)?;
    let after = rest.get(host_end..)?;
    let host = authority.rsplit('@').next()?.split(':').next()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let site = [DE, AT, EU].into_iter().find(|s| s.host == host)?;

    let without_fragment = after.split('#').next().unwrap_or("");
    let (path, query) = without_fragment.split_once('?').unwrap_or((without_fragment, ""));
    if let Some(caps) = PATH_ID.captures(path) {
        let id = caps.get(3)?.as_str().to_string();
        let path = caps.get(1)?.as_str().to_string();
        // The old `/eu/` sub-listing (`geizhals.at/eu/...`) is the EU-wide listing of today.
        if path.to_ascii_lowercase().starts_with("/eu/") {
            let path = short_path(&id);
            return Some(ParsedUrl { site: EU, id, path });
        }
        let path = if caps.get(2).is_some() { path } else { short_path(&id) };
        return Some(ParsedUrl { site, id, path });
    }
    if let Some(caps) = BARE_ID.captures(path) {
        let id = caps.get(1)?.as_str().to_string();
        let path = short_path(&id);
        return Some(ParsedUrl { site, id, path });
    }
    if path.is_empty() || path == "/" {
        let id = QUERY_ID.captures(query)?.get(1)?.as_str().to_string();
        let path = short_path(&id);
        return Some(ParsedUrl { site, id, path });
    }
    None
}

/// The bare-id product address path, `/<id>`.
fn short_path(id: &str) -> String {
    format!("/{id}")
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| text.get(prefix.len()..)).flatten()
}

/// The country a product address is reported for by `parse_url`: DE for `geizhals.de`, AT for
/// `geizhals.at`, and for the EU-wide `geizhals.eu` the first country of [`EU_COUNTRIES`]
/// (Belgium) - any of them selects the same EU listing, and product ids are shared by all sites.
pub fn country_of(site: Site) -> Country {
    if site == DE {
        Country::DE
    } else if site == AT {
        Country::AT
    } else {
        Country::from_code(EU_COUNTRIES[0])
    }
}

/// Percent-encodes a search text for a query string (RFC 3986 unreserved characters stay).
pub fn encode_query_value(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countries_map_to_sites() {
        assert_eq!(site_for(Country::DE), Some(DE));
        assert_eq!(site_for(Country::AT), Some(AT));
        assert_eq!(site_for(Country::parse("nl").unwrap()), Some(EU));
        assert_eq!(site_for(Country::parse("HR").unwrap()), Some(EU));
        assert_eq!(site_for(Country::GB), None);
        assert_eq!(site_for(Country::parse("PL").unwrap()), None);
        assert_eq!(site_for(Country::parse("CH").unwrap()), None);
        for market in &MARKETS {
            assert!(site_for(market.country).is_some(), "{}", market.country);
            assert_eq!(market.currency, wmpcw_model::Currency::EUR);
            assert_eq!(market.country.currency(), wmpcw_model::Currency::EUR, "{}", market.country);
        }
    }

    #[test]
    fn parses_product_addresses() {
        let p = parse("https://geizhals.de/amd-ryzen-5-5600x-100-100000065box-a2392524.html").unwrap();
        assert_eq!(
            (p.site, p.id.as_str(), p.path.as_str()),
            (DE, "2392524", "/amd-ryzen-5-5600x-100-100000065box-a2392524.html")
        );
        let p = parse("HTTP://WWW.Geizhals.AT/a2659495.html?hloc=at&hloc=de#offerlist").unwrap();
        assert_eq!((p.site, p.id.as_str(), p.path.as_str()), (AT, "2659495", "/2659495"));
        let p = parse("https://geizhals.eu/intel-core-i5-12400f-bx8071512400f-a2659495.html").unwrap();
        assert_eq!((p.site, p.id.as_str()), (EU, "2659495"));
        let p = parse("https://geizhals.de/?a=1972735").unwrap();
        assert_eq!((p.site, p.id.as_str(), p.path.as_str()), (DE, "1972735", "/1972735"));
        let p = parse("https://geizhals.de?cat=x&a=1972735").unwrap();
        assert_eq!(p.id, "1972735");
        let p = parse("https://geizhals.at/eu/a2392524.html").unwrap();
        assert_eq!((p.site, p.id.as_str(), p.path.as_str()), (EU, "2392524", "/2392524"));
        let p = parse("https://geizhals.de/1745357").unwrap();
        assert_eq!((p.site, p.id.as_str(), p.path.as_str()), (DE, "1745357", "/1745357"));
        let p = parse("https://geizhals.de/1745357/?x=1").unwrap();
        assert_eq!(p.path, "/1745357");
        let p = parse("  https://geizhals.de/samsung-ssd-970-evo-plus-1tb-mz-v7s1t0bw-a1972735.htm  ").unwrap();
        assert_eq!(p.id, "1972735");
    }

    #[test]
    fn rejects_other_addresses() {
        for url in [
            "https://geizhals.de/?cat=cpuamdam4",
            "https://geizhals.de/?fs=ryzen",
            "https://geizhals.de/intel-core-i-12000-sockel-1700-v119798.html",
            "https://geizhals.de/",
            "https://geizhals.de/a0123.html",
            "https://geizhals.de/0123",
            "https://geizhals.de/123/456",
            "https://geizhals.de/v119798.html",
            "https://geizhals.de/redir/BAAAA",
            "https://geizhals.com/a2392524.html",
            "https://notgeizhals.de/a2392524.html",
            "https://geizhals.de.evil.example/a2392524.html",
            "https://skinflint.co.uk/a2392524.html",
            "https://web.archive.org/web/2021/https://geizhals.de/a2392524.html",
            "geizhals.de/a2392524.html",
            "https://geizhals.de@evil.example/a2392524.html",
            "https://geizhals.de/ä-a2392524.html#ü",
            "ühttps://geizhals.de/a2392524.html",
            "https://geizhals.de/a12345678901.html",
            "",
        ] {
            assert!(parse(url).is_none(), "{url}");
        }
    }

    #[test]
    fn builds_references() {
        let r = product_ref(AT, "2392524", None);
        assert_eq!(r.url, "https://geizhals.at/2392524");
        assert_eq!(r.provider, "geizhals");
        let slug = slug_path_of("https://geizhals.de/amd-ryzen-5-5600x-100-100000065box-a2392524.html", "2392524");
        let r = product_ref(EU, "2392524", slug.as_deref());
        assert_eq!(r.url, "https://geizhals.eu/amd-ryzen-5-5600x-100-100000065box-a2392524.html");
        assert_eq!(slug_path_of("https://geizhals.de/x-a1.html", "2392524"), None);
        assert!(is_product_id("2392524"));
        assert!(!is_product_id("0"));
        assert!(!is_product_id("12a"));
        assert!(!is_product_id(""));
        assert!(!is_product_id("12345678901"));
    }

    #[test]
    fn encodes_queries() {
        assert_eq!(encode_query_value("Ryzen 5 5600X"), "Ryzen%205%205600X");
        assert_eq!(encode_query_value("100-100000065BOX"), "100-100000065BOX");
        assert_eq!(encode_query_value("a&b=c/ä"), "a%26b%3Dc%2F%C3%A4");
    }

    #[test]
    fn countries_of_sites() {
        assert_eq!(country_of(DE), Country::DE);
        assert_eq!(country_of(AT), Country::AT);
        assert_eq!(site_for(country_of(EU)), Some(EU));
    }
}
