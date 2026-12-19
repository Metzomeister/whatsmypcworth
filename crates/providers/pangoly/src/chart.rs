//! Pangoly's price chart (`/en/price-chart/{guid}?range=730&r=..`): one price series per merchant,
//! turned into one price per day.
//!
//! The JSON is an object `merchant display name -> [[epoch_ms, price], ...]`, one point per day
//! (UTC midnight) with gaps where the merchant had no offer. The research notes found the series
//! stale, gappy and junk-prone (single-day spikes such as $44.44 among $175.99, marketplace sellers
//! at three times the shop price for weeks). The daily price is therefore built carefully:
//!
//! 1. per merchant: several points on one day collapse to that day's minimum;
//! 2. per merchant: isolated spikes are dropped - a point less than half or more than twice the
//!    median of the merchant's own points within [`SPIKE_WINDOW_DAYS`] on either side (when that
//!    window holds at least [`SPIKE_MIN_POINTS`] points). Lasting price changes survive because
//!    they dominate their own window;
//! 3. per day: every merchant contributes its point of that day, or its last point at most
//!    [`CARRY_DAYS`] old (a merchant whose series stopped is not carried any further);
//! 4. per day, with at least 3 merchants: values below half or above twice the median of that day
//!    are dropped (a merchant far away from all others is an outlier);
//! 5. `lowest` = minimum of the rest; `average` = mean of the rest when at least 2 merchants remain;
//! 6. a day priced by one merchant only, at less than half or more than twice the median price of
//!    the days around it, is dropped (the usual merchants had a gap and a junk listing was left).

use std::collections::BTreeMap;
use wmpcw_core::ProviderError;
use wmpcw_model::Date;

/// A point may stand for the following days of its merchant up to this many days.
pub(crate) const CARRY_DAYS: i64 = 3;
/// Half-width of the window used to recognise spikes in one merchant's series.
pub(crate) const SPIKE_WINDOW_DAYS: i64 = 7;
/// A spike can only be recognised when the window holds at least this many points.
pub(crate) const SPIKE_MIN_POINTS: usize = 4;

/// One merchant's daily series, ascending by day, prices in hundredths.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Series {
    pub merchant: String,
    pub points: Vec<(Date, i64)>,
}

/// The aggregated price of one day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DayPrice {
    pub date: Date,
    /// Cheapest merchant of the day (hundredths).
    pub lowest: i64,
    /// Mean over the merchants of the day, when at least two had a price (hundredths).
    pub average: Option<i64>,
    /// Number of merchants that contributed to the day.
    pub merchants: u32,
}

/// Parses the chart JSON into per-merchant daily series. Merchants without points are left out;
/// points that are not `[number, positive number]` are skipped.
pub(crate) fn parse_chart(body: &[u8]) -> Result<Vec<Series>, ProviderError> {
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| {
        let html = body.iter().take(512).any(|&b| b == b'<');
        ProviderError::parse(if html {
            "price chart answered with an HTML page instead of JSON (missing XHR header or region?)"
        } else {
            "price chart is not valid JSON"
        })
    })?;
    let object = value.as_object().ok_or_else(|| ProviderError::parse("price chart JSON is not an object"))?;
    let mut series = Vec::new();
    for (merchant, raw) in object {
        let Some(raw_points) = raw.as_array() else {
            return Err(ProviderError::parse(format!("price chart series {merchant:?} is not an array")));
        };
        let mut by_day: BTreeMap<Date, i64> = BTreeMap::new();
        for point in raw_points {
            let Some((date, cents)) = parse_point(point) else { continue };
            by_day.entry(date).and_modify(|c| *c = (*c).min(cents)).or_insert(cents);
        }
        if !by_day.is_empty() {
            series.push(Series { merchant: merchant.clone(), points: by_day.into_iter().collect() });
        }
    }
    Ok(series)
}

/// `[epoch_ms, price]` -> (UTC day, hundredths).
fn parse_point(point: &serde_json::Value) -> Option<(Date, i64)> {
    let pair = point.as_array()?;
    let ms = pair.first()?.as_f64()?;
    let price = pair.get(1)?.as_f64()?;
    if !ms.is_finite() || !price.is_finite() || price <= 0.0 || price > 1e9 || ms.abs() > 1e15 {
        return None;
    }
    let date = utc_day(ms.round() as i64)?;
    let cents = (price * 100.0).round() as i64;
    (cents > 0).then_some((date, cents))
}

