//! Price platform `pangoly`: Pangoly (pangoly.com), a PC-parts price comparison covering the
//! large US and Canadian shops (Newegg, Amazon, B&H, Best Buy, Vuugo, shopRBC, ...) and a few
//! other regions.
//!
//! One site serves all regions; the region is chosen with the query parameter `r=<code>` on
//! **every** request (without it Pangoly guesses from the IP address). Three endpoints are used,
//! all verified with the honest user agent in `research/north-america/NOTES.md`:
//!
//! * [`search`](PriceProvider::search): `GET /en/browse?q=<text>&r=<code>` - one server-rendered
//!   page with product tiles (GUID, product link, name, rounded lowest price, picture, MPN aliases).
//! * [`current`](PriceProvider::current): `GET /en/product/<slug>?r=<code>` - the offer table
//!   (shop, availability, price, link).
//! * [`history`](PriceProvider::history) / [`price_on`](PriceProvider::price_on):
//!   `GET /en/price-chart/<guid>?range=730&r=<code>` with `X-Requested-With: XMLHttpRequest` - one
//!   daily price series per shop for the last 730 days (the longest range Pangoly offers; any other
//!   value silently falls back to 90 days). Amazon is never part of the chart. See [`chart`] for
//!   how the noisy per-shop series become one price per day.
//!
//! Products are identified by their slug (`amd-ryzen-5-5600x`), which is the same in every
//! region and appears in the product address. The chart needs the product's GUID; it comes from
//! the search tile or from the product page and is remembered for the life of the provider.
//!
//! Every page is checked for the currency it was rendered in: if Pangoly ignored the region
//! parameter (and answered in the currency of the IP's region), the answer is refused instead of
//! being mis-labelled.

mod chart;
mod parse;

use async_trait::async_trait;
use parse::{RawOffer, Tile, currency_marker, is_guid, is_slug, parse_browse, parse_product, parse_product_url};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use wmpcw_core::provider::{MAX_HISTORY_GAP_DAYS, MAX_HISTORY_LOOKAHEAD_DAYS};
use wmpcw_core::stats::summarize_offers;
use wmpcw_core::{HostPolicy, Http, Market, PriceProvider, ProviderError, ProviderInfo, Request, Response};
use wmpcw_model::{
    ComponentKind, Country, Currency, Date, DatedPrice, HistoryDepth, HistoryPoint, Money, Offer, PriceHistory,
    PriceQuote, ProductCandidate, ProductRef, QuoteBasis, SearchQuery,
};

/// Provider id, stable (saved in `ProductRef::provider`).
pub const ID: &str = "pangoly";

const BASE_URL: &str = "https://pangoly.com";
const HOST: &str = "pangoly.com";
/// How many candidates a search returns at most.
const MAX_CANDIDATES: usize = 20;
/// How many offers a current quote keeps.
const MAX_OFFERS: usize = 5;
/// The chart range asked for: the longest Pangoly offers (90, 180, 365 or 730 days).
const CHART_RANGE_DAYS: i64 = 730;
/// Cache lifetimes (ARCHITECTURE 3.1): search 30 days, product page 6 hours, own history 12 hours.
const SEARCH_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
const PRODUCT_TTL: Duration = Duration::from_secs(6 * 3600);
const CHART_TTL: Duration = Duration::from_secs(12 * 3600);

/// One region of Pangoly.
struct Region {
    country: Country,
    currency: Currency,
    /// Value of Pangoly's `r=` parameter.
    code: &'static str,
    /// How prices are marked on the pages of this region (see [`currency_marker`]).
    marker: &'static str,
}

