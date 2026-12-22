//! Price platform `staticice` (StaticICE Australia, `www.staticice.com.au`, AUD, GST included).
//!
//! StaticICE is a *listing search* over Australian shops, not a catalogue: there are no product pages,
//! no product ids, no pictures and no price history. This crate therefore models a "product" as a
//! normalised query:
//!
//! * `ProductRef::id` is the normalised query (`"ryzen 5 5600x"`, or a part number found in a title,
//!   `"100-100000065box"`); `ProductRef::url` is the search page for it, cheapest first.
//! * [`PriceProvider::search`] runs one search and groups the rows of the first result page into at most
//!   20 candidates, one per product id: rows that show a part number in brackets (`(100-100000065BOX)`,
//!   `[CT1000MX500SSD1]`) become one candidate per part number (id = the part number), all other rows one
//!   candidate whose id is the search text. A candidate shows its cheapest row (the page is cheapest first).
//! * [`PriceProvider::current`] runs one search for the id and summarises the *relevant* rows. A row is
//!   relevant when its title contains every word of the query as a whole word (StaticICE itself matches
//!   substrings, so `5600` would find `5600X`), contains no excluded `-word`, is not marked second-hand /
//!   damaged / bundle / complete PC (unless the query says so), was updated within 30 days of the page, and is not
//!   more than three times the median price (when there are at least four rows). The cheapest 5 offers are
//!   returned; `lowest` is the cheapest relevant row, `average` the mean of the cheapest 5.
//! * [`PriceProvider::price_on`] uses the Wayback Machine: StaticICE keeps no history, but the archive
//!   crawled its search pages. One index query lists the captures of search pages for the same query
//!   within 45 days of the day; the nearest page that is a complete first page (see below) with relevant
//!   rows gives the quote. The quote's `date` is the **capture day** and `basis` is
//!   `ArchiveSnapshot { captured, url }`. Without such a page the answer is `NoData` with the reason;
//!   `NotYetListed` is never answered (an archive cannot prove that a product did not exist).
//!
//! A captured page is trusted for `lowest` only when it is the first page *and* either sorted by price
//! (`spos=3` in the captured address) or the whole result list (`showing 1-n of n`): otherwise the cheapest
//! shop may be on a page that was not archived.
//!
//! Pictures: StaticICE has none (only shop logos); `image_url` is `None` and the engine takes the picture
//! from another platform.
//!
//! NOTE(terms): `robots.txt` allows `/cgi-bin/search.cgi` and disallows `/cgi-bin/redirect.cgi`, which is
//! never requested (shop addresses are read from the `newurl` parameter). The help pages state no
//! automated-access clause; the site is ad funded, so requests are spaced 2 s apart and cached.

mod page;
mod query;

use async_trait::async_trait;
use jiff::{ToSpan, tz::TimeZone};
use page::{Page, Row, parse_page};
use query::{HOST, Query, encode_component, query_from_url, query_param};
use regex::Regex;
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use wmpcw_archive::{ArchiveError, Capture, Wayback};
use wmpcw_core::stats::{median, summarize_offers};
use wmpcw_core::{HostPolicy, Http, HttpError, Market, PriceProvider, ProviderError, ProviderInfo, Request};
use wmpcw_model::{
    ComponentKind, Country, Date, DatedPrice, HistoryDepth, Money, Offer, PriceQuote, ProductCandidate, ProductRef,
    QuoteBasis, SearchQuery,
};

/// Provider id used in `ProductRef::provider`.
pub const ID: &str = "staticice";

/// The one country this crate serves.
pub const AU: Country = Country::from_code(*b"AU");

static MARKETS: [Market; 1] = [Market::new(*b"AU", *b"AUD")];

static INFO: ProviderInfo = ProviderInfo {
    id: ID,
    name: "StaticICE",
    homepage: "https://www.staticice.com.au",
    markets: &MARKETS,
    history: HistoryDepth::ArchiveOnly,
    searchable: true,
};

