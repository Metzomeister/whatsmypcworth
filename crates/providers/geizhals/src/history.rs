//! The native price history: `POST https://<host>/api/gh0/price_history`.
//!
//! Request body `{"id":<one id>,"params":{"days":9999,"loc":"de|at|eu"}}`; `days` must be one
//! of 7, 31, 91, 183, 365, 9999 (anything else is HTTP 400) and an id array would return one
//! summed basket series, so every request asks for one product and the full range.
//!
//! Answer (research/geizhals/NOTES.md, Verification C):
//! `{"response":[[ts_ms, price|null, 1|0], ...], "meta":{"current_best":139.05|null,
//! "first_ts":1640822400, "last_ts":1797638399, "min":..., "max":..., "last_formatted":"18.12.2026"}}`
//!
//! One row per day at UTC midnight from the first listing on; `price` is the cheapest offer of
//! that day in EUR (may have many decimals) or `null` when nobody offered it; `first_ts` /
//! `last_ts` are unix seconds.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Serialize;
use wmpcw_core::ProviderError;
use wmpcw_core::provider::MAX_HISTORY_LOOKAHEAD_DAYS;
use wmpcw_model::{Date, HistoryPoint, Money};

use crate::script::json_cents;
use crate::site::Site;

/// The only `days` value that returns the whole history.
pub const ALL_DAYS: u32 = 9999;

/// How many days before a day without a price (or after the end of the series) the nearest
/// earlier priced day may lie.
const MAX_DAYS_BACK: i32 = 7;

/// A priced run of at most this many days after a long gap may be a lone outlier.
const OUTLIER_MAX_RUN_DAYS: usize = 3;

/// Minimum number of days without a price before such a run counts as an outlier.
const OUTLIER_MIN_GAP_DAYS: i32 = 30;

/// Another priced run at most this many days away with a similar price confirms a suspicious run.
const OUTLIER_CONFIRM_DAYS: i32 = 30;

/// Request body of the history endpoint.
#[derive(Debug, Serialize, PartialEq)]
pub struct HistoryRequest<'a> {
    pub id: u64,
    pub params: HistoryParams<'a>,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct HistoryParams<'a> {
    pub days: u32,
    pub loc: &'a str,
}

/// The endpoint address on `site`.
pub fn history_url(site: Site) -> String {
    format!("https://{}/api/gh0/price_history", site.host)
}

/// The request body for product `id` on `site` (whole history, the site's merchant region).
pub fn history_request(site: Site, id: u64) -> HistoryRequest<'static> {
    HistoryRequest { id, params: HistoryParams { days: ALL_DAYS, loc: site.loc } }
}

/// The daily series as Geizhals returns it.
#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    /// One entry per day, ascending, `None` = no offer that day. Prices in hundredths of EUR.
    pub days: Vec<(Date, Option<i64>)>,
    /// First day of the listing (`meta.first_ts`, else the first row).
    pub first_listed: Option<Date>,
    /// Today's best price (`meta.current_best`); `None` for products without offers now.
    pub current_best: Option<i64>,
}

/// What the series says about one day.
#[derive(Clone, Debug, PartialEq)]
pub enum DayPrice {
    /// The cheapest price recorded for `date` (which may be some days before or after
    /// the day asked for when that day has no price of its own).
    Price { date: Date, cents: i64 },
    /// The day lies before the first listing.
    NotYetListed { first_listed: Date, first_cents: Option<i64> },
    /// Nothing usable recorded for that day.
    NoData(String),
}

