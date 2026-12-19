//! ZOL 中关村在线 (`detail.zol.com.cn`) - the product library and price comparison used for
//! China (CN, prices in CNY).
//!
//! What the platform offers and this crate uses (research/china/NOTES.md, its verification
//! section wins where they differ):
//!
//! * **search** - ZOL's search (`search.zol.com.cn`) is closed by robots.txt (`Disallow: *`) and
//!   is not used. Instead: a small built-in table of very common parts ([`catalog`], no request),
//!   else one listing page of the product library: category + maker (+ graphics chip / chipset
//!   filter), e.g. `/vga/msi/s8467/` ([`list`]). Listing pages hold 48 products sorted by
//!   popularity; products off the first page are not found.
//! * **current** - the price page `/<B>/<ID>/price.shtml` (web-shop offers with JD links, Beijing
//!   dealers, reference price) and the overview `/<category>/index<ID>.shtml` (name, picture,
//!   nationwide dealer range, quick web-shop prices). Both GBK, decoded as GB18030.
//! * **history** - none: live pages carry no usable price history.
//! * **price_on** - (1) the live price page's short series (at most 7 points of ZOL's reference
//!   price, JD's daily price on old pages) when it reaches the day; (2) Wayback Machine copies of
//!   the price page (whose embedded series reach up to a few months before the capture) and of
//!   the overview, nearest within [`SNAPSHOT_MAX_DAYS`]. When the archive index (CDX) is down,
//!   the archive's own nearest-capture redirect (`/web/<date>id_/<url>`, not followed) is used.
//!   JD's daily series and archived offers come first; ZOL's reference-price series and bare
//!   reference prices (often a stale list price) only when nothing else covers the day.
//!   A copy made on or after the day that shows `概念产品` / `即将上市` is evidence the product
//!   was not on sale yet.
//!
//! NOTE(terms): ZOL's terms of service were not reviewed in depth by the research; nothing on
//! the pages addresses automated access. This crate reads only robots-allowed pages, at most
//! two per product and step, caches them (listings 30 days, product pages 6 hours) and spaces
//! requests [`REQUEST_INTERVAL`] apart.

pub mod catalog;
pub mod image;
pub mod list;
pub mod page;
pub mod urls;
pub mod value;

use async_trait::async_trait;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::Duration;
use wmpcw_archive::{ArchiveError, Capture, Wayback};
use wmpcw_core::{HostPolicy, Http, HttpError, Market, PriceProvider, ProviderError, ProviderInfo, Request};
use wmpcw_model::{
    ComponentKind, Country, Currency, Date, DatedPrice, HistoryDepth, Money, PriceHistory, PriceQuote,
    ProductCandidate, ProductRef, QuoteBasis, SearchQuery,
};

use crate::page::{ProductPage, decode, parse_product_page};
use crate::urls::{HOST, archived_form, index_url, parse_product_address, price_url, product_url};
use crate::value::{PageValue, SeriesKind, ValueSource, page_series_value, page_value};

/// Provider id used in [`ProductRef::provider`].
pub const PROVIDER_ID: &str = "zol";

/// Minimum time between two requests to `detail.zol.com.cn`. The research saw no throttling
/// at 1.6-1.8 s; a little more keeps a margin.
pub const REQUEST_INTERVAL: Duration = Duration::from_millis(2000);

/// Largest distance between the day asked for and an archived copy whose prices are used.
pub const SNAPSHOT_MAX_DAYS: u32 = 90;

/// How far after the day asked for an archived price page is looked at for its embedded
/// series (they reach 1-3.5 months back).
pub const SERIES_LOOKAHEAD_DAYS: u32 = 120;

/// Days back for which the live price page's own series is consulted.
pub const LIVE_SERIES_DAYS: i32 = 120;

/// Most archived copies downloaded for one `price_on` (plus at most two to date a product that
/// was not on sale yet).
const MAX_SNAPSHOT_FETCHES: usize = 3;

const MAX_CANDIDATES: usize = 20;
const DAY: u64 = 24 * 60 * 60;
const SEARCH_TTL: Duration = Duration::from_secs(30 * DAY);
const PAGE_TTL: Duration = Duration::from_secs(6 * 60 * 60);
const PICTURE_TTL: Duration = Duration::from_secs(30 * DAY);
/// The nearest-capture redirect is an index answer (it changes when the archive adds captures):
/// cached like a CDX answer (ARCHITECTURE §3.1), not like a snapshot.
const ARCHIVE_INDEX_TTL: Duration = Duration::from_secs(30 * DAY);
const ARCHIVE_TIMEOUT: Duration = Duration::from_secs(45);
const PICTURE_TIMEOUT: Duration = Duration::from_secs(15);