/// The UTC calendar day of a Unix time in milliseconds.
fn utc_day(ms: i64) -> Option<Date> {
    let ts = jiff::Timestamp::from_millisecond(ms).ok()?;
    Some(ts.to_zoned_datetime(jiff::tz::TimeZone::UTC).date())
}

/// Days between two dates (`b - a`).
fn days_between(a: Date, b: Date) -> i64 {
    i64::from((b - a).get_days())
}

/// Removes isolated spikes from one merchant's series (step 2 of the module docs).
pub(crate) fn despike(points: &[(Date, i64)]) -> Vec<(Date, i64)> {
    let mut kept = Vec::with_capacity(points.len());
    for (i, &(date, cents)) in points.iter().enumerate() {
        let mut window: Vec<i64> = Vec::new();
        // Neighbours before (walking back) and after (walking forward) within the window.
        for &(d, c) in points.iter().take(i).rev() {
            if days_between(d, date) > SPIKE_WINDOW_DAYS {
                break;
            }
            window.push(c);
        }
        window.push(cents);
        for &(d, c) in points.iter().skip(i + 1) {
            if days_between(date, d) > SPIKE_WINDOW_DAYS {
                break;
            }
            window.push(c);
        }
        if window.len() >= SPIKE_MIN_POINTS
            && let Some(median) = median(&mut window)
            && is_outlier(cents, median)
        {
            continue;
        }
        kept.push((date, cents));
    }
    kept
}

/// `true` when `value` is below half or above twice `median`.
fn is_outlier(value: i64, median: i64) -> bool {
    let v = i128::from(value);
    let m = i128::from(median);
    v * 2 < m || v > m * 2
}

/// Median of the values (mean of the two middle ones for an even count, rounded down).
fn median(values: &mut [i64]) -> Option<i64> {
    values.sort_unstable();
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        values.get(mid).copied()
    } else {
        let lower = *values.get(mid.checked_sub(1)?)?;
        let upper = *values.get(mid)?;
        Some(((i128::from(lower) + i128::from(upper)) / 2) as i64)
    }
}

/// One price per day over all merchants (steps 2-6 of the module docs), ascending by day.
/// Only days on which at least one merchant has its own point are listed.
pub(crate) fn daily_prices(series: &[Series]) -> Vec<DayPrice> {
    let cleaned: Vec<Vec<(Date, i64)>> = series.iter().map(|s| despike(&s.points)).collect();
    let mut days: Vec<Date> = cleaned.iter().flatten().map(|&(d, _)| d).collect();
    days.sort_unstable();
    days.dedup();

    let mut out = Vec::with_capacity(days.len());
    for day in days {
        let mut values: Vec<i64> = cleaned.iter().filter_map(|points| value_on(points, day)).collect();
        if values.len() >= 3 {
            let mut sorted = values.clone();
            if let Some(m) = median(&mut sorted) {
                values.retain(|&v| !is_outlier(v, m));
            }
        }
        let Some(&lowest) = values.iter().min() else { continue };
        let merchants = u32::try_from(values.len()).unwrap_or(u32::MAX);
        let average = (values.len() >= 2).then(|| {
            let sum: i128 = values.iter().map(|&v| i128::from(v)).sum();
            let n = values.len() as i128;
            ((sum + n / 2) / n) as i64
        });
        out.push(DayPrice { date: day, lowest, average, merchants });
    }
    drop_lone_outlier_days(out)
}

/// Step 6: a day priced by a single merchant whose price is less than half or more than twice
/// the median `lowest` of the days around it (within [`SPIKE_WINDOW_DAYS`]) is dropped - on such
/// a day the only remaining merchant is a junk listing while the usual ones had a gap.
fn drop_lone_outlier_days(days: Vec<DayPrice>) -> Vec<DayPrice> {
    let mut kept = Vec::with_capacity(days.len());
    for (i, day) in days.iter().enumerate() {
        if day.merchants == 1 {
            let mut window: Vec<i64> = days
                .iter()
                .take(i)
                .rev()
                .take_while(|d| days_between(d.date, day.date) <= SPIKE_WINDOW_DAYS)
                .chain(days.iter().skip(i + 1).take_while(|d| days_between(day.date, d.date) <= SPIKE_WINDOW_DAYS))
                .map(|d| d.lowest)
                .collect();
            if window.len() + 1 >= SPIKE_MIN_POINTS
                && let Some(m) = median(&mut window)
                && is_outlier(day.lowest, m)
            {
                continue;
            }
        }
        kept.push(*day);
    }
    kept
}