/// Parses an answer of the history endpoint.
pub fn parse_history(body: &str) -> Result<Series, ProviderError> {
    let value: serde_json::Value = serde_json::from_str(body.trim_start_matches('\u{feff}'))
        .map_err(|e| ProviderError::parse(format!("price history is not JSON: {e}")))?;
    if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
        return Err(ProviderError::parse(format!("price history request rejected: {error}")));
    }
    let rows = value
        .get("response")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| ProviderError::parse("price history without a `response` array"))?;
    let meta = value.get("meta");

    let mut days: Vec<(Date, Option<i64>)> = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(row) = row.as_array() else { continue };
        let Some(date) = row.first().and_then(serde_json::Value::as_i64).and_then(day_of_millis) else { continue };
        let flag = row.get(2).and_then(serde_json::Value::as_i64);
        let price = row.get(1).and_then(json_cents).filter(|c| *c > 0 && flag != Some(0));
        days.push((date, price));
    }
    if days.is_empty() && !rows.is_empty() {
        return Err(ProviderError::parse("price history rows have no readable timestamps"));
    }
    days.sort_by_key(|(d, _)| *d);
    days.dedup_by_key(|(d, _)| *d);
    let current_best = meta.and_then(|m| m.get("current_best")).and_then(json_cents).filter(|c| *c > 0);
    drop_lone_outliers(&mut days, current_best);

    let meta_day =
        |name: &str| meta.and_then(|m| m.get(name)).and_then(serde_json::Value::as_i64).and_then(day_of_seconds);
    let first_listed = meta_day("first_ts").or_else(|| days.first().map(|(d, _)| *d));
    Ok(Series { days, first_listed, current_best })
}

fn day_of_millis(ms: i64) -> Option<Date> {
    Some(Timestamp::from_millisecond(ms).ok()?.to_zoned_datetime(TimeZone::UTC).date())
}

fn day_of_seconds(s: i64) -> Option<Date> {
    Some(Timestamp::from_second(s).ok()?.to_zoned_datetime(TimeZone::UTC).date())
}

impl Series {
    /// The series without days lacking an offer, reduced to the days on which the price
    /// changed, plus the first and the last priced day.
    pub fn compact(&self, currency: wmpcw_model::Currency) -> Vec<HistoryPoint> {
        let priced: Vec<(Date, i64)> = self.days.iter().filter_map(|(d, p)| p.map(|p| (*d, p))).collect();
        let mut points: Vec<HistoryPoint> = Vec::new();
        let mut last_kept: Option<i64> = None;
        for (date, cents) in &priced {
            if last_kept != Some(*cents) {
                points.push(HistoryPoint { date: *date, lowest: Money::new(*cents, currency) });
                last_kept = Some(*cents);
            }
        }
        if let Some((date, cents)) = priced.last()
            && points.last().map(|p| p.date) != Some(*date)
        {
            points.push(HistoryPoint { date: *date, lowest: Money::new(*cents, currency) });
        }
        points
    }

    /// The price on `date`.
    ///
    /// * a day of the series with a price -> that price;
    /// * a day without a price (null row or gap) -> the nearest earlier priced day at most
    ///   `MAX_DAYS_BACK` days back, else the first priced day at most
    ///   `MAX_HISTORY_LOOKAHEAD_DAYS` days after it; the result carries that real day;
    /// * before the first listing -> the first priced day when it is within the look-ahead,
    ///   else `NotYetListed` (with the first recorded price when it lies within 31 days of the
    ///   listing date);
    /// * after the last day of the series the same look-back applies, also for products without
    ///   offers now; more than `MAX_DAYS_BACK` days after it -> `NoData`.
    pub fn price_on(&self, date: Date) -> DayPrice {
        let first_priced = self.days.iter().find_map(|(d, p)| p.map(|p| (*d, p)));
        if let Some(first_listed) = self.first_listed
            && date < first_listed
        {
            if let Some((d, cents)) = first_priced
                && (d - date).get_days() <= MAX_HISTORY_LOOKAHEAD_DAYS
            {
                return DayPrice::Price { date: d, cents };
            }
            let first_cents = first_priced.filter(|(d, _)| (*d - first_listed).get_days().abs() <= 31).map(|(_, p)| p);
            return DayPrice::NotYetListed { first_listed, first_cents };
        }
        let Some(&(last_day, _)) = self.days.last() else {
            return DayPrice::NoData("Geizhals has no price history for this product".into());
        };
        if (date - last_day).get_days() > MAX_DAYS_BACK {
            return DayPrice::NoData(format!("Geizhals recorded no price after {last_day}"));
        }
        // `at` = number of rows on or before `date`.
        let at = self.days.partition_point(|(d, _)| *d <= date);
        let back = self.days[..at]
            .iter()
            .rev()
            .take_while(|(d, _)| (date - *d).get_days() <= MAX_DAYS_BACK)
            .find_map(|(d, p)| p.map(|p| (*d, p)));
        if let Some((d, cents)) = back {
            return DayPrice::Price { date: d, cents };
        }
        let ahead = self.days[at..]
            .iter()
            .take_while(|(d, _)| (*d - date).get_days() <= MAX_HISTORY_LOOKAHEAD_DAYS)
            .find_map(|(d, p)| p.map(|p| (*d, p)));
        match ahead {
            Some((d, cents)) => DayPrice::Price { date: d, cents },
            None => DayPrice::NoData(format!("no shop offered the product on Geizhals around {date}")),
        }
    }
}