const CN: Country = Country::CN;
static MARKETS: [Market; 1] = [Market::new(*b"CN", *b"CNY")];

static INFO: ProviderInfo = ProviderInfo {
    id: PROVIDER_ID,
    name: "ZOL 中关村在线",
    homepage: "https://detail.zol.com.cn/",
    markets: &MARKETS,
    history: HistoryDepth::ArchiveOnly,
    searchable: true,
};

/// All providers of this crate (one: ZOL). Sets the request spacing for `detail.zol.com.cn`.
pub fn providers(http: &Http, wayback: &Wayback) -> Vec<Arc<dyn PriceProvider>> {
    vec![Arc::new(Zol::new(http, wayback))]
}

/// The ZOL provider.
pub struct Zol {
    http: Http,
    wayback: Wayback,
}

impl Zol {
    /// Creates the provider and sets the host policy of `detail.zol.com.cn` on `http`.
    pub fn new(http: &Http, wayback: &Wayback) -> Self {
        http.set_host_policy(HOST, HostPolicy { min_interval: REQUEST_INTERVAL, max_concurrent: 1 });
        Zol { http: http.clone(), wayback: wayback.clone() }
    }

    /// Looks the query up on a listing page only (skipping the built-in table): one request.
    pub async fn search_lists(&self, text: &str, kind: ComponentKind) -> Result<Vec<ProductCandidate>, ProviderError> {
        let Some(address) = list::list_address(kind, text) else { return Ok(Vec::new()) };
        let Some(html) = self.get_page(&address, SEARCH_TTL).await? else {
            log::debug!("zol: listing {address} not found");
            return Ok(Vec::new());
        };
        if !html.contains(r#"id="J_PicMode""#) {
            return Err(ProviderError::parse(format!("ZOL listing {address} without its product grid (J_PicMode)")));
        }
        let items = list::parse_list(&html);
        Ok(list::select(&items, text, MAX_CANDIDATES).into_iter().map(candidate_from_list).collect())
    }

    /// GET a ZOL page (cached for `ttl`), decoded from GBK. `None` for 404/410.
    async fn get_page(&self, url: &str, ttl: Duration) -> Result<Option<String>, ProviderError> {
        let response = self.http.send(Request::get(url).cache_for(ttl)).await?;
        if matches!(response.status, 404 | 410) {
            return Ok(None);
        }
        let response = response.ok()?;
        Ok(Some(decode(&response.body)))
    }

    /// The live price page of a product, parsed. `None` when ZOL has no such product.
    async fn live_price_page(&self, id: u64) -> Result<Option<ProductPage>, ProviderError> {
        let Some(html) = self.get_page(&price_url(id), PAGE_TTL).await? else { return Ok(None) };
        let page = parse_product_page(&html)?;
        if page.id.is_some_and(|page_id| page_id != id) {
            return Err(ProviderError::parse(format!("ZOL price page for {id} shows product {:?}", page.id)));
        }
        Ok(Some(page))
    }

    /// The live overview page. Only a block is an error here: the overview adds the picture and
    /// the nationwide dealer range, the price page alone still prices the product.
    async fn live_overview(&self, category: &str, id: u64) -> Result<Option<ProductPage>, ProviderError> {
        match self.get_page(&index_url(category, id), PAGE_TTL).await {
            Ok(Some(html)) => match parse_product_page(&html) {
                Ok(page) if page.id.is_some_and(|page_id| page_id != id) => {
                    log::warn!("zol: overview address for {id} shows product {:?}", page.id);
                    Ok(None)
                }
                Ok(page) => Ok(Some(page)),
                Err(e) => {
                    log::warn!("zol: overview of {id}: {e}");
                    Ok(None)
                }
            },
            Ok(None) => Ok(None),
            Err(e @ ProviderError::Blocked { .. }) => Err(e),
            Err(e) => {
                log::warn!("zol: overview of {id}: {e}");
                Ok(None)
            }
        }
    }

    /// The 800x600 version of a product photo when ZOL serves it (checked once, cached for 30
    /// days like every picture; a redirect or non-picture bytes mean it does not exist).
    async fn large_picture(&self, url: &str) -> Option<String> {
        let large = urls::large_image_url(url)?;
        let request =
            Request::get(large.as_str()).asset().no_redirects().cache_for(PICTURE_TTL).timeout(PICTURE_TIMEOUT);
        match self.http.send(request).await {
            Ok(response) if response.status == 200 && image::sniff_image(&response.body).is_some() => Some(large),
            Ok(response) => {
                log::debug!("zol: {large} answered {} - keeping the listed size", response.status);
                None
            }
            Err(e) => {
                log::debug!("zol: {large}: {e} - keeping the listed size");
                None
            }
        }
    }

