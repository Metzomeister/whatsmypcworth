//! The seven country sites of the PriceSpy / Prisjakt group: hosts, currencies, time zones, URLs.
//!
//! Product ids are shared across the whole group, so one id works on every site; prices are in
//! the currency of the site that is asked.

use wmpcw_core::Market;
use wmpcw_model::{Country, Currency};

/// One country site of the group.
#[derive(Debug)]
pub(crate) struct Site {
    /// ISO country code of the market.
    pub country: [u8; 2],
    /// Currency of the site's prices.
    pub currency: [u8; 3],
    /// Host used for product pages, search and the history API. Prisjakt SE/NO must be called on
    /// their `www.` host: a POST to the bare host is redirected and turned into a GET.
    pub host: &'static str,
    /// Product page path: `product.php`, on prisjakt.nu `produkt.php` (the bare form redirects).
    pub product_path: &'static str,
    /// IANA time zone in which the site's price events start a day (local midnight).
    pub time_zone: &'static str,
    /// `false`: the HTML pages sit behind a Cloudflare challenge that must not be worked around
    /// (ledenicheur.fr); only the JSON history API answers.
    pub html_open: bool,
}

impl Site {
    /// The site's currency.
    pub(crate) fn currency(&self) -> Currency {
        Currency::from_code(self.currency)
    }

    /// The site's country.
    pub(crate) fn country(&self) -> Country {
        Country::from_code(self.country)
    }

    /// Address of the product page for `id` in a browser.
    pub(crate) fn product_url(&self, id: u64) -> String {
        format!("https://{}/{}?p={id}", self.host, self.product_path)
    }

    /// Address of the price-history API.
    pub(crate) fn history_url(&self) -> String {
        format!("https://{}/api/price-history", self.host)
    }

    /// Address of the search result page for `text`, discontinued products included.
    pub(crate) fn search_url(&self, text: &str) -> String {
        format!("https://{}/search?search={}&availability=any", self.host, percent_encode(text))
    }
}

/// All sites. The first entry (GB) also serves searches for markets whose HTML is closed.
pub(crate) static SITES: [Site; 7] = [
    Site {
        country: *b"GB",
        currency: *b"GBP",
        host: "pricespy.co.uk",
        product_path: "product.php",
        time_zone: "Europe/London",
        html_open: true,
    },
    Site {
        country: *b"SE",
        currency: *b"SEK",
        host: "www.prisjakt.nu",
        product_path: "produkt.php",
        time_zone: "Europe/Stockholm",
        html_open: true,
    },
    Site {
        country: *b"NO",
        currency: *b"NOK",
        host: "www.prisjakt.no",
        product_path: "product.php",
        time_zone: "Europe/Oslo",
        html_open: true,
    },
    Site {
        country: *b"DK",
        currency: *b"DKK",
        host: "prisjagt.dk",
        product_path: "product.php",
        time_zone: "Europe/Copenhagen",
        html_open: true,
    },
    Site {
        country: *b"FI",
        currency: *b"EUR",
        host: "hintaopas.fi",
        product_path: "product.php",
        time_zone: "Europe/Helsinki",
        html_open: true,
    },
    Site {
        country: *b"FR",
        currency: *b"EUR",
        host: "ledenicheur.fr",
        product_path: "product.php",
        time_zone: "Europe/Paris",
        html_open: false,
    },
    Site {
        country: *b"NZ",
        currency: *b"NZD",
        host: "pricespy.co.nz",
        product_path: "product.php",
        time_zone: "Pacific/Auckland",
        html_open: true,
    },
];

/// The markets of the provider, in the order of [`SITES`].
pub(crate) static MARKETS: [Market; 7] = [
    Market::new(*b"GB", *b"GBP"),
    Market::new(*b"SE", *b"SEK"),
    Market::new(*b"NO", *b"NOK"),
    Market::new(*b"DK", *b"DKK"),
    Market::new(*b"FI", *b"EUR"),
    Market::new(*b"FR", *b"EUR"),
    Market::new(*b"NZ", *b"NZD"),
];

/// The site of a country, `None` when the group has no site there.
pub(crate) fn site_for(country: Country) -> Option<&'static Site> {
    SITES.iter().find(|s| s.country == country.code().as_bytes())
}

