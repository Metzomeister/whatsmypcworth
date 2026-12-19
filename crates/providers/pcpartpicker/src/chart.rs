//! The inline price-history chart of a product page and what it says about one day.
//!
//! ```js
//! var chart_data = [{"label":"Newegg","data":[[1734582561000,13999],[1734703254000,null],...]}, ...];
//! init_price_history_chart('#price_history', '$', chart_data, 1734582561000, 1797654561000, 33495);
//! ```
//!
//! One series per merchant (Amazon is never part of it), points `[ms since epoch (UTC), price in
//! hundredths | null]`. The value is the item price after promotions (base - promo, without
//! shipping). Each series is a step function: a price holds from its time until the next point;
//! `null` means the merchant had no offer from then on. The window is 120 days by default and
//! 730 days with `?history_days=730`; every series starts with a point at the window start that
//! carries the value valid at that moment. Pages before 2019-04 call the variable `phistmulti`
//! (same content, no window arguments).

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Deserialize;
use serde_json::Value;
use wmpcw_model::Date;

const DAY_MS: i64 = 24 * 3600 * 1000;
const NOON_MS: i64 = 12 * 3600 * 1000;
/// Plausible chart times: 2005-01-01 .. 2100-01-01 UTC (PCPartPicker started in 2011). Points
/// and windows outside are dropped, so that a damaged chart can neither overflow the day
/// arithmetic nor make [`Chart::daily_lowest`] walk millions of days.
const EARLIEST_MS: i64 = 1_104_537_600_000;
const LATEST_MS: i64 = 4_102_444_800_000;

fn plausible(ms: i64) -> bool {
    (EARLIEST_MS..=LATEST_MS).contains(&ms)
}

/// One merchant's price series.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Series {
    pub label: String,
    /// `(ms, price in hundredths)`, ascending by time; `None` = no offer from then on.
    pub points: Vec<(i64, Option<i64>)>,
}

/// The price-history chart of one page.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Chart {
    pub series: Vec<Series>,
    /// Start and end of the drawn window (ms), when the page says so.
    pub window: Option<(i64, i64)>,
}

/// What the chart says about one day.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DayPrices {
    /// The step value of every merchant that had a price, cheapest first.
    Prices(Vec<(String, i64)>),
    /// The chart covers the day, but no merchant had a price then.
    NoneListed,
    /// The chart covers the day and no merchant appears in it before a later day: the product
    /// was not listed yet. `first_price` is the cheapest price on `first_listed`.
    NotYetListed { first_listed: Date, first_price: Option<i64> },
    /// The chart does not reach the day (or has no series at all).
    NotCovered,
}

#[derive(Deserialize)]
struct RawSeries {
    #[serde(default)]
    label: String,
    #[serde(default)]
    data: Vec<Vec<Value>>,
}

impl Chart {
    /// Reads the JSON array of `var chart_data = [...]`. Malformed points are skipped; a value
    /// that is not a positive number counts as "no offer".
    pub fn from_json(json: &str, window: Option<(i64, i64)>) -> Result<Chart, String> {
        let raw: Vec<RawSeries> =
            serde_json::from_str(json).map_err(|e| format!("price chart is not valid JSON: {e}"))?;
        let series = raw
            .into_iter()
            .map(|s| {
                let mut points: Vec<(i64, Option<i64>)> = s
                    .data
                    .iter()
                    .filter_map(|p| {
                        let ms = as_i64(p.first()?).filter(|ms| plausible(*ms))?;
                        Some((ms, p.get(1).and_then(as_i64).filter(|v| *v > 0)))
                    })
                    .collect();
                // Stable: of two points with the same time the later one (often `null`) wins.
                points.sort_by_key(|(ms, _)| *ms);
                Series { label: s.label.trim().to_string(), points }
            })
            .filter(|s| !s.points.is_empty())
            .collect();
        let window = window.filter(|(a, b)| a <= b && plausible(*a) && plausible(*b));
        Ok(Chart { series, window })
    }

    /// `true` when the chart has no merchant series (e.g. a product nobody sells any more).
    pub fn is_empty(&self) -> bool {
        self.series.is_empty()
    }

    /// The window the chart covers: from the page, else from the first to the last point.
    pub fn span(&self) -> Option<(i64, i64)> {
        if self.window.is_some() {
            return self.window;
        }
        let times = self.series.iter().flat_map(|s| s.points.iter().map(|(ms, _)| *ms));
        let (min, max) = times.fold((i64::MAX, i64::MIN), |(lo, hi), t| (lo.min(t), hi.max(t)));
        (min <= max).then_some((min, max))
    }