/// A search result list changes slowly; the engine asks again after a month.
const SEARCH_CACHE: Duration = Duration::from_secs(30 * 24 * 3600);
/// Current offers.
const CURRENT_CACHE: Duration = Duration::from_secs(6 * 3600);
/// Spacing between two requests to the site (the notes ask for at least 1.5 s).
const SITE_POLICY: HostPolicy = HostPolicy { min_interval: Duration::from_secs(2), max_concurrent: 1 };

/// At most this many candidates from one search.
const MAX_CANDIDATES: usize = 20;
/// Offers returned with a quote.
const MAX_OFFERS: usize = 5;
/// How far from the wanted day an archived page may be (both directions), as the notes recommend.
const ARCHIVE_TOLERANCE_DAYS: u32 = 45;
/// Rows of the index the archive query may return (the index sorts by address, then time).
const ARCHIVE_INDEX_LIMIT: usize = 500;
/// Archived pages downloaded at most for one `price_on` (the nearest ones first).
const ARCHIVE_MAX_PAGES: usize = 2;
/// A row above this multiple of the median price is a bundle or a different product.
const OUTLIER_FACTOR: i64 = 3;

/// All providers of this crate, ready to use.
///
/// Sets the host policy of `www.staticice.com.au` to one request at a time, 2 s apart.
pub fn providers(http: &Http, wayback: &Wayback) -> Vec<Arc<dyn PriceProvider>> {
    vec![Arc::new(StaticIce::new(http, wayback))]
}

/// The StaticICE Australia price platform.
pub struct StaticIce {
    http: Http,
    wayback: Wayback,
}

impl StaticIce {
    /// Creates the provider and sets the host policy of the site on `http`.
    pub fn new(http: &Http, wayback: &Wayback) -> StaticIce {
        http.set_host_policy(HOST, SITE_POLICY);
        StaticIce { http: http.clone(), wayback: wayback.clone() }
    }

    /// The search page of `query` (one request, cached for `ttl`), parsed.
    async fn fetch_page(&self, query: &Query, ttl: Duration) -> Result<Page, ProviderError> {
        let response = self.http.send(Request::get(query.search_url()).cache_for(ttl)).await?.ok()?;
        parse_page(&response.text_as("iso-8859-1"))
    }

    /// The product's query; `NotFound` for a reference of another platform or without words.
    fn query_of(product: &ProductRef) -> Result<Query, ProviderError> {
        if product.provider != ID {
            return Err(ProviderError::NotFound);
        }
        Query::parse(&product.id).ok_or(ProviderError::NotFound)
    }

    fn check_country(country: Country) -> Result<(), ProviderError> {
        if country == AU { Ok(()) } else { Err(ProviderError::Unsupported("StaticICE serves Australia only")) }
    }

