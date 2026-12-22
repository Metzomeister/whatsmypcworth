//! The price-history page (`/item/K.../pricehistory/`): its inline `chartData` and the
//! "first price" (初値) box, and how to read the price of one day out of them.
//!
//! The chart always has one row per calendar day over the two years up to the day the page
//! was served (731 rows; 732 in a leap window). Days without a price are bare rows
//! `{date:'2025/03/24'}`; priced rows carry `aveprice` (mean over the shops that day) and
//! `lowprice` (cheapest shop). The same layout is found in 2019-2023 web-archive copies.

use jiff::ToSpan;
use regex::Regex;
use std::sync::LazyLock;
use wmpcw_core::extract::parse_price;
use wmpcw_core::provider::{MAX_HISTORY_GAP_DAYS, MAX_HISTORY_LOOKAHEAD_DAYS};
use wmpcw_model::{Date, HistoryPoint, Money};

use crate::parse::JPY;

/// One day of the chart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChartRow {
    pub date: Date,
    /// `(lowest, average)` in hundredths; `None` on days without a recorded price.
    pub prices: Option<(i64, i64)>,
}

/// The "first price" box: the price kakaku recorded when the product was first listed, and
/// the month of that listing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirstPrice {
    /// First day of the month the product was first priced.
    pub month: Date,
    pub price_cents: i64,
}

/// Everything the price-history page says.
#[derive(Clone, Debug, PartialEq)]
pub struct Chart {
    /// All rows, ascending by date, one per day. Empty when kakaku has no price data at all
    /// for the product (its page then shows a "no data" picture instead of a chart).
    pub rows: Vec<ChartRow>,
    pub first_price: Option<FirstPrice>,
}

/// What a chart says about one day.
#[derive(Clone, Debug, PartialEq)]
pub enum DayAnswer {
    /// The price recorded on `date` (the last priced day at most [`MAX_HISTORY_GAP_DAYS`]
    /// days before the day asked for, else the first one at most
    /// [`MAX_HISTORY_LOOKAHEAD_DAYS`] days after it).
    Price { date: Date, lowest_cents: i64, average_cents: i64 },
    /// The product was not listed yet on the day asked for.
    NotYetListed { first_listed: Date, first_price_cents: Option<i64> },
    /// The chart cannot answer; the text says why.
    NoData(String),
}

static CHART_START: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"var\s+chartData\s*=\s*\[").expect("valid regex"));
static CHART_ROW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{\s*date\s*:\s*'(\d{4})/(\d{1,2})/(\d{1,2})'(?:\s*,\s*aveprice\s*:\s*(\d+)\s*,\s*lowprice\s*:\s*(\d+))?\s*\}")
        .expect("valid regex")
});
/// The picture shown instead of the chart when there is no data:
/// `<img src=".../pricehistory_nodata.gif" alt="現在、価格変動グラフを出力できるデータがありません。">`.
static NO_DATA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"/pricehistory_nodata\.gif"|価格変動グラフを出力できるデータがありません"#).expect("valid regex")
});
static FIRST_PRICE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)<th>初値</th>.{0,1500}?<td>\s*(?:&yen;|¥|￥)\s*([0-9][0-9,]*)\s*<span class="date">\s*[（(]\s*(\d{4})年\s*(\d{1,2})月\s*[）)]"#)
        .expect("valid regex")
});

/// Parses the price-history page (decoded text).
///
/// A product without any price in the last two years (e.g. `価格情報無し`, no shop lists it) has
/// no `chartData` but the "no data" picture: that is a chart without rows. Errors when the page
/// has neither, or the array has no valid row - e.g. the archive's own error page or a page of a
/// different layout.
pub fn parse_chart(html: &str) -> Result<Chart, String> {
    let Some(start) = CHART_START.find(html).map(|m| m.end()) else {
        if NO_DATA.is_match(html) {
            return Ok(Chart { rows: Vec::new(), first_price: parse_first_price(html) });
        }
        return Err("price-history page has no chartData".into());
    };
    let rest = html.get(start..).unwrap_or_default();
    let end = rest.find("];").ok_or("chartData array is not closed")?;
    let body = rest.get(..end).unwrap_or_default();
    let mut rows: Vec<ChartRow> = CHART_ROW
        .captures_iter(body)
        .filter_map(|c| {
            let year: i16 = c.get(1)?.as_str().parse().ok()?;
            let month: i8 = c.get(2)?.as_str().parse().ok()?;
            let day: i8 = c.get(3)?.as_str().parse().ok()?;
            let date = Date::new(year, month, day).ok()?;
            let prices = match (c.get(5), c.get(4)) {
                (Some(low), Some(avg)) => {
                    let low: i64 = low.as_str().parse().ok()?;
                    let avg: i64 = avg.as_str().parse().ok()?;
                    (low > 0).then(|| (low.saturating_mul(100), avg.max(low).saturating_mul(100)))
                }
                _ => None,
            };
            Some(ChartRow { date, prices })
        })
        .collect();
    if rows.is_empty() {
        return Err("chartData has no rows".into());
    }
    rows.sort_by_key(|r| r.date);
    rows.dedup_by_key(|r| r.date);
    Ok(Chart { rows, first_price: parse_first_price(html) })
}

