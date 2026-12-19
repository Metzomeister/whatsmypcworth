//! Exchange rates: today's rates from `open.er-api.com`, past days from the ECB history, and past days
//! of currencies the ECB does not publish (TWD, AED, ...) from the daily fawazahmed0 snapshots.

use crate::ecb::EcbTable;
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use serde::Deserialize;
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::Mutex;
use wmpcw_core::{Http, HttpError, Request};
use wmpcw_model::Currency;

/// The ECB's history since 1999 as one zip file (about 650 kB).
const ECB_ZIP_URL: &str = "https://www.ecb.europa.eu/stats/eurofxref/eurofxref-hist.zip";
/// Today's rates for about 160 currencies, USD based, updated once a day.
const LATEST_URL: &str = "https://open.er-api.com/v6/latest/USD";
/// One day's rates (EUR based, lower-case codes, ~300 currencies incl. TWD) as a dated npm release on
/// jsDelivr; `{date}` is `YYYY-MM-DD`. Releases exist for every calendar day from [`DAILY_FIRST_DAY`] on;
/// other days answer 404.
const DAILY_URL: &str = "https://cdn.jsdelivr.net/npm/@fawazahmed0/currency-api@{date}/v1/currencies/eur.json";
/// First day of the ECB history (the euro's first business day).
const ECB_FIRST_DAY: Date = jiff::civil::date(1999, 1, 4);
/// First day with a dated fawazahmed0 release (earlier ones answer 404, see the research notes).
const DAILY_FIRST_DAY: Date = jiff::civil::date(2024, 3, 2);
/// Days kept in memory from the daily source (a few hundred bytes each; the user looks at a handful).
const DAILY_MEMORY: usize = 64;

/// How long a download of the ECB history stays valid when recent days matter (the ECB publishes ~16:00 CET).
const ECB_RECENT_TTL: Duration = Duration::from_secs(12 * 60 * 60);
/// ... and when only days long gone are asked for (they never change).
const ECB_HISTORIC_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Disk-cache lifetime of a dated daily file: it never changes.
const DAILY_TTL: Duration = ECB_HISTORIC_TTL;
/// How long today's rates stay valid. The service updates once every 24 hours and asks clients not to
/// request more often than that.
const LATEST_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// After a failed download nothing is requested again for this long (an offline machine must not
/// make every conversion wait for a time-out).
const FAILURE_BACKOFF: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum FxError {
    #[error("no exchange rate for {from}->{to} on {date:?}")]
    NoRate { from: Currency, to: Currency, date: Option<Date> },
    #[error(transparent)]
    Http(#[from] HttpError),
    #[error("unexpected exchange-rate data: {0}")]
    Parse(String),
}

/// An exchange rate and the day it is from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FxRate {
    /// Units of the target currency per one unit of the source currency.
    pub rate: f64,
    /// Day the rate was fixed (the last business day on or before the requested day).
    pub date: Date,
}

/// Exchange rates, current and historical. Cheap to clone; keeps downloaded tables in memory.
///
/// * Today (`date` is `None`, or not before today): `open.er-api.com`, about 160 currencies, one
///   1.7 kB request per day. If that fails, the newest ECB row.
/// * A past day: the ECB history (about 30 currencies of the euro reference rates, 1999-01-04 on), one
///   650 kB download kept in memory for all conversions. Weekends and holidays use the last earlier
///   business day (at most 7 days back).
/// * A past day for a currency the ECB does not publish (TWD, AED, SAR, VND, ...): the dated daily
///   snapshot of the fawazahmed0 currency API (one ~15 kB request per day asked for), which exists from
///   2024-03-02 on. Earlier days have no key-less source: [`FxError::NoRate`].
///
/// Rates are crossed through the euro, so `USD -> JPY` on a past day is `JPY per EUR / USD per EUR`.
#[derive(Clone)]
pub struct Fx {
    http: Http,
    inner: Arc<Inner>,
}

struct Inner {
    endpoints: Endpoints,
    ecb: Mutex<Slot<EcbTable>>,
    latest: Mutex<Slot<Rates>>,
    daily: Mutex<DailySlot>,
}

/// Where the data comes from (replaced by a local server in tests).
#[derive(Clone, Debug)]
pub(crate) struct Endpoints {
    pub ecb_zip: String,
    pub latest: String,
    /// URL template with `{date}`.
    pub daily: String,
    pub failure_backoff: Duration,
}

impl Default for Endpoints {
    fn default() -> Self {
        Endpoints {
            ecb_zip: ECB_ZIP_URL.into(),
            latest: LATEST_URL.into(),
            daily: DAILY_URL.into(),
            failure_backoff: FAILURE_BACKOFF,
        }
    }
}

