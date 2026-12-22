//! Price platform `pcpartpicker`: PCPartPicker (pcpartpicker.com and its regional sub-domains
//! `de.`, `uk.`, `au.`, ... - 24 countries, each with its own shops, currency and price history).
//!
//! What the platform allows an honest automated client (research/pcpartpicker/NOTES.md and its
//! verification section):
//!
//! * **No search.** `/search/` answers with an empty result block to non-browser clients, the
//!   JSON search and the category lists are bot-fingerprinted POSTs and the sitemap is blocked.
//!   None of them is touched: [`PriceProvider::search`] is `Unsupported` and `searchable` is
//!   `false`. Products come only from [`PriceProvider::parse_url`] (the user pins a product page).
//! * **The product page** `https://{sub.}pcpartpicker.com/product/{ID}/?history_days=730` is fully
//!   server-rendered: title (with part number), pictures, the offers table and the inline price
//!   chart of the last 730 days (the longest the site offers). One request serves
//!   [`current`](PriceProvider::current), [`history`](PriceProvider::history) and
//!   [`price_on`](PriceProvider::price_on) for days in the last two years (same address, so the
//!   cache answers the second call).
//! * **Older days** come from web-archive copies of the product page (requests go to
//!   web.archive.org only): one index query for the product's addresses captured in
//!   `[D, D + 120 days]`, then the first valid copy whose chart (120-day window) covers D. The
//!   archive holds many US copies and few regional ones.
//!
//! Chart-based prices (own history and archive) are the step value of every merchant at 12:00
//! UTC of the day: `lowest` is the cheapest, `average` the **median** over merchants (marketplace
//! sellers at 1.3-2x the price distort a mean). Amazon is never part of the chart, so past
//! "lowest" prices can be a few percent above what Amazon asked.
//!
//! Politeness: Cloudflare answers more than about 13 requests in 75 s with 429 and challenges even
//! the honest client now and then. Every PCPartPicker host gets one request at a time, 8 s apart;
//! a challenge (403/429/"Just a moment...") is reported as `Blocked` by `Http`, which then leaves
//! the host alone for its cool-down.
//
// NOTE(terms): PCPartPicker's terms (/tos/) forbid "data mining, robots, or similar data gathering
// and extraction tools" and collecting prices; robots.txt allows `*`. This provider fetches only
// product pages the user pinned, one at a time, cached for hours - see the research notes,
// "Recommendations" 5 (best effort, user-initiated, low volume).

mod chart;
mod market;
mod page;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
use chart::{Chart, DayPrices};
use market::{MARKETS, SITES, Site};
use page::{PageKind, ProductPage};
use std::sync::Arc;
use std::time::Duration;
use wmpcw_archive::{ArchiveError, Capture, Wayback};
use wmpcw_core::provider::MAX_HISTORY_LOOKAHEAD_DAYS;
use wmpcw_core::stats::{median, summarize_offers};
use wmpcw_core::{HostPolicy, Http, HttpError, PriceProvider, ProviderError, ProviderInfo, Request};
use wmpcw_model::{
    ComponentKind, Country, Date, DatedPrice, HistoryDepth, HistoryPoint, Money, Offer, PriceHistory, PriceQuote,
    ProductCandidate, ProductRef, QuoteBasis, SearchQuery,
};

/// Provider id, stable (saved in `ProductRef::provider`).
pub const ID: &str = "pcpartpicker";

/// How many offers a current quote keeps.
const MAX_OFFERS: usize = 5;
/// Cache lifetimes (ARCHITECTURE 3.1): product page with offers 6 hours, own history 12 hours.
const PRODUCT_TTL: Duration = Duration::from_secs(6 * 3600);
const HISTORY_TTL: Duration = Duration::from_secs(12 * 3600);
/// How far back the live chart reaches (`history_days=730`).
const LIVE_HISTORY_DAYS: i64 = 730;
/// The default chart window of a product page; an archived copy taken up to this many days
/// after the day asked for still shows that day.
const ARCHIVE_WINDOW_DAYS: i64 = 120;
/// Rows asked from the archive index for one product and window (the index counts every
/// address with the prefix, review pages included).
const CDX_ROWS: usize = 500;
/// Archived copies read at most for one day (each is a 5-9 s download).
const MAX_SNAPSHOTS: usize = 3;
/// Archived copies of the week before the day that are opened when no later copy helps.
const MAX_EARLIER_SNAPSHOTS: usize = 2;
/// A cached PCPartPicker block page older than this is asked for again once.
const STALE_BLOCK_PAGE: Duration = Duration::from_secs(15 * 60);
// NOTE(terms): Cloudflare in front of PCPartPicker rate-limits at about 13 requests / 75 s per IP
// (shared by all sub-domains); 23 requests 8 s apart passed. Hence one request at a time, 8 s apart.
const HOST_POLICY: HostPolicy = HostPolicy { min_interval: Duration::from_secs(8), max_concurrent: 1 };

