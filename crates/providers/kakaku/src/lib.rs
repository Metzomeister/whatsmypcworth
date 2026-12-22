//! Price platform kakaku.com (`kakaku`, Japan, JPY).
//!
//! * search: `GET https://search.kakaku.com/<text>/` (first result page only; advertisement
//!   rows and complete PCs are dropped);
//! * current prices: the item page `https://kakaku.com/item/K##########/` - JSON-LD for name,
//!   picture and lowest price, the shop rows (deduplicated by shop id) for the offers;
//! * past prices: the price-history page `.../pricehistory/`, whose inline chart has the
//!   cheapest and the average shop price of every day of the last two years
//!   ([`HistoryDepth::Days`]`(730)`); older days come from Wayback Machine copies of the same
//!   page, whose chart covers the two years before the copy was made.
//!
//! All pages are Shift_JIS. The research (`research/east-asia/NOTES.md`) found no challenge
//! and no rate limit for the honest user agent at about one request every 1.6 s.

pub mod chart;
pub mod parse;

use async_trait::async_trait;
use chart::{Chart, DayAnswer};
use jiff::ToSpan;
use parse::{CHARSET, ItemPage, JPY, MAX_CANDIDATES, PROVIDER_ID, SearchPage};
use std::sync::Arc;
use std::time::Duration;
use wmpcw_archive::{ArchiveError, Capture, Wayback};
use wmpcw_core::stats::summarize_offers;
use wmpcw_core::{HostPolicy, Http, HttpError, Market, PriceProvider, ProviderError, ProviderInfo, Request};
use wmpcw_model::{
    ComponentKind, Country, Date, DatedPrice, HistoryDepth, Money, PriceHistory, PriceQuote, ProductCandidate,
    ProductRef, QuoteBasis, SearchQuery,
};

/// Japan, the only market.
pub const JP: Country = Country::JP;
/// Host of item and price-history pages.
pub const HOST: &str = "kakaku.com";
/// Host of the search.
pub const SEARCH_HOST: &str = "search.kakaku.com";
/// Days the live price chart reaches back.
pub const HISTORY_WINDOW_DAYS: i32 = 730;
/// Most offers kept in a quote.
pub const MAX_OFFERS: usize = 5;
/// Most archived copies downloaded for one `price_on` call (the archive is slow; usually the
/// first copy answers).
pub const MAX_ARCHIVE_FETCHES: usize = 2;

const SEARCH_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
const OFFERS_TTL: Duration = Duration::from_secs(6 * 3600);
const HISTORY_TTL: Duration = Duration::from_secs(12 * 3600);
/// Japan has no daylight saving time: JST is always UTC+9.
const JST_OFFSET_SECS: i64 = 9 * 3600;

static MARKETS: [Market; 1] = [Market::new(*b"JP", *b"JPY")];

static INFO: ProviderInfo = ProviderInfo {
    id: PROVIDER_ID,
    name: "価格.com (Kakaku.com)",
    homepage: "https://kakaku.com",
    markets: &MARKETS,
    history: HistoryDepth::Days(730),
    searchable: true,
};

/// All providers of this crate, ready to use.
pub fn providers(http: &Http, wayback: &Wayback) -> Vec<Arc<dyn PriceProvider>> {
    vec![Arc::new(Kakaku::new(http.clone(), wayback.clone()))]
}

/// The kakaku.com price platform.
#[derive(Clone)]
pub struct Kakaku {
    http: Http,
    wayback: Wayback,
}

impl Kakaku {
    /// Creates the provider and sets the politeness of both kakaku hosts: one request at a
    /// time, 2 s apart (the research paced about 45 requests at 1.6 s without any refusal).
    pub fn new(http: Http, wayback: Wayback) -> Self {
        let policy = HostPolicy { min_interval: Duration::from_secs(2), max_concurrent: 1 };
        http.set_host_policy(HOST, policy);
        http.set_host_policy(SEARCH_HOST, policy);
        Kakaku { http, wayback }
    }

    /// Downloads a kakaku.com page of `id` and returns its decoded text. 404/410 (and a
    /// redirect away from the product) are `NotFound`.
    async fn page(&self, id: &str, url: String, ttl: Duration) -> Result<String, ProviderError> {
        // NOTE(terms): robots.txt allows /item/K.../ and /item/K.../pricehistory/ for every user
        // agent; the terms of use were not examined in depth (research/east-asia/NOTES.md, kakaku
        // robots.txt). Affiliate redirects (/jump/, forward.aspx) are never requested.
        let response = self.http.send(Request::get(url).cache_for(ttl)).await?;
        if matches!(response.status, 404 | 410) {
            return Err(ProviderError::NotFound);
        }
        let response = response.ok()?;
        if parse::parse_item_url(&response.url).map(|(final_id, _)| final_id).as_deref() != Some(id) {
            log::info!("kakaku: {id} redirected to {}", response.url);
            return Err(ProviderError::NotFound);
        }
        Ok(response.text_as(CHARSET))
    }