    // ---- web archive ----------------------------------------------------------------------

    /// Captures of `original` with capture day in `from..=to`. When the archive's index is
    /// down, falls back to the nearest-capture redirect around `target`.
    async fn captures(
        &self,
        original: &str,
        from: Date,
        to: Date,
        target: Date,
    ) -> Result<Vec<Capture>, ProviderError> {
        match self.wayback.captures(original, from, to).await {
            Ok(found) => Ok(found),
            Err(ArchiveError::Unavailable(why)) => {
                log::info!("zol: archive index unavailable ({why}); asking the archive's redirect");
                let found = self.lookup_capture(original, target).await?;
                Ok(found.into_iter().filter(|c| c.date >= from && c.date <= to).collect())
            }
            Err(e) => Err(archive_error(e)),
        }
    }

    /// The archive's nearest capture of `original` to `date` from its replay redirect
    /// (`/web/<date>id_/http://...` answered with `302` and the capture in `location`).
    async fn lookup_capture(&self, original: &str, date: Date) -> Result<Option<Capture>, ProviderError> {
        let original = archived_form(original);
        let url = urls::wayback_lookup_url(&original, date);
        let request =
            Request::get(url.as_str()).no_redirects().cache_for(ARCHIVE_INDEX_TTL).timeout(ARCHIVE_TIMEOUT).retries(1);
        let response = self.http.send(request).await?;
        match response.status {
            200 => {
                let timestamp = format!("{:04}{:02}{:02}120000", date.year(), date.month(), date.day());
                Ok(Some(Capture { timestamp, date, original, status: 200, mime: "text/html".into() }))
            }
            300..=399 => {
                let location = response.header("location").unwrap_or("");
                match urls::parse_wayback_location(location) {
                    Some((timestamp, date, original)) => {
                        Ok(Some(Capture { timestamp, date, original, status: 200, mime: "text/html".into() }))
                    }
                    None => {
                        Err(ProviderError::parse(format!("archive redirect without a capture address: {location:?}")))
                    }
                }
            }
            404 => Ok(None),
            status => Err(ProviderError::Http(HttpError::Status { status, url: response.url })),
        }
    }

    /// Downloads and parses an archived ZOL page. `None` when the copy is unusable (a stub, a
    /// block page archived instead of the product, a copy that cannot be replayed, another
    /// product).
    async fn archived_page(&self, capture: &Capture, id: u64) -> Result<Option<ProductPage>, ProviderError> {
        let archived = match self.wayback.fetch(capture).await {
            Ok(archived) => archived,
            Err(ArchiveError::Parse(why)) => {
                log::debug!("zol: archived copy {} unusable: {why}", capture.timestamp);
                return Ok(None);
            }
            Err(ArchiveError::Http(HttpError::Status { status, .. })) => {
                log::debug!("zol: archived copy {} answered {status}", capture.timestamp);
                return Ok(None);
            }
            Err(e) => return Err(archive_error(e)),
        };
        match parse_product_page(&decode(&archived.response.body)) {
            Ok(page) if page.id.is_none_or(|page_id| page_id == id) => Ok(Some(page)),
            Ok(page) => {
                log::debug!("zol: archived copy {} shows product {:?}", capture.timestamp, page.id);
                Ok(None)
            }
            Err(e) => {
                log::debug!("zol: archived copy {}: {e}", capture.timestamp);
                Ok(None)
            }
        }
    }