/// The regions served. Only regions whose pages were seen in the right currency are listed
/// (US and CA from the research notes; GB and DE checked live, see the crate report). Pangoly
/// lists more regions (AU, AT, BE, BR, DK, FI, FR, JP, KW, IE, IT, NL, NO, PL, PT, QA, SA, ES,
/// SE, CH, AE), which were not verified and are therefore not offered.
static REGIONS: [Region; 4] = [
    Region { country: Country::from_code(*b"US"), currency: Currency::from_code(*b"USD"), code: "US", marker: "$" },
    Region { country: Country::from_code(*b"CA"), currency: Currency::from_code(*b"CAD"), code: "CA", marker: "CDN$" },
    // Pangoly calls the United Kingdom `UK`.
    Region { country: Country::from_code(*b"GB"), currency: Currency::from_code(*b"GBP"), code: "UK", marker: "£" },
    Region { country: Country::from_code(*b"DE"), currency: Currency::from_code(*b"EUR"), code: "DE", marker: "€" },
];

static MARKETS: [Market; 4] = [
    Market::new(*b"US", *b"USD"),
    Market::new(*b"CA", *b"CAD"),
    Market::new(*b"GB", *b"GBP"),
    Market::new(*b"DE", *b"EUR"),
];

static INFO: ProviderInfo = ProviderInfo {
    id: ID,
    name: "Pangoly",
    homepage: "https://pangoly.com/",
    markets: &MARKETS,
    history: HistoryDepth::Days(730),
    searchable: true,
};

/// All providers of this crate, ready to use.
pub fn providers(http: &Http) -> Vec<Arc<dyn PriceProvider>> {
    vec![Arc::new(Pangoly::new(http.clone()))]
}

/// The Pangoly price platform.
pub struct Pangoly {
    http: Http,
    base: String,
    /// Product GUIDs learned from search tiles and product pages, by slug.
    guids: Mutex<HashMap<String, String>>,
    /// A fixed "today" (see [`Pangoly::with_today`]); `None` = the local calendar day.
    fixed_today: Option<Date>,
}

impl Pangoly {
    /// Provider talking to pangoly.com.
    ///
    /// Pangoly sits behind Cloudflare and answers a whole PC with about 3 requests per part; the
    /// notes ask for at least 1.5 s between requests. The host gets one request at a time, 2 s
    /// apart, to stay clearly within that.
    pub fn new(http: Http) -> Self {
        http.set_host_policy(HOST, HostPolicy { min_interval: Duration::from_secs(2), max_concurrent: 1 });
        Self::with_base_url(http, BASE_URL)
    }

    /// Provider talking to another server with the same pages (tests use a local server).
    /// Product addresses handed out still point to pangoly.com.
    pub fn with_base_url(http: Http, base: impl Into<String>) -> Self {
        Pangoly {
            http,
            base: base.into().trim_end_matches('/').to_string(),
            guids: Mutex::new(HashMap::new()),
            fixed_today: None,
        }
    }

    /// The same provider with a fixed "today": the date of current quotes and the end of the
    /// 730-day chart window. For tests and reproducible runs against saved pages; the real
    /// application never sets it.
    pub fn with_today(mut self, today: Date) -> Self {
        self.fixed_today = Some(today);
        self
    }

    /// Today's date: the fixed one, else the local calendar day.
    fn today(&self) -> Date {
        self.fixed_today.unwrap_or_else(local_today)
    }

    /// Address of the browse page for `text`.
    fn search_url(&self, region: &Region, text: &str) -> String {
        format!("{}/en/browse?q={}&r={}", self.base, parse::percent_encode(text), region.code)
    }

    fn product_page_url(&self, region: &Region, slug: &str) -> String {
        format!("{}/en/product/{slug}?r={}", self.base, region.code)
    }

    fn chart_url(&self, region: &Region, guid: &str) -> String {
        format!("{}/en/price-chart/{guid}?range={CHART_RANGE_DAYS}&r={}", self.base, region.code)
    }

    fn remember_guid(&self, slug: &str, guid: &str) {
        self.guids.lock().unwrap_or_else(PoisonError::into_inner).insert(slug.to_string(), guid.to_string());
    }

    fn known_guid(&self, slug: &str) -> Option<String> {
        self.guids.lock().unwrap_or_else(PoisonError::into_inner).get(slug).cloned()
    }