static INFO: ProviderInfo = ProviderInfo {
    id: ID,
    name: "PCPartPicker",
    homepage: "https://pcpartpicker.com",
    markets: &MARKETS,
    history: HistoryDepth::Days(730),
    searchable: false,
};

/// All providers of this crate, ready to use.
pub fn providers(http: &Http, wayback: &Wayback) -> Vec<Arc<dyn PriceProvider>> {
    vec![Arc::new(PcPartPicker::new(http.clone(), wayback.clone()))]
}

/// PCPartPicker, all its country sites.
#[derive(Clone)]
pub struct PcPartPicker {
    http: Http,
    wayback: Wayback,
}

impl PcPartPicker {
    /// Creates the provider and sets the host policy of every PCPartPicker site on `http`
    /// (one request at a time, 8 s apart).
    pub fn new(http: Http, wayback: Wayback) -> Self {
        for site in &SITES {
            http.set_host_policy(site.host, HOST_POLICY);
        }
        PcPartPicker { http, wayback }
    }

    /// Loads and parses the product page (with the 730-day chart) of `id` on `site`, at most
    /// `ttl` old.
    ///
    /// `current` (6 h) and `history` / `price_on` (12 h) read the same address and so the same
    /// cache entry, whose expiry is set by whoever stored it: a copy stored by `history` is
    /// still "valid" for 12 h, so the age is checked here and a copy older than `ttl` is
    /// fetched again (offers are never older than 6 h).
    async fn product_page(&self, site: &Site, id: &str, ttl: Duration) -> Result<ProductPage, ProviderError> {
        let url = market::product_history_url(site, id);
        let mut response = self.http.send(Request::get(url.clone()).cache_for(ttl)).await?;
        let mut page = page::parse_page(&response.text(), site.host);
        if needs_refresh(response.from_cache, response.fetched_at.elapsed().ok(), page.kind, ttl) {
            response = self.http.send(Request::get(url).cache_for(ttl).refresh(true)).await?;
            page = page::parse_page(&response.text(), site.host);
        }
        match page.kind {
            PageKind::Product => {}
            PageKind::NotFound => return Err(ProviderError::NotFound),
            PageKind::RegionNotAvailable => {
                return Err(ProviderError::Unsupported("PCPartPicker no longer serves this region"));
            }
            PageKind::Unavailable => return Err(ProviderError::Blocked { host: site.host.to_string() }),
            PageKind::Other if response.status == 404 => return Err(ProviderError::NotFound),
            PageKind::Other => {
                response.ok()?;
                return Err(ProviderError::parse("no PCPartPicker product page (title missing)"));
            }
        }
        if !response.is_success() {
            return Err(ProviderError::Http(HttpError::Status { status: response.status, url: response.url }));
        }
        let final_host = response.url.split('/').nth(2).unwrap_or("").to_ascii_lowercase();
        if final_host != site.host {
            return Err(ProviderError::Parse(format!("redirected to {final_host} instead of {}", site.host)));
        }
        if let Some(region) = &page.region
            && region != site.code
        {
            return Err(ProviderError::Parse(format!("page rendered for region {region}, not {}", site.code)));
        }
        Ok(page)
    }