/// The 初値 ("first price") box: `&yen;39,380<span class="date">（2020年11月）</span>`.
/// Absent for products with too little data.
fn parse_first_price(html: &str) -> Option<FirstPrice> {
    let c = FIRST_PRICE.captures(html)?;
    let price_cents = parse_price(c.get(1)?.as_str()).filter(|p| *p > 0)?;
    let year: i16 = c.get(2)?.as_str().parse().ok()?;
    let month: i8 = c.get(3)?.as_str().parse().ok()?;
    let month = Date::new(year, month, 1).ok()?;
    Some(FirstPrice { month, price_cents })
}

impl Chart {
    /// First day of the chart window (priced or not).
    pub fn window_start(&self) -> Option<Date> {
        self.rows.first().map(|r| r.date)
    }

    /// Last day of the chart window: the day the page was served.
    pub fn window_end(&self) -> Option<Date> {
        self.rows.last().map(|r| r.date)
    }

    /// The first day with a price.
    pub fn first_priced(&self) -> Option<(Date, i64)> {
        self.rows.iter().find_map(|r| r.prices.map(|(low, _)| (r.date, low)))
    }

    /// The days with a price, as history points (cheapest price only).
    pub fn points(&self) -> Vec<HistoryPoint> {
        self.rows
            .iter()
            .filter_map(|r| r.prices.map(|(low, _)| HistoryPoint { date: r.date, lowest: Money::new(low, JPY) }))
            .collect()
    }

    /// When the product was first listed, as far as there is positive evidence, with the
    /// first price.
    ///
    /// * The chart's first priced day, when the window reaches back before it and the 初値
    ///   box dates the first listing to the same month (or the month after - the box is
    ///   computed from the first days of data). That is the listing day itself.
    /// * Otherwise the first day of the 初値 month: kakaku says it had no price before.
    /// * Without the box there is no evidence: a product that was out of stock for a while
    ///   looks exactly like a new one in the chart (seen for the RTX 3070 / 3060 Ti cards,
    ///   listed since 2020 but priced in the current window only from 2025-12).
    pub fn listing_start(&self) -> Option<(Date, Option<i64>)> {
        let first = self.first_price?;
        if let (Some(window_start), Some((first_day, first_low))) = (self.window_start(), self.first_priced()) {
            let next_month = first.month.checked_add(1.month()).ok()?;
            let month_before = first.month.checked_sub(1.month()).ok()?;
            if first_day > window_start && first_day >= month_before && first_day < next_month {
                return Some((first_day, Some(first_low)));
            }
            // The chart shows prices before the 初値 month: the box contradicts the chart,
            // which is the primary record. Claim nothing beyond the chart's first price.
            if first_day < month_before {
                return (first_day > window_start).then_some((first_day, Some(first_low)));
            }
        }
        Some((first.month, Some(first.price_cents)))
    }

    /// What the chart says about `day`.
    ///
    /// * the last priced row on or before `day`, at most [`MAX_HISTORY_GAP_DAYS`] old -> price;
    /// * else, for a day inside the window, the first priced row at most
    ///   [`MAX_HISTORY_LOOKAHEAD_DAYS`] days after it -> price, with that row's date (days before
    ///   the window are left to an archived chart, which may have the exact day);
    /// * `day` before [`Chart::listing_start`] and before every priced row -> not yet listed;
    /// * otherwise no data, with the reason.
    pub fn answer(&self, day: Date) -> DayAnswer {
        let priced_before =
            self.rows.iter().rev().filter(|r| r.date <= day).find_map(|r| r.prices.map(|p| (r.date, p)));
        if let Some((date, (low, avg))) = priced_before
            && (day - date).get_days() <= MAX_HISTORY_GAP_DAYS
        {
            return DayAnswer::Price { date, lowest_cents: low, average_cents: avg };
        }
        if self.window_start().is_some_and(|start| start <= day)
            && let Some((date, (low, avg))) =
                self.rows.iter().filter(|r| r.date > day).find_map(|r| r.prices.map(|p| (r.date, p)))
            && (date - day).get_days() <= MAX_HISTORY_LOOKAHEAD_DAYS
        {
            return DayAnswer::Price { date, lowest_cents: low, average_cents: avg };
        }
        let first_priced = self.first_priced();
        if let Some((listed, first_price)) = self.listing_start()
            && day < listed
            && first_priced.is_none_or(|(d, _)| day < d)
        {
            return DayAnswer::NotYetListed { first_listed: listed, first_price_cents: first_price };
        }
        let (Some(start), Some(end)) = (self.window_start(), self.window_end()) else {
            return DayAnswer::NoData("kakaku.com shows no price history for this product".into());
        };
        let reason = if day < start {
            format!("kakaku.com's price chart covers {start} to {end} only")
        } else if day > end {
            format!("the price chart ends on {end}")
        } else {
            match (priced_before, first_priced) {
                (_, None) => format!("kakaku.com recorded no price for this product between {start} and {end}"),
                (Some((last, _)), _) => format!("kakaku.com recorded no price between {last} and {day}"),
                (None, Some((first, _))) => match self.listing_start() {
                    Some((listed, _)) => format!(
                        "kakaku.com recorded no price between {start} and {first} (listed since {listed}, \
                         so the product was probably out of stock)"
                    ),
                    None => format!(
                        "kakaku.com recorded no price between {start} and {first} and does not say when the \
                         product was first listed"
                    ),
                },
            }
        };
        DayAnswer::NoData(reason)
    }
}
