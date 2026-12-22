//! The per-shop price history of a product and what can be reconstructed from it.
//!
//! `POST /api/price-history` returns one event per price change of every shop offer
//! (`(shopId, shopOfferId)`); `active: false` ends an offer. From these events the market of any
//! past day can be rebuilt: the last event of every offer up to the end of that local day, minus
//! the offers that had ended. That gives the cheapest price AND a true average over the shops.
//!
//! The raw data is noisy (junk events from mis-merged feeds, years-old offers that nobody
//! updated, pre-release listings at placeholder prices), so the reconstruction applies the rules
//! the research verified:
//!
//! * member-only prices are ignored (they are not what any visitor pays);
//! * the price level of a day is taken from the "real markets" around it: days on which two or
//!   more shops offered the product at prices within a factor two of each other. An offer below
//!   0.35 or above 3 times that level is junk. The level is local in time (the median of the real
//!   markets within half a year of the day, else of the nearest ones), because prices of a
//!   product move a lot over its life (an SSD that cost 220 GBP at launch costs 60 later);
//! * only offers whose last event is at most one year old count; when fewer than three such
//!   offers remain, older ones (up to three years) are added (a lone offer older than a year is
//!   dropped: it is no market);
//! * each shop counts once, with its cheapest offer (a marketplace lists many offers of one
//!   product);
//! * of what is left, offers further than a factor two from the median are dropped; a lone
//!   offer must be within a factor two of the day's price level.

use crate::market::Site;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde::Deserialize;
use serde_json::{Number, Value};
use std::collections::{HashMap, HashSet};
use wmpcw_core::ProviderError;
use wmpcw_core::provider::MAX_HISTORY_LOOKAHEAD_DAYS;
use wmpcw_core::stats::summarize_offers;
use wmpcw_model::{Currency, DatedPrice, HistoryPoint, Money, Offer, PriceHistory, PriceQuote, ProductRef, QuoteBasis};

/// Offers whose last event is older than this are "stale" (days).
pub(crate) const FRESH_DAYS: i32 = 365;
/// Offers whose last event is older than this never count (days).
pub(crate) const HARD_CAP_DAYS: i32 = 3 * 365;
/// With fewer fresh offers than this, stale ones (up to the hard cap) are used as well.
pub(crate) const MIN_FRESH_OFFERS: usize = 3;
/// A series point is repeated at least this often so a lookup never sees a gap in a steady market (days).
const HEARTBEAT_DAYS: i32 = 14;
/// Junk band against the day's price level, in percent: below 35 % or above 300 % is junk.
const JUNK_LOW_PERCENT: i128 = 35;
const JUNK_HIGH_PERCENT: i128 = 300;
/// Band around the median of a day's offers (and, for a lone offer, around the day's price
/// level), in percent: 50 % to 200 %.
const DAY_LOW_PERCENT: i128 = 50;
const DAY_HIGH_PERCENT: i128 = 200;
/// The price level of a day is the median of the real markets at most this many days away.
const LEVEL_WINDOW_DAYS: i32 = 180;
/// Number of cheapest shops that make the average (see `wmpcw_core::stats`).
const OFFERS_KEPT: usize = 5;

/// The JSON answer of the history endpoint.
#[derive(Deserialize)]
struct WireResponse {
    #[serde(rename = "priceHistory")]
    price_history: WireHistory,
}

#[derive(Deserialize)]
struct WireHistory {
    #[serde(rename = "historyItems", default)]
    items: Vec<WireItem>,
}

/// One event; every field is optional so one odd item never spoils the whole answer.
#[derive(Deserialize)]
struct WireItem {
    #[serde(rename = "shopId")]
    shop_id: Option<u64>,
    #[serde(rename = "shopOfferId")]
    shop_offer_id: Option<Value>,
    #[serde(rename = "shopName")]
    shop_name: Option<String>,
    date: Option<String>,
    active: Option<bool>,
    /// Minor units (hundredths) of the site's currency, an integer in every answer seen.
    price: Option<Number>,
    #[serde(rename = "isMembershipPrice")]
    is_membership_price: Option<bool>,
}

/// One price event of one offer.
#[derive(Clone, Copy, Debug)]
struct Event {
    /// Index into [`Timeline::offers`].
    offer: u32,
    at: Timestamp,
    /// The local calendar day of `at` in the site's time zone.
    day: Date,
    active: bool,
    cents: i64,
}

/// What is known about one offer at some moment.
#[derive(Clone, Copy, Debug)]
struct State {
    cents: i64,
    active: bool,
    /// Local day of the offer's last event.
    day: Date,
}

/// The shop behind one offer.
#[derive(Debug)]
struct OfferShop {
    id: u64,
    name: String,
}

/// One offer of a reconstructed market.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Member {
    /// Name of the shop.
    pub shop: String,
    /// Price in hundredths of the site's currency.
    pub cents: i64,
}

/// All events of a product, ready to answer "what did the market look like on day D".
#[derive(Debug)]
pub(crate) struct Timeline {
    /// Usable events in time order.
    events: Vec<Event>,
    /// Shop of every offer index.
    offers: Vec<OfferShop>,
    tz: TimeZone,
    currency: Currency,
    /// Every day with a real market (two or more shops within the day band, before any junk
    /// filter) with the median price of that market in hundredths, in day order.
    levels: Vec<(Date, i64)>,
    /// First day with a credible market of two or more shops (else of one), with its lowest price.
    first_market: Option<(Date, i64)>,
}