    /// The step value of every merchant at `ms`, cheapest first (merchants without a price left out).
    pub fn values_at(&self, ms: i64) -> Vec<(String, i64)> {
        let mut values: Vec<(String, i64)> = self
            .series
            .iter()
            .filter_map(|s| {
                let idx = s.points.partition_point(|(t, _)| *t <= ms);
                let (_, value) = s.points.get(idx.checked_sub(1)?)?;
                value.map(|v| (s.label.clone(), v))
            })
            .collect();
        values.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        values
    }

    /// What the chart says about `date`, read at 12:00 UTC (or at the window edge when the
    /// window starts or ends within that day).
    pub fn on_day(&self, date: Date) -> DayPrices {
        let (Some((start, end)), Some(day_start)) = (self.span(), day_start_ms(date)) else {
            return DayPrices::NotCovered;
        };
        let day_end = day_start + DAY_MS - 1;
        if self.is_empty() || start > day_end || end < day_start {
            return DayPrices::NotCovered;
        }
        let at = (day_start + NOON_MS).clamp(start, end);
        let values = self.values_at(at);
        if !values.is_empty() {
            return DayPrices::Prices(values);
        }
        // Positive evidence for "not listed yet": the window reaches clearly before the day and
        // not a single merchant point (not even a `null` one) exists up to the day. A product
        // that was listed before carries its value into the window start.
        let earliest = self.series.iter().filter_map(|s| s.points.first().map(|(t, _)| *t)).min();
        if let Some(earliest) = earliest
            && earliest > at
            && start + DAY_MS <= at
            && let Some((first_ms, first_price)) = self.first_price()
            && let Some(first_listed) = date_of_ms(first_ms)
        {
            return DayPrices::NotYetListed { first_listed, first_price: Some(first_price) };
        }
        DayPrices::NoneListed
    }

    /// Time and cheapest value of the first moment any merchant had a price.
    fn first_price(&self) -> Option<(i64, i64)> {
        let first_ms =
            self.series.iter().filter_map(|s| s.points.iter().find(|(_, v)| v.is_some()).map(|(t, _)| *t)).min()?;
        let cheapest = self.values_at(first_ms).first().map(|(_, v)| *v)?;
        Some((first_ms, cheapest))
    }

    /// The lowest price of every day in the window (read at 12:00 UTC like [`Chart::on_day`]),
    /// ascending; days on which no merchant had a price are left out.
    pub fn daily_lowest(&self) -> Vec<(Date, i64)> {
        let Some((start, end)) = self.span() else { return Vec::new() };
        if self.is_empty() {
            return Vec::new();
        }
        let first_day = start.div_euclid(DAY_MS);
        let last_day = end.div_euclid(DAY_MS);
        (first_day..=last_day)
            .filter_map(|day| {
                let at = (day * DAY_MS + NOON_MS).clamp(start, end);
                let lowest = self.values_at(at).first().map(|(_, v)| *v)?;
                Some((date_of_ms(day * DAY_MS)?, lowest))
            })
            .collect()
    }

    /// First day with a price, but only when the chart proves it (the first merchant point
    /// comes clearly after the window start; otherwise the product is older than the window).
    pub fn first_listed(&self) -> Option<Date> {
        let (start, _) = self.span()?;
        let earliest = self.series.iter().filter_map(|s| s.points.first().map(|(t, _)| *t)).min()?;
        if earliest < start + DAY_MS {
            return None;
        }
        date_of_ms(self.first_price()?.0)
    }
}

/// A JSON number as an integer (floats rounded).
fn as_i64(value: &Value) -> Option<i64> {
    if let Some(i) = value.as_i64() {
        return Some(i);
    }
    let f = value.as_f64()?;
    (f.is_finite() && f.abs() < 9.0e15).then(|| f.round() as i64)
}

/// Milliseconds since the epoch of `date` 00:00 UTC.
pub(crate) fn day_start_ms(date: Date) -> Option<i64> {
    date.to_zoned_datetime(TimeZone::UTC).ok().map(|z| z.timestamp().as_millisecond())
}

/// The UTC day of a millisecond timestamp.
pub(crate) fn date_of_ms(ms: i64) -> Option<Date> {
    Timestamp::from_millisecond(ms).ok().map(|t| t.to_zoned_datetime(TimeZone::UTC).date())
}
