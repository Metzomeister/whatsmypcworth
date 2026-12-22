//! Geizhals (`geizhals.de`, `geizhals.at`, `geizhals.eu`) - the price comparison for Germany,
//! Austria and, through its EU-wide listing, the other euro countries.
//!
//! What the platform offers and this crate uses (research/geizhals/NOTES.md, Verification):
//!
//! * **search** - the autocomplete endpoint `/acs` (one request, up to 5 products with id,
//!   title and thumbnail; exact for manufacturer part numbers). The free-text search page
//!   `/?fs=` is closed by robots.txt and is not used.
//! * **current** - the product page: an inline JavaScript object with title, part number,
//!   pictures, `lowPrice`, `offerCount` and up to 30 offers.
//! * **history / price_on** - `POST /api/gh0/price_history`: one price per day (the cheapest
//!   offer) since the product was first listed. `price_on` reads the exact day, else a priced day within a week.
//!
//! Each market has its own site and merchant region: DE -> `geizhals.de` (`loc=de`), AT ->
//! `geizhals.at` (`loc=at`), the other euro countries -> `geizhals.eu` (`loc=eu`). Product ids
//! are the same on every site. The sites are separate hosts for [`Http`], so a block or ban on
//! one (geizhals.de banned an IP for hours during research) leaves the others usable; a block is
//! never worked around by asking another site.
//!
//! NOTE(terms): Geizhals' ban page asks people not to read the comparison automatically and
//! the platform sits behind Cloudflare bot management; `geizhals.eu` robots.txt disallows
//! everything for generic bots (see [`site::EU`]). This crate makes at most one request per
//! product and step, caches answers (search 30 days, offers 6 hours, history 12 hours), spaces
//! requests to each host [`REQUEST_INTERVAL`] apart and treats every 403/429/challenge as
//! "unavailable".

pub mod history;
pub mod page;
mod script;
pub mod search;
pub mod site;

use async_trait::async_trait;
use std::sync::Arc;
use std::time::Duration;
use wmpcw_core::stats::summarize_offers;
use wmpcw_core::{HostPolicy, Http, HttpError, PriceProvider, ProviderError, ProviderInfo, Request, Response};
use wmpcw_model::{
    ComponentKind, Country, Currency, Date, DatedPrice, HistoryDepth, Money, PriceHistory, PriceQuote,
    ProductCandidate, ProductRef, QuoteBasis, SearchQuery,
};

use crate::history::DayPrice;
use crate::site::Site;

/// Provider id used in [`ProductRef::provider`].
pub const PROVIDER_ID: &str = "geizhals";

/// Minimum time between two requests to the same Geizhals host. The research saw no
/// throttling at 2 s spacing on `.eu`/`.at` and a ban after a burst at 1.6 s on `.de`.
pub const REQUEST_INTERVAL: Duration = Duration::from_millis(2500);

/// Most search candidates returned (the endpoint itself gives at most 5).
const MAX_CANDIDATES: usize = 20;
/// Offers kept in a quote.
const KEEP_OFFERS: usize = 5;

const DAY: u64 = 24 * 60 * 60;
const SEARCH_TTL: Duration = Duration::from_secs(30 * DAY);
const PAGE_TTL: Duration = Duration::from_secs(6 * 60 * 60);
const HISTORY_TTL: Duration = Duration::from_secs(12 * 60 * 60);

static INFO: ProviderInfo = ProviderInfo {
    id: PROVIDER_ID,
    name: "Geizhals",
    homepage: "https://geizhals.de/",
    markets: &site::MARKETS,
    history: HistoryDepth::Full,
    searchable: true,
};

/// The Geizhals provider.
pub struct Geizhals {
    http: Http,
}

/// The providers of this crate (one: Geizhals). Sets the request spacing for the three
/// Geizhals hosts on `http`.
pub fn providers(http: &Http) -> Vec<Arc<dyn PriceProvider>> {
    vec![Arc::new(Geizhals::new(http))]
}

impl Geizhals {
    /// A provider using `http`; sets the host policy of the Geizhals hosts (one request at a
    /// time, [`REQUEST_INTERVAL`] apart).
    pub fn new(http: &Http) -> Self {
        for host in site::HOSTS {
            http.set_host_policy(host, HostPolicy { min_interval: REQUEST_INTERVAL, max_concurrent: 1 });
        }
        Geizhals { http: http.clone() }
    }

    fn site(country: Country) -> Result<Site, ProviderError> {
        site::site_for(country).ok_or(ProviderError::Unsupported("Geizhals does not serve this country"))
    }

    /// Validated numeric id of a product reference.
    fn product_id(product: &ProductRef) -> Result<u64, ProviderError> {
        let id = product.id.trim();
        if product.provider != PROVIDER_ID || !site::is_product_id(id) {
            return Err(ProviderError::NotFound);
        }
        id.parse::<u64>().map_err(|_| ProviderError::NotFound)
    }

    /// A reference to `product` on `site`, keeping the page slug the reference already has.
    fn reference_on(site: Site, product: &ProductRef) -> ProductRef {
        let id = product.id.trim();
        site::product_ref(site, id, site::slug_path_of(&product.url, id).as_deref())
    }

    async fn send(&self, request: Request) -> Result<Response, ProviderError> {
        let response = self.http.send(request).await?;
        match response.status {
            200..=299 => Ok(response),
            404 | 410 => Err(ProviderError::NotFound),
            status => Err(ProviderError::Http(HttpError::Status { status, url: response.url })),
        }
    }