/// Daily snapshots already asked for: `None` = the source has no file for that day.
#[derive(Default)]
struct DailySlot {
    days: HashMap<Date, Option<Arc<Rates>>>,
    failed: Option<(Instant, String)>,
}

/// A downloaded table and when the server produced it (a disk-cache hit keeps the original time).
struct Loaded<T> {
    value: T,
    fetched_at: SystemTime,
}

impl<T> Loaded<T> {
    fn age(&self) -> Duration {
        SystemTime::now().duration_since(self.fetched_at).unwrap_or(Duration::ZERO)
    }
}

/// One shared table plus the memory of the last failed attempt.
struct Slot<T> {
    loaded: Option<Arc<Loaded<T>>>,
    failed: Option<(Instant, String)>,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Slot { loaded: None, failed: None }
    }
}

impl Fx {
    pub fn new(http: Http) -> Self {
        Self::with_endpoints(http, Endpoints::default())
    }

    pub(crate) fn with_endpoints(http: Http, endpoints: Endpoints) -> Self {
        Fx {
            http,
            inner: Arc::new(Inner {
                endpoints,
                ecb: Mutex::new(Slot::default()),
                latest: Mutex::new(Slot::default()),
                daily: Mutex::new(DailySlot::default()),
            }),
        }
    }

    /// Rate `from` -> `to` on `date` (`None` = latest). Same currency -> rate 1.0 without I/O.
    ///
    /// A `date` of today or later also gives the latest rate (its [`FxRate::date`] says which day that is).
    pub async fn rate(&self, from: Currency, to: Currency, date: Option<Date>) -> Result<FxRate, FxError> {
        let today = today();
        if from == to {
            return Ok(FxRate { rate: 1.0, date: date.unwrap_or(today) });
        }
        match date {
            Some(day) if day < today => self.historical(from, to, day).await,
            _ => self.latest(from, to).await,
        }
    }

    /// A past day: the ECB history, else (from 2024-03-02 on) the daily snapshot of that day.
    async fn historical(&self, from: Currency, to: Currency, day: Date) -> Result<FxRate, FxError> {
        let no_rate = || FxError::NoRate { from, to, date: Some(day) };
        if day < ECB_FIRST_DAY {
            // Nothing to download: no source goes back before the euro.
            return Err(no_rate());
        }
        let ecb = self.ecb_table(Some(day)).await;
        if let Ok(table) = &ecb
            && let Some((rate, date)) = table.value.lookup(from, to, day)
        {
            return Ok(FxRate { rate, date });
        }
        if day >= DAILY_FIRST_DAY {
            match self.daily_rates(day).await {
                Ok(Some(rates)) => {
                    if let Some(rate) = rates.rate(from, to) {
                        return Ok(rate);
                    }
                }
                Ok(None) => {}
                // The ECB table was there but lacks the pair; the second source could not be asked.
                Err(err) if ecb.is_ok() => return Err(err),
                Err(err) => log::debug!("daily exchange rates are unavailable: {err}"),
            }
        }
        match ecb {
            Ok(_) => Err(no_rate()),
            Err(err) => Err(err),
        }
    }

    /// The daily snapshot of `day` (`None` when the source has none), downloaded once per day asked for.
    async fn daily_rates(&self, day: Date) -> Result<Option<Arc<Rates>>, FxError> {
        let mut slot = self.inner.daily.lock().await;
        if let Some(known) = slot.days.get(&day) {
            return Ok(known.clone());
        }
        if let Some((at, message)) = &slot.failed
            && at.elapsed() < self.inner.endpoints.failure_backoff
        {
            return Err(HttpError::Network {
                url: self.inner.endpoints.daily.clone(),
                message: format!("not asked again, the last attempt failed: {message}"),
            }
            .into());
        }
        let url = self.inner.endpoints.daily.replace("{date}", &day.to_string());
        // NOTE(terms): fawazahmed0/currency-api is free and key-less (CC0 data) served from the jsDelivr CDN.
        let fetch = |refresh: bool| Request::get(url.as_str()).cache_for(DAILY_TTL).refresh(refresh);
        let rates = match self.download(fetch, Rates::parse_daily).await {
            Ok(loaded) => {
                let rates = loaded.value;
                // A file for another day than asked (or from after it) must not stand in for it.
                let fits = rates.date <= day && day.since(rates.date).is_ok_and(|s| s.get_days() <= 7);
                fits.then(|| Arc::new(rates))
            }
            Err(FxError::Http(HttpError::Status { status: 404, .. })) => None,
            Err(err) => {
                slot.failed = Some((Instant::now(), err.to_string()));
                return Err(err);
            }
        };
        slot.failed = None;
        if slot.days.len() >= DAILY_MEMORY {
            slot.days.clear();
        }
        slot.days.insert(day, rates.clone());
        Ok(rates)
    }