impl Timeline {
    /// Parses the answer of the history endpoint of `site`.
    ///
    /// # Errors
    /// [`ProviderError::Parse`] when the body is not the expected JSON or the time zone is unknown.
    pub(crate) fn from_json(body: &[u8], site: &Site) -> Result<Timeline, ProviderError> {
        let wire: WireResponse = serde_json::from_slice(body)
            .map_err(|e| ProviderError::parse(format!("price history JSON (priceHistory.historyItems): {e}")))?;
        let tz = TimeZone::get(site.time_zone)
            .map_err(|e| ProviderError::parse(format!("time zone {}: {e}", site.time_zone)))?;
        Ok(Timeline::build(wire.price_history.items, tz, site.currency()))
    }

    fn build(items: Vec<WireItem>, tz: TimeZone, currency: Currency) -> Timeline {
        let mut index: HashMap<(u64, String), u32> = HashMap::new();
        let mut offers: Vec<OfferShop> = Vec::new();
        let mut events: Vec<Event> = Vec::with_capacity(items.len());
        for item in items {
            if item.is_membership_price == Some(true) {
                continue;
            }
            let (Some(shop_id), Some(offer_id), Some(date), Some(active), Some(price)) =
                (item.shop_id, item.shop_offer_id, item.date, item.active, item.price)
            else {
                continue;
            };
            let Ok(at) = date.parse::<Timestamp>() else { continue };
            let Some(cents) = minor_units(&price) else { continue };
            let Ok(next) = u32::try_from(offers.len()) else { continue };
            let offer_key = match offer_id {
                Value::String(s) => s,
                other => other.to_string(),
            };
            let offer = *index.entry((shop_id, offer_key)).or_insert_with(|| {
                let name = item.shop_name.as_deref().map(str::trim).filter(|n| !n.is_empty());
                offers.push(OfferShop {
                    id: shop_id,
                    name: name.map_or_else(|| format!("shop {shop_id}"), str::to_string),
                });
                next
            });
            events.push(Event { offer, at, day: tz.to_datetime(at).date(), active, cents });
        }
        // Stable: events at the same instant keep the order of the answer (the later one wins).
        events.sort_by_key(|e| e.at);
        let mut timeline = Timeline { events, offers, tz, currency, levels: Vec::new(), first_market: None };
        timeline.levels = timeline.real_markets();
        timeline.first_market = timeline.find_first_market();
        timeline
    }

    /// `true` when the answer held no usable event (an unknown product answers with an empty list).
    pub(crate) fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Today's date in the site's time zone.
    pub(crate) fn today(&self) -> Date {
        self.tz.to_datetime(Timestamp::now()).date()
    }