    /// Price on `date` from archived copies (see the crate docs).
    ///
    /// Sources by strength: JD's daily series (returned at once); offers or the dealer range of
    /// an archived copy within [`SNAPSHOT_MAX_DAYS`]; ZOL's reference-price series (`reference_series`
    /// from the live page, else from an archived price page); the bare reference price of an
    /// archived copy. ZOL's reference price is often a stale list price (the live 5600X page
    /// shows ¥1510 while its shops sell at ¥692-1169), so like in `current` it only counts when
    /// nothing better exists.
    async fn archive_price(
        &self,
        product: &ProductRef,
        id: u64,
        category: Option<&str>,
        date: Date,
        today: Date,
        mut reference_series: Option<PriceQuote>,
    ) -> Result<DatedPrice, ProviderError> {
        let price_address = archived_form(&price_url(id));
        let from = shift(date, -i64::from(SNAPSHOT_MAX_DAYS));
        let mut fetched: Vec<(Capture, Option<ProductPage>)> = Vec::new();

        // A price page archived on or after the day may carry a series reaching back to it.
        let price_caps =
            self.captures(&price_address, from, shift(date, i64::from(SERIES_LOOKAHEAD_DAYS)), date).await?;
        if let Some(capture) = price_caps.iter().find(|c| c.date >= date) {
            let page = self.archived_page(capture, id).await?;
            if let Some(page) = &page
                && let Some((kind, day, cents)) = page_series_value(page, capture.date, date)
            {
                let quote = series_quote(product, page, kind, day, cents, Some(capture));
                if kind == SeriesKind::Jd {
                    return Ok(DatedPrice::Price(quote));
                }
                reference_series.get_or_insert(quote);
            }
            fetched.push((capture.clone(), page));
        }

        // Otherwise the nearest copies of the price page and the overview.
        let mut pool: Vec<Capture> =
            price_caps.into_iter().filter(|c| within(c.date, date, SNAPSHOT_MAX_DAYS)).collect();
        if let Some(category) = category {
            let index_address = archived_form(&index_url(category, id));
            let to = shift(date, i64::from(SNAPSHOT_MAX_DAYS));
            pool.extend(self.captures(&index_address, from, to, date).await?);
        }
        pool.sort_by_key(|c| (distance(c.date, date), c.date > date, c.original.contains("price.shtml")));

        let mut findings = Findings { reference_series, ..Findings::default() };
        for capture in pool {
            let known =
                fetched.iter().find(|(c, _)| c.timestamp == capture.timestamp && c.original == capture.original);
            let page = match known {
                Some((_, page)) => page.clone(),
                None => {
                    if fetched.len() >= MAX_SNAPSHOT_FETCHES {
                        break;
                    }
                    let page = self.archived_page(&capture, id).await?;
                    fetched.push((capture.clone(), page.clone()));
                    page
                }
            };
            match findings.consider(product, date, &capture, page.as_ref()) {
                ControlFlow::Continue(()) => {}
                ControlFlow::Break(Some(quote)) => return Ok(DatedPrice::Price(quote)),
                ControlFlow::Break(None) => break,
            }
        }

        match findings.verdict(date) {
            Verdict::Price(quote) => Ok(DatedPrice::Price(quote)),
            Verdict::NotOnSale(capture, status) => self.not_yet_listed(id, &capture, &status, today).await,
            Verdict::NoData(reason) => Ok(DatedPrice::NoData { reason }),
        }
    }

    /// The product was shown as not on sale (`status`) in `capture`, made on or after the day
    /// asked for. Its first listed price is taken from the next archived copy that has one.
    async fn not_yet_listed(
        &self,
        id: u64,
        capture: &Capture,
        status: &str,
        today: Date,
    ) -> Result<DatedPrice, ProviderError> {
        let after = shift(capture.date, 1);
        let until = shift(capture.date, 400).min(today);
        let later =
            if after <= until { self.captures(&capture.original, after, until, after).await? } else { Vec::new() };
        for next in later.iter().take(2) {
            let Some(page) = self.archived_page(next, id).await? else { continue };
            let is_price_page = next.original.contains("price.shtml");
            let value = if is_price_page { page_value(Some(&page), None) } else { page_value(None, Some(&page)) };
            if let Some(value) = value {
                return Ok(DatedPrice::NotYetListed { first_listed: next.date, first_price: Some(value.lowest) });
            }
        }
        Ok(DatedPrice::NoData {
            reason: format!(
                "ZOL showed the product as \u{201c}{status}\u{201d} (not on sale yet) on {}; no later archived copy \
                 with a price was found to date its listing",
                capture.date
            ),
        })
    }
}

/// What the archived copies looked at for one day say, strongest source first (pure, so the
/// ranking is tested on fixtures; [`Zol::archive_price`] does the fetching).
#[derive(Default)]
struct Findings {
    /// ZOL's reference-price series reaching the day (live or archived price page).
    reference_series: Option<PriceQuote>,
    /// The bare reference price of the nearest copy that showed one.
    reference_snapshot: Option<PriceQuote>,
    /// A copy made on or after the day that showed the product as not on sale yet.
    not_on_sale: Option<(Capture, String)>,
    /// Capture days looked at (for the reason of a `NoData`).
    looked_at: Vec<Date>,
}

/// The outcome of [`Findings::verdict`].
enum Verdict {
    Price(PriceQuote),
    NotOnSale(Capture, String),
    NoData(String),
}