    /// Fetches and parses the product page; checks that its prices are in the region's currency.
    async fn product_page(&self, region: &Region, slug: &str) -> Result<parse::ProductPage, ProviderError> {
        // NOTE(terms): Pangoly's terms have no clause on automated access; the research notes
        // advise asking Pangoly for permission or a feed before shipping commercially.
        let request = Request::get(self.product_page_url(region, slug)).cache_for(PRODUCT_TTL);
        let response = self.http.send(request).await?;
        let response = check_status(response)?;
        // Unknown products are redirected to the home page.
        if !response.url.contains("/product/") {
            return Err(ProviderError::NotFound);
        }
        let page = parse_product(&response.text())?;
        check_currency(region, page.offers.iter().map(|o| o.price_text.as_str()))?;
        if let Some(guid) = &page.guid {
            self.remember_guid(slug, guid);
        }
        Ok(page)
    }

    /// The product's GUID: remembered from a search, else read from the product page.
    async fn guid_of(&self, region: &Region, slug: &str) -> Result<String, ProviderError> {
        if let Some(guid) = self.known_guid(slug) {
            return Ok(guid);
        }
        let page = self.product_page(region, slug).await?;
        page.guid.ok_or_else(|| ProviderError::parse("product page has no product id (data-pid)"))
    }

    /// The price chart as one price per day.
    async fn daily_prices(&self, region: &Region, product: &ProductRef) -> Result<Vec<chart::DayPrice>, ProviderError> {
        let slug = slug_of(product)?;
        let guid = self.guid_of(region, &slug).await?;
        // NOTE(terms): see `product_page`. Pangoly states that no Amazon data is used in this chart.
        let request = Request::get(self.chart_url(region, &guid))
            .header("X-Requested-With", "XMLHttpRequest")
            .header("Accept", "application/json")
            .cache_for(CHART_TTL);
        let response = check_status(self.http.send(request).await?)?;
        let series = chart::parse_chart(&response.body)?;
        Ok(chart::daily_prices(&series))
    }

    /// The product reference handed out for `slug` in `region`.
    fn product_ref(region: &Region, slug: &str) -> ProductRef {
        ProductRef {
            provider: ID.to_string(),
            id: slug.to_string(),
            url: format!("{BASE_URL}/en/product/{slug}?r={}", region.code),
        }
    }
}

#[async_trait]
impl PriceProvider for Pangoly {
    fn info(&self) -> &ProviderInfo {
        &INFO
    }

    /// Searches Pangoly's browse page. Candidates carry the rounded lowest price of the tile as
    /// `price_hint` and Pangoly's MPN aliases (comma-separated) as `mpn`. Tiles of a category that
    /// clearly belongs to another component kind (a CPU cooler when looking for a CPU) are left out.
    async fn search(
        &self,
        country: Country,
        query: &SearchQuery,
        kind: ComponentKind,
    ) -> Result<Vec<ProductCandidate>, ProviderError> {
        let region = region_of(country)?;
        let text = query.text.trim();
        if text.is_empty() {
            return Ok(Vec::new());
        }
        // NOTE(terms): see `product_page`.
        let request = Request::get(self.search_url(region, text)).cache_for(SEARCH_TTL);
        let response = check_status(self.http.send(request).await?)?;
        if !response.url.contains("/browse") {
            return Err(ProviderError::parse(format!("search was redirected to {}", response.url)));
        }
        let tiles = parse_browse(&response.text())?;
        check_currency(region, tiles.iter().filter_map(|t| t.price_text.as_deref()))?;
        let candidates: Vec<ProductCandidate> = tiles
            .into_iter()
            .filter(|t| category_fits(&t.category, kind))
            .take(MAX_CANDIDATES)
            .map(|t| {
                self.remember_guid(&t.slug, &t.guid);
                candidate(region, t)
            })
            .collect();
        Ok(candidates)
    }

    /// The offer table of the product page, summarised by `summarize_offers` (out-of-stock rows
    /// only count when nothing else is left). A product without any priced offer is `NoOffers`.
    async fn current(&self, country: Country, product: &ProductRef) -> Result<PriceQuote, ProviderError> {
        let region = region_of(country)?;
        let slug = slug_of(product)?;
        let page = self.product_page(region, &slug).await?;
        quote_from_page(region, product, page, self.today())
    }