    /// The distinct local days on which something happened, in order.
    fn event_days(&self) -> impl Iterator<Item = Date> + '_ {
        let mut last: Option<Date> = None;
        self.events.iter().filter_map(move |e| {
            let new = last != Some(e.day);
            last = Some(e.day);
            new.then_some(e.day)
        })
    }

    /// Every day with a real market and its median price (see [`Timeline::levels`]).
    fn real_markets(&self) -> Vec<(Date, i64)> {
        let mut sweep = Sweep::new(self);
        let mut out = Vec::new();
        for day in self.event_days() {
            sweep.advance(day);
            let market = sweep.market(day, None);
            if market.len() >= 2
                && let Some(median) = market.get(market.len() / 2)
            {
                out.push((day, median.cents));
            }
        }
        out
    }

    /// The price level around `day` in hundredths: the median of the real markets at most
    /// [`LEVEL_WINDOW_DAYS`] away, else of those around the nearest real market. `None` when the
    /// product never had a real market.
    fn level(&self, day: Date) -> Option<i64> {
        let window = |center: Date| -> &[(Date, i64)] {
            let from = self.levels.partition_point(|&(d, _)| (center - d).get_days() > LEVEL_WINDOW_DAYS);
            let to = self.levels.partition_point(|&(d, _)| (d - center).get_days() <= LEVEL_WINDOW_DAYS);
            self.levels.get(from..to).unwrap_or(&[])
        };
        let mut around = window(day);
        if around.is_empty() {
            let after = self.levels.partition_point(|&(d, _)| d < day);
            let before = after.checked_sub(1).and_then(|i| self.levels.get(i));
            let nearest = match (before, self.levels.get(after)) {
                (Some(&(b, _)), Some(&(a, _))) => {
                    if (day - b).get_days() <= (a - day).get_days() {
                        b
                    } else {
                        a
                    }
                }
                (Some(&(b, _)), None) => b,
                (None, Some(&(a, _))) => a,
                (None, None) => return None,
            };
            around = window(nearest);
        }
        let mut prices: Vec<i64> = around.iter().map(|&(_, cents)| cents).collect();
        prices.sort_unstable();
        prices.get(prices.len() / 2).copied()
    }

    /// The market on the local day `day`: the offers in force at the end of that day, cheapest first.
    pub(crate) fn market_on(&self, day: Date) -> Vec<Member> {
        let mut sweep = Sweep::new(self);
        sweep.advance(day);
        sweep.market(day, self.level(day))
    }

    /// The first day on which there was a credible market of two or more shops (for a product that
    /// never had two, the first day with one), with its lowest price in hundredths.
    ///
    /// This is the evidence for "not yet listed": a single stray old offer (a recycled listing, a
    /// mis-merged product) does not count as a market.
    fn find_first_market(&self) -> Option<(Date, i64)> {
        let mut sweep = Sweep::new(self);
        let mut first_single: Option<(Date, i64)> = None;
        for day in self.event_days() {
            sweep.advance(day);
            match sweep.market(day, self.level(day)).as_slice() {
                [] => {}
                [only] => {
                    first_single.get_or_insert((day, only.cents));
                }
                [cheapest, ..] => return Some((day, cheapest.cents)),
            }
        }
        first_single
    }

    /// The compact daily-minimum series up to `until`: a point whenever the lowest price changes,
    /// repeated every [`HEARTBEAT_DAYS`] days in a steady market.
    pub(crate) fn series(&self, product: ProductRef, until: Date) -> Result<PriceHistory, ProviderError> {
        let mut points: Vec<HistoryPoint> = Vec::new();
        if let Some(first) = self.events.first() {
            let mut sweep = Sweep::new(self);
            let mut last: Option<(Date, i64)> = None;
            let mut day = first.day;
            while day <= until {
                sweep.advance(day);
                if let Some(cheapest) = sweep.market(day, self.level(day)).first() {
                    let due = match last {
                        Some((at, cents)) => cents != cheapest.cents || (day - at).get_days() >= HEARTBEAT_DAYS,
                        None => true,
                    };
                    if due {
                        points.push(HistoryPoint { date: day, lowest: Money::new(cheapest.cents, self.currency) });
                        last = Some((day, cheapest.cents));
                    }
                }
                day = day.tomorrow().map_err(|e| ProviderError::parse(format!("date {day}: {e}")))?;
            }
        }
        let first_listed = self.first_market.map(|(day, _)| day);
        Ok(PriceHistory { product, currency: self.currency, points, first_listed })
    }

    /// The price of the product on the local day `day`, with lowest and average of the shops.
    pub(crate) fn price_on(&self, product: ProductRef, day: Date) -> DatedPrice {
        if self.is_empty() {
            return DatedPrice::NoData { reason: "the platform has no price history for this product".to_string() };
        }
        let market = self.market_on(day);
        if let Some(quote) = self.quote(product.clone(), day, &market, QuoteBasis::PriceHistory) {
            return DatedPrice::Price(quote);
        }
        // No price on the exact day: one from the same week stands in (up to
        // MAX_HISTORY_LOOKAHEAD_DAYS days before, then after, never after today); the quote
        // carries the real day.
        let today = self.today();
        let span = i64::from(MAX_HISTORY_LOOKAHEAD_DAYS);
        for offset in (1..=span).map(|n| -n).chain(1..=span) {
            let Some(other) = day.checked_add(jiff::Span::new().days(offset)).ok().filter(|d| *d <= today) else {
                continue;
            };
            let market = self.market_on(other);
            if let Some(quote) = self.quote(product.clone(), other, &market, QuoteBasis::PriceHistory) {
                return DatedPrice::Price(quote);
            }
        }
        match self.first_market {
            Some((first, cents)) if first > day => {
                DatedPrice::NotYetListed { first_listed: first, first_price: Some(Money::new(cents, self.currency)) }
            }
            Some(_) => DatedPrice::NoData {
                reason: format!(
                    "no shop had a current offer on {day} (every known offer had ended or was older than three years)"
                ),
            },
            None => DatedPrice::NoData { reason: "the platform history holds no credible offer".to_string() },
        }
    }

    /// A quote for `day` built from `market`; `None` for an empty market.
    ///
    /// `offers` stays empty: the shops of a past day can no longer be ordered from (see
    /// [`PriceQuote::offers`]).
    pub(crate) fn quote(
        &self,
        product: ProductRef,
        day: Date,
        market: &[Member],
        basis: QuoteBasis,
    ) -> Option<PriceQuote> {
        let offers: Vec<Offer> = market
            .iter()
            .map(|m| Offer {
                merchant: m.shop.clone(),
                price: Money::new(m.cents, self.currency),
                url: None,
                in_stock: None,
            })
            .collect();
        let stats = summarize_offers(&offers, OFFERS_KEPT)?;
        Some(PriceQuote {
            product,
            title: None,
            image_url: None,
            date: day,
            lowest: stats.lowest,
            average: Some(stats.average),
            offer_count: Some(stats.count),
            offers: Vec::new(),
            basis,
            conversion: None,
            platforms: Vec::new(),
        })
    }
}

/// A JSON price in minor units as an integer; `None` when it is not a positive, sane number.
fn minor_units(price: &Number) -> Option<i64> {
    let cents = match price.as_i64() {
        Some(cents) => cents,
        // Not seen in any answer; a fractional minor unit is rounded to the nearest one.
        None => {
            let value = price.as_f64().filter(|v| v.is_finite() && v.abs() < 1e15)?;
            value.round() as i64
        }
    };
    (cents > 0 && cents < 1_000_000_000_000).then_some(cents)
}

/// Walks the events in time order, keeping the latest state of every offer.
struct Sweep<'a> {
    timeline: &'a Timeline,
    /// Index of the next event to apply.
    next: usize,
    states: Vec<Option<State>>,
}

impl<'a> Sweep<'a> {
    fn new(timeline: &'a Timeline) -> Self {
        Sweep { timeline, next: 0, states: vec![None; timeline.offers.len()] }
    }

    /// Applies every event up to the end of the local day `day`.
    fn advance(&mut self, day: Date) {
        while let Some(event) = self.timeline.events.get(self.next) {
            if event.day > day {
                break;
            }
            if let Some(slot) = usize::try_from(event.offer).ok().and_then(|i| self.states.get_mut(i)) {
                *slot = Some(State { cents: event.cents, active: event.active, day: event.day });
            }
            self.next += 1;
        }
    }