    /// The nearest usable archived search page for the product, as a quote dated with the capture day.
    async fn archived_quote(
        &self,
        product: &ProductRef,
        query: &Query,
        date: Date,
    ) -> Result<DatedPrice, ProviderError> {
        let tolerance = i64::from(ARCHIVE_TOLERANCE_DAYS);
        let from = shift_days(date, -tolerance);
        let to = shift_days(date, tolerance).min(today());
        let prefix = format!("staticice.com.au/cgi-bin/search.cgi?q={}", encode_component(query.first_word()));
        let captures =
            self.wayback.captures_by_prefix(&prefix, from, to, ARCHIVE_INDEX_LIMIT).await.map_err(archive_error)?;
        let eligible = eligible_captures(query, &captures, date);
        if eligible.is_empty() {
            let why = if captures.is_empty() {
                "the web archive has no copy of a StaticICE search page near that day"
            } else {
                "the web archive has no copy of the first result page of this search near that day"
            };
            return Ok(no_data(format!("{why} (within {ARCHIVE_TOLERANCE_DAYS} days of {date})")));
        }
        let mut last_reason = String::new();
        for candidate in eligible.into_iter().take(ARCHIVE_MAX_PAGES) {
            let archived = self.wayback.fetch(&candidate.capture).await.map_err(archive_error)?;
            let page = match parse_page(&archived.response.text_as("iso-8859-1")) {
                Ok(page) => page,
                Err(ProviderError::Parse(message)) => {
                    last_reason = format!("the archived copy of {} is unreadable ({message})", candidate.capture.date);
                    continue;
                }
                Err(other) => return Err(other),
            };
            match judge_archived_page(query, &page, &candidate) {
                Ok(summary) => {
                    let capture = &candidate.capture;
                    let basis = QuoteBasis::ArchiveSnapshot { captured: capture.date, url: capture.view_url() };
                    return Ok(DatedPrice::Price(summary.into_quote(product, capture.date, basis)));
                }
                Err(reason) => last_reason = format!("archived copy of {}: {reason}", candidate.capture.date),
            }
        }
        Ok(no_data(format!("no usable archived StaticICE page near {date}; {last_reason}")))
    }
}

#[async_trait]
impl PriceProvider for StaticIce {
    fn info(&self) -> &ProviderInfo {
        &INFO
    }

    /// One search request (cheapest first, first result page), grouped into at most 20 candidates.
    ///
    /// Not scored. Rows that fail the whole-word title filter of the query (substring junk), are stale,
    /// or are marked second-hand / bundle / complete PC are not products of the search and are left out.
    /// `kind` is not used: StaticICE has no categories.
    async fn search(
        &self,
        country: Country,
        query: &SearchQuery,
        _kind: ComponentKind,
    ) -> Result<Vec<ProductCandidate>, ProviderError> {
        Self::check_country(country)?;
        let Some(parsed) = Query::parse(&query.text) else {
            return Ok(Vec::new());
        };
        let page = self.fetch_page(&parsed, SEARCH_CACHE).await?;
        Ok(candidates(&parsed, &page.rows, today()))
    }

    /// One search request for the product's query; summary of its relevant rows (see the crate docs).
    /// `NoOffers` when no relevant row is left.
    async fn current(&self, country: Country, product: &ProductRef) -> Result<PriceQuote, ProviderError> {
        Self::check_country(country)?;
        let query = Self::query_of(product)?;
        let page = self.fetch_page(&query, CURRENT_CACHE).await?;
        let today = today();
        let summary = summarize(&query, &page.rows, today).ok_or(ProviderError::NoOffers)?;
        Ok(summary.into_quote(product, today, QuoteBasis::LiveOffers))
    }

    /// Today: the live offers. Earlier days: the nearest archived search page of the same query within
    /// 45 days (`date` of the quote = capture day), else `NoData`. Future days: `NoData`.
    ///
    /// Today and tomorrow in UTC (Australia is ahead of UTC) are answered live.
    async fn price_on(&self, country: Country, product: &ProductRef, date: Date) -> Result<DatedPrice, ProviderError> {
        Self::check_country(country)?;
        let query = Self::query_of(product)?;
        let today = today();
        // `today` is the UTC day; Australia is 10-11 hours ahead, so its "today" may already be
        // the next UTC day. Both count as the live day.
        if date > shift_days(today, 1) {
            return Ok(no_data(format!("{date} is in the future")));
        }
        if date >= today {
            return match self.current(country, product).await {
                Ok(quote) => Ok(DatedPrice::Price(PriceQuote { date, ..quote })),
                Err(ProviderError::NoOffers) => Ok(no_data("StaticICE lists no matching offer today".to_string())),
                Err(other) => Err(other),
            };
        }
        self.archived_quote(product, &query, date).await
    }

    fn parse_url(&self, url: &str) -> Option<(Country, ProductRef)> {
        let query = query_from_url(url)?;
        Some((AU, product_ref(&query.id())))
    }
}