    async fn item_page(&self, id: &str) -> Result<ItemPage, ProviderError> {
        let html = self.page(id, parse::item_url(id), OFFERS_TTL).await?;
        parse::parse_item(id, &html).map_err(ProviderError::Parse)
    }

    async fn live_chart(&self, id: &str) -> Result<Chart, ProviderError> {
        let html = self.page(id, parse::price_history_url(id), HISTORY_TTL).await?;
        chart::parse_chart(&html).map_err(ProviderError::Parse)
    }

    /// The price on `day` from Wayback Machine copies of the price-history page.
    ///
    /// A copy made on day S has a chart of S-2y..S, so copies from `day` up to two years
    /// later are asked first (earliest first), then copies from the [`MAX_HISTORY_GAP_DAYS`]
    /// days before `day` (latest first), whose last price may be recent enough. One index
    /// query, at most [`MAX_ARCHIVE_FETCHES`] downloads. Archive trouble is reported as
    /// `NoData` with the reason: it says nothing about kakaku.com itself.
    ///
    /// [`MAX_HISTORY_GAP_DAYS`]: wmpcw_core::provider::MAX_HISTORY_GAP_DAYS
    async fn archived_price(&self, product: &ProductRef, id: &str, day: Date, today: Date) -> DatedPrice {
        let url = parse::price_history_url(id);
        let gap = i64::from(wmpcw_core::provider::MAX_HISTORY_GAP_DAYS);
        let from = day.checked_sub(gap.days()).unwrap_or(day);
        let to = day.checked_add(i64::from(HISTORY_WINDOW_DAYS).days()).unwrap_or(day).min(today);
        let captures = match self.wayback.captures(&url, from, to).await {
            Ok(c) => c,
            Err(e) => return DatedPrice::NoData { reason: archive_trouble(&e) },
        };
        if captures.is_empty() {
            return DatedPrice::NoData {
                reason: format!(
                    "kakaku.com's live chart does not reach {day} and the web archive has no copy of the chart covering it"
                ),
            };
        }
        let mut reason = format!("no archived copy of the price chart covers {day}");
        for capture in archive_order(&captures, day).into_iter().take(MAX_ARCHIVE_FETCHES) {
            let page = match self.wayback.fetch(capture).await {
                Ok(p) => p,
                Err(e) => {
                    log::info!("kakaku: archived copy {} unusable: {e}", capture.timestamp);
                    reason = archive_trouble(&e);
                    if matches!(e, ArchiveError::Http(HttpError::Blocked { .. })) {
                        break;
                    }
                    continue;
                }
            };
            if !page.response.is_success() {
                reason = format!("the archived copy of {} answered HTTP {}", capture.date, page.response.status);
                continue;
            }
            let html = page.response.text_as(CHARSET);
            let chart = match chart::parse_chart(&html) {
                Ok(c) => c,
                Err(e) => {
                    log::info!("kakaku: archived copy {} has no usable chart: {e}", capture.timestamp);
                    reason = format!("the archived copy of {} has no price chart", capture.date);
                    continue;
                }
            };
            let basis = QuoteBasis::ArchiveSnapshot { captured: capture.date, url: capture.view_url() };
            match dated_price(product, chart.answer(day), basis) {
                DatedPrice::NoData { reason: why } => reason = format!("archived copy of {}: {why}", capture.date),
                answer => return answer,
            }
        }
        DatedPrice::NoData { reason }
    }
}

/// Order in which archived copies are tried for `day`: copies on or after the day
/// (earliest first), then copies before it (latest first).
fn archive_order(captures: &[Capture], day: Date) -> Vec<&Capture> {
    let mut after: Vec<&Capture> = captures.iter().filter(|c| c.date >= day).collect();
    after.sort_by(|a, b| a.timestamp.cmp(&b.timestamp));
    let mut before: Vec<&Capture> = captures.iter().filter(|c| c.date < day).collect();
    before.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    after.extend(before);
    after
}

fn archive_trouble(e: &ArchiveError) -> String {
    match e {
        ArchiveError::Unavailable(why) => format!("the web archive is not reachable right now ({why})"),
        other => format!("the web archive could not be read ({other})"),
    }
}

fn check_country(country: Country) -> Result<(), ProviderError> {
    if country == JP { Ok(()) } else { Err(ProviderError::Unsupported("countries other than Japan")) }
}

/// Today in Japan (the day the platform's charts end on).
pub fn today_jst() -> Date {
    jst_date(jiff::Timestamp::now().as_second())
}

