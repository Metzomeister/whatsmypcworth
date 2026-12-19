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
use wmpcw_model::{Date, HistoryPoint, Money};

use crate::script::json_cents;
use crate::site::Site;

/// The only `days` value that returns the whole history.
pub const ALL_DAYS: u32 = 9999;

/// How many days after the end of the series a requested day may lie and still get the last
/// recorded price (the series ends with yesterday; "today" is not in it yet).
const MAX_DAYS_AFTER_SERIES: i32 = 2;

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
    /// The cheapest price recorded for `date` (which may be up to two days before the day
    /// asked for when that day is after the end of the series).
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

    let meta_day =
        |name: &str| meta.and_then(|m| m.get(name)).and_then(serde_json::Value::as_i64).and_then(day_of_seconds);
    let first_listed = meta_day("first_ts").or_else(|| days.first().map(|(d, _)| *d));
    let current_best = meta.and_then(|m| m.get("current_best")).and_then(json_cents).filter(|c| *c > 0);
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
    /// * before the first listing -> `NotYetListed` (with the first recorded price when it lies
    ///   within 31 days of the listing date);
    /// * a day of the series with a price -> that price; a day without offers -> `NoData`;
    /// * up to two days after the last day of the series, while the product is still offered
    ///   -> the last recorded price;
    /// * anything else -> `NoData`.
    pub fn price_on(&self, date: Date) -> DayPrice {
        if let Some(first_listed) = self.first_listed
            && date < first_listed
        {
            let first_cents = self
                .days
                .iter()
                .find_map(|(d, p)| p.map(|p| (*d, p)))
                .filter(|(d, _)| (*d - first_listed).get_days().abs() <= 31)
                .map(|(_, p)| p);
            return DayPrice::NotYetListed { first_listed, first_cents };
        }
        let Some(&(last_day, last_price)) = self.days.last() else {
            return DayPrice::NoData("Geizhals has no price history for this product".into());
        };
        match self.days.binary_search_by_key(&date, |(d, _)| *d) {
            Ok(i) => match self.days.get(i) {
                Some((d, Some(cents))) => DayPrice::Price { date: *d, cents: *cents },
                _ => DayPrice::NoData(format!("no shop offered the product on Geizhals on {date}")),
            },
            Err(_) if date > last_day => {
                let gap = (date - last_day).get_days();
                match last_price {
                    Some(cents) if self.current_best.is_some() && gap <= MAX_DAYS_AFTER_SERIES => {
                        DayPrice::Price { date: last_day, cents }
                    }
                    _ => DayPrice::NoData(format!("Geizhals recorded no price after {last_day}")),
                }
            }
            Err(_) => DayPrice::NoData(format!("Geizhals recorded no price for {date}")),
        }
    }
}