    /// The price on `date` from web-archive copies of the product page: the first valid copy
    /// captured in `[date, date + 120 days]` whose chart reaches `date`.
    async fn price_from_archive(
        &self,
        site: &Site,
        id: &str,
        date: Date,
        today: Date,
    ) -> Result<DatedPrice, ProviderError> {
        let to = add_days(date, ARCHIVE_WINDOW_DAYS).map_or(today, |d| d.min(today));
        let prefix = format!("{}/product/{id}/", site.host);
        let from = add_days(date, -i64::from(MAX_HISTORY_LOOKAHEAD_DAYS)).unwrap_or(date);
        let captures = self.wayback.captures_by_prefix(&prefix, from, to, CDX_ROWS).await.map_err(provider_error)?;
        let usable = usable_captures(&captures, site, id);
        if usable.is_empty() {
            return Ok(no_data(format!(
                "no archived copy of the PCPartPicker page between {from} and {to} to read the price of {date} from"
            )));
        }
        let mut skipped = Vec::new();
        // Copies made on or after the day show it in their chart (oldest first). Copies of the week
        // before only know earlier days; they are the last resort, the latest first.
        let (after, before): (Vec<&Capture>, Vec<&Capture>) = usable.into_iter().partition(|c| c.date >= date);
        let mut later_copies_useless = false;
        for capture in after.into_iter().take(MAX_SNAPSHOTS).chain(before.into_iter().rev().take(MAX_EARLIER_SNAPSHOTS))
        {
            if later_copies_useless && capture.date >= date {
                continue;
            }
            let archived = match self.wayback.fetch(capture).await {
                Ok(archived) => archived,
                // A stub, a block page or a copy that cannot be replayed: try the next copy.
                Err(ArchiveError::Parse(message)) => {
                    skipped.push(format!("{}: {message}", capture.timestamp));
                    continue;
                }
                Err(ArchiveError::Http(HttpError::Status { status, .. })) => {
                    skipped.push(format!("{}: the archive answered HTTP {status}", capture.timestamp));
                    continue;
                }
                Err(other) => return Err(provider_error(other)),
            };
            let page = page::parse_page(&archived.response.text(), site.host);
            let chart = match (&page.kind, &page.chart, &page.region) {
                (PageKind::Product, _, Some(region)) if region != site.code => None,
                (PageKind::Product, Some(chart), _) => Some(chart),
                _ => None,
            };
            let Some(chart) = chart else {
                skipped.push(format!("{}: not a product page with a price chart", capture.timestamp));
                continue;
            };
            let basis = QuoteBasis::ArchiveSnapshot { captured: capture.date, url: capture.view_url() };
            if capture.date < date {
                if let Some(answer) = last_price_before(site, id, &page, chart, capture.date, from, &basis) {
                    return Ok(answer);
                }
                continue;
            }
            match dated_price(site, id, &page, chart, date, basis) {
                Ok(answer) => return Ok(answer),
                // Later copies show even less of the past.
                Err(ChartGap::NotCovered) => later_copies_useless = true,
                Err(ChartGap::Empty) => continue,
            }
        }
        let detail = if skipped.is_empty() { String::new() } else { format!(" (skipped {})", skipped.join("; ")) };
        Ok(no_data(format!("no archived copy of the PCPartPicker page shows the price of {date}{detail}")))
    }
}

#[async_trait]
impl PriceProvider for PcPartPicker {
    fn info(&self) -> &ProviderInfo {
        &INFO
    }

    /// PCPartPicker has no search an automated client may use (see the crate docs).
    async fn search(
        &self,
        _country: Country,
        _query: &SearchQuery,
        _kind: ComponentKind,
    ) -> Result<Vec<ProductCandidate>, ProviderError> {
        Err(ProviderError::Unsupported("search (PCPartPicker products are added by pasting their page address)"))
    }

    /// The offers table of the product page on the country's site, summarised by
    /// `summarize_offers` (item price = base - promotion, without shipping, like the chart).
    /// A product page without any offer in that country is `NoOffers` (the page exists).
    async fn current(&self, country: Country, product: &ProductRef) -> Result<PriceQuote, ProviderError> {
        let site = site_of(country)?;
        let id = id_of(product)?;
        let page = self.product_page(site, id, PRODUCT_TTL).await?;
        quote_from_offers(site, id, page, today())
    }

    /// The lowest price of every day in the last 730 days, from the chart on the product page.
    async fn history(&self, country: Country, product: &ProductRef) -> Result<PriceHistory, ProviderError> {
        let site = site_of(country)?;
        let id = id_of(product)?;
        let page = self.product_page(site, id, HISTORY_TTL).await?;
        let chart = page.chart.as_ref().ok_or_else(|| ProviderError::parse("price history chart missing"))?;
        Ok(history_from_chart(site, id, chart))
    }