    /// The market on `day` given the events applied so far, cheapest first, one offer per shop.
    /// `level` is the day's price level (no junk filter without one).
    fn market(&self, day: Date, level: Option<i64>) -> Vec<Member> {
        let within = |cents: i64, reference: i64, low: i128, high: i128| {
            let (c, r) = (i128::from(cents), i128::from(reference));
            c * 100 >= r * low && c * 100 <= r * high
        };
        // (offer index, price, age in days)
        let mut live: Vec<(usize, i64, i32)> = Vec::new();
        for (offer, state) in self.states.iter().enumerate() {
            let Some(state) = state else { continue };
            if !state.active || level.is_some_and(|l| !within(state.cents, l, JUNK_LOW_PERCENT, JUNK_HIGH_PERCENT)) {
                continue;
            }
            let age = (day - state.day).get_days();
            if age <= HARD_CAP_DAYS {
                live.push((offer, state.cents, age));
            }
        }
        let fresh = live.iter().filter(|&&(_, _, age)| age <= FRESH_DAYS).count();
        if fresh >= MIN_FRESH_OFFERS {
            live.retain(|&(_, _, age)| age <= FRESH_DAYS);
        } else if live.len() < 2 && live.iter().all(|&(_, _, age)| age > FRESH_DAYS) {
            // A lone offer nobody has touched for a year is no market (stray feed junk).
            live.clear();
        }
        live.sort_by_key(|&(offer, cents, _)| (cents, offer));
        // Each shop once, with its cheapest offer.
        let offers = &self.timeline.offers;
        let mut seen_shops = HashSet::new();
        live.retain(|&(offer, _, _)| seen_shops.insert(offers.get(offer).map(|o| o.id)));
        if let Some(&(_, median, _)) = live.get(live.len() / 2) {
            live.retain(|&(_, cents, _)| within(cents, median, DAY_LOW_PERCENT, DAY_HIGH_PERCENT));
        }
        // A lone offer must also sit near the day's price level: one stray listing far from it
        // (a mis-merged feed before the release) is no market.
        if let ([(_, cents, _)], Some(level)) = (live.as_slice(), level)
            && !within(*cents, level, DAY_LOW_PERCENT, DAY_HIGH_PERCENT)
        {
            live.clear();
        }
        live.into_iter()
            .map(|(offer, cents, _)| Member {
                shop: offers.get(offer).map(|o| o.name.clone()).unwrap_or_default(),
                cents,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::{SITES, site_for};
    use wmpcw_model::Country;

    fn site(code: &[u8; 2]) -> &'static Site {
        site_for(Country::from_code(*code)).expect("site")
    }

    fn product() -> ProductRef {
        ProductRef { provider: "pricespy".into(), id: "1".into(), url: "https://pricespy.co.uk/product.php?p=1".into() }
    }

    fn d(y: i16, m: i8, day: i8) -> Date {
        Date::new(y, m, day).expect("date")
    }

    /// Builds a history answer from `(shopId, offerId, date, active, price in minor units)`.
    fn json(items: &[(u64, &str, &str, bool, i64)]) -> Vec<u8> {
        let items: Vec<String> = items
            .iter()
            .map(|(shop, offer, date, active, price)| {
                format!(
                    r#"{{"shopId":{shop},"shopOfferId":"{offer}","shopName":"Shop{shop}","date":"{date}","active":{active},"price":{price},"isMembershipPrice":false}}"#
                )
            })
            .collect();
        format!(r#"{{"priceHistory":{{"historyItems":[{}],"shops":[]}},"selectedShops":[]}}"#, items.join(","))
            .into_bytes()
    }

    fn timeline(site: &Site, items: &[(u64, &str, &str, bool, i64)]) -> Timeline {
        Timeline::from_json(&json(items), site).expect("timeline")
    }

    fn lowest(price: &DatedPrice) -> i64 {
        match price {
            DatedPrice::Price(q) => q.lowest.cents,
            other => panic!("not a price: {other:?}"),
        }
    }

    #[test]
    fn last_event_per_offer_wins_and_inactive_offers_end() {
        let gb = site(b"GB");
        let tl = timeline(
            gb,
            &[
                (1, "a", "2021-06-01T00:00:00Z", true, 10_000),
                (1, "a", "2021-06-10T00:00:00Z", true, 9_000),
                (2, "b", "2021-06-02T00:00:00Z", true, 9_500),
                (2, "b", "2021-06-12T00:00:00Z", false, 9_500),
                (3, "c", "2021-06-03T00:00:00Z", true, 11_000),
            ],
        );
        let at = |day| tl.price_on(product(), day);
        assert_eq!(lowest(&at(d(2021, 6, 5))), 9_500);
        assert_eq!(lowest(&at(d(2021, 6, 11))), 9_000);
        match at(d(2021, 6, 20)) {
            DatedPrice::Price(q) => {
                assert_eq!(q.lowest.cents, 9_000);
                assert_eq!(q.offer_count, Some(2));
                // History quotes list no offers (nobody can order from a past day's shops).
                assert!(q.offers.is_empty());
                assert_eq!(q.average.map(|m| m.cents), Some(10_000));
                assert_eq!(q.basis, QuoteBasis::PriceHistory);
                assert_eq!(q.date, d(2021, 6, 20));
                assert_eq!(q.lowest.currency, Currency::GBP);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_day_is_the_local_day_of_the_market() {
        // 2021-06-17T23:00:00Z is local midnight of June 18 in London (BST), and 01:00 of June 18 in Helsinki is
        // 2021-06-17T22:00:00Z: both belong to June 18 locally and not to June 17.
        let gb = timeline(
            site(b"GB"),
            &[(1, "a", "2021-06-17T23:00:00Z", true, 5_000), (2, "b", "2021-06-17T23:00:00Z", true, 5_100)],
        );
        assert!(gb.market_on(d(2021, 6, 17)).is_empty());
        assert_eq!(lowest(&gb.price_on(product(), d(2021, 6, 18))), 5_000);
        // The same instant is still June 17 in a zone behind UTC+1 and June 18 for one ahead; Finland is at UTC+3 in summer.
        let fi = timeline(site(b"FI"), &[(1, "a", "2021-06-17T22:00:00Z", true, 5_000)]);
        assert!(fi.market_on(d(2021, 6, 17)).is_empty());
        assert_eq!(lowest(&fi.price_on(product(), d(2021, 6, 18))), 5_000);
        // Winter time: midnight in Stockholm is 23:00Z of the day before.
        let se = timeline(site(b"SE"), &[(1, "a", "2021-01-14T23:00:00Z", true, 5_000)]);
        assert!(se.market_on(d(2021, 1, 14)).is_empty());
        assert_eq!(lowest(&se.price_on(product(), d(2021, 1, 15))), 5_000);
    }

    #[test]
    fn junk_prices_and_member_prices_do_not_count() {
        let gb = site(b"GB");
        let mut items = vec![
            (1, "a", "2021-06-01T00:00:00Z", true, 10_000),
            (2, "b", "2021-06-01T00:00:00Z", true, 10_500),
            (3, "c", "2021-06-01T00:00:00Z", true, 11_000),
            (4, "junk-low", "2021-06-01T00:00:00Z", true, 300),
            (5, "junk-high", "2021-06-01T00:00:00Z", true, 90_000),
        ];
        let tl = timeline(gb, &items);
        match tl.price_on(product(), d(2021, 6, 10)) {
            DatedPrice::Price(q) => {
                assert_eq!(q.lowest.cents, 10_000);
                assert_eq!(q.offer_count, Some(3));
            }
            other => panic!("{other:?}"),
        }
        // A member-only event is ignored completely, even when it is the cheapest.
        items.clear();
        let body = br#"{"priceHistory":{"historyItems":[
            {"shopId":1,"shopOfferId":"a","shopName":"A","date":"2021-06-01T00:00:00Z","active":true,"price":10000,"isMembershipPrice":false},
            {"shopId":2,"shopOfferId":"m","shopName":"Club","date":"2021-06-01T00:00:00Z","active":true,"price":7000,"isMembershipPrice":true}
        ]}}"#;
        let tl = Timeline::from_json(body, gb).expect("ok");
        assert_eq!(lowest(&tl.price_on(product(), d(2021, 6, 10))), 10_000);
    }

    #[test]
    fn day_band_drops_offers_far_from_the_median() {
        let gb = site(b"GB");
        let tl = timeline(
            gb,
            &[
                (1, "a", "2021-06-01T00:00:00Z", true, 10_000),
                (2, "b", "2021-06-01T00:00:00Z", true, 10_200),
                (3, "c", "2021-06-01T00:00:00Z", true, 10_400),
                (4, "d", "2021-06-01T00:00:00Z", true, 10_600),
                // Inside the junk band (35 %..300 %) of the product but below half of the day's median.
                (5, "e", "2021-06-01T00:00:00Z", true, 4_000),
            ],
        );
        let market = tl.market_on(d(2021, 6, 2));
        assert_eq!(market.len(), 4);
        assert_eq!(market[0].cents, 10_000);
    }

    #[test]
    fn stale_offers_are_only_used_when_fresh_ones_are_scarce() {
        let gb = site(b"GB");
        // Three fresh offers around 100, one stale offer of 150 from 2020-01: the stale one is ignored.
        let tl = timeline(
            gb,
            &[
                (9, "old", "2020-01-01T00:00:00Z", true, 15_000),
                (1, "a", "2021-05-01T00:00:00Z", true, 10_000),
                (2, "b", "2021-05-01T00:00:00Z", true, 10_100),
                (3, "c", "2021-05-01T00:00:00Z", true, 10_200),
            ],
        );
        assert_eq!(tl.market_on(d(2021, 6, 1)).len(), 3);
        // With one fresh offer only, the stale one is added (and the band keeps both).
        let tl = timeline(
            gb,
            &[(9, "old", "2020-01-01T00:00:00Z", true, 15_000), (1, "a", "2021-05-01T00:00:00Z", true, 10_000)],
        );
        assert_eq!(tl.market_on(d(2021, 6, 1)).len(), 2);
        // Older than three years never counts.
        let tl = timeline(
            gb,
            &[(9, "old", "2017-01-01T00:00:00Z", true, 15_000), (1, "a", "2021-05-01T00:00:00Z", true, 15_500)],
        );
        let market = tl.market_on(d(2021, 6, 1));
        assert_eq!(market.len(), 1);
        assert_eq!(market[0].shop, "Shop1");
    }

    #[test]
    fn before_the_first_market_is_not_yet_listed_with_evidence() {
        let gb = site(b"GB");
        let tl = timeline(
            gb,
            &[
                // A recycled single listing from 2015 that ended, then the real market from 2022.
                (7, "scan", "2015-07-30T23:00:00Z", true, 12_498),
                (7, "scan", "2016-11-30T00:00:00Z", false, 9_149),
                (7, "scan", "2022-01-04T00:00:00Z", true, 17_999),
                (8, "inf", "2022-01-08T00:00:00Z", true, 17_975),
                (9, "tek", "2022-01-11T00:00:00Z", true, 17_609),
            ],
        );
        match tl.price_on(product(), d(2021, 6, 18)) {
            DatedPrice::NotYetListed { first_listed, first_price } => {
                assert_eq!(first_listed, d(2022, 1, 8));
                assert_eq!(first_price, Some(Money::new(17_975, Currency::GBP)));
            }
            other => panic!("{other:?}"),
        }
        // The single offer of the first days is a price for those days.
        assert_eq!(lowest(&tl.price_on(product(), d(2022, 1, 5))), 17_999);
    }

    #[test]
    fn a_market_that_ended_is_no_data_not_not_yet_listed() {
        let gb = site(b"GB");
        let tl = timeline(
            gb,
            &[
                (1, "a", "2019-01-01T00:00:00Z", true, 10_000),
                (2, "b", "2019-01-01T00:00:00Z", true, 10_100),
                (1, "a", "2019-06-01T00:00:00Z", false, 10_000),
                (2, "b", "2019-06-01T00:00:00Z", false, 10_100),
                (3, "c", "2022-01-01T00:00:00Z", true, 9_000),
                (4, "d", "2022-01-01T00:00:00Z", true, 9_100),
            ],
        );
        assert!(matches!(tl.price_on(product(), d(2020, 1, 1)), DatedPrice::NoData { .. }));
        assert!(matches!(tl.price_on(product(), d(2018, 1, 1)), DatedPrice::NotYetListed { .. }));
    }

    #[test]
    fn a_price_of_the_same_week_stands_in_for_an_empty_day() {
        let tl = timeline(
            site(b"GB"),
            &[
                (1, "a", "2019-01-01T00:00:00Z", true, 10_000),
                (2, "b", "2019-01-01T00:00:00Z", true, 10_100),
                (1, "a", "2019-06-01T00:00:00Z", false, 10_000),
                (2, "b", "2019-06-01T00:00:00Z", false, 10_100),
                (3, "c", "2022-01-01T00:00:00Z", true, 9_000),
                (4, "d", "2022-01-01T00:00:00Z", true, 9_100),
            ],
        );
        // The day after the last offer ended: the price of the day before, dated with that real day.
        match tl.price_on(product(), d(2019, 6, 2)) {
            DatedPrice::Price(q) => {
                assert_eq!(q.lowest.cents, 10_000);
                assert_eq!(q.date, d(2019, 5, 31));
            }
            other => panic!("{other:?}"),
        }
        // Two days before the first market: the first price, dated with its real day.
        match tl.price_on(product(), d(2018, 12, 30)) {
            DatedPrice::Price(q) => assert_eq!(q.date, d(2019, 1, 1)),
            other => panic!("{other:?}"),
        }
        // Eight days away is too far.
        assert!(matches!(tl.price_on(product(), d(2019, 6, 9)), DatedPrice::NoData { .. }));
        assert!(matches!(tl.price_on(product(), d(2018, 12, 20)), DatedPrice::NotYetListed { .. }));
    }

    #[test]
    fn empty_history_is_no_data() {
        let gb = site(b"GB");
        let body = br#"{"priceHistory":{"historyItems":[],"oldestHistoryItem":null,"newestHistoryItem":null,"shops":[]},"selectedShops":[]}"#;
        let tl = Timeline::from_json(body, gb).expect("ok");
        assert!(tl.is_empty());
        assert!(matches!(tl.price_on(product(), d(2021, 6, 18)), DatedPrice::NoData { .. }));
        let history = tl.series(product(), d(2021, 6, 18)).expect("series");
        assert!(history.points.is_empty());
        assert_eq!(history.first_listed, None);
    }

    #[test]
    fn bad_bodies_are_parse_errors_and_odd_items_are_skipped() {
        let gb = site(b"GB");
        assert!(matches!(Timeline::from_json(b"<html>nope</html>", gb), Err(ProviderError::Parse(_))));
        assert!(matches!(Timeline::from_json(br#"{"other":1}"#, gb), Err(ProviderError::Parse(_))));
        let body = br#"{"priceHistory":{"historyItems":[
            {"shopId":1,"shopOfferId":"a","shopName":"A","date":"not a date","active":true,"price":100},
            {"shopId":1,"shopOfferId":"a","date":"2021-06-01T00:00:00Z","active":true},
            {"shopId":1,"shopOfferId":"a","date":"2021-06-01T00:00:00Z","active":true,"price":-5},
            {"shopId":1,"shopOfferId":7,"date":"2021-06-01T00:00:00Z","active":true,"price":12345}
        ]}}"#;
        let tl = Timeline::from_json(body, gb).expect("ok");
        assert_eq!(lowest(&tl.price_on(product(), d(2021, 6, 2))), 12_345);
    }

    #[test]
    fn series_is_a_compact_daily_minimum() {
        let gb = site(b"GB");
        let tl = timeline(
            gb,
            &[
                (1, "a", "2021-06-01T00:00:00Z", true, 10_000),
                (2, "b", "2021-06-01T00:00:00Z", true, 10_500),
                (1, "a", "2021-06-05T00:00:00Z", true, 9_900),
                (1, "a", "2021-06-06T00:00:00Z", true, 9_900),
            ],
        );
        let history = tl.series(product(), d(2021, 7, 1)).expect("series");
        let got: Vec<(Date, i64)> = history.points.iter().map(|p| (p.date, p.lowest.cents)).collect();
        // First day, the change on June 5, then the heartbeat every 14 days (June 19, July 3 is past `until`).
        assert_eq!(got, vec![(d(2021, 6, 1), 10_000), (d(2021, 6, 5), 9_900), (d(2021, 6, 19), 9_900)]);
        assert_eq!(history.currency, Currency::GBP);
        assert_eq!(history.first_listed, Some(d(2021, 6, 1)));
        // The point lookup of the model works on it: June 30 is 11 days after the last point.
        assert_eq!(
            history.at(d(2021, 6, 30), wmpcw_core::provider::MAX_HISTORY_GAP_DAYS).map(|p| p.lowest.cents),
            Some(9_900)
        );
    }

    /// Real answers of the platform, trimmed (see tests/fixtures); the expected numbers are the
    /// reconstruction of those events and agree with the research verification (e.g. the
    /// cheapest Ryzen 5 5600X offer of 2021-06-18 at Deals United for 221.05 GBP).
    const UK_5600X: &[u8] = include_bytes!("../tests/fixtures/history_gb_5588360.json");
    const SE_5600X: &[u8] = include_bytes!("../tests/fixtures/history_se_5588360.json");
    const UK_12400F: &[u8] = include_bytes!("../tests/fixtures/history_gb_12400f_5948013.json");
    const UK_MX500: &[u8] = include_bytes!("../tests/fixtures/history_gb_mx500_4644069.json");
    const UK_3060TI: &[u8] = include_bytes!("../tests/fixtures/history_gb_rtx3060ti_5667793.json");
    const UK_RM750X_V3: &[u8] = include_bytes!("../tests/fixtures/history_gb_rm750x_v3_5794731.json");
    const FR_5600X: &[u8] = include_bytes!("../tests/fixtures/history_fr_5588360_oneyear.json");
    /// The launch period and the last two years of the full answers (the years between left out).
    const UK_5600X_LAUNCH_AND_RECENT: &[u8] =
        include_bytes!("../tests/fixtures/history_gb_5588360_launch_and_recent.json");
    const UK_MX500_LAUNCH_AND_RECENT: &[u8] =
        include_bytes!("../tests/fixtures/history_gb_mx500_launch_and_recent.json");

    fn quote(price: DatedPrice) -> PriceQuote {
        match price {
            DatedPrice::Price(q) => q,
            other => panic!("not a price: {other:?}"),
        }
    }

    #[test]
    fn real_uk_history_of_the_5600x() {
        let tl = Timeline::from_json(UK_5600X, site(b"GB")).expect("timeline");
        let q = quote(tl.price_on(product(), d(2021, 6, 18)));
        assert_eq!(q.lowest, Money::new(22_105, Currency::GBP));
        assert_eq!(q.offer_count, Some(16));
        assert_eq!(q.average, Some(Money::new(24_828, Currency::GBP)));
        assert!(q.offers.is_empty());
        assert_eq!(tl.market_on(d(2021, 6, 18))[0].shop, "Deals United Worldwide");
        // Junk events of 2013-2018 (a 33.09 GBP DinoPC row, a 791 GBP TechnoWorld row) are no market.
        match tl.price_on(product(), d(2019, 3, 1)) {
            DatedPrice::NotYetListed { first_listed, first_price } => {
                assert_eq!(first_listed, d(2020, 12, 5));
                assert_eq!(first_price, Some(Money::new(29_999, Currency::GBP)));
            }
            other => panic!("{other:?}"),
        }
        // The compact series agrees with the day lookup.
        let history = tl.series(product(), d(2022, 6, 30)).expect("series");
        assert_eq!(history.first_listed, Some(d(2020, 12, 5)));
        assert!(history.points.windows(2).all(|w| w[0].date < w[1].date));
        assert!(history.points.len() < 400, "{} points", history.points.len());
        assert_eq!(history.at(d(2021, 6, 18), 21).map(|p| p.lowest.cents), Some(22_105));
    }

    #[test]
    fn junk_is_judged_against_the_price_level_of_its_time() {
        // With the full history, the product now costs ~121 GBP. A stray 60.93 GBP listing of
        // 2019 is within a factor two of that, but far below the ~300 GBP of the real launch
        // market: it must not become the price of a day before the release.
        let tl = Timeline::from_json(UK_5600X_LAUNCH_AND_RECENT, site(b"GB")).expect("timeline");
        match tl.price_on(product(), d(2019, 3, 1)) {
            DatedPrice::NotYetListed { first_listed, .. } => assert_eq!(first_listed, d(2020, 12, 5)),
            other => panic!("{other:?}"),
        }
        // The first shop (CCL, 2020-10-12) listed it before the market formed: a real price.
        assert_eq!(lowest(&tl.price_on(product(), d(2020, 11, 10))), 27_999);
        let q = quote(tl.price_on(product(), d(2026, 12, 18)));
        assert_eq!((q.lowest.cents, q.offer_count, q.average.map(|m| m.cents)), (12_090, Some(8), Some(12_238)));

        // The MX500 cost ~220 GBP in early 2018 and ~63 GBP now: the launch offers are real.
        let mx500 = Timeline::from_json(UK_MX500_LAUNCH_AND_RECENT, site(b"GB")).expect("timeline");
        let q = quote(mx500.price_on(product(), d(2018, 3, 1)));
        assert_eq!((q.lowest.cents, q.offer_count, q.average.map(|m| m.cents)), (21_565, Some(6), Some(22_220)));
        assert_eq!(mx500.market_on(d(2018, 3, 1))[0].shop, "LambdaTek");
        let history = mx500.series(product(), d(2018, 12, 31)).expect("series");
        assert_eq!(history.first_listed, Some(d(2018, 1, 9)));
    }

    #[test]
    fn each_shop_counts_once_with_its_cheapest_offer() {
        let gb = site(b"GB");
        let tl = timeline(
            gb,
            &[
                (29044, "ebay-1", "2021-06-01T00:00:00Z", true, 10_000),
                (29044, "ebay-2", "2021-06-01T00:00:00Z", true, 10_100),
                (29044, "ebay-3", "2021-06-01T00:00:00Z", true, 10_200),
                (2, "b", "2021-06-01T00:00:00Z", true, 11_000),
                (3, "c", "2021-06-01T00:00:00Z", true, 12_000),
            ],
        );
        let market = tl.market_on(d(2021, 6, 2));
        let got: Vec<(&str, i64)> = market.iter().map(|m| (m.shop.as_str(), m.cents)).collect();
        assert_eq!(got, vec![("Shop29044", 10_000), ("Shop2", 11_000), ("Shop3", 12_000)]);
        let q = quote(tl.price_on(product(), d(2021, 6, 2)));
        assert_eq!((q.offer_count, q.average.map(|m| m.cents)), (Some(3), Some(11_000)));
    }

    #[test]
    fn fractional_minor_units_are_rounded_and_absurd_ones_skipped() {
        let gb = site(b"GB");
        let body = br#"{"priceHistory":{"historyItems":[
            {"shopId":1,"shopOfferId":"a","shopName":"A","date":"2021-06-01T00:00:00Z","active":true,"price":12345.6},
            {"shopId":2,"shopOfferId":"b","shopName":"B","date":"2021-06-01T00:00:00Z","active":true,"price":1e300},
            {"shopId":3,"shopOfferId":"c","shopName":"C","date":"2021-06-01T00:00:00Z","active":true,"price":0}
        ]}}"#;
        let tl = Timeline::from_json(body, gb).expect("ok");
        assert_eq!(lowest(&tl.price_on(product(), d(2021, 6, 2))), 12_346);
    }