/// The date in Japan at `unix_seconds`.
pub fn jst_date(unix_seconds: i64) -> Date {
    let days = unix_seconds.saturating_add(JST_OFFSET_SECS).div_euclid(86_400);
    Date::constant(1970, 1, 1).checked_add(days.days()).unwrap_or(Date::constant(1970, 1, 1))
}

/// The catalog id of `product`, taken from its address (the id field is a fallback).
fn product_id(product: &ProductRef) -> Result<String, ProviderError> {
    if let Some((id, _)) = parse::parse_item_url(&product.url) {
        if id != product.id {
            log::warn!("kakaku: product id {} differs from its address id {id}; using the address", product.id);
        }
        return Ok(id);
    }
    if parse::is_item_id(&product.id) {
        return Ok(product.id.clone());
    }
    Err(ProviderError::Parse(format!("not a kakaku.com product: {} ({})", product.id, product.url)))
}

/// The current quote from a parsed item page.
///
/// Offers: every shop once, Amazon and Rakuten left out when other shops remain (see
/// [`ItemPage::counted_offers`]), then [`summarize_offers`]. Without shop rows, the JSON-LD
/// lowest price is used alone. A product without any price ("価格情報無し", no shop lists it)
/// is `NoOffers`.
pub fn quote_from_page(page: &ItemPage, product: ProductRef, today: Date) -> Result<PriceQuote, ProviderError> {
    let offers = page.counted_offers();
    let shops = u32::try_from(page.offers.len()).ok().filter(|n| *n > 0);
    let (lowest, average, offer_count, offers) = match summarize_offers(&offers, MAX_OFFERS) {
        Some(stats) => (stats.lowest, Some(stats.average), shops.or(Some(stats.count)), stats.cheapest),
        None => match page.low_price_cents {
            Some(low) => (Money::new(low, JPY), None, shops, Vec::new()),
            None => {
                log::info!("kakaku: {} has no price (no shop lists it)", page.id);
                return Err(ProviderError::NoOffers);
            }
        },
    };
    Ok(PriceQuote {
        product,
        title: page.title.clone(),
        image_url: page.image_url.clone(),
        date: today,
        lowest,
        average,
        offer_count,
        offers,
        basis: QuoteBasis::LiveOffers,
        conversion: None,
        platforms: Vec::new(),
    })
}

/// Turns a chart answer into the provider's answer, with `basis` for a price.
pub fn dated_price(product: &ProductRef, answer: DayAnswer, basis: QuoteBasis) -> DatedPrice {
    match answer {
        DayAnswer::Price { date, lowest_cents, average_cents } => DatedPrice::Price(PriceQuote {
            product: product.clone(),
            title: None,
            image_url: None,
            date,
            lowest: Money::new(lowest_cents, JPY),
            average: Some(Money::new(average_cents, JPY)),
            offer_count: None,
            offers: Vec::new(),
            basis,
            conversion: None,
            platforms: Vec::new(),
        }),
        DayAnswer::NotYetListed { first_listed, first_price_cents } => {
            DatedPrice::NotYetListed { first_listed, first_price: first_price_cents.map(|c| Money::new(c, JPY)) }
        }
        DayAnswer::NoData(reason) => DatedPrice::NoData { reason },
    }
}

/// The live chart as a history series (cheapest price per day; days without a price left out).
pub fn history_from_chart(chart: &Chart, product: ProductRef) -> PriceHistory {
    PriceHistory {
        product,
        currency: JPY,
        points: chart.points(),
        first_listed: chart.listing_start().map(|(date, _)| date),
    }
}

#[async_trait]
impl PriceProvider for Kakaku {
    fn info(&self) -> &ProviderInfo {
        &INFO
    }

    async fn search(
        &self,
        country: Country,
        query: &SearchQuery,
        kind: ComponentKind,
    ) -> Result<Vec<ProductCandidate>, ProviderError> {
        check_country(country)?;
        // A text without any letter or digit ("", "-", "..") finds nothing; "." and ".." would
        // even turn into the search home page once the address is normalised.
        if !query.text.chars().any(char::is_alphanumeric) {
            return Ok(Vec::new());
        }
        // NOTE(terms): search.kakaku.com/<text>/ is not disallowed by robots.txt (only /ksearch/,
        // /jump/ and /pt/ are); terms not examined in depth (research/east-asia/NOTES.md).
        let response = self.http.send(Request::get(parse::search_url(&query.text)).cache_for(SEARCH_TTL)).await?;
        // "Nothing found" comes as a 404 with a normal page; other errors have no result list.
        if !response.is_success() && response.status != 404 {
            return Err(ProviderError::Http(HttpError::Status { status: response.status, url: response.url }));
        }
        let html = response.text_as(CHARSET);
        match parse::parse_search(response.status, &html) {
            Ok(SearchPage::NoResults) => Ok(Vec::new()),
            Ok(SearchPage::Hits(hits)) => Ok(hits
                .into_iter()
                .filter(|h| parse::fits_kind(h, kind))
                .take(MAX_CANDIDATES)
                .map(parse::SearchHit::into_candidate)
                .collect()),
            Err(e) if response.status == 404 => Err(ProviderError::Parse(format!("HTTP 404: {e}"))),
            Err(e) => Err(ProviderError::Parse(e)),
        }
    }