/// The site whose search page serves `site`: its own, or the UK one when its HTML is closed.
pub(crate) fn search_site(site: &'static Site) -> &'static Site {
    if site.html_open { site } else { &SITES[0] }
}

/// Splits a product page address of any country site into its site and product id.
///
/// Accepts `http(s)://[www.]<host>/(product|produkt).php?...p=<id>...` with or without `www.`.
pub(crate) fn parse_product_url(url: &str) -> Option<(&'static Site, u64)> {
    let rest = url.trim().strip_prefix("https://").or_else(|| url.trim().strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/')?;
    let host = host.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let site = SITES.iter().find(|s| s.host.strip_prefix("www.").unwrap_or(s.host) == host)?;
    let path = path.split('#').next().unwrap_or("");
    let (file, query) = path.split_once('?')?;
    if file != "product.php" && file != "produkt.php" {
        return None;
    }
    let id = query.split('&').find_map(|pair| pair.strip_prefix("p="))?;
    let id: u64 = id.parse().ok()?;
    (id > 0).then_some((site, id))
}

/// Today's date in the time zone of `site` (UTC when the zone database does not know it).
pub(crate) fn today(site: &Site) -> jiff::civil::Date {
    let tz = jiff::tz::TimeZone::get(site.time_zone).unwrap_or(jiff::tz::TimeZone::UTC);
    tz.to_datetime(jiff::Timestamp::now()).date()
}

/// Percent-encodes a search text for a query string (space becomes `+`).
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for b in text.trim().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(char::from(b)),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_agree() {
        for (site, market) in SITES.iter().zip(MARKETS.iter()) {
            assert_eq!(site.country(), market.country);
            assert_eq!(site.currency(), market.currency);
            assert_eq!(site.country().currency(), market.currency);
        }
    }

    #[test]
    fn time_zones_exist() {
        for site in &SITES {
            assert!(jiff::tz::TimeZone::get(site.time_zone).is_ok(), "{}", site.time_zone);
        }
    }

    #[test]
    fn product_urls_open_the_right_country() {
        let se = site_for(Country::from_code(*b"SE")).expect("SE");
        assert_eq!(se.product_url(5588360), "https://www.prisjakt.nu/produkt.php?p=5588360");
        let gb = site_for(Country::from_code(*b"GB")).expect("GB");
        assert_eq!(gb.product_url(5588360), "https://pricespy.co.uk/product.php?p=5588360");
        assert!(site_for(Country::from_code(*b"DE")).is_none());
    }

    #[test]
    fn urls_parse_back() {
        let cases = [
            ("https://pricespy.co.uk/product.php?p=5588360", "GB", 5588360),
            ("https://www.pricespy.co.uk/product.php?p=1#prices", "GB", 1),
            ("https://www.prisjakt.nu/produkt.php?p=5588360", "SE", 5588360),
            ("https://prisjakt.nu/product.php?p=77&x=1", "SE", 77),
            ("http://www.prisjakt.no/product.php?o=1&p=42", "NO", 42),
            ("https://prisjagt.dk/product.php?p=5588360", "DK", 5588360),
            ("https://hintaopas.fi/product.php?p=5588360", "FI", 5588360),
            ("https://ledenicheur.fr/product.php?p=5588360", "FR", 5588360),
            ("https://pricespy.co.nz/product.php?p=5588360", "NZ", 5588360),
        ];
        for (url, country, id) in cases {
            let (site, got) = parse_product_url(url).unwrap_or_else(|| panic!("{url}"));
            assert_eq!(site.country(), Country::parse(country).expect("code"), "{url}");
            assert_eq!(got, id, "{url}");
        }
        for bad in [
            "https://pricespy.co.uk/search?search=x",
            "https://pricespy.co.uk/product.php?p=abc",
            "https://pricespy.co.uk/product.php?p=0",
            "https://example.com/product.php?p=1",
            "pricespy.co.uk/product.php?p=1",
            "https://www.pricerunner.com/pl/1-5301317/x",
        ] {
            assert!(parse_product_url(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn search_text_is_encoded() {
        assert_eq!(percent_encode("  ryzen 5 5600X "), "ryzen+5+5600X");
        assert_eq!(percent_encode("MZ-V7S1T0BW"), "MZ-V7S1T0BW");
        assert_eq!(percent_encode("a&b=c/ü"), "a%26b%3Dc%2F%C3%BC");
    }

    #[test]
    fn closed_html_searches_on_the_uk_site() {
        let fr = site_for(Country::from_code(*b"FR")).expect("FR");
        assert!(!fr.html_open);
        assert_eq!(search_site(fr).host, "pricespy.co.uk");
        let se = site_for(Country::from_code(*b"SE")).expect("SE");
        assert_eq!(search_site(se).host, "www.prisjakt.nu");
    }
}