    /// The newest rate: today's service, then the newest ECB row.
    async fn latest(&self, from: Currency, to: Currency) -> Result<FxRate, FxError> {
        match self.latest_table().await {
            Ok(latest) => {
                if let Some(rate) = latest.value.rate(from, to) {
                    return Ok(rate);
                }
            }
            Err(err) => log::debug!("today's exchange rates are unavailable: {err}"),
        }
        let table = self.ecb_table(None).await?;
        let newest = table.value.newest().ok_or_else(|| FxError::Parse("the ECB history is empty".into()))?;
        match table.value.lookup(from, to, newest) {
            Some((rate, date)) => Ok(FxRate { rate, date }),
            None => Err(FxError::NoRate { from, to, date: None }),
        }
    }

    /// The ECB history, downloaded once and shared. `wanted` is the day the caller needs (`None` = newest).
    async fn ecb_table(&self, wanted: Option<Date>) -> Result<Arc<Loaded<EcbTable>>, FxError> {
        let ttl = ecb_disk_ttl(wanted, today());
        let usable = |t: &Loaded<EcbTable>| {
            // A table that is not old has the newest data there is; an old one still holds every day it contains.
            t.age() < ECB_RECENT_TTL || wanted.is_some_and(|day| t.value.newest().is_some_and(|newest| day <= newest))
        };
        let url = self.inner.endpoints.ecb_zip.clone();
        load(&self.inner.ecb, self.inner.endpoints.failure_backoff, &url, usable, || async {
            let fetch = |refresh: bool| Request::get(url.as_str()).cache_for(ttl).refresh(refresh);
            self.download(fetch, EcbTable::from_zip).await
        })
        .await
    }

    /// Today's rates, downloaded at most once a day and shared.
    async fn latest_table(&self) -> Result<Arc<Loaded<Rates>>, FxError> {
        let url = self.inner.endpoints.latest.clone();
        load(
            &self.inner.latest,
            self.inner.endpoints.failure_backoff,
            &url,
            |t| t.age() < LATEST_TTL,
            || async {
                // NOTE(terms): exchangerate-api.com's open endpoint asks for at most one request per update
                // interval (24 h) and for attribution ("Rates By Exchange Rate API"); the UI must show that.
                let fetch = |refresh: bool| Request::get(url.as_str()).cache_for(LATEST_TTL).refresh(refresh);
                self.download(fetch, Rates::parse_latest).await
            },
        )
        .await
    }

    /// Downloads and parses. When a *cached* answer does not parse (an error page that was cached as
    /// 2xx), it is fetched once more bypassing the cache.
    async fn download<T: Send + 'static>(
        &self,
        request: impl Fn(bool) -> Request,
        parse: fn(&[u8]) -> Result<T, FxError>,
    ) -> Result<Loaded<T>, FxError> {
        let mut refresh = false;
        loop {
            let response = self.http.send(request(refresh)).await?.ok()?;
            let (body, fetched_at, from_cache) = (response.body, response.fetched_at, response.from_cache);
            // Unzipping and parsing take a few milliseconds: keep them off the async workers.
            let parsed = match tokio::task::spawn_blocking(move || parse(&body)).await {
                Ok(parsed) => parsed,
                Err(err) => Err(FxError::Parse(format!("parser task failed: {err}"))),
            };
            match parsed {
                Ok(value) => return Ok(Loaded { value, fetched_at }),
                Err(err) if from_cache && !refresh => {
                    log::debug!("cached exchange-rate file is unusable ({err}); fetching it again");
                    refresh = true;
                }
                Err(err) => return Err(err),
            }
        }
    }
}

/// Today in the user's time zone.
fn today() -> Date {
    jiff::ZonedDateTime::now().date()
}

/// How old a disk-cached copy of the ECB history may be when `wanted` is needed (`None` = the newest day).
///
/// Days long gone never change, so an old copy is fine for them - but only if it was fetched after the
/// day: a copy fetched two days later surely contains it (the ECB publishes the same afternoon). A longer
/// lifetime would let a stale copy hide the day and turn a known rate into `NoRate`.
fn ecb_disk_ttl(wanted: Option<Date>, today: Date) -> Duration {
    let Some(day) = wanted else { return ECB_RECENT_TTL };
    let days_since = day.until(today).map(|s| i64::from(s.get_days())).unwrap_or(0);
    let margin_days = u64::try_from(days_since.saturating_sub(2)).unwrap_or(0);
    Duration::from_secs(margin_days.saturating_mul(24 * 60 * 60)).clamp(ECB_RECENT_TTL, ECB_HISTORIC_TTL)
}