    async fn current(&self, country: Country, product: &ProductRef) -> Result<PriceQuote, ProviderError> {
        check_country(country)?;
        let id = product_id(product)?;
        let page = self.item_page(&id).await?;
        quote_from_page(&page, parse::product_ref(&id), today_jst())
    }

    async fn history(&self, country: Country, product: &ProductRef) -> Result<PriceHistory, ProviderError> {
        check_country(country)?;
        let id = product_id(product)?;
        let chart = self.live_chart(&id).await?;
        Ok(history_from_chart(&chart, parse::product_ref(&id)))
    }

    /// The live chart when it covers `date` (cheapest and average price of that day);
    /// otherwise the "first price" box of the live page (a product first listed after `date`
    /// is `NotYetListed`); otherwise (also when kakaku no longer has the product) a web-archive
    /// copy of the chart that covers `date`; otherwise `NoData`.
    async fn price_on(&self, country: Country, product: &ProductRef, date: Date) -> Result<DatedPrice, ProviderError> {
        check_country(country)?;
        let id = product_id(product)?;
        let product = parse::product_ref(&id);
        let today = today_jst();
        match self.live_chart(&id).await {
            Ok(chart) => {
                let answer = chart.answer(date);
                let covered = chart.window_start().is_some_and(|start| date >= start);
                if covered || !matches!(answer, DayAnswer::NoData(_)) {
                    return Ok(dated_price(&product, answer, QuoteBasis::PriceHistory));
                }
            }
            // A product kakaku no longer lists may still be in the archive, for any past day.
            Err(ProviderError::NotFound) => log::info!("kakaku: {id} has no live price chart; asking the archive"),
            Err(e) => return Err(e),
        }
        Ok(self.archived_price(&product, &id, date, today).await)
    }

    fn parse_url(&self, url: &str) -> Option<(Country, ProductRef)> {
        parse::parse_item_url(url).map(|(id, _)| (JP, parse::product_ref(&id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capture(ts: &str, date: Date) -> Capture {
        Capture {
            timestamp: ts.into(),
            date,
            original: "https://kakaku.com/item/K0001028335/pricehistory/".into(),
            status: 200,
            mime: "text/html".into(),
        }
    }

    #[test]
    fn japan_date() {
        assert_eq!(jst_date(0), Date::constant(1970, 1, 1));
        // 15:00 UTC is midnight in Tokyo.
        assert_eq!(jst_date(15 * 3600 - 1), Date::constant(1970, 1, 1));
        assert_eq!(jst_date(15 * 3600), Date::constant(1970, 1, 2));
        // 2026-12-19 20:00 UTC = 2026-12-20 05:00 JST.
        assert_eq!(jst_date(1_797_710_400), Date::constant(2026, 12, 20));
    }

    #[test]
    fn archive_copies_after_the_day_come_first() {
        let day = Date::constant(2021, 6, 18);
        let caps = [
            capture("20230519175455", Date::constant(2023, 5, 19)),
            capture("20210610000000", Date::constant(2021, 6, 10)),
            capture("20220525172734", Date::constant(2022, 5, 25)),
            capture("20210601000000", Date::constant(2021, 6, 1)),
            capture("20210618120000", Date::constant(2021, 6, 18)),
        ];
        let order: Vec<&str> = archive_order(&caps, day).iter().map(|c| c.timestamp.as_str()).collect();
        assert_eq!(order, ["20210618120000", "20220525172734", "20230519175455", "20210610000000", "20210601000000"]);
    }

    #[test]
    fn product_ids_come_from_the_address() {
        let good = ProductRef {
            provider: "kakaku".into(),
            id: "x".into(),
            url: "https://kakaku.com/item/K0001028335/".into(),
        };
        assert_eq!(product_id(&good).unwrap(), "K0001028335");
        let id_only = ProductRef { provider: "kakaku".into(), id: "K0001028335".into(), url: String::new() };
        assert_eq!(product_id(&id_only).unwrap(), "K0001028335");
        let bad = ProductRef { provider: "kakaku".into(), id: "123".into(), url: "https://example.com/".into() };
        assert!(matches!(product_id(&bad), Err(ProviderError::Parse(_))));
    }

    #[test]
    fn info_and_urls() {
        let info = &INFO;
        assert_eq!(info.id, "kakaku");
        assert_eq!(info.history, HistoryDepth::Days(730));
        assert_eq!(info.markets[0].currency, wmpcw_model::Currency::JPY);
        assert!(check_country(Country::DE).is_err());
    }
}