    /// Lowest price per day over the shops of the region, for the last 730 days (Amazon not
    /// included). `first_listed` stays empty: the chart is cut at 730 days, and a series that
    /// starts later does not prove that the product was not sold before.
    async fn history(&self, country: Country, product: &ProductRef) -> Result<PriceHistory, ProviderError> {
        let region = region_of(country)?;
        let days = self.daily_prices(region, product).await?;
        Ok(PriceHistory {
            product: product.clone(),
            currency: region.currency,
            points: days
                .iter()
                .map(|d| HistoryPoint { date: d.date, lowest: Money::new(d.lowest, region.currency) })
                .collect(),
            first_listed: None,
        })
    }

    /// The price on `date` from the chart: the last day with a price at most
    /// [`MAX_HISTORY_GAP_DAYS`] before `date`. `average` is the mean over the shops of that day
    /// when at least two had a price; `offer_count` is the number of shops of that day.
    async fn price_on(&self, country: Country, product: &ProductRef, date: Date) -> Result<DatedPrice, ProviderError> {
        let region = region_of(country)?;
        let today = self.today();
        let window_start = chart_window_start(today);
        if date < window_start {
            return Ok(DatedPrice::NoData {
                reason: format!(
                    "Pangoly keeps {CHART_RANGE_DAYS} days of price history (since {window_start}); {date} is older"
                ),
            });
        }
        let days = self.daily_prices(region, product).await?;
        Ok(dated_price(region, product, &days, date))
    }

    /// Accepts `https://pangoly.com/<lang>/product/<slug>` and `.../price-history/<slug>` (with or
    /// without `www.` or the scheme). The region comes from the address's `r=` parameter (Pangoly's
    /// code `UK`, or the ISO code `GB`, both mean the United Kingdom); without one (or with a region
    /// this crate does not serve) it is the US, Pangoly's "Global" store - the slug names the same
    /// product in every region.
    fn parse_url(&self, url: &str) -> Option<(Country, ProductRef)> {
        let (slug, code) = parse_product_url(url)?;
        let region = code.as_deref().and_then(region_of_code).unwrap_or(&REGIONS[0]);
        Some((region.country, Self::product_ref(region, &slug)))
    }
}

// ---------------------------------------------------------------------------------------------
// Helpers (pure, unit-tested)

fn local_today() -> Date {
    jiff::ZonedDateTime::now().date()
}

/// The region of `country`, or `Unsupported`.
fn region_of(country: Country) -> Result<&'static Region, ProviderError> {
    REGIONS
        .iter()
        .find(|r| r.country == country)
        .ok_or(ProviderError::Unsupported("Pangoly does not serve this country"))
}

/// The region named by an `r=` value: Pangoly's own code, or the ISO code of its country
/// (`GB` for Pangoly's `UK`); case does not matter.
fn region_of_code(code: &str) -> Option<&'static Region> {
    REGIONS.iter().find(|r| r.code.eq_ignore_ascii_case(code) || r.country.code().eq_ignore_ascii_case(code))
}

/// The first day the 730-day chart can contain (the chart ends today).
fn chart_window_start(today: Date) -> Date {
    today.checked_sub(jiff::Span::new().days(CHART_RANGE_DAYS - 1)).unwrap_or(today)
}

/// 404/410 become `NotFound`, other non-2xx statuses an HTTP error.
fn check_status(response: Response) -> Result<Response, ProviderError> {
    match response.status {
        404 | 410 => Err(ProviderError::NotFound),
        _ => Ok(response.ok()?),
    }
}

/// Refuses a page whose prices are not marked with the region's currency (Pangoly ignored `r=`).
fn check_currency<'a>(region: &Region, price_texts: impl Iterator<Item = &'a str>) -> Result<(), ProviderError> {
    for text in price_texts {
        let marker = currency_marker(text);
        if marker != region.marker {
            return Err(ProviderError::parse(format!(
                "prices are marked {marker:?} instead of {:?} for region {}",
                region.marker, region.code
            )));
        }
    }
    Ok(())
}