    /// The daily series of `product` in the merchant region of `site` (one request, cached).
    async fn series(&self, site: Site, product: &ProductRef) -> Result<history::Series, ProviderError> {
        let id = Self::product_id(product)?;
        // NOTE(terms): `/api/` is not listed in the `.de`/`.at` robots.txt; the chart overlay
        // `?phist=` that shows the same data to people is disallowed there and is not used.
        let request = Request::post_json(history::history_url(site), &history::history_request(site, id))
            .header("accept", "application/json")
            .cache_for(HISTORY_TTL);
        let response = self.send(request).await?;
        history::parse_history(&response.text_as("utf-8"))
    }
}

fn today() -> Date {
    jiff::ZonedDateTime::now().date()
}

#[async_trait]
impl PriceProvider for Geizhals {
    fn info(&self) -> &ProviderInfo {
        &INFO
    }

    /// Asks the autocomplete endpoint `/acs` of the country's site (one request, cached 30
    /// days). Candidates carry id, plain-text title, thumbnail and - when the title ends with
    /// it - the part number. The endpoint has no category filter, so `kind` is not used.
    async fn search(
        &self,
        country: Country,
        query: &SearchQuery,
        _kind: ComponentKind,
    ) -> Result<Vec<ProductCandidate>, ProviderError> {
        let site = Self::site(country)?;
        let text = query.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            return Ok(Vec::new());
        }
        // NOTE(terms): `/acs` is not closed by the `.de`/`.at` robots.txt (the free-text search
        // `/?fs=` is, and is not used); `geizhals.eu` disallows everything (see `site::EU`).
        let request =
            Request::get(search::acs_url(site, &text)).header("accept", "application/json").cache_for(SEARCH_TTL);
        let response = self.send(request).await?;
        search::parse_acs(&response.text_as("utf-8"), site, MAX_CANDIDATES)
    }

    /// Reads the product page of the country's site (one request, cached 6 hours) and
    /// summarises its offer list. A product without offers is `NoOffers`.
    async fn current(&self, country: Country, product: &ProductRef) -> Result<PriceQuote, ProviderError> {
        let site = Self::site(country)?;
        Self::product_id(product)?;
        let reference = Self::reference_on(site, product);
        // NOTE(terms): product pages are allowed by the `.de`/`.at` robots.txt, but Geizhals' ban
        // page asks not to read the comparison automatically, and Cloudflare answered some page
        // requests with a 403 challenge in the live check (passed on as `Blocked`).
        let response = self.send(Request::get(reference.url.clone()).cache_for(PAGE_TTL)).await?;
        // After a redirect (bare-id address, merged product) the final address names the
        // product actually served; its data block is the one to read.
        let served_id = site::parse(&response.url).map(|p| p.id).unwrap_or_else(|| reference.id.clone());
        let page = page::parse_product_page(&response.text(), &served_id)?;
        let Some(stats) = summarize_offers(&page.offers, KEEP_OFFERS) else {
            log::debug!("geizhals: product {} has no current offers on {}", reference.id, site.host);
            return Err(ProviderError::NoOffers);
        };
        let product = site::product_ref(site, &page.id, page.slug_path.as_deref());
        Ok(PriceQuote {
            product,
            title: page.title,
            image_url: page.image_url,
            date: today(),
            lowest: stats.lowest,
            average: Some(stats.average),
            offer_count: Some(page.offer_count.unwrap_or(stats.count)),
            offers: stats.cheapest,
            basis: QuoteBasis::LiveOffers,
            conversion: None,
            platforms: Vec::new(),
        })
    }

    /// The daily lowest price of the country's merchant region since the first listing
    /// (one request, cached 12 hours), without days lacking offers and reduced to the days on
    /// which the price changed plus the first and last priced day.
    async fn history(&self, country: Country, product: &ProductRef) -> Result<PriceHistory, ProviderError> {
        let site = Self::site(country)?;
        let series = self.series(site, product).await?;
        Ok(PriceHistory {
            product: Self::reference_on(site, product),
            currency: Currency::EUR,
            points: series.compact(Currency::EUR),
            first_listed: series.first_listed,
        })
    }

    /// The cheapest price of the country's merchant region on exactly `date`, from the daily
    /// series (same request as [`PriceProvider::history`]). Before the first listing it is
    /// `NotYetListed`; a day without a price takes a priced day within a week (its real date is
    /// reported), else `NoData`. There is no web-archive fallback here: the platform history is
    /// complete and daily.
    async fn price_on(&self, country: Country, product: &ProductRef, date: Date) -> Result<DatedPrice, ProviderError> {
        let site = Self::site(country)?;
        let series = self.series(site, product).await?;
        Ok(match series.price_on(date) {
            DayPrice::Price { date, cents } => DatedPrice::Price(PriceQuote {
                product: Self::reference_on(site, product),
                title: None,
                image_url: None,
                date,
                lowest: Money::new(cents, Currency::EUR),
                average: None,
                offer_count: None,
                offers: Vec::new(),
                basis: QuoteBasis::PriceHistory,
                conversion: None,
                platforms: Vec::new(),
            }),
            DayPrice::NotYetListed { first_listed, first_cents } => DatedPrice::NotYetListed {
                first_listed,
                first_price: first_cents.map(|c| Money::new(c, Currency::EUR)),
            },
            DayPrice::NoData(reason) => DatedPrice::NoData { reason },
        })
    }

    /// Recognises product addresses on `geizhals.de` (-> DE), `geizhals.at` (-> AT) and
    /// `geizhals.eu` (-> the EU-wide listing, reported as BE), with or without slug, `www.`,
    /// query or fragment, and the old `/?a=<id>` form.
    fn parse_url(&self, url: &str) -> Option<(Country, ProductRef)> {
        let parsed = site::parse(url)?;
        Some((site::country_of(parsed.site), site::product_ref(parsed.site, &parsed.id, Some(&parsed.path))))
    }
}