fn no_data(reason: String) -> DatedPrice {
    DatedPrice::NoData { reason }
}

/// The reference of a query id; `url` opens the search page in a browser.
fn product_ref(id: &str) -> ProductRef {
    let url = Query::parse(id).map(|q| q.search_url()).unwrap_or_default();
    ProductRef { provider: ID.to_string(), id: id.to_string(), url }
}

fn today() -> Date {
    jiff::Timestamp::now().to_zoned_datetime(TimeZone::UTC).date()
}

fn shift_days(date: Date, days: i64) -> Date {
    date.checked_add(days.days()).unwrap_or(date)
}

/// Whole days from `a` to `b` (negative when `b` is earlier).
fn days_between(a: Date, b: Date) -> i64 {
    a.until(b).map_or(i64::MAX, |span| i64::from(span.get_days()))
}

/// Archive trouble as a provider error: blocks stay blocks, everything else is a failed request
/// (the engine shows "failed", not "no data": the archive being offline proves nothing).
fn archive_error(error: ArchiveError) -> ProviderError {
    match error {
        ArchiveError::Http(e) => ProviderError::from(e),
        ArchiveError::Parse(message) => ProviderError::Parse(format!("web archive: {message}")),
        ArchiveError::Unavailable(message) => {
            ProviderError::Http(HttpError::Network { url: "https://web.archive.org".to_string(), message })
        }
    }
}

/// A word in round or square brackets anywhere in a title: `(100-100000065BOX)`, `[CT1000MX500SSD1]`.
static BRACKET_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[(\[]\s*([A-Za-z0-9][A-Za-z0-9_-]{4,30})\s*[)\]]").expect("part number pattern"));

/// Bracketed words that are specifications, not part numbers: `2x8GB`, `DDR4-3200`, `3600MHz`, `500GB`.
static SPEC_WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(\d+x\d+[a-z]*|ddr\d?[-\d]*|pc\d?-?\d+[a-z]*|\d+(\.\d+)?[a-z]{1,5}|[a-z]{1,5}\d{1,2})$")
        .expect("specification pattern")
});

/// The part number a title shows in brackets (the first bracketed word that looks like one). Rejects
/// specifications such as `(3600MHz)`, `(2x8GB)` or `[DDR4-3200]`, and words without digits or letters.
fn mpn_of(title: &str) -> Option<String> {
    BRACKET_WORD
        .captures_iter(title)
        .filter_map(|c| c.get(1).map(|m| m.as_str()))
        .find(|word| {
            let has_digit = word.chars().any(|c| c.is_ascii_digit());
            let has_letter = word.chars().any(|c| c.is_ascii_alphabetic());
            has_digit && has_letter && !SPEC_WORD.is_match(word)
        })
        .map(str::to_string)
}

/// Groups the rows of a search page into candidates (see the crate docs): one candidate per product
/// id. Rows are cheapest first, so a candidate shows the title and price of its cheapest row.
fn candidates(query: &Query, rows: &[Row], reference: Date) -> Vec<ProductCandidate> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<ProductCandidate> = Vec::new();
    for row in rows.iter().filter(|r| r.is_fresh(reference) && query.matches(&r.title)) {
        if out.len() >= MAX_CANDIDATES {
            break;
        }
        let mpn = mpn_of(&row.title);
        let id = mpn.as_deref().and_then(Query::parse).map_or_else(|| query.id(), |q| q.id());
        if !seen.insert(id.clone()) {
            continue;
        }
        out.push(ProductCandidate {
            product: product_ref(&id),
            title: row.title.clone(),
            image_url: None,
            price_hint: Some(row.price),
            mpn,
            gtin: None,
            score: 0,
        });
    }
    out
}

/// A relevant row.
struct Relevant {
    offer: Offer,
    title: String,
}

/// What the relevant rows of a page say about the product.
struct Summary {
    title: String,
    stats: wmpcw_core::stats::OfferStats,
}