impl Findings {
    /// Takes in one archived copy (`None`: unusable), nearest to `date` first.
    /// `Break(Some(quote))`: the copy's offers or dealer range settle the price.
    /// `Break(None)`: the copy shows the product as not on sale yet; farther copies say less.
    fn consider(
        &mut self,
        product: &ProductRef,
        date: Date,
        capture: &Capture,
        page: Option<&ProductPage>,
    ) -> ControlFlow<Option<PriceQuote>> {
        self.looked_at.push(capture.date);
        let Some(page) = page else { return ControlFlow::Continue(()) };
        let value = if capture.original.contains("price.shtml") {
            page_value(Some(page), None)
        } else {
            page_value(None, Some(page))
        };
        if let Some(value) = value {
            if value.source != ValueSource::Reference {
                return ControlFlow::Break(Some(snapshot_quote(product, page, capture, value)));
            }
            if self.reference_snapshot.is_none() {
                self.reference_snapshot = Some(snapshot_quote(product, page, capture, value));
            }
            return ControlFlow::Continue(());
        }
        if capture.date >= date
            && let Some(page::Reference::Status(status)) = page.reference.as_ref().filter(|r| r.not_yet_on_sale())
        {
            // A nearer copy that showed a price outweighs it.
            if self.reference_snapshot.is_none() {
                self.not_on_sale = Some((capture.clone(), status.clone()));
            }
            return ControlFlow::Break(None);
        }
        ControlFlow::Continue(())
    }

    /// The answer once no copy settled the price: the reference series, else the nearest bare
    /// reference price, else the not-on-sale evidence, else no data.
    fn verdict(self, date: Date) -> Verdict {
        if let Some(quote) = self.reference_series.or(self.reference_snapshot) {
            return Verdict::Price(quote);
        }
        if let Some((capture, status)) = self.not_on_sale {
            return Verdict::NotOnSale(capture, status);
        }
        if self.looked_at.is_empty() {
            Verdict::NoData(format!("no web-archive copy of the ZOL pages within {SNAPSHOT_MAX_DAYS} days of {date}"))
        } else {
            let days: Vec<String> = self.looked_at.iter().map(Date::to_string).collect();
            Verdict::NoData(format!(
                "the web-archive copies of the ZOL pages near {date} ({}) show no price",
                days.join(", ")
            ))
        }
    }
}

#[async_trait]
impl PriceProvider for Zol {
    fn info(&self) -> &ProviderInfo {
        &INFO
    }

    /// The built-in table first (no request), else one listing page (see the crate docs).
    async fn search(
        &self,
        country: Country,
        query: &SearchQuery,
        kind: ComponentKind,
    ) -> Result<Vec<ProductCandidate>, ProviderError> {
        serves(country)?;
        let text = query.text.trim();
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let Some(category) = list::category_for(kind, text) else { return Ok(Vec::new()) };
        let known = catalog::lookup(category, text);
        if !known.is_empty() {
            return Ok(known.into_iter().map(candidate_from_table).collect());
        }
        self.search_lists(text, kind).await
    }

    /// Price page + overview: offers of web shops and Beijing dealers, else the nationwide
    /// dealer range, else the reference price. A product showing no price at all is `NotFound`.
    async fn current(&self, country: Country, product: &ProductRef) -> Result<PriceQuote, ProviderError> {
        serves(country)?;
        let id = product_id(product)?;
        let price_page = self.live_price_page(id).await?.ok_or(ProviderError::NotFound)?;
        let category =
            parse_product_address(&product.url).and_then(|a| a.category).or_else(|| price_page.category.clone());
        let overview = match &category {
            Some(category) => self.live_overview(category, id).await?,
            None => None,
        };
        let Some(value) = page_value(Some(&price_page), overview.as_ref()) else {
            let status = overview.as_ref().and_then(|p| p.reference.clone()).or(price_page.reference.clone());
            log::info!("zol: {id} shows no price ({status:?})");
            return Err(ProviderError::NotFound);
        };
        let title = overview.as_ref().and_then(|p| p.title.clone()).or(price_page.title.clone());
        let listed_picture = overview.as_ref().and_then(|p| p.image_url.clone());
        let image_url = match &listed_picture {
            Some(url) => self.large_picture(url).await.or(listed_picture),
            None => None,
        };
        Ok(PriceQuote {
            product: product.clone(),
            title,
            image_url,
            date: today(),
            lowest: value.lowest,
            average: value.average,
            offer_count: value.offer_count,
            offers: value.offers,
            basis: QuoteBasis::LiveOffers,
            conversion: None,
            platforms: Vec::new(),
        })
    }