/// The merchant's price on `day`: its point of that day or its last point at most
/// [`CARRY_DAYS`] earlier.
fn value_on(points: &[(Date, i64)], day: Date) -> Option<i64> {
    let idx = points.partition_point(|&(d, _)| d <= day);
    let &(date, cents) = points.get(idx.checked_sub(1)?)?;
    (days_between(date, day) <= CARRY_DAYS).then_some(cents)
}

/// The last day at or before `date` that has a price.
pub(crate) fn day_at_or_before(days: &[DayPrice], date: Date) -> Option<&DayPrice> {
    let idx = days.partition_point(|d| d.date <= date);
    days.get(idx.checked_sub(1)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn fixture(name: &str) -> Vec<u8> {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn series<'a>(all: &'a [Series], merchant: &str) -> &'a Series {
        all.iter().find(|s| s.merchant == merchant).unwrap_or_else(|| panic!("no series {merchant}"))
    }

    #[test]
    fn parses_us_chart_per_merchant() {
        let all = parse_chart(&fixture("chart_5600x_us_730.json")).unwrap();
        // Adorama and Walmart are empty in the sample and left out.
        let mut names: Vec<&str> = all.iter().map(|s| s.merchant.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["B&H Photo Video", "BestBuy", "GameStop", "Newegg", "Newegg Sellers"]);
        let newegg = series(&all, "Newegg");
        assert_eq!(newegg.points.len(), 361);
        assert_eq!(newegg.points.first().map(|p| p.0), Some(date(2024, 12, 20)));
        assert_eq!(newegg.points.last(), Some(&(date(2026, 12, 19), 13_400)));
        assert!(all.iter().all(|s| s.points.windows(2).all(|w| w[0].0 < w[1].0)));
    }

    #[test]
    fn parses_ca_chart() {
        let all = parse_chart(&fixture("chart_5600x_ca_730.json")).unwrap();
        assert_eq!(all.len(), 4);
        assert_eq!(series(&all, "Vuugo").points.last(), Some(&(date(2026, 12, 19), 17_985)));
        assert_eq!(series(&all, "shopRBC").points.last(), Some(&(date(2026, 12, 19), 17_296)));
    }

    #[test]
    fn empty_and_broken_charts() {
        // {"B&H Photo Video":[]}: valid, but nothing to price.
        let all = parse_chart(&fixture("chart_3060ti_us_730.json")).unwrap();
        assert!(all.is_empty());
        assert!(daily_prices(&all).is_empty());
        assert!(parse_chart(b"{}").unwrap().is_empty());
        // Without the XHR header Pangoly answers with its HTML home page.
        let err = parse_chart(&fixture("chart_noxhr_home_head.html")).unwrap_err();
        assert!(err.to_string().contains("HTML page"), "{err}");
        assert!(parse_chart(b"[1,2]").is_err());
        assert!(parse_chart(br#"{"Newegg":5}"#).is_err());
        // Malformed points are skipped, not fatal.
        let all = parse_chart(br#"{"A":[[1734652800000.0,"x"],[null,1],[1734652800000.0,-3],[1734652800000.0,12.5]]}"#)
            .unwrap();
        assert_eq!(all, [Series { merchant: "A".into(), points: vec![(date(2024, 12, 20), 1250)] }]);
    }

    #[test]
    fn several_points_per_day_collapse_to_minimum() {
        let all =
            parse_chart(br#"{"S":[[1734652800000.0,20.0],[1734660000000.0,18.5],[1734739200000.0,19.0]]}"#).unwrap();
        assert_eq!(series(&all, "S").points, [(date(2024, 12, 20), 1850), (date(2024, 12, 21), 1900)]);
    }

    #[test]
    fn isolated_low_spike_is_removed() {
        // i5-12400F, Newegg Sellers: 44.44 on 2026-08-04 among 175.99.
        let all = parse_chart(&fixture("chart_i5_12400f_us_730.json")).unwrap();
        let sellers = series(&all, "Newegg Sellers");
        assert!(sellers.points.contains(&(date(2026, 8, 4), 4444)));
        let cleaned = despike(&sellers.points);
        assert!(!cleaned.iter().any(|&(d, _)| d == date(2026, 8, 4)));
        // The cleaned series keeps the bulk of the points.
        assert!(cleaned.len() * 10 >= sellers.points.len() * 9);

        let days = daily_prices(&all);
        let day = days.iter().find(|d| d.date == date(2026, 8, 4)).unwrap();
        assert!(day.lowest > 10_000, "{day:?}");
    }

    #[test]
    fn lasting_changes_are_kept_and_do_not_drag_the_minimum() {
        // MX500, BestBuy: ~938.86 for about two months from 2026-07-22 (a lasting level, so it is
        // not a spike) - it must not become the day's lowest price.
        let all = parse_chart(&fixture("chart_mx500_us_730.json")).unwrap();
        let bestbuy = despike(&series(&all, "BestBuy").points);
        assert!(bestbuy.iter().any(|&(d, c)| d == date(2026, 7, 24) && c > 90_000));
        let days = daily_prices(&all);
        let summer: Vec<&DayPrice> =
            days.iter().filter(|d| d.date >= date(2026, 7, 22) && d.date <= date(2026, 9, 15)).collect();
        assert!(!summer.is_empty());
        assert!(summer.iter().all(|d| d.lowest < 50_000), "{summer:?}");
        // The 2026 NAND price rise (Newegg Sellers 78.95 -> 295.43) is a lasting change and stays.
        let sellers = despike(&series(&all, "Newegg Sellers").points);
        assert_eq!(sellers.last(), Some(&(date(2026, 12, 19), 29_543)));
    }

    #[test]
    fn short_spike_is_removed() {
        let s = |day: i8, c: i64| (date(2025, 3, day), c);
        let points = [s(1, 100), s(2, 100), s(3, 100), s(4, 900), s(5, 900), s(6, 100), s(7, 100), s(8, 100)];
        let cleaned = despike(&points);
        assert_eq!(cleaned.len(), 6);
        assert!(cleaned.iter().all(|&(_, c)| c == 100));
    }

    #[test]
    fn daily_prices_today_matches_offer_table() {
        let all = parse_chart(&fixture("chart_5600x_us_730.json")).unwrap();
        let days = daily_prices(&all);
        assert!(days.windows(2).all(|w| w[0].date < w[1].date));
        let last = days.last().unwrap();
        assert_eq!(last.date, date(2026, 12, 19));
        // Product page the same day: Newegg 134.00, Newegg Sellers 178.00, B&H 299.00, BestBuy 353.68.
        // B&H's last point is 2026-12-18 (carried one day). The median is 238.50, so all four lie
        // within [119.25, 477.00] and count. GameStop's series ended in 2025.
        assert_eq!(last.lowest, 13_400);
        assert_eq!(last.merchants, 4);
        assert_eq!(last.average, Some((13_400 + 17_800 + 29_900 + 35_368 + 2) / 4));
    }

    #[test]
    fn day_lookup_and_one_year_ago() {
        let all = parse_chart(&fixture("chart_5600x_us_730.json")).unwrap();
        let days = daily_prices(&all);
        let year_ago = day_at_or_before(&days, date(2025, 12, 19)).unwrap();
        assert!(year_ago.date <= date(2025, 12, 19));
        assert!(year_ago.lowest > 5_000 && year_ago.lowest < 40_000, "{year_ago:?}");
        if let Some(avg) = year_ago.average {
            assert!(avg >= year_ago.lowest);
        }
        assert!(day_at_or_before(&days, date(2024, 12, 1)).is_none());
    }

    #[test]
    fn stale_merchant_is_not_carried() {
        let points = [(date(2025, 1, 1), 1000), (date(2025, 1, 2), 1000)];
        assert_eq!(value_on(&points, date(2025, 1, 5)), Some(1000));
        assert_eq!(value_on(&points, date(2025, 1, 6)), None);
        assert_eq!(value_on(&points, date(2024, 12, 31)), None);
    }

    #[test]
    fn cross_merchant_outlier_dropped_with_three_or_more() {
        let s = |m: &str, c: i64| Series { merchant: m.into(), points: vec![(date(2025, 3, 1), c)] };
        let days = daily_prices(&[s("A", 15_000), s("B", 15_500), s("C", 45_000)]);
        assert_eq!(days, [DayPrice { date: date(2025, 3, 1), lowest: 15_000, average: Some(15_250), merchants: 2 }]);
        // Two merchants: nothing to compare against, both count.
        let days = daily_prices(&[s("A", 15_000), s("C", 45_000)]);
        assert_eq!(days[0].lowest, 15_000);
        assert_eq!(days[0].average, Some(30_000));
        // One merchant: no average.
        let days = daily_prices(&[s("A", 15_000)]);
        assert_eq!((days[0].lowest, days[0].average, days[0].merchants), (15_000, None, 1));
    }
}