/// Returns the slot's table when `usable`, otherwise downloads a new one (one download for all
/// concurrent callers). A failed download falls back to an older table; after a failure nothing is
/// requested again for `backoff`.
async fn load<T, F, Fut>(
    slot: &Mutex<Slot<T>>,
    backoff: Duration,
    url: &str,
    usable: impl Fn(&Loaded<T>) -> bool,
    download: F,
) -> Result<Arc<Loaded<T>>, FxError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Loaded<T>, FxError>>,
{
    let mut slot = slot.lock().await;
    if let Some(loaded) = &slot.loaded
        && usable(loaded)
    {
        return Ok(loaded.clone());
    }
    if let Some((at, message)) = &slot.failed
        && at.elapsed() < backoff
    {
        return match &slot.loaded {
            Some(old) => Ok(old.clone()),
            None => Err(HttpError::Network {
                url: url.to_string(),
                message: format!("not asked again, the last attempt failed: {message}"),
            }
            .into()),
        };
    }
    match download().await {
        Ok(loaded) => {
            let loaded = Arc::new(loaded);
            slot.loaded = Some(loaded.clone());
            slot.failed = None;
            Ok(loaded)
        }
        Err(err) => {
            log::warn!("exchange-rate download failed: {err}");
            slot.failed = Some((Instant::now(), err.to_string()));
            match &slot.loaded {
                Some(old) => Ok(old.clone()),
                None => Err(err),
            }
        }
    }
}

/// One day's rates: units of each currency per one unit of a base currency.
#[derive(Debug)]
pub(crate) struct Rates {
    per_base: HashMap<Currency, f64>,
    date: Date,
}

impl Rates {
    /// Parses the `open.er-api.com/v6/latest/USD` answer (base USD, upper-case codes).
    pub fn parse_latest(body: &[u8]) -> Result<Rates, FxError> {
        #[derive(Deserialize)]
        struct Answer {
            result: Option<String>,
            time_last_update_unix: Option<i64>,
            rates: Option<HashMap<String, serde_json::Value>>,
        }
        let answer: Answer = serde_json::from_slice(body).map_err(|e| FxError::Parse(format!("rates json: {e}")))?;
        if answer.result.as_deref() != Some("success") {
            return Err(FxError::Parse(format!("rates answer was {:?}, not \"success\"", answer.result)));
        }
        let rates = answer.rates.ok_or_else(|| FxError::Parse("rates answer has no \"rates\"".into()))?;
        let date = answer
            .time_last_update_unix
            .and_then(|s| Timestamp::from_second(s).ok())
            .map(|t| t.to_zoned_datetime(TimeZone::UTC).date())
            .unwrap_or_else(today);
        Self::from_map(Currency::USD, rates, date)
    }

    /// Parses a fawazahmed0 daily file: `{"date":"2024-03-02","eur":{"usd":1.0836,"twd":34.21,...}}`
    /// (base EUR, lower-case codes, crypto tokens mixed in; anything that is not a three-letter code is
    /// skipped).
    pub fn parse_daily(body: &[u8]) -> Result<Rates, FxError> {
        #[derive(Deserialize)]
        struct Answer {
            date: Option<String>,
            eur: Option<HashMap<String, serde_json::Value>>,
        }
        let answer: Answer =
            serde_json::from_slice(body).map_err(|e| FxError::Parse(format!("daily rates json: {e}")))?;
        let date = answer
            .date
            .as_deref()
            .and_then(|d| d.trim().parse::<Date>().ok())
            .ok_or_else(|| FxError::Parse("daily rates have no readable \"date\"".into()))?;
        let rates = answer.eur.ok_or_else(|| FxError::Parse("daily rates have no \"eur\" table".into()))?;
        Self::from_map(Currency::EUR, rates, date)
    }

    /// Keeps the positive, finite values of real currency codes; the base is 1.
    fn from_map(base: Currency, rates: HashMap<String, serde_json::Value>, date: Date) -> Result<Rates, FxError> {
        let mut per_base: HashMap<Currency, f64> = rates
            .into_iter()
            .filter_map(|(code, v)| Some((Currency::parse(&code)?, v.as_f64()?)))
            .filter(|(_, v)| v.is_finite() && *v > 0.0)
            .collect();
        per_base.insert(base, 1.0);
        if per_base.len() < 10 {
            return Err(FxError::Parse(format!("rates answer has only {} usable currencies", per_base.len())));
        }
        Ok(Rates { per_base, date })
    }