    async fn history(&self, country: Country, _product: &ProductRef) -> Result<PriceHistory, ProviderError> {
        serves(country)?;
        Err(ProviderError::Unsupported("price history (ZOL keeps none; past prices come from web-archive copies)"))
    }

    async fn price_on(&self, country: Country, product: &ProductRef, date: Date) -> Result<DatedPrice, ProviderError> {
        serves(country)?;
        let today = today();
        if date >= today {
            return self.current(country, product).await.map(DatedPrice::Price);
        }
        let id = product_id(product)?;
        let mut category = parse_product_address(&product.url).and_then(|a| a.category);

        // (1) The live price page's own series, when it can reach the day. JD's daily price is
        // used at once; ZOL's reference-price series only when no archived copy near the day
        // shows offers (it is often a stale list price, see `archive_price`).
        let mut reference_series: Option<PriceQuote> = None;
        if (today - date).get_days() <= LIVE_SERIES_DAYS {
            match self.live_price_page(id).await {
                Ok(Some(page)) => {
                    if category.is_none() {
                        category = page.category.clone();
                    }
                    match page_series_value(&page, today, date) {
                        Some((SeriesKind::Jd, day, cents)) => {
                            return Ok(DatedPrice::Price(series_quote(
                                product,
                                &page,
                                SeriesKind::Jd,
                                day,
                                cents,
                                None,
                            )));
                        }
                        Some((kind, day, cents)) => {
                            reference_series = Some(series_quote(product, &page, kind, day, cents, None));
                        }
                        None => {}
                    }
                }
                Ok(None) => log::info!("zol: product {id} is gone from ZOL; trying archived copies"),
                Err(e) => log::info!("zol: live price page of {id} not usable for {date}: {e}"),
            }
        }

        // (2) Web-archive copies.
        self.archive_price(product, id, category.as_deref(), date, today, reference_series).await
    }

    fn parse_url(&self, url: &str) -> Option<(Country, ProductRef)> {
        let address = parse_product_address(url)?;
        Some((CN, product_ref(address.id, address.category.as_deref())))
    }
}

fn serves(country: Country) -> Result<(), ProviderError> {
    if country == CN { Ok(()) } else { Err(ProviderError::Unsupported("countries other than China")) }
}

/// Today's date (local calendar).
fn today() -> Date {
    jiff::ZonedDateTime::now().date()
}

fn shift(date: Date, days: i64) -> Date {
    date.saturating_add(jiff::Span::new().days(days))
}

fn distance(a: Date, b: Date) -> i32 {
    (a - b).get_days().abs()
}

fn within(a: Date, b: Date, days: u32) -> bool {
    i64::from(distance(a, b)) <= i64::from(days)
}

/// The ZOL id of a product reference (its `id`, else read from its address).
fn product_id(product: &ProductRef) -> Result<u64, ProviderError> {
    if product.provider != PROVIDER_ID {
        return Err(ProviderError::NotFound);
    }
    product
        .id
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|&id| id > 0)
        .or_else(|| parse_product_address(&product.url).map(|a| a.id))
        .ok_or(ProviderError::NotFound)
}

/// A product reference: numeric id, overview address when the category is known.
pub fn product_ref(id: u64, category: Option<&str>) -> ProductRef {
    ProductRef { provider: PROVIDER_ID.to_string(), id: id.to_string(), url: product_url(category, id) }
}

fn cny(cents: i64) -> Money {
    Money::new(cents, Currency::CNY)
}

fn candidate_from_table(known: &catalog::Known) -> ProductCandidate {
    ProductCandidate {
        product: product_ref(known.id, Some(known.category)),
        title: known.title.to_string(),
        image_url: None,
        price_hint: None,
        mpn: known.mpn.map(str::to_string),
        gtin: None,
        score: 0,
    }
}

fn candidate_from_list(item: &list::ListItem) -> ProductCandidate {
    ProductCandidate {
        product: product_ref(item.id, Some(&item.category)),
        title: item.title.clone(),
        image_url: item.image_url.clone(),
        price_hint: item.price_hint().map(cny),
        mpn: mpn_in_title(&item.title),
        gtin: None,
        score: 0,
    }
}

/// A part number ZOL puts in full-width brackets at the end of names
/// (`海盗船复仇者LPX 16GB DDR4 3200（CMK16GX4M2B3200C16）`).
fn mpn_in_title(title: &str) -> Option<String> {
    let inner = title.trim().strip_suffix('）')?.rsplit_once('（')?.1.trim();
    let ok = inner.len() >= 6
        && inner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && inner.chars().any(|c| c.is_ascii_digit())
        && inner.chars().any(|c| c.is_ascii_alphabetic());
    ok.then(|| inner.to_string())
}

