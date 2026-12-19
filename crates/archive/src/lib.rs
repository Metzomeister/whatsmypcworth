//! Web-archive access: finding and reading archived copies of product pages.
//!
//! Backed by the Internet Archive's Wayback Machine (CDX index + raw `id_` playback).
//! CONTRACT: signatures are fixed (docs/ARCHITECTURE.md, "wmpcw-archive").
//!
//! How it behaves, in short:
//!
//! * The CDX index is asked once (it folds `www.` and the scheme itself) for a window of days
//!   (`from..=to`, status 200, one row per day), 45 s timeout, one retry done by [`Http`]. The
//!   answer is cached for 30 days (6 hours when the window reaches into the last two weeks,
//!   because captures still appear for a while).
//! * [`Wayback::nearest`] asks for the whole window `[date - before, date + after]` in one query
//!   and picks locally.
//! * [`Wayback::fetch`] replays the capture with `id_` (the original bytes, no archive banner),
//!   follows redirects inside the archive, caches the page for 365 days and refuses stubs
//!   (under 2 kB) and block pages with [`ArchiveError::Parse`].
//! * The archive being offline ("Temporarily Offline" page, 5xx, time-outs, connection failures)
//!   is [`ArchiveError::Unavailable`]; a block by the archive (429, challenge) stays
//!   `Http(HttpError::Blocked)` and is never worked around.
//!
//! Politeness: the Internet Archive is a non-profit; the host policy (2 in flight, 500 ms apart)
//! and the long caches keep the load low. Nothing is fetched
//! from any host but `web.archive.org`.

mod cdx;
mod snapshot;

use cdx::{
    Match, cdx_cache_ttl, cdx_query_url, check_cdx_response, earliest_date, index_address, parse_cdx, pick_nearest,
    shift_days,
};
use std::time::Duration;
use wmpcw_core::{HostPolicy, Http, HttpError, Request, Response};
use wmpcw_model::Date;

/// The archive's address, no trailing slash.
const ARCHIVE_BASE: &str = "https://web.archive.org";
// NOTE(terms): the Internet Archive asks automated clients to stay gentle; hence this policy.
/// Host policy for the archive: at most 2 requests in flight, 500 ms between starts.
const ARCHIVE_POLICY: HostPolicy = HostPolicy { min_interval: Duration::from_millis(500), max_concurrent: 2 };
/// The index can take 20-30 s on a bad day (verified); playback takes 6-9 s.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(45);
/// A capture never changes.
const SNAPSHOT_CACHE: Duration = Duration::from_secs(365 * 24 * 3600);
/// A cached unusable answer older than this is asked for again once (see `send_checked`); a
/// younger one was just fetched (possibly by a concurrent identical request) and is not.
/// (Zero in tests, which cannot wait a minute.)
const STALE_CACHE_ENTRY: Duration = if cfg!(test) { Duration::ZERO } else { Duration::from_secs(60) };

#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    /// The archive is offline, overloaded or too slow right now (503 page, time-outs).
    #[error("the web archive is not available right now: {0}")]
    Unavailable(String),
    #[error("unexpected answer from the web archive: {0}")]
    Parse(String),
    #[error(transparent)]
    Http(#[from] HttpError),
}

/// Time-outs and connection failures mean "the archive is slow or down right now"; everything
/// else (a block, a bad status, an invalid address) is reported as it is.
fn classify(error: HttpError) -> ArchiveError {
    match error {
        HttpError::Timeout { .. } | HttpError::Network { .. } => ArchiveError::Unavailable(error.to_string()),
        other => ArchiveError::Http(other),
    }
}

/// One archived copy of a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capture {
    /// 14-digit capture time `YYYYMMDDhhmmss` (UTC).
    pub timestamp: String,
    /// The capture day (UTC).
    pub date: Date,
    /// The address exactly as it was archived (replay must use this byte for byte).
    pub original: String,
    pub status: u16,
    pub mime: String,
}