/// Nulls a short priced run that follows a long gap and sits far from the prices before the
/// gap (a lone marketplace offer for a product that is no longer sold normally).
///
/// A run that something confirms is kept, because the price level has really changed: another
/// priced run at most `OUTLIER_CONFIRM_DAYS` away with a similar price, or, for a run that
/// reaches the end of the series, a similar `current_best`.
fn drop_lone_outliers(days: &mut [(Date, Option<i64>)], current_best: Option<i64>) {
    let runs = priced_runs(days);
    let mut last_kept: Option<usize> = None;
    for (n, run) in runs.iter().enumerate() {
        if let Some(p) = last_kept
            && run.end - run.start <= OUTLIER_MAX_RUN_DAYS
            && (days[run.start].0 - days[p].0).get_days() - 1 >= OUTLIER_MIN_GAP_DAYS
        {
            let reference = median(days[..=p].iter().rev().filter_map(|(_, c)| *c).take(30).collect());
            let far = days[run.start..run.end].iter().all(|(_, c)| c.is_some_and(|c| !similar(c, reference)));
            // Runs are ascending and do not overlap, so one of the two distances is negative.
            let confirmed_by_run = runs.iter().enumerate().any(|(m, other)| {
                let after = (days[other.start].0 - days[run.end - 1].0).get_days();
                let before = (days[run.start].0 - days[other.end - 1].0).get_days();
                m != n && after.max(before) <= OUTLIER_CONFIRM_DAYS && similar(run.median, other.median)
            });
            let confirmed_today = run.end == days.len() && current_best.is_some_and(|best| similar(run.median, best));
            if far && !confirmed_by_run && !confirmed_today {
                for row in &mut days[run.start..run.end] {
                    row.1 = None;
                }
                continue;
            }
        }
        last_kept = Some(run.end - 1);
    }
}

/// Consecutive rows with a price: `start..end` and their median price.
struct PricedRun {
    start: usize,
    end: usize,
    median: i64,
}

fn priced_runs(days: &[(Date, Option<i64>)]) -> Vec<PricedRun> {
    let mut runs = Vec::new();
    let mut i = 0;
    while i < days.len() {
        if days[i].1.is_none() {
            i += 1;
            continue;
        }
        let start = i;
        while i < days.len() && days[i].1.is_some() {
            i += 1;
        }
        let prices = days[start..i].iter().filter_map(|(_, c)| *c).collect();
        runs.push(PricedRun { start, end: i, median: median(prices) });
    }
    runs
}

/// The (upper) median of a non-empty list.
fn median(mut prices: Vec<i64>) -> i64 {
    prices.sort_unstable();
    prices[prices.len() / 2]
}

/// `true` when neither price is more than twice the other.
fn similar(a: i64, b: i64) -> bool {
    a <= 2 * b && b <= 2 * a
}