    /// Days of the last 730 days: the product page's own chart. Older days, and products the
    /// site no longer sells (empty chart): web-archive copies of the product page.
    async fn price_on(&self, country: Country, product: &ProductRef, date: Date) -> Result<DatedPrice, ProviderError> {
        let site = site_of(country)?;
        let id = id_of(product)?;
        let today = today();
        if date > today {
            return Ok(no_data(format!("{date} is in the future")));
        }
        let live_from = add_days(today, -LIVE_HISTORY_DAYS).unwrap_or(today);
        if date >= live_from {
            let page = self.product_page(site, id, HISTORY_TTL).await?;
            let chart = page.chart.as_ref().ok_or_else(|| ProviderError::parse("price history chart missing"))?;
            match dated_price(site, id, &page, chart, date, QuoteBasis::PriceHistory) {
                Ok(answer) => return Ok(answer),
                Err(ChartGap::NotCovered | ChartGap::Empty) => {}
            }
        }
        self.price_from_archive(site, id, date, today).await
    }

    fn parse_url(&self, url: &str) -> Option<(Country, ProductRef)> {
        let (site, id) = market::parse_product_url(url)?;
        Some((site.country, product_ref(site, id)))
    }
}

/// Must a cached product page be fetched again? Yes when it is older than the caller's
/// lifetime `ttl`, or when it is PCPartPicker's block page (served with 200, so it lands in the
/// cache) and older than [`STALE_BLOCK_PAGE`]. An unknown age (clock moved back) counts as fresh.
fn needs_refresh(from_cache: bool, age: Option<Duration>, kind: PageKind, ttl: Duration) -> bool {
    let Some(age) = age.filter(|_| from_cache) else { return false };
    age > ttl || (kind == PageKind::Unavailable && age > STALE_BLOCK_PAGE)
}

/// Why a chart cannot answer for a day (another source may know more).
#[derive(Debug, PartialEq, Eq)]
enum ChartGap {
    /// The chart does not reach the day.
    NotCovered,
    /// The chart has no series at all (nobody sells the product any more).
    Empty,
}

/// Reads `date` from a chart. When the exact day shows no price, a price from the same week is used
/// (up to [`MAX_HISTORY_LOOKAHEAD_DAYS`] days before, then after); the quote carries the real day.
fn dated_price(
    site: &Site,
    id: &str,
    page: &ProductPage,
    chart: &Chart,
    date: Date,
    basis: QuoteBasis,
) -> Result<DatedPrice, ChartGap> {
    let answer = dated_price_on_day(site, id, page, chart, date, basis.clone())?;
    if !matches!(answer, DatedPrice::NoData { .. } | DatedPrice::NotYetListed { .. }) {
        return Ok(answer);
    }
    let before = (1..=i64::from(MAX_HISTORY_LOOKAHEAD_DAYS)).map(|n| -n);
    let after = 1..=i64::from(MAX_HISTORY_LOOKAHEAD_DAYS);
    for offset in before.chain(after) {
        let Some(day) = add_days(date, offset) else { continue };
        if let Ok(found @ DatedPrice::Price(_)) = dated_price_on_day(site, id, page, chart, day, basis.clone()) {
            return Ok(found);
        }
    }
    Ok(answer)
}

/// The latest price a chart shows from `newest` back to `oldest`; the quote carries the real day.
fn last_price_before(
    site: &Site,
    id: &str,
    page: &ProductPage,
    chart: &Chart,
    newest: Date,
    oldest: Date,
    basis: &QuoteBasis,
) -> Option<DatedPrice> {
    (0..=i64::from(MAX_HISTORY_LOOKAHEAD_DAYS))
        .filter_map(|n| add_days(newest, -n))
        .take_while(|day| *day >= oldest)
        .find_map(|day| match dated_price_on_day(site, id, page, chart, day, basis.clone()) {
            Ok(found @ DatedPrice::Price(_)) => Some(found),
            _ => None,
        })
}

