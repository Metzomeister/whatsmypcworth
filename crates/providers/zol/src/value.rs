//! Turning what a ZOL page shows into one price (pure functions, no network).
//!
//! ZOL's own `参考报价` (reference price) is often a stale list price - the RTX 3070 Gaming X Trio
//! showed its launch price ¥5499 years later - so it is the last resort (research/china/NOTES.md
//! §1.11): web-shop offers and dealer prices first, then the nationwide dealer range, then the
//! reference price.

use crate::page::{ProductPage, SeriesPoint};
use wmpcw_core::provider::{MAX_HISTORY_GAP_DAYS, MAX_HISTORY_LOOKAHEAD_DAYS};
use wmpcw_core::stats::summarize_offers;
use wmpcw_model::{Currency, Date, Money, Offer};

/// Offers kept in a quote.
pub const KEEP_OFFERS: usize = 5;

/// Where a page's price came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueSource {
    /// Web-shop offers and dealer prices (summarised).
    Offers,
    /// The lower end of the nationwide dealer range (`商家报价 ¥854-2388`).
    DealerRange,
    /// ZOL's reference price.
    Reference,
}

/// The price a page stands for.
#[derive(Clone, Debug, PartialEq)]
pub struct PageValue {
    pub lowest: Money,
    pub average: Option<Money>,
    pub offer_count: Option<u32>,
    pub offers: Vec<Offer>,
    pub source: ValueSource,
}

fn cny(cents: i64) -> Money {
    Money::new(cents, Currency::CNY)
}

/// The price of a product from its price page and/or overview page (either may be missing).
///
/// Offers of the price page (web shops and Beijing dealers) come first; when it has none, the
/// overview's quick web-shop prices. Without any offer, the lower end of the overview's
/// nationwide dealer range, then the reference price. `None` when the pages show no price at
/// all (status texts such as `停产` or `概念产品` only).
pub fn page_value(price_page: Option<&ProductPage>, overview: Option<&ProductPage>) -> Option<PageValue> {
    let mut offers: Vec<Offer> = price_page.map(ProductPage::offers).unwrap_or_default();
    if offers.is_empty() {
        offers = overview.map(ProductPage::offers).unwrap_or_default();
    }
    if let Some(stats) = summarize_offers(&offers, KEEP_OFFERS) {
        return Some(PageValue {
            lowest: stats.lowest,
            average: Some(stats.average),
            offer_count: Some(stats.count),
            offers: stats.cheapest,
            source: ValueSource::Offers,
        });
    }
    let pages = [overview, price_page];
    if let Some(page) = pages.iter().flatten().find(|p| p.dealer_range.is_some())
        && let Some((low, _)) = page.dealer_range
    {
        return Some(PageValue {
            lowest: cny(low),
            average: None,
            offer_count: page.dealer_count,
            offers: Vec::new(),
            source: ValueSource::DealerRange,
        });
    }
    let reference = pages.iter().flatten().find_map(|p| p.reference.as_ref().and_then(|r| r.price()))?;
    Some(PageValue {
        lowest: cny(reference),
        average: None,
        offer_count: None,
        offers: Vec::new(),
        source: ValueSource::Reference,
    })
}

/// The value of a dated series on `date`, with the day it is valid for.
///
/// The series are step functions (ZOL's reference price on the days it was confirmed; JD's
/// daily price). With points `p <= date <= q`: equal values mean the price held, so it is valid
/// on `date`; different values give the nearer point if it is at most
/// [`MAX_HISTORY_GAP_DAYS`] away. Without a later point, the last point counts if it is at most
/// that many days old. `None` when the series does not reach `date`.
pub fn series_value(series: &[SeriesPoint], date: Date) -> Option<(Date, i64)> {
    let idx = series.partition_point(|p| p.date <= date);
    let before = series.get(idx.checked_sub(1)?)?;
    let age = (date - before.date).get_days();
    match series.get(idx) {
        Some(after) if after.cents == before.cents => Some((date, before.cents)),
        Some(after) => {
            let ahead = (after.date - date).get_days();
            if age <= ahead && age <= MAX_HISTORY_GAP_DAYS {
                Some((before.date, before.cents))
            } else if ahead <= MAX_HISTORY_GAP_DAYS {
                Some((after.date, after.cents))
            } else {
                None
            }
        }
        None if before.date == date => Some((date, before.cents)),
        None => (age <= MAX_HISTORY_GAP_DAYS).then_some((before.date, before.cents)),
    }
}

/// Which series of a page gave a dated price.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeriesKind {
    /// `jdBijiaJson`: JD's daily price.
    Jd,
    /// `chartArr.prices`: ZOL's reference price.
    Reference,
}

/// The price on `date` from the series of a price page shown on `page_date` (the day the page
/// was fetched or archived). JD's daily price wins over the reference price. The page's own
/// reference price counts as one more point on `page_date`. The reference series is not used
/// when the page's own offers show it to be a stale list price ([`reference_credible`]).
///
/// When neither series reaches back to `date`, the first point of JD's series, else of the
/// reference series, counts if it is at most [`MAX_HISTORY_LOOKAHEAD_DAYS`] days later.
pub fn page_series_value(page: &ProductPage, page_date: Date, date: Date) -> Option<(SeriesKind, Date, i64)> {
    if let Some((day, cents)) = series_value(&page.jd_series, date) {
        return Some((SeriesKind::Jd, day, cents));
    }
    let mut series = if reference_credible(page) { page.reference_series.clone() } else { Vec::new() };
    if let Some(cents) = page.reference.as_ref().and_then(|r| r.price())
        && series.last().is_some_and(|last| last.date < page_date)
    {
        series.push(SeriesPoint { date: page_date, cents });
    }
    if let Some((day, cents)) = series_value(&series, date) {
        return Some((SeriesKind::Reference, day, cents));
    }
    let soon_after = |series: &[SeriesPoint]| {
        let first = series.first().filter(|p| p.date > date)?;
        ((first.date - date).get_days() <= MAX_HISTORY_LOOKAHEAD_DAYS).then_some((first.date, first.cents))
    };
    soon_after(&page.jd_series)
        .map(|(day, cents)| (SeriesKind::Jd, day, cents))
        .or_else(|| soon_after(&series).map(|(day, cents)| (SeriesKind::Reference, day, cents)))
}

/// How far ZOL's reference price may lie above the typical price of the same page's offers
/// before it counts as a stale list price, in percent.
pub const STALE_REFERENCE_PERCENT: i64 = 125;

/// `false` when the page's own offers show its reference price to be a stale list price: the
/// live 5600X price page (2026-12-19) keeps a reference of ¥1510 while its shops sell at
/// typically ¥939; the archived 2022-01-18 copy had ¥1699 against JD's ¥1699, which is fine.
/// Without offers or without a reference price there is nothing to compare, and it counts.
pub fn reference_credible(page: &ProductPage) -> bool {
    let Some(reference) = page.reference.as_ref().and_then(|r| r.price()) else { return true };
    match page_value(Some(page), None) {
        Some(PageValue { source: ValueSource::Offers, average: Some(typical), .. }) => {
            i128::from(reference) * 100 <= i128::from(typical.cents) * i128::from(STALE_REFERENCE_PERCENT)
        }
        _ => true,
    }
}