/// Pangoly's slug of a product reference: its id, else the slug in its address.
fn slug_of(product: &ProductRef) -> Result<String, ProviderError> {
    let id = product.id.trim();
    if is_slug(id) && !is_guid(id) {
        return Ok(id.to_string());
    }
    parse_product_url(&product.url).map(|(slug, _)| slug).ok_or(ProviderError::NotFound)
}

/// The component kind a Pangoly category (`data-type`) belongs to; `None` for categories this
/// crate does not know (those are never filtered out).
fn category_kind(category: &str) -> Option<ComponentKind> {
    Some(match category.to_ascii_lowercase().as_str() {
        "cpu" => ComponentKind::Cpu,
        "vga" => ComponentKind::Gpu,
        "motherboard" => ComponentKind::Motherboard,
        "ram" => ComponentKind::Memory,
        "ssd" | "hdd" => ComponentKind::Storage,
        "powersupply" | "psu" => ComponentKind::PowerSupply,
        "cpucooler" | "cpu-cooler" => ComponentKind::Cooler,
        _ => return None,
    })
}

/// `true` unless the tile's category is known to belong to a different component kind.
fn category_fits(category: &str, kind: ComponentKind) -> bool {
    kind == ComponentKind::Other || category_kind(category).is_none_or(|k| k == kind)
}

fn candidate(region: &Region, tile: Tile) -> ProductCandidate {
    ProductCandidate {
        product: Pangoly::product_ref(region, &tile.slug),
        title: tile.title,
        image_url: tile.image_url,
        price_hint: tile.price_cents.map(|c| Money::new(c, region.currency)),
        mpn: tile.aliases,
        gtin: None,
        score: 0,
    }
}

fn offer(region: &Region, raw: RawOffer) -> Offer {
    Offer {
        merchant: raw.merchant,
        price: Money::new(raw.price_cents, region.currency),
        url: raw.url,
        in_stock: raw.in_stock,
    }
}

fn quote_from_page(
    region: &Region,
    product: &ProductRef,
    page: parse::ProductPage,
    today: Date,
) -> Result<PriceQuote, ProviderError> {
    let offers: Vec<Offer> = page.offers.into_iter().map(|o| offer(region, o)).collect();
    let stats = summarize_offers(&offers, MAX_OFFERS).ok_or(ProviderError::NoOffers)?;
    Ok(PriceQuote {
        product: product.clone(),
        title: page.title,
        image_url: page.image_url,
        date: today,
        lowest: stats.lowest,
        average: Some(stats.average),
        offer_count: Some(stats.count),
        offers: stats.cheapest,
        basis: QuoteBasis::LiveOffers,
        conversion: None,
        platforms: Vec::new(),
    })
}