impl Summary {
    fn into_quote(self, product: &ProductRef, date: Date, basis: QuoteBasis) -> PriceQuote {
        PriceQuote {
            product: product.clone(),
            title: Some(self.title),
            image_url: None,
            date,
            lowest: self.stats.lowest,
            average: Some(self.stats.average),
            offer_count: Some(self.stats.count),
            offers: self.stats.cheapest,
            basis,
            conversion: None,
            platforms: Vec::new(),
        }
    }
}

/// Rows that pass the title filter and the freshness / outlier rules, in page order.
fn relevant_rows(query: &Query, rows: &[Row], reference: Date) -> Vec<Relevant> {
    let mut kept: Vec<Relevant> = rows
        .iter()
        .filter(|r| r.is_fresh(reference) && query.matches(&r.title))
        .map(|r| Relevant {
            offer: Offer { merchant: r.shop.clone(), price: r.price, url: r.url.clone(), in_stock: None },
            title: r.title.clone(),
        })
        .collect();
    if kept.len() >= 4 {
        let prices: Vec<Money> = kept.iter().map(|k| k.offer.price).collect();
        if let Some(middle) = median(&prices) {
            let limit = middle.cents.saturating_mul(OUTLIER_FACTOR);
            kept.retain(|k| k.offer.price.cents <= limit);
        }
    }
    kept
}

/// Lowest / average / cheapest offers of the relevant rows; the title is the cheapest offer's.
fn summarize(query: &Query, rows: &[Row], reference: Date) -> Option<Summary> {
    let kept = relevant_rows(query, rows, reference);
    let offers: Vec<Offer> = kept.iter().map(|k| k.offer.clone()).collect();
    let stats = summarize_offers(&offers, MAX_OFFERS)?;
    let top = stats.cheapest.first()?;
    let title = kept
        .iter()
        .find(|k| k.offer.price == top.price && k.offer.merchant == top.merchant)
        .or_else(|| kept.first())
        .map(|k| k.title.clone())?;
    Some(Summary { title, stats })
}

/// An archived page that can answer a question.
#[derive(Clone, Debug)]
struct ArchiveCandidate {
    capture: Capture,
    /// The captured address asked for the cheapest first (`spos=3`).
    sorted_by_price: bool,
}

/// Captures of the first page of a search for exactly this query, nearest to `date` first
/// (the earlier one on a tie).
fn eligible_captures(query: &Query, captures: &[Capture], date: Date) -> Vec<ArchiveCandidate> {
    let mut list: Vec<ArchiveCandidate> = captures
        .iter()
        .filter(|c| c.status == 200)
        .filter(|c| query_from_url(&c.original).as_ref() == Some(query))
        .filter(|c| match query_param(&c.original, "start") {
            None => true,
            Some(start) => start.trim().parse::<u32>().is_ok_and(|s| s <= 1),
        })
        .map(|c| ArchiveCandidate {
            capture: c.clone(),
            sorted_by_price: query_param(&c.original, "spos").is_some_and(|s| s.trim() == "3"),
        })
        .collect();
    list.sort_by_key(|c| days_between(date, c.capture.date).abs());
    list
}

/// Judges a downloaded archived page: a complete first page with relevant rows, or the reason it is no use.
fn judge_archived_page(query: &Query, page: &Page, candidate: &ArchiveCandidate) -> Result<Summary, String> {
    if page.rows.is_empty() {
        return Err("the page lists no offers".to_string());
    }
    let complete = match page.shown {
        Some(shown) => shown.first == 1 && (candidate.sorted_by_price || shown.last >= shown.total),
        None => false,
    };
    if !complete {
        return Err("it is not a complete first page (not sorted by price and not the whole list), so the cheapest shop may be missing".to_string());
    }
    summarize(query, &page.rows, candidate.capture.date).ok_or_else(|| "no row matches the product".to_string())
}

#[cfg(test)]
mod tests;