    #[test]
    fn real_swedish_history_of_the_5600x() {
        let tl = Timeline::from_json(SE_5600X, site(b"SE")).expect("timeline");
        let q = quote(tl.price_on(product(), d(2021, 6, 18)));
        assert_eq!(q.lowest, Money::new(299_000, Currency::SEK));
        assert_eq!(tl.market_on(d(2021, 6, 18))[0].shop, "NetOnNet");
        assert_eq!(q.offer_count, Some(7));
        assert!(matches!(tl.price_on(product(), d(2019, 3, 1)), DatedPrice::NotYetListed { .. }));
    }

    #[test]
    fn real_history_of_the_12400f_is_not_yet_listed_in_june_2021() {
        let tl = Timeline::from_json(UK_12400F, site(b"GB")).expect("timeline");
        match tl.price_on(product(), d(2021, 6, 18)) {
            DatedPrice::NotYetListed { first_listed, first_price } => {
                assert_eq!(first_listed, d(2022, 1, 8));
                assert_eq!(first_price, Some(Money::new(17_975, Currency::GBP)));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(quote(tl.price_on(product(), d(2022, 1, 5))).lowest.cents, 17_999);
        let q = quote(tl.price_on(product(), d(2023, 3, 1)));
        assert_eq!((q.lowest.cents, q.offer_count), (12_257, Some(19)));
    }

    #[test]
    fn real_histories_of_other_parts() {
        let mx500 = Timeline::from_json(UK_MX500, site(b"GB")).expect("timeline");
        let q = quote(mx500.price_on(product(), d(2021, 6, 18)));
        assert_eq!((q.lowest.cents, q.offer_count), (7_798, Some(17)));
        // A single live offer is still a price (RTX 3060 Ti in the 2021 shortage: 560.35 GBP).
        let gpu = Timeline::from_json(UK_3060TI, site(b"GB")).expect("timeline");
        let q = quote(gpu.price_on(product(), d(2021, 6, 18)));
        assert_eq!((q.lowest.cents, q.offer_count), (56_035, Some(1)));
        assert_eq!(gpu.market_on(d(2021, 6, 18))[0].shop, "Tekshop247");
        let psu = Timeline::from_json(UK_RM750X_V3, site(b"GB")).expect("timeline");
        assert_eq!(quote(psu.price_on(product(), d(2021, 6, 18))).lowest.cents, 11_593);
        assert!(matches!(psu.price_on(product(), d(2021, 3, 1)), DatedPrice::NotYetListed { .. }));
    }

    #[test]
    fn french_history_gives_todays_market_without_the_html_page() {
        let tl = Timeline::from_json(FR_5600X, site(b"FR")).expect("timeline");
        let market = tl.market_on(d(2026, 12, 17));
        assert_eq!(market.len(), 8);
        assert_eq!(market[0].cents, 13_069);
        let q = tl.quote(product(), d(2026, 12, 17), &market, QuoteBasis::PriceHistory).expect("quote");
        assert_eq!(q.lowest.currency, Currency::EUR);
    }

    #[test]
    fn every_site_has_a_working_time_zone_for_timeline() {
        for site in &SITES {
            let tl = timeline(site, &[(1, "a", "2021-06-01T00:00:00Z", true, 1_000)]);
            assert!(!tl.is_empty());
            assert_eq!(tl.currency, site.currency());
        }
    }
}