/// Reads exactly `date` from a chart.
fn dated_price_on_day(
    site: &Site,
    id: &str,
    page: &ProductPage,
    chart: &Chart,
    date: Date,
    basis: QuoteBasis,
) -> Result<DatedPrice, ChartGap> {
    if chart.is_empty() {
        return Err(ChartGap::Empty);
    }
    let currency = site.currency;
    let answer = match chart.on_day(date) {
        DayPrices::NotCovered => return Err(ChartGap::NotCovered),
        DayPrices::Prices(values) => {
            let amounts: Vec<Money> = values.iter().map(|(_, cents)| Money::new(*cents, currency)).collect();
            let Some(&lowest) = amounts.first() else { return Err(ChartGap::NotCovered) };
            DatedPrice::Price(PriceQuote {
                product: product_ref(site, id),
                title: page.title.clone(),
                image_url: page.image_url.clone(),
                date,
                lowest,
                average: median(&amounts),
                offer_count: u32::try_from(amounts.len()).ok(),
                offers: Vec::new(),
                basis,
                conversion: None,
                platforms: Vec::new(),
            })
        }
        DayPrices::NotYetListed { first_listed, first_price } => {
            DatedPrice::NotYetListed { first_listed, first_price: first_price.map(|cents| Money::new(cents, currency)) }
        }
        DayPrices::NoneListed => {
            let source = match &basis {
                QuoteBasis::ArchiveSnapshot { captured, .. } => format!("the archived copy of {captured}"),
                _ => "PCPartPicker's price history".to_string(),
            };
            no_data(format!("{source} shows no shop offering the product on {date}"))
        }
    };
    Ok(answer)
}

/// A live quote from the offers table.
fn quote_from_offers(site: &Site, id: &str, page: ProductPage, today: Date) -> Result<PriceQuote, ProviderError> {
    let offers: Vec<Offer> = page
        .offers
        .into_iter()
        .map(|o| Offer {
            merchant: o.merchant,
            price: Money::new(o.item_cents, site.currency),
            url: o.url,
            in_stock: o.in_stock,
        })
        .collect();
    let stats = summarize_offers(&offers, MAX_OFFERS).ok_or(ProviderError::NoOffers)?;
    Ok(PriceQuote {
        product: product_ref(site, id),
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

/// The daily lowest prices of a chart as a history series.
fn history_from_chart(site: &Site, id: &str, chart: &Chart) -> PriceHistory {
    PriceHistory {
        product: product_ref(site, id),
        currency: site.currency,
        points: chart
            .daily_lowest()
            .into_iter()
            .map(|(date, cents)| HistoryPoint { date, lowest: Money::new(cents, site.currency) })
            .collect(),
        first_listed: chart.first_listed(),
    }
}

/// The archive captures that are copies of the product page itself, one per day, oldest first.
fn usable_captures<'a>(captures: &'a [Capture], site: &Site, id: &str) -> Vec<&'a Capture> {
    let mut usable: Vec<&Capture> = captures
        .iter()
        .filter(|c| {
            c.status == 200 && c.mime.contains("html") && market::is_archived_product_page(&c.original, site, id)
        })
        .collect();
    usable.sort_by(|a, b| a.timestamp.cmp(&b.timestamp));
    usable.dedup_by_key(|c| c.date);
    usable
}

fn product_ref(site: &Site, id: &str) -> ProductRef {
    ProductRef { provider: ID.to_string(), id: id.to_string(), url: market::product_url(site, id) }
}

fn site_of(country: Country) -> Result<&'static Site, ProviderError> {
    market::site_for(country).ok_or(ProviderError::Unsupported("PCPartPicker has no site for this country"))
}

/// The product id of a reference made by this provider (`NotFound` for anything else).
fn id_of(product: &ProductRef) -> Result<&str, ProviderError> {
    if product.provider == ID && market::is_product_id(&product.id) {
        Ok(&product.id)
    } else {
        Err(ProviderError::NotFound)
    }
}

fn no_data(reason: String) -> DatedPrice {
    DatedPrice::NoData { reason }
}

fn add_days(date: Date, days: i64) -> Option<Date> {
    date.checked_add(jiff::Span::new().days(days)).ok()
}

fn today() -> Date {
    jiff::ZonedDateTime::now().date()
}

/// Archive errors as provider errors: a block stays `Blocked` (for web.archive.org), the
/// archive being offline is a network error (try again later).
fn provider_error(error: ArchiveError) -> ProviderError {
    match error {
        ArchiveError::Http(error) => ProviderError::from(error),
        ArchiveError::Unavailable(message) => {
            ProviderError::Http(HttpError::Network { url: "https://web.archive.org".to_string(), message })
        }
        ArchiveError::Parse(message) => ProviderError::Parse(format!("web archive: {message}")),
    }
}