impl Capture {
    /// Address of the unmodified original bytes: `https://web.archive.org/web/{timestamp}id_/{original}`.
    pub fn raw_url(&self) -> String {
        format!("https://web.archive.org/web/{}id_/{}", self.timestamp, self.original)
    }

    /// Address a human can open in a browser: `https://web.archive.org/web/{timestamp}/{original}`.
    pub fn view_url(&self) -> String {
        format!("https://web.archive.org/web/{}/{}", self.timestamp, self.original)
    }
}

/// The content of an archived copy.
#[derive(Clone, Debug)]
pub struct ArchivedPage {
    pub capture: Capture,
    /// The original page as archived (status of the archive answer, original body and charset).
    pub response: Response,
}

/// Handle to the Wayback Machine. Cheap to clone.
#[derive(Clone)]
pub struct Wayback {
    http: Http,
    /// `https://web.archive.org`; only tests point it elsewhere.
    base: String,
}

impl Wayback {
    /// Creates the handle and sets the host policy of `web.archive.org` on `http`
    /// (2 in flight, 500 ms apart).
    pub fn new(http: Http) -> Self {
        http.set_host_policy("web.archive.org", ARCHIVE_POLICY);
        Wayback { http, base: ARCHIVE_BASE.to_string() }
    }

    /// Successful HTML captures (status 200) of exactly `url` with capture day in `from..=to`,
    /// ascending by time, at most one per day. `url` may be given with or without scheme and
    /// `www.`; both host forms are tried. An empty list means "nothing archived".
    ///
    /// One index query covers both host forms: the index folds `www.`, the scheme and letter case
    /// into one key (verified live), so asking the other form would only repeat the query. When
    /// two captures fall on one day the earlier one is kept. `from > to` gives an empty list
    /// without a request.
    pub async fn captures(&self, url: &str, from: Date, to: Date) -> Result<Vec<Capture>, ArchiveError> {
        self.query(url, from, to, Match::Exact).await
    }