    /// `from` -> `to`, if the source has both currencies.
    pub fn rate(&self, from: Currency, to: Currency) -> Option<FxRate> {
        let rate = self.per_base.get(&to)? / self.per_base.get(&from)?;
        (rate.is_finite() && rate > 0.0).then_some(FxRate { rate, date: self.date })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::TestServer;
    use wmpcw_core::HttpConfig;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn d(s: &str) -> Date {
        s.parse().unwrap()
    }

    fn http() -> Http {
        let page_policy = wmpcw_core::HostPolicy { min_interval: Duration::ZERO, max_concurrent: 4 };
        Http::new(HttpConfig { page_policy, ..HttpConfig::default() }).unwrap()
    }

    fn fx(server: &TestServer) -> Fx {
        let endpoints = Endpoints {
            ecb_zip: server.url("/zip"),
            latest: server.url("/latest"),
            daily: server.url("/daily/{date}"),
            failure_backoff: Duration::from_secs(600),
        };
        Fx::with_endpoints(http(), endpoints)
    }

    /// A server with the ECB fixture zip and today's-rates fixture.
    async fn healthy() -> TestServer {
        TestServer::start(|path, _| match path {
            "/zip" => (200, fixture("ecb-hist-trimmed.zip")),
            "/latest" => (200, fixture("er-api-usd.json")),
            _ => (404, b"not found".to_vec()),
        })
        .await
    }

    #[test]
    fn latest_json_parses() {
        let latest = Rates::parse_latest(&fixture("er-api-usd.json")).unwrap();
        assert_eq!(latest.date, d("2026-12-19"));
        let twd = latest.rate(Currency::USD, Currency::TWD).unwrap();
        assert_eq!((twd.rate, twd.date), (33.11588, d("2026-12-19")));
        let eur_usd = latest.rate(Currency::EUR, Currency::USD).unwrap();
        assert!((eur_usd.rate - 1.0 / 0.935268).abs() < 1e-12);
        let eur_jpy = latest.rate(Currency::EUR, Currency::JPY).unwrap();
        assert!((eur_jpy.rate - 161.702652 / 0.935268).abs() < 1e-9);
        assert!(latest.rate(Currency::USD, Currency::from_code(*b"XYZ")).is_none());
    }

    #[test]
    fn latest_json_errors() {
        for body in [
            &b""[..],
            b"<html>429</html>",
            br#"{"result":"error","error-type":"quota-reached"}"#,
            br#"{"result":"success"}"#,
            br#"{"result":"success","rates":{"EUR":0.9}}"#,
        ] {
            assert!(matches!(Rates::parse_latest(body), Err(FxError::Parse(_))), "{:?}", String::from_utf8_lossy(body));
        }
    }

    #[tokio::test]
    async fn same_currency_needs_no_network() {
        let fx = Fx::with_endpoints(
            http(),
            Endpoints {
                ecb_zip: "http://127.0.0.1:1/zip".into(),
                latest: "http://127.0.0.1:1/l".into(),
                ..Default::default()
            },
        );
        let r = fx.rate(Currency::EUR, Currency::EUR, Some(d("2021-06-18"))).await.unwrap();
        assert_eq!((r.rate, r.date), (1.0, d("2021-06-18")));
        let r = fx.rate(Currency::TWD, Currency::TWD, None).await.unwrap();
        assert_eq!((r.rate, r.date), (1.0, today()));
        assert_eq!(fx.http.stats().network_requests, 0);
    }

    #[tokio::test]
    async fn past_day_from_the_ecb_history() {
        let server = healthy().await;
        let fx = fx(&server);
        let r = fx.rate(Currency::EUR, Currency::USD, Some(d("2021-06-18"))).await.unwrap();
        assert_eq!((r.rate, r.date), (1.1898, d("2021-06-18")));
        let r = fx.rate(Currency::USD, Currency::JPY, Some(d("2021-06-18"))).await.unwrap();
        assert!((r.rate - 131.12 / 1.1898).abs() < 1e-9);
        // Sunday -> Friday.
        let r = fx.rate(Currency::EUR, Currency::CNY, Some(d("2021-06-20"))).await.unwrap();
        assert_eq!((r.rate, r.date), (7.6619, d("2021-06-18")));
        // Easter 2021.
        let r = fx.rate(Currency::EUR, Currency::USD, Some(d("2021-04-05"))).await.unwrap();
        assert_eq!(r.date, d("2021-04-01"));
    }

    #[tokio::test]
    async fn past_day_errors_are_no_rate() {
        let server = healthy().await;
        let fx = fx(&server);
        let day = d("2021-06-18");
        // Currency the ECB does not publish.
        let err = fx.rate(Currency::USD, Currency::TWD, Some(day)).await.unwrap_err();
        assert!(matches!(err, FxError::NoRate { from: Currency::USD, to: Currency::TWD, date: Some(x) } if x == day));
        // Before the euro.
        let early = d("1998-12-31");
        let err = fx.rate(Currency::EUR, Currency::USD, Some(early)).await.unwrap_err();
        assert!(matches!(err, FxError::NoRate { date: Some(x), .. } if x == early));
        // Currency not yet published on that day (CNY before 2005-04-01).
        let err = fx.rate(Currency::EUR, Currency::CNY, Some(d("2005-03-01"))).await.unwrap_err();
        assert!(matches!(err, FxError::NoRate { .. }));
        // The error text names the pair and the day.
        assert!(err.to_string().contains("EUR->CNY"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn twenty_conversions_cost_one_download() {
        let server = healthy().await;
        let fx = fx(&server);
        let mut tasks = Vec::new();
        for i in 0..20u32 {
            let fx = fx.clone();
            tasks.push(tokio::spawn(async move {
                // Friday, Saturday, Sunday: all answered from the same row.
                let day = d("2021-06-18").checked_add(jiff::Span::new().days(i64::from(i) % 3)).unwrap();
                fx.rate(Currency::EUR, Currency::USD, Some(day)).await
            }));
        }
        for task in tasks {
            assert!(task.await.unwrap().is_ok());
        }
        assert_eq!(server.hits("/zip"), 1);
        assert_eq!(fx.http.stats().network_requests, 1);
    }

    #[tokio::test]
    async fn latest_comes_from_the_daily_service_and_is_downloaded_once() {
        let server = healthy().await;
        let fx = fx(&server);
        let r = fx.rate(Currency::USD, Currency::TWD, None).await.unwrap();
        assert_eq!((r.rate, r.date), (33.11588, d("2026-12-19")));
        let r = fx.rate(Currency::EUR, Currency::USD, None).await.unwrap();
        assert!((r.rate - 1.0 / 0.935268).abs() < 1e-12);
        // "Today" or the future means the latest rate, too.
        let r = fx.rate(Currency::USD, Currency::TWD, Some(today())).await.unwrap();
        assert_eq!(r.rate, 33.11588);
        assert_eq!(server.hits("/latest"), 1);
        assert_eq!(server.hits("/zip"), 0, "the big history is not needed for today's rate");
    }

    #[tokio::test]
    async fn latest_falls_back_to_the_newest_ecb_row() {
        let server = TestServer::start(|path, _| match path {
            "/zip" => (200, fixture("ecb-hist-trimmed.zip")),
            _ => (503, b"down".to_vec()),
        })
        .await;
        let fx = fx(&server);
        let r = fx.rate(Currency::EUR, Currency::USD, None).await.unwrap();
        assert_eq!((r.rate, r.date), (1.0704, d("2026-12-18")));
        // TWD is in neither source: no rate, and it says so.
        let err = fx.rate(Currency::USD, Currency::TWD, None).await.unwrap_err();
        assert!(matches!(err, FxError::NoRate { date: None, .. }));
    }

    #[tokio::test]
    async fn nothing_reachable_is_an_http_error_and_is_not_retried_at_once() {
        let server = TestServer::start(|_, _| (500, b"oops".to_vec())).await;
        let fx = fx(&server);
        let err = fx.rate(Currency::EUR, Currency::USD, Some(d("2021-06-18"))).await.unwrap_err();
        assert!(matches!(err, FxError::Http(_)), "{err:?}");
        let hits = server.hits("/zip");
        assert!(hits >= 1);
        let err = fx.rate(Currency::EUR, Currency::JPY, Some(d("2021-06-18"))).await.unwrap_err();
        assert!(matches!(err, FxError::Http(_)), "{err:?}");
        assert_eq!(server.hits("/zip"), hits, "no new request during the back-off");
    }

    #[tokio::test]
    async fn garbage_instead_of_the_zip_is_a_parse_error() {
        let server = TestServer::start(|_, _| (200, b"<html>maintenance</html>".to_vec())).await;
        let err = fx(&server).rate(Currency::EUR, Currency::USD, Some(d("2021-06-18"))).await.unwrap_err();
        assert!(matches!(err, FxError::Parse(_)), "{err:?}");
    }

    #[tokio::test]
    async fn a_cached_error_page_is_fetched_again() {
        let dir = tempfile::tempdir().unwrap();
        let server = TestServer::start(|_, n| {
            if n == 0 { (200, b"<html>maintenance</html>".to_vec()) } else { (200, fixture("ecb-hist-trimmed.zip")) }
        })
        .await;
        let page_policy = wmpcw_core::HostPolicy { min_interval: Duration::ZERO, max_concurrent: 4 };
        let http =
            Http::new(HttpConfig { page_policy, cache_dir: Some(dir.path().to_path_buf()), ..HttpConfig::default() })
                .unwrap();
        let endpoints = Endpoints { ecb_zip: server.url("/zip"), latest: server.url("/latest"), ..Default::default() };
        // First run: the server answers with an error page that the disk cache keeps (it was 200).
        let first =
            Fx::with_endpoints(http.clone(), Endpoints { failure_backoff: Duration::ZERO, ..endpoints.clone() });
        assert!(first.rate(Currency::EUR, Currency::USD, Some(d("2021-06-18"))).await.is_err());
        // Second run: the cached page does not parse, the file is fetched again.
        let second = Fx::with_endpoints(http, Endpoints { failure_backoff: Duration::ZERO, ..endpoints });
        let r = second.rate(Currency::EUR, Currency::USD, Some(d("2021-06-18"))).await.unwrap();
        assert_eq!(r.rate, 1.1898);
        assert_eq!(server.hits("/zip"), 2);
    }

    /// The ECB fixture plus the fawazahmed0 file of 2024-03-02, served for every `/daily/` day asked.
    async fn with_daily(daily_status: u16) -> TestServer {
        TestServer::start(move |path, _| match path {
            "/zip" => (200, fixture("ecb-hist-trimmed.zip")),
            "/latest" => (200, fixture("er-api-usd.json")),
            p if p.starts_with("/daily/") => {
                if daily_status == 200 {
                    (200, fixture("fawaz-eur-2024-03-02.json"))
                } else {
                    (daily_status, b"Couldn't find the requested release version".to_vec())
                }
            }
            _ => (404, b"not found".to_vec()),
        })
        .await
    }

    #[test]
    fn daily_json_parses() {
        let rates = Rates::parse_daily(&fixture("fawaz-eur-2024-03-02.json")).unwrap();
        assert_eq!(rates.date, d("2024-03-02"));
        // Lower-case codes, EUR base: one euro is 1.08363285 USD and 34.21683536 TWD that day.
        let eur_twd = rates.rate(Currency::EUR, Currency::TWD).unwrap();
        assert_eq!(eur_twd.rate, 34.21683536);
        let usd_twd = rates.rate(Currency::USD, Currency::TWD).unwrap();
        assert!((usd_twd.rate - 34.21683536 / 1.08363285).abs() < 1e-9);
        // Plausibility: the USD/TWD rate was about 31.6 in early March 2024.
        assert!((31.0..32.5).contains(&usd_twd.rate), "{}", usd_twd.rate);
        // Crypto "codes" such as "1inch" or "$myro" are not currencies.
        assert!(rates.per_base.keys().all(|c| c.code().bytes().all(|b| b.is_ascii_uppercase())));
    }

    #[test]
    fn daily_json_errors() {
        for body in [
            &b""[..],
            b"Couldn't find the requested release version 2021-06-18.",
            br#"{"eur":{"usd":1.08}}"#,
            br#"{"date":"2024-03-02"}"#,
            br#"{"date":"yesterday","eur":{"usd":1.08}}"#,
            br#"{"date":"2024-03-02","eur":{"usd":1.08,"twd":34.2}}"#,
        ] {
            assert!(matches!(Rates::parse_daily(body), Err(FxError::Parse(_))), "{:?}", String::from_utf8_lossy(body));
        }
        // A null or text value is skipped, not fatal.
        let mut body = String::from(r#"{"date":"2024-03-02","eur":{"usd":null,"twd":"x""#);
        for code in ["aud", "cad", "chf", "cny", "gbp", "jpy", "krw", "sek", "nok", "dkk"] {
            body.push_str(&format!(r#","{code}":1.5"#));
        }
        body.push_str("}}");
        let rates = Rates::parse_daily(body.as_bytes()).unwrap();
        assert!(rates.rate(Currency::EUR, Currency::USD).is_none());
        assert!(rates.rate(Currency::EUR, Currency::JPY).is_some());
    }

    #[tokio::test]
    async fn past_day_of_a_non_ecb_currency_comes_from_the_daily_file() {
        let server = with_daily(200).await;
        let fx = fx(&server);
        let day = d("2024-03-02");
        let r = fx.rate(Currency::USD, Currency::TWD, Some(day)).await.unwrap();
        assert!((r.rate - 34.21683536 / 1.08363285).abs() < 1e-9);
        assert_eq!(r.date, day);
        // Second conversion of the same day: no new request.
        let r = fx.rate(Currency::TWD, Currency::EUR, Some(day)).await.unwrap();
        assert!((r.rate - 1.0 / 34.21683536).abs() < 1e-12);
        assert_eq!(server.hits("/daily/2024-03-02"), 1);
        // ECB currencies on an ECB day still come from the ECB, not from the daily file.
        let r = fx.rate(Currency::EUR, Currency::USD, Some(d("2021-06-18"))).await.unwrap();
        assert_eq!(r.rate, 1.1898);
    }

    #[tokio::test]
    async fn daily_source_before_its_first_day_or_missing_is_no_rate() {
        let server = with_daily(404).await;
        let fx = fx(&server);
        // Before 2024-03-02 the source is not even asked.
        let err = fx.rate(Currency::USD, Currency::TWD, Some(d("2024-03-01"))).await.unwrap_err();
        assert!(matches!(err, FxError::NoRate { date: Some(x), .. } if x == d("2024-03-01")));
        assert_eq!(server.hits("/daily/2024-03-01"), 0);
        // A day without a release (404) is NoRate, and it is not asked again.
        for _ in 0..2 {
            let err = fx.rate(Currency::USD, Currency::TWD, Some(d("2025-06-18"))).await.unwrap_err();
            assert!(matches!(err, FxError::NoRate { .. }), "{err:?}");
        }
        assert_eq!(server.hits("/daily/2025-06-18"), 1);
    }

    #[tokio::test]
    async fn a_daily_file_of_another_day_does_not_stand_in() {
        // The server answers every day with the 2024-03-02 file.
        let server = with_daily(200).await;
        let fx = fx(&server);
        // Ten days later is too far from the file's day.
        let err = fx.rate(Currency::USD, Currency::TWD, Some(d("2024-03-12"))).await.unwrap_err();
        assert!(matches!(err, FxError::NoRate { .. }), "{err:?}");
    }

    #[tokio::test]
    async fn a_failing_daily_source_is_an_http_error_with_back_off() {
        let server = with_daily(500).await;
        let fx = fx(&server);
        let err = fx.rate(Currency::USD, Currency::TWD, Some(d("2025-06-18"))).await.unwrap_err();
        assert!(matches!(err, FxError::Http(_)), "{err:?}");
        let hits = server.hits("/daily/2025-06-18");
        let err = fx.rate(Currency::USD, Currency::TWD, Some(d("2025-06-19"))).await.unwrap_err();
        assert!(matches!(err, FxError::Http(_)), "{err:?}");
        assert_eq!(server.hits("/daily/2025-06-19"), 0, "no new request during the back-off");
        assert!(hits >= 1);
    }

    #[tokio::test]
    async fn days_before_the_euro_need_no_download() {
        let server = healthy().await;
        let fx = fx(&server);
        let err = fx.rate(Currency::EUR, Currency::USD, Some(d("1998-12-31"))).await.unwrap_err();
        assert!(matches!(err, FxError::NoRate { .. }));
        assert_eq!(fx.http.stats().network_requests, 0);
    }

    #[test]
    fn a_cached_ecb_copy_is_never_older_than_the_wanted_day() {
        let today = d("2026-12-19");
        let hour = Duration::from_secs(3600);
        // Newest data and recent days: 12 hours.
        assert_eq!(ecb_disk_ttl(None, today), 12 * hour);
        assert_eq!(ecb_disk_ttl(Some(d("2026-12-18")), today), 12 * hour);
        assert_eq!(ecb_disk_ttl(Some(today), today), 12 * hour);
        assert_eq!(ecb_disk_ttl(Some(d("2027-01-05")), today), 12 * hour);
        // 20 days ago: a copy up to 18 days old surely contains that day; an older one may not.
        assert_eq!(ecb_disk_ttl(Some(d("2026-11-29")), today), 18 * 24 * hour);
        // Long gone: 30 days.
        assert_eq!(ecb_disk_ttl(Some(d("2021-06-18")), today), 30 * 24 * hour);
    }
}