/// The answer for `date` from the daily prices of the chart.
fn dated_price(region: &Region, product: &ProductRef, days: &[chart::DayPrice], date: Date) -> DatedPrice {
    let quote = |day: &chart::DayPrice| {
        DatedPrice::Price(PriceQuote {
            product: product.clone(),
            title: None,
            image_url: None,
            date: day.date,
            lowest: Money::new(day.lowest, region.currency),
            average: day.average.map(|a| Money::new(a, region.currency)),
            offer_count: Some(day.merchants),
            offers: Vec::new(),
            basis: QuoteBasis::PriceHistory,
            conversion: None,
            platforms: Vec::new(),
        })
    };
    if let Some(day) = chart::day_at_or_before(days, date)
        && (date - day.date).get_days() <= MAX_HISTORY_GAP_DAYS
    {
        return quote(day);
    }
    // Nothing recent enough before the date: a price from the days right after it will do.
    if let Some(day) = days.iter().find(|d| d.date > date)
        && (day.date - date).get_days() <= MAX_HISTORY_LOOKAHEAD_DAYS
    {
        return quote(day);
    }
    let reason = match days.first() {
        None => "Pangoly has no price history for this product in this region".to_string(),
        Some(first) if date < first.date => format!("Pangoly's price history of this product starts on {}", first.date),
        Some(_) => format!("Pangoly recorded no price within {MAX_HISTORY_GAP_DAYS} days before {date}"),
    };
    DatedPrice::NoData { reason }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn fixture(name: &str) -> String {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn us() -> &'static Region {
        region_of(Country::US).unwrap()
    }

    fn ryzen() -> ProductRef {
        Pangoly::product_ref(us(), "amd-ryzen-5-5600x")
    }

    #[test]
    fn regions_and_markets_agree() {
        assert_eq!(REGIONS.len(), MARKETS.len());
        for (r, m) in REGIONS.iter().zip(MARKETS.iter()) {
            assert_eq!((r.country, r.currency), (m.country, m.currency));
        }
        assert_eq!(region_of(Country::GB).unwrap().code, "UK");
        assert!(matches!(region_of(Country::JP), Err(ProviderError::Unsupported(_))));
    }

    #[test]
    fn quote_from_us_product_page() {
        let page = parse_product(&fixture("product_5600x_us_head.html")).unwrap();
        let q = quote_from_page(us(), &ryzen(), page, date(2026, 12, 19)).unwrap();
        assert_eq!(q.lowest, Money::new(13_400, Currency::USD));
        // Mean of all five offers: (134 + 159.80 + 178 + 299 + 353.68) / 5.
        assert_eq!(q.average, Some(Money::new(22_490, Currency::USD)));
        assert_eq!(q.offer_count, Some(5));
        assert_eq!(q.offers.len(), 5);
        assert_eq!(q.offers[0].merchant, "Newegg");
        assert_eq!(q.title.as_deref(), Some("AMD Ryzen 5 5600X"));
        assert_eq!(q.basis, QuoteBasis::LiveOffers);
        assert!(q.image_url.as_deref().is_some_and(|u| u.ends_with("02dfc1c1-5980-4600-bf95-0555875a16f8.jpg")));
    }

    #[test]
    fn all_out_of_stock_still_priced_none_priced_is_not_found() {
        let page = parse_product(&fixture("product_rm750x_us_head.html")).unwrap();
        let q = quote_from_page(us(), &ryzen(), page, date(2026, 12, 19)).unwrap();
        assert_eq!(q.lowest.cents, 8_999);
        let mut page = parse_product(&fixture("product_rm750x_us_head.html")).unwrap();
        page.offers.clear();
        assert!(matches!(quote_from_page(us(), &ryzen(), page, date(2026, 12, 19)), Err(ProviderError::NoOffers)));
    }

    /// Live fixtures fetched 2026-12-19 15:21 (the parts of the live check). The expected numbers
    /// were cross-checked with an independent script over the raw JSON.
    #[test]
    fn live_fixtures_2026_12_19() {
        let ssd = parse_product(&fixture("product_samsung-970-evo-plus-1tb_us_head.html")).unwrap();
        let q = quote_from_page(us(), &ryzen(), ssd, date(2026, 12, 19)).unwrap();
        assert_eq!((q.lowest.cents, q.average.map(|m| m.cents), q.offer_count), (33_999, Some(57_861), Some(2)));
        let cpu = parse_product(&fixture("product_intel-core-i5-14600k_us_head.html")).unwrap();
        assert_eq!(cpu.title.as_deref(), Some("Intel Core i5-14600K"));
        let q = quote_from_page(us(), &ryzen(), cpu, date(2026, 12, 19)).unwrap();
        assert_eq!((q.lowest.cents, q.offer_count), (24_399, Some(4)));

        let year_ago = date(2025, 12, 19);
        let days = |name: &str| chart::daily_prices(&chart::parse_chart(fixture(name).as_bytes()).unwrap());
        let DatedPrice::Price(q) = dated_price(us(), &ryzen(), &days("chart_5600x_us_730_live.json"), year_ago) else {
            panic!("no price")
        };
        // B&H 199.99 and Newegg Sellers 220.99 on that day.
        assert_eq!(
            (q.date, q.lowest.cents, q.average.map(|m| m.cents), q.offer_count),
            (year_ago, 19_999, Some(21_049), Some(2))
        );
        let DatedPrice::Price(q) = dated_price(us(), &ryzen(), &days("chart_970evoplus1tb_us_730_live.json"), year_ago)
        else {
            panic!("no price")
        };
        // Only Newegg Sellers had a price: no average.
        assert_eq!((q.lowest.cents, q.average, q.offer_count), (22_969, None, Some(1)));

        // i5-14600K (chart fetched by the reviewer the same day, 15:58). A year ago: B&H 229.99,
        // BestBuy 256.06, Newegg Sellers 289.87 (Newegg itself had a gap from 12-12 to 12-23).
        let days = days("chart_14600k_us_730_live.json");
        let DatedPrice::Price(q) = dated_price(us(), &ryzen(), &days, year_ago) else { panic!("no price") };
        assert_eq!(
            (q.date, q.lowest.cents, q.average.map(|m| m.cents), q.offer_count),
            (year_ago, 22_999, Some(25_864), Some(3))
        );
        // Today the chart agrees with the offer table: Newegg Sellers 243.99 is the cheapest of four.
        let DatedPrice::Price(q) = dated_price(us(), &ryzen(), &days, date(2026, 12, 19)) else { panic!("no price") };
        assert_eq!((q.lowest.cents, q.offer_count), (24_399, Some(4)));
    }

    #[test]
    fn currency_check() {
        let ca = region_of(Country::parse("CA").unwrap()).unwrap();
        assert!(check_currency(us(), ["$134.00", "$1,299.00"].into_iter()).is_ok());
        assert!(check_currency(us(), ["CDN$ 179.99"].into_iter()).is_err());
        assert!(check_currency(ca, ["CDN$ 179.99"].into_iter()).is_ok());
        assert!(check_currency(ca, ["$179.99"].into_iter()).is_err());
        let de = region_of(Country::DE).unwrap();
        assert!(check_currency(de, ["€143"].into_iter()).is_ok());
        assert!(check_currency(us(), ["€143"].into_iter()).is_err());
    }

    #[test]
    fn candidates_from_browse_page_filtered_by_kind() {
        let tiles = parse_browse(&fixture("browse_5600x_de.html")).unwrap();
        let de = region_of(Country::DE).unwrap();
        let cpus: Vec<ProductCandidate> = tiles
            .iter()
            .filter(|t| category_fits(&t.category, ComponentKind::Cpu))
            .cloned()
            .map(|t| candidate(de, t))
            .collect();
        assert_eq!(cpus.len(), 1);
        let c = &cpus[0];
        assert_eq!(c.product.id, "amd-ryzen-5-5600x");
        assert_eq!(c.product.url, "https://pangoly.com/en/product/amd-ryzen-5-5600x?r=DE");
        assert_eq!(c.price_hint, Some(Money::new(14_253, Currency::EUR)));
        assert_eq!(c.mpn.as_deref(), Some("100-100000065BOX"));
        assert_eq!(c.score, 0);
        // Unknown kinds and categories are never filtered.
        assert!(tiles.iter().all(|t| category_fits(&t.category, ComponentKind::Other)));
        assert!(category_fits("Keyboard", ComponentKind::Cpu));
        assert!(!category_fits("CPUCooler", ComponentKind::Cpu));
        assert!(category_fits("HDD", ComponentKind::Storage));
    }

    #[test]
    fn dated_prices_from_chart() {
        let series = chart::parse_chart(fixture("chart_5600x_us_730.json").as_bytes()).unwrap();
        let days = chart::daily_prices(&series);
        let today = dated_price(us(), &ryzen(), &days, date(2026, 12, 19));
        let DatedPrice::Price(q) = today else { panic!("{today:?}") };
        assert_eq!(q.lowest, Money::new(13_400, Currency::USD));
        assert_eq!(q.basis, QuoteBasis::PriceHistory);
        assert_eq!(q.offer_count, Some(4));
        assert!(q.average.is_some());

        let year_ago = dated_price(us(), &ryzen(), &days, date(2025, 12, 19));
        let DatedPrice::Price(q) = year_ago else { panic!("{year_ago:?}") };
        assert!(q.date <= date(2025, 12, 19) && (date(2025, 12, 19) - q.date).get_days() <= MAX_HISTORY_GAP_DAYS);

        let before = dated_price(us(), &ryzen(), &days, date(2024, 12, 1));
        assert!(
            matches!(&before, DatedPrice::NoData { reason } if reason.contains("starts on 2024-12-20")),
            "{before:?}"
        );
        assert!(matches!(dated_price(us(), &ryzen(), &[], date(2025, 1, 1)), DatedPrice::NoData { .. }));

        // A few days before the first recorded day the first day is used, with its real date.
        let near = dated_price(us(), &ryzen(), &days, date(2024, 12, 15));
        let DatedPrice::Price(q) = near else { panic!("{near:?}") };
        assert_eq!(q.date, date(2024, 12, 20));
    }

    #[test]
    fn stale_chart_gives_no_data() {
        // RM750x: the last series (GameStop) ends 2026-02-18.
        let series = chart::parse_chart(fixture("chart_rm750x_us_730.json").as_bytes()).unwrap();
        let days = chart::daily_prices(&series);
        let now = dated_price(us(), &ryzen(), &days, date(2026, 12, 19));
        assert!(matches!(&now, DatedPrice::NoData { reason } if reason.contains("no price within")), "{now:?}");
        let then = dated_price(us(), &ryzen(), &days, date(2025, 2, 1));
        assert!(matches!(then, DatedPrice::Price(_)));
    }

    #[test]
    fn window_start() {
        assert_eq!(chart_window_start(date(2026, 12, 19)), date(2024, 12, 20));
    }

    #[test]
    fn slugs_of_product_refs() {
        assert_eq!(slug_of(&ryzen()).unwrap(), "amd-ryzen-5-5600x");
        let by_url = ProductRef {
            provider: ID.into(),
            id: String::new(),
            url: "https://pangoly.com/en/product/x-1?r=CA".into(),
        };
        assert_eq!(slug_of(&by_url).unwrap(), "x-1");
        let bad = ProductRef { provider: ID.into(), id: "a/b".into(), url: "https://example.com/".into() };
        assert!(matches!(slug_of(&bad), Err(ProviderError::NotFound)));
    }

    #[test]
    fn parse_url_regions() {
        let http = Http::new(wmpcw_core::HttpConfig::default()).unwrap();
        let p = Pangoly::with_base_url(http, "http://127.0.0.1:1");
        let (country, product) = p.parse_url("https://pangoly.com/en/product/amd-ryzen-5-5600x?r=UK").unwrap();
        assert_eq!(country, Country::GB);
        assert_eq!(product.url, "https://pangoly.com/en/product/amd-ryzen-5-5600x?r=UK");
        assert_eq!(product.id, "amd-ryzen-5-5600x");
        assert_eq!(p.parse_url("https://pangoly.com/en/product/amd-ryzen-5-5600x").unwrap().0, Country::US);
        assert_eq!(p.parse_url("https://pangoly.com/en/product/amd-ryzen-5-5600x?r=ca").unwrap().0.code(), "CA");
        assert_eq!(p.parse_url("https://pangoly.com/en/product/amd-ryzen-5-5600x?r=JP").unwrap().0, Country::US);
        // The ISO code works as well as Pangoly's own `UK`; the address handed out uses `UK`.
        let (country, product) = p.parse_url("https://www.pangoly.com/en/product/amd-ryzen-5-5600x?r=gb").unwrap();
        assert_eq!(
            (country, product.url.as_str()),
            (Country::GB, "https://pangoly.com/en/product/amd-ryzen-5-5600x?r=UK")
        );
        // Copied without the scheme.
        let (country, product) = p.parse_url("pangoly.com/en/price-history/amd-ryzen-5-5600x?r=DE").unwrap();
        assert_eq!((country, product.id.as_str()), (Country::DE, "amd-ryzen-5-5600x"));
        assert!(p.parse_url("https://pangoly.com/en/product/..?r=US").is_none());
        assert!(p.parse_url("https://geizhals.de/a123.html").is_none());
    }
}