    /// Like [`Wayback::captures`] but for every address starting with `url_prefix`
    /// (CDX `matchType=prefix`), at most `limit` rows. For finding the full address of a
    /// product whose path starts with a known id.
    ///
    /// Here one capture per day *and address* is kept, ascending by time. `limit` is handed to
    /// the index (which counts raw rows in its own order), and the result is cut to `limit`
    /// again after sorting. `limit == 0` gives an empty list without a request. Prefix queries
    /// are slow (7-30 s) and 504 on huge prefixes: ask with a long, specific prefix.
    pub async fn captures_by_prefix(
        &self,
        url_prefix: &str,
        from: Date,
        to: Date,
        limit: usize,
    ) -> Result<Vec<Capture>, ArchiveError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let prefix = url_prefix.trim().trim_end_matches('*');
        let mut found = self.query(prefix, from, to, Match::Prefix { limit }).await?;
        found.truncate(limit);
        Ok(found)
    }

    /// The capture closest to `date` among those at most `max_before_days` before and
    /// `max_after_days` after it. Ties prefer the earlier capture.
    ///
    /// One index query for the whole window; distance is counted in calendar days (there is at
    /// most one capture per day). `Ok(None)` means nothing archived in the window.
    pub async fn nearest(
        &self,
        url: &str,
        date: Date,
        max_before_days: u32,
        max_after_days: u32,
    ) -> Result<Option<Capture>, ArchiveError> {
        let from = shift_days(date, -i64::from(max_before_days));
        let to = shift_days(date, i64::from(max_after_days));
        let found = self.captures(url, from, to).await?;
        Ok(pick_nearest(&found, date, max_before_days, max_after_days).cloned())
    }

    /// Downloads the original bytes of a capture (cached forever - captures never change).
    ///
    /// Errors: [`ArchiveError::Unavailable`] when the archive is offline or too slow;
    /// `Http(Status 404)` when the capture cannot be replayed; [`ArchiveError::Parse`] when the
    /// answer is a stub under 2 kB or a block / captcha page.
    pub async fn fetch(&self, capture: &Capture) -> Result<ArchivedPage, ArchiveError> {
        let raw = capture.raw_url();
        let url = if self.base == ARCHIVE_BASE { raw } else { raw.replacen(ARCHIVE_BASE, &self.base, 1) };
        // Redirects (a capture that replays a 3xx, the archive's own timestamp redirects) are followed by `Http`.
        let request = Request::get(url).cache_for(SNAPSHOT_CACHE).timeout(REQUEST_TIMEOUT).retries(1).allow_status(403);
        let host = base_host(&self.base);
        // A stub or captcha page is what was archived and stays so; only a cached "offline"
        // answer is asked again.
        let (response, ()) = self.send_checked(request, false, |r| snapshot::check_snapshot(r, host)).await?;
        Ok(ArchivedPage { capture: capture.clone(), response })
    }

    /// Sends `request` and judges the answer with `check`.
    ///
    /// `Http` caches every 2xx answer, so an unusable 2xx (the offline page, or for the index an
    /// HTML page instead of the table) would otherwise be served from the cache for its whole
    /// lifetime. When such an answer comes from an older cache entry, the network is asked once
    /// more (`refresh`, which also replaces the entry). `Unavailable` always qualifies, `Parse`
    /// only when `refresh_on_parse` is set. Not a retry loop: at most one extra request, and
    /// only for a cache entry, never for a fresh answer.
    async fn send_checked<T>(
        &self,
        request: Request,
        refresh_on_parse: bool,
        check: impl Fn(&Response) -> Result<T, ArchiveError>,
    ) -> Result<(Response, T), ArchiveError> {
        let response = self.http.send(request.clone()).await.map_err(classify)?;
        let error = match check(&response) {
            Ok(value) => return Ok((response, value)),
            Err(error) => error,
        };
        let stale_entry = response.from_cache
            && response.fetched_at.elapsed().is_ok_and(|age| age >= STALE_CACHE_ENTRY)
            && (matches!(error, ArchiveError::Unavailable(_))
                || (refresh_on_parse && matches!(error, ArchiveError::Parse(_))));
        if !stale_entry {
            return Err(error);
        }
        log::debug!("archive: cached answer for {} is unusable ({error}); asking again", request.url());
        let fresh = self.http.send(request.refresh(true)).await.map_err(classify)?;
        let value = check(&fresh)?;
        Ok((fresh, value))
    }

    /// One index query for `url` over `from..=to`.
    async fn query(&self, url: &str, from: Date, to: Date, how: Match) -> Result<Vec<Capture>, ArchiveError> {
        // Nothing can be archived before the archive began: no need to ask.
        if from > to || to < earliest_date() {
            return Ok(Vec::new());
        }
        let Some(address) = index_address(url) else {
            return Err(ArchiveError::Parse(format!("no address to look up in {url:?}")));
        };
        let today = jiff::Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::UTC).date();
        let ttl = cdx_cache_ttl(to, today);
        let per_address = matches!(how, Match::Prefix { .. });
        let query = cdx_query_url(&self.base, &address, from, to, how);
        let request = Request::get(query).cache_for(ttl).timeout(REQUEST_TIMEOUT).retries(1).allow_status(403);
        let (_, found) =
            self.send_checked(request, true, |r| parse_cdx(check_cdx_response(r)?, from, to, per_address)).await?;
        Ok(found)
    }
}

/// `host` of a base address like `http://127.0.0.1:8080` (no path).
fn base_host(base: &str) -> &str {
    let rest = base.split_once("://").map_or(base, |(_, r)| r);
    let rest = rest.split('/').next().unwrap_or(rest);
    rest.split(':').next().unwrap_or(rest)
}

#[cfg(test)]
mod tests;