/// A quote from a dated series (live page: `capture` is `None`, basis price history).
fn series_quote(
    product: &ProductRef,
    page: &ProductPage,
    kind: SeriesKind,
    day: Date,
    cents: i64,
    capture: Option<&Capture>,
) -> PriceQuote {
    let basis = match capture {
        Some(c) => QuoteBasis::ArchiveSnapshot { captured: c.date, url: c.view_url() },
        None => QuoteBasis::PriceHistory,
    };
    log::debug!("zol: {} price {} on {day} from the {kind:?} series", product.id, cny(cents));
    PriceQuote {
        product: product.clone(),
        title: page.title.clone(),
        image_url: page.image_url.clone(),
        date: day,
        lowest: cny(cents),
        average: None,
        offer_count: None,
        offers: Vec::new(),
        basis,
        conversion: None,
        platforms: Vec::new(),
    }
}

/// A quote from the prices an archived copy shows on its capture day.
fn snapshot_quote(product: &ProductRef, page: &ProductPage, capture: &Capture, value: PageValue) -> PriceQuote {
    PriceQuote {
        product: product.clone(),
        title: page.title.clone(),
        image_url: page.image_url.clone(),
        date: capture.date,
        lowest: value.lowest,
        average: value.average,
        offer_count: value.offer_count,
        offers: value.offers,
        basis: QuoteBasis::ArchiveSnapshot { captured: capture.date, url: capture.view_url() },
        conversion: None,
        platforms: Vec::new(),
    }
}

/// Archive errors as provider errors: offline / too slow becomes a network error, a block
/// stays a block.
fn archive_error(error: ArchiveError) -> ProviderError {
    match error {
        ArchiveError::Http(e) => ProviderError::from(e),
        ArchiveError::Unavailable(why) => {
            ProviderError::Http(HttpError::Network { url: "https://web.archive.org/".into(), message: why })
        }
        ArchiveError::Parse(why) => ProviderError::Parse(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mpn_from_full_width_brackets() {
        assert_eq!(
            mpn_in_title("海盗船复仇者LPX 16GB DDR4 3200（CMK16GX4M2B3200C16）").as_deref(),
            Some("CMK16GX4M2B3200C16")
        );
        assert_eq!(mpn_in_title("三星970 EVO Plus NVMe M.2（1TB）"), None);
        assert_eq!(mpn_in_title("AMD Ryzen 5 5600X"), None);
    }

    #[test]
    fn product_ids() {
        let p = product_ref(1342305, Some("cpu"));
        assert_eq!(p.url, "https://detail.zol.com.cn/cpu/index1342305.shtml");
        assert_eq!(product_id(&p).ok(), Some(1342305));
        let from_url = ProductRef { provider: PROVIDER_ID.into(), id: String::new(), url: price_url(1338644) };
        assert_eq!(product_id(&from_url).ok(), Some(1338644));
        let other = ProductRef { provider: "geizhals".into(), id: "1".into(), url: String::new() };
        assert!(matches!(product_id(&other), Err(ProviderError::NotFound)));
    }

    fn fixture_page(name: &str) -> ProductPage {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        parse_product_page(&decode(&bytes)).unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    fn capture(day: &str, original: &str) -> Capture {
        let date: Date = day.parse().expect("date");
        let timestamp = format!("{}120000", day.replace('-', ""));
        Capture { timestamp, date, original: original.into(), status: 200, mime: "text/html".into() }
    }

    fn quote(yuan: i64) -> PriceQuote {
        let page = ProductPage { title: Some("x".into()), ..ProductPage::default() };
        series_quote(
            &product_ref(1, None),
            &page,
            SeriesKind::Reference,
            "2026-11-01".parse().expect("date"),
            yuan * 100,
            None,
        )
    }

    const PRICE_5600X: &str = "http://detail.zol.com.cn/1343/1342305/price.shtml";
    const INDEX_12400F: &str = "http://detail.zol.com.cn/cpu/index1338644.shtml";

    /// ZOL's reference series (often a stale list price) must not hide real offers of a copy
    /// near the day.
    #[test]
    fn archived_offers_beat_the_reference_series() {
        let product = product_ref(1342305, Some("cpu"));
        let page = fixture_page("price_wb20220118_5600x_1342305.gbk.html");
        let mut findings = Findings { reference_series: Some(quote(1510)), ..Findings::default() };
        let day: Date = "2022-01-10".parse().expect("date");
        match findings.consider(&product, day, &capture("2022-01-18", PRICE_5600X), Some(&page)) {
            ControlFlow::Break(Some(q)) => {
                assert_eq!(q.lowest, cny(169_900));
                assert!(matches!(q.basis, QuoteBasis::ArchiveSnapshot { .. }));
                assert_eq!(q.date.to_string(), "2022-01-18");
            }
            other => panic!("expected the copy's offers, got {:?}", other.break_value().map(|q| q.is_some())),
        }
    }

    #[test]
    fn bare_reference_prices_wait_for_better_sources() {
        let product = product_ref(1342305, Some("cpu"));
        let day: Date = "2022-01-10".parse().expect("date");
        let reference_only = ProductPage {
            title: Some("AMD Ryzen 5 5600X".into()),
            reference: Some(page::Reference::Price(210_000)),
            ..ProductPage::default()
        };
        let index = "http://detail.zol.com.cn/cpu/index1342305.shtml";

        // A reference price alone does not end the search: offers of a farther copy win.
        let mut findings = Findings::default();
        assert!(findings.consider(&product, day, &capture("2022-01-09", index), Some(&reference_only)).is_continue());
        let offers = fixture_page("price_wb20220118_5600x_1342305.gbk.html");
        let settled = findings.consider(&product, day, &capture("2022-01-18", PRICE_5600X), Some(&offers));
        assert!(matches!(settled, ControlFlow::Break(Some(ref q)) if q.lowest == cny(169_900)));

        // Without offers the series wins over the bare reference price ...
        let mut findings = Findings { reference_series: Some(quote(1699)), ..Findings::default() };
        let _ = findings.consider(&product, day, &capture("2022-01-09", index), Some(&reference_only));
        assert!(matches!(findings.verdict(day), Verdict::Price(q) if q.lowest == cny(169_900)));
        // ... and the bare reference price is the last resort.
        let mut findings = Findings::default();
        let _ = findings.consider(&product, day, &capture("2022-01-09", index), Some(&reference_only));
        assert!(matches!(findings.verdict(day), Verdict::Price(q) if q.lowest == cny(210_000)
            && matches!(q.basis, QuoteBasis::ArchiveSnapshot { .. })));
    }

    #[test]
    fn concept_product_copies_are_evidence_only_on_or_after_the_day() {
        let product = product_ref(1338644, Some("cpu"));
        let concept = fixture_page("index_wb20220105_12400f_1338644.gbk.html");
        let copy = capture("2022-01-05", INDEX_12400F);

        let before: Date = "2021-12-20".parse().expect("date");
        let mut findings = Findings::default();
        assert!(matches!(findings.consider(&product, before, &copy, Some(&concept)), ControlFlow::Break(None)));
        assert!(
            matches!(findings.verdict(before), Verdict::NotOnSale(c, status) if c.date == copy.date && status.contains("概念产品"))
        );

        // A reference series that has a price on the day contradicts "not on sale": it wins.
        let mut findings = Findings { reference_series: Some(quote(1499)), ..Findings::default() };
        let _ = findings.consider(&product, before, &copy, Some(&concept));
        assert!(matches!(findings.verdict(before), Verdict::Price(_)));

        // A copy made before the day says nothing about the day.
        let after: Date = "2022-01-10".parse().expect("date");
        let mut findings = Findings::default();
        assert!(findings.consider(&product, after, &copy, Some(&concept)).is_continue());
        assert!(matches!(findings.verdict(after), Verdict::NoData(reason) if reason.contains("2022-01-05")));
    }

    #[test]
    fn no_copy_is_no_data() {
        let day: Date = "2021-06-18".parse().expect("date");
        let mut findings = Findings::default();
        let _ = findings.consider(&product_ref(1, None), day, &capture("2021-06-20", PRICE_5600X), None);
        assert!(matches!(findings.verdict(day), Verdict::NoData(reason) if reason.contains("2021-06-20")));
        assert!(
            matches!(Findings::default().verdict(day), Verdict::NoData(reason) if reason.contains("within 90 days"))
        );
    }

    #[test]
    fn archive_errors_keep_blocks() {
        let blocked = HttpError::Blocked {
            host: "web.archive.org".into(),
            status: Some(429),
            until: std::time::SystemTime::now(),
        };
        assert!(matches!(archive_error(ArchiveError::Http(blocked)), ProviderError::Blocked { .. }));
        assert!(matches!(
            archive_error(ArchiveError::Unavailable("x".into())),
            ProviderError::Http(HttpError::Network { .. })
        ));
    }
}
