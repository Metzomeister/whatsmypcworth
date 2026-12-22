//! What the user interface knows: the latest component list, pricing states, the pricing
//! context and replies to dialogs. Events from the backend are applied here; drawing code only
//! reads it.

use egui_plot::PlotPoint;
use std::collections::HashMap;
use wmpcw_model::pricing::totals;
use wmpcw_model::{
    Component, ComponentId, ComponentPricing, Country, Currency, Event, NoticeLevel, PriceHistory, PriceState,
    PriceStatus, PricingContext, ProductCandidate, QuoteBasis, SkipReason, Totals,
};

/// Reply state of the product search in the chooser dialog.
#[derive(Clone, Debug, PartialEq)]
pub enum SearchState {
    Pending { query: String },
    Done { query: String, result: Result<Vec<ProductCandidate>, String> },
}

/// Loading state of a price history.
#[derive(Clone, Debug)]
pub enum HistoryState {
    Loading,
    Ready {
        history: PriceHistory,
        /// The series as plot points (x = days since 1970-01-01, y = major units), built once.
        points: Vec<PlotPoint>,
    },
    Failed(String),
}

/// A message for the user.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub level: NoticeLevel,
    pub key: String,
    pub message: String,
}

/// Prices of a finished "today" run, to compare a past day with.
#[derive(Clone, Debug, PartialEq)]
pub struct TodayPrices {
    pub country: Country,
    pub currency: Currency,
    /// Cheapest price of one unit of every component that had a price today.
    pub unit_lowest: HashMap<ComponentId, wmpcw_model::Money>,
}

/// How the shown past day compares with today, over the parts priced on both days.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Difference {
    /// Past total minus today's total of the compared parts (negative = cheaper back then).
    pub amount: wmpcw_model::Money,
    /// Number of parts that have a price on both days.
    pub compared: u32,
    /// `true` when every part priced on either day is part of the comparison.
    pub complete: bool,
}

/// Facts for the hint chips under the total.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hints {
    /// Currencies prices were converted from (sorted, unique).
    pub converted_from: Vec<Currency>,
    pub not_yet_available: u32,
    pub from_archive: u32,
    /// Priceable parts that ended without a price (no data, no match, failed).
    pub without_price: u32,
}

/// The whole UI-side model.
#[derive(Default)]
pub struct Model {
    pub components: Vec<Component>,
    pub pricing: HashMap<ComponentId, ComponentPricing>,
    pub context: Option<PricingContext>,
    pub busy: bool,
    /// `true` once any `Busy(true)` was seen.
    pub ever_busy: bool,
    /// `true` between `ScanStarted` and the next `Components`.
    pub scanning: bool,
    /// `true` once a component list arrived.
    pub have_components: bool,
    pub scan_ms: Option<f32>,
    pub scan_warnings: Vec<String>,
    pub today: Option<TodayPrices>,
    pub search: HashMap<ComponentId, SearchState>,
    pub history: HashMap<ComponentId, HistoryState>,
    /// Notices not yet shown.
    pub notices: Vec<Notice>,
    /// Increases with every change; caches compare it.
    pub revision: u64,
}

/// Pricing of a component nothing arrived for yet.
static IDLE: ComponentPricing = ComponentPricing { matched: None, state: PriceState::Idle };

/// The fixed pricing of a component that is skipped for `reason`.
fn skipped_pricing(reason: SkipReason) -> &'static ComponentPricing {
    const fn skipped(reason: SkipReason) -> ComponentPricing {
        ComponentPricing { matched: None, state: PriceState::Done(PriceStatus::Skipped(reason)) }
    }
    static INTEGRATED: ComponentPricing = skipped(SkipReason::IntegratedGraphics);
    static ONBOARD: ComponentPricing = skipped(SkipReason::Onboard);
    static OEM: ComponentPricing = skipped(SkipReason::OemOnly);
    static UNIDENTIFIED: ComponentPricing = skipped(SkipReason::Unidentified);
    static EXCLUDED: ComponentPricing = skipped(SkipReason::ExcludedByUser);
    match reason {
        SkipReason::IntegratedGraphics => &INTEGRATED,
        SkipReason::Onboard => &ONBOARD,
        SkipReason::OemOnly => &OEM,
        SkipReason::Unidentified => &UNIDENTIFIED,
        SkipReason::ExcludedByUser => &EXCLUDED,
    }
}

fn skipped_state(reason: SkipReason) -> &'static PriceState {
    &skipped_pricing(reason).state
}

/// Days since 1970-01-01 for a date (the x axis of the history chart).
pub fn day_number(date: wmpcw_model::Date) -> f64 {
    let epoch = jiff::civil::date(1970, 1, 1);
    f64::from((date - epoch).get_days())
}

/// The date of a day number (inverse of [`day_number`]).
pub fn date_of_day_number(day: f64) -> Option<wmpcw_model::Date> {
    if !day.is_finite() || day.abs() > 200_000.0 {
        return None;
    }
    jiff::civil::date(1970, 1, 1).checked_add(jiff::Span::new().days(day.round() as i64)).ok()
}

impl Model {
    /// Applies one backend event. Image events are not handled here.
    pub fn apply(&mut self, event: Event) {
        self.revision += 1;
        match event {
            Event::ScanStarted => self.scanning = true,
            Event::Components { components, scan_ms, warnings } => {
                self.pricing.retain(|id, _| components.iter().any(|c| &c.id == id));
                self.history.retain(|id, _| components.iter().any(|c| &c.id == id));
                // Ids of parts added by hand are used again: a price of today belongs to a part
                // only while that part stays in the list under the same name.
                if let Some(today) = &mut self.today {
                    let name = |list: &[Component], id: &ComponentId| {
                        list.iter().find(|c| c.id == *id).map(|c| c.name.clone())
                    };
                    today.unit_lowest.retain(|id, _| {
                        let new = name(&components, id);
                        new.is_some() && new == name(&self.components, id)
                    });
                }
                self.components = components;
                self.scanning = false;
                self.have_components = true;
                if scan_ms.is_some() {
                    self.scan_ms = scan_ms;
                    self.scan_warnings = warnings;
                }
            }
            Event::Context(context) => {
                // A new run starts: earlier results belong to another region or day.
                self.pricing.clear();
                self.history.clear();
                self.context = Some(context);
            }
            Event::Pricing { generation, component, pricing } => {
                if self.context.as_ref().is_some_and(|c| c.generation == generation) {
                    // Another product (re-pinned or matched again): its chart is another one.
                    let key = |p: &ComponentPricing| {
                        p.matched.as_ref().map(|m| (m.product.provider.clone(), m.product.id.clone()))
                    };
                    if self.pricing.get(&component).map(key) != Some(key(&pricing)) {
                        self.history.remove(&component);
                    }
                    self.pricing.insert(component, pricing);
                }
            }
            Event::SearchResults { component, query, result } => {
                // Only the reply to the latest query counts.
                if matches!(self.search.get(&component), Some(SearchState::Pending { query: q }) if *q == query) {
                    self.search.insert(component, SearchState::Done { query, result });
                }
            }
            Event::History { component, result } => {
                // Only replies that are still awaited: a new run forgets all histories (they may
                // be in another currency), and a late reply from before must not come back.
                if !matches!(self.history.get(&component), Some(HistoryState::Loading)) {
                    return;
                }
                let state = match result {
                    Ok(history) => {
                        let points = history
                            .points
                            .iter()
                            .map(|p| PlotPoint::new(day_number(p.date), p.lowest.major()))
                            .collect();
                        HistoryState::Ready { history, points }
                    }
                    Err(message) => HistoryState::Failed(message),
                };
                self.history.insert(component, state);
            }
            Event::Image { .. } => {}
            Event::Notice { level, key, message } => self.notices.push(Notice { level, key, message }),
            Event::Busy(busy) => {
                self.busy = busy;
                self.ever_busy |= busy;
                if !busy {
                    self.remember_today();
                }
            }
        }
    }

    fn remember_today(&mut self) {
        let Some(ctx) = &self.context else { return };
        if ctx.date.is_some() {
            return;
        }
        let t = self.totals();
        if t.pending || t.priced == 0 {
            return;
        }
        let unit_lowest = self
            .components
            .iter()
            .filter(|c| c.skip.is_none())
            .filter_map(|c| {
                let q = self.pricing.get(&c.id)?.quote()?;
                (q.lowest.currency == ctx.currency).then(|| (c.id.clone(), q.lowest))
            })
            .collect();
        self.today = Some(TodayPrices { country: ctx.region.country, currency: ctx.currency, unit_lowest });
    }

    /// Forgets today's price of a part whose product is about to change (chosen or matched
    /// again): it must not be compared with a past price of the new product.
    pub fn forget_today(&mut self, id: &ComponentId) {
        if let Some(today) = &mut self.today {
            today.unit_lowest.remove(id);
        }
        self.revision += 1;
    }

    /// Pricing of a component (idle when nothing arrived yet).
    pub fn pricing_of(&self, id: &ComponentId) -> Option<&ComponentPricing> {
        self.pricing.get(id)
    }

    /// The state shown for a component: skipped parts are final at once. Borrowed, so drawing a
    /// card every frame copies no offers or strings.
    pub fn state_of(&self, component: &Component) -> &PriceState {
        if let Some(reason) = component.skip {
            return skipped_state(reason);
        }
        self.pricing.get(&component.id).map(|p| &p.state).unwrap_or(&IDLE.state)
    }

    /// Sum over all components in the run's currency.
    pub fn totals(&self) -> Totals {
        let currency = self.context.as_ref().map(|c| c.currency).unwrap_or(Currency::EUR);
        totals(
            currency,
            self.components.iter().map(|c| {
                let pricing = match c.skip {
                    Some(reason) => skipped_pricing(reason),
                    None => self.pricing.get(&c.id).unwrap_or(&IDLE),
                };
                (c.quantity, pricing)
            }),
        )
    }

    /// Facts behind the hint chips.
    pub fn hints(&self) -> Hints {
        let mut h = Hints::default();
        for c in self.components.iter().filter(|c| c.skip.is_none()) {
            match self.pricing.get(&c.id).map(|p| &p.state) {
                Some(PriceState::Done(PriceStatus::Priced(q))) => {
                    if let Some(conv) = &q.conversion {
                        let cur = conv.original_lowest.currency;
                        // Same currency: only the country differs, nothing was converted.
                        if cur != q.lowest.currency && !h.converted_from.contains(&cur) {
                            h.converted_from.push(cur);
                        }
                    }
                    if matches!(q.basis, QuoteBasis::ArchiveSnapshot { .. }) {
                        h.from_archive += 1;
                    }
                }
                Some(PriceState::Done(PriceStatus::NotYetAvailable { .. })) => h.not_yet_available += 1,
                Some(PriceState::Done(
                    PriceStatus::NoData { .. } | PriceStatus::NoMatch | PriceStatus::Failed { .. },
                )) => h.without_price += 1,
                _ => {}
            }
        }
        h.converted_from.sort();
        h
    }

    /// Difference of the shown past day to today for the same market, counting only the parts
    /// that have a price on both days (with today's quantities). Comparing the two totals
    /// directly would count a part that did not exist yet as "cheaper back then".
    pub fn difference_to_today(&self) -> Option<Difference> {
        let ctx = self.context.as_ref()?;
        ctx.date?;
        let today = self.today.as_ref()?;
        if today.country != ctx.region.country || today.currency != ctx.currency {
            return None;
        }
        let t = self.totals();
        if t.pending || t.priced == 0 {
            return None;
        }
        let mut cents: i64 = 0;
        let mut compared = 0u32;
        let mut past_only = 0u32;
        let mut today_only = 0u32;
        for c in self.components.iter().filter(|c| c.skip.is_none()) {
            let past = self.pricing.get(&c.id).and_then(|p| p.quote()).filter(|q| q.lowest.currency == ctx.currency);
            match (past, today.unit_lowest.get(&c.id)) {
                (Some(past), Some(now)) => {
                    let delta = past.lowest.cents.saturating_sub(now.cents);
                    cents = cents.saturating_add(delta.saturating_mul(i64::from(c.quantity.max(1))));
                    compared += 1;
                }
                (Some(_), None) => past_only += 1,
                (None, Some(_)) => today_only += 1,
                (None, None) => {}
            }
        }
        (compared > 0).then(|| Difference {
            amount: wmpcw_model::Money::new(cents, ctx.currency),
            compared,
            complete: past_only == 0 && today_only == 0,
        })
    }

    /// Display name of a platform of the current run.
    pub fn platform_name<'a>(&'a self, provider_id: &'a str) -> &'a str {
        self.context
            .as_ref()
            .and_then(|c| c.providers.iter().find(|p| p.id == provider_id))
            .map(|p| p.name.as_str())
            .unwrap_or(provider_id)
    }

    /// `true` when nothing is loading any more (for automated screenshots).
    pub fn is_settled(&self) -> bool {
        self.have_components
            && self.context.is_some()
            && !self.busy
            && !self.scanning
            && !self.search.values().any(|s| matches!(s, SearchState::Pending { .. }))
            && !self.history.values().any(|h| matches!(h, HistoryState::Loading))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmpcw_model::{ComponentKind, IdentityQuality, Money, Origin, PriceQuote, ProductRef, Region, RegionSource};

    fn component(id: &str, quantity: u32, skip: Option<SkipReason>) -> Component {
        Component {
            id: ComponentId::new(id),
            kind: ComponentKind::Cpu,
            vendor: None,
            name: id.to_string(),
            part_number: None,
            quantity,
            summary: String::new(),
            attrs: Default::default(),
            origin: Origin::Detected,
            identity: IdentityQuality::Model,
            skip,
            raw: Vec::new(),
        }
    }

    fn context(generation: u64, date: Option<wmpcw_model::Date>) -> PricingContext {
        PricingContext {
            generation,
            region: Region { country: Country::DE, source: RegionSource::IpGeolocation },
            currency: Currency::EUR,
            date,
            providers: Vec::new(),
        }
    }

    fn priced(cents: i64) -> ComponentPricing {
        let day = jiff::civil::date(2026, 12, 19);
        ComponentPricing {
            matched: None,
            state: PriceState::Done(PriceStatus::Priced(PriceQuote {
                product: ProductRef { provider: "p".into(), id: "1".into(), url: String::new() },
                title: None,
                image_url: None,
                date: day,
                lowest: Money::new(cents, Currency::EUR),
                average: Some(Money::new(cents + 1000, Currency::EUR)),
                offer_count: None,
                offers: Vec::new(),
                basis: QuoteBasis::LiveOffers,
                conversion: None,
                platforms: Vec::new(),
            })),
        }
    }

    fn pricing(generation: u64, id: &str, pricing: ComponentPricing) -> Event {
        Event::Pricing { generation, component: ComponentId::new(id), pricing }
    }

    #[test]
    fn totals_use_quantities_skip_parts_and_ignore_old_generations() {
        let mut m = Model::default();
        m.apply(Event::Components {
            components: vec![
                component("a", 2, None),
                component("b", 1, None),
                component("igpu", 1, Some(SkipReason::IntegratedGraphics)),
            ],
            scan_ms: Some(12.0),
            warnings: Vec::new(),
        });
        m.apply(Event::Context(context(1, None)));
        m.apply(pricing(1, "a", priced(10000)));
        m.apply(pricing(0, "b", priced(99900))); // stale generation
        let t = m.totals();
        assert_eq!(t.lowest.cents, 20000);
        assert_eq!(t.priced, 1);
        assert_eq!(t.priceable, 2);
        assert!(t.pending, "b is still idle");
        m.apply(pricing(1, "b", ComponentPricing { matched: None, state: PriceState::Done(PriceStatus::NoMatch) }));
        let t = m.totals();
        assert!(!t.pending);
        assert_eq!(m.hints().without_price, 1);
        assert_eq!(
            m.state_of(&m.components[2]),
            &PriceState::Done(PriceStatus::Skipped(SkipReason::IntegratedGraphics))
        );
    }

    #[test]
    fn past_day_is_compared_with_the_last_today_total() {
        let mut m = Model::default();
        m.apply(Event::Components { components: vec![component("a", 1, None)], scan_ms: None, warnings: Vec::new() });
        m.apply(Event::Busy(true));
        m.apply(Event::Context(context(1, None)));
        m.apply(pricing(1, "a", priced(50000)));
        m.apply(Event::Busy(false));
        let today_cents =
            |m: &Model| m.today.as_ref().and_then(|t| t.unit_lowest.get(&ComponentId::new("a"))).map(|p| p.cents);
        assert_eq!(today_cents(&m), Some(50000));
        assert_eq!(m.difference_to_today(), None, "today has no difference to itself");

        m.apply(Event::Busy(true));
        m.apply(Event::Context(context(2, Some(jiff::civil::date(2024, 1, 1)))));
        assert!(m.pricing.is_empty(), "a new run clears old prices");
        m.apply(pricing(2, "a", priced(65000)));
        m.apply(Event::Busy(false));
        assert_eq!(m.difference_to_today().map(|d| (d.amount.cents, d.compared, d.complete)), Some((15000, 1, true)));
        assert_eq!(today_cents(&m), Some(50000), "a past run does not replace today");
        assert!(m.is_settled());
    }

    #[test]
    fn difference_counts_only_parts_priced_on_both_days() {
        let mut m = Model::default();
        let parts = vec![component("a", 1, None), component("b", 2, None), component("new", 1, None)];
        m.apply(Event::Components { components: parts, scan_ms: None, warnings: Vec::new() });
        m.apply(Event::Busy(true));
        m.apply(Event::Context(context(1, None)));
        m.apply(pricing(1, "a", priced(30000)));
        m.apply(pricing(1, "b", priced(10000)));
        m.apply(pricing(1, "new", priced(80000)));
        m.apply(Event::Busy(false));

        // Back then "new" did not exist yet: it must not count as 800 € cheaper.
        m.apply(Event::Busy(true));
        m.apply(Event::Context(context(2, Some(jiff::civil::date(2023, 5, 1)))));
        m.apply(pricing(1, "a", priced(1))); // stale generation, ignored
        m.apply(pricing(2, "a", priced(35000)));
        m.apply(pricing(2, "b", priced(12000)));
        let not_yet = PriceStatus::NotYetAvailable { first_listed: None, first_price: None };
        m.apply(pricing(2, "new", ComponentPricing { matched: None, state: PriceState::Done(not_yet) }));
        m.apply(Event::Busy(false));
        let d = m.difference_to_today().expect("difference");
        // a: +50 €, b: 2 × +20 € = +90 € for the two parts priced on both days.
        assert_eq!((d.amount.cents, d.compared, d.complete), (9000, 2, false));

        // Quantities changed after today's run use the current quantity on both sides.
        let parts = vec![component("a", 3, None), component("b", 2, None), component("new", 1, None)];
        m.apply(Event::Components { components: parts, scan_ms: None, warnings: Vec::new() });
        assert_eq!(m.difference_to_today().map(|d| d.amount.cents), Some(3 * 5000 + 2 * 2000));

        // A part left out afterwards drops out of the comparison.
        let parts = vec![
            component("a", 3, Some(SkipReason::ExcludedByUser)),
            component("b", 2, None),
            component("new", 1, None),
        ];
        m.apply(Event::Components { components: parts, scan_ms: None, warnings: Vec::new() });
        assert_eq!(m.difference_to_today().map(|d| (d.amount.cents, d.compared)), Some((4000, 1)));
    }

    #[test]
    fn a_changed_part_is_not_compared_with_its_predecessor() {
        let mut m = Model::default();
        let list = |parts: Vec<Component>| Event::Components { components: parts, scan_ms: None, warnings: Vec::new() };
        let named = |name: &str| Component { name: name.into(), ..component("manual-1", 1, None) };
        m.apply(list(vec![component("a", 1, None), component("b", 1, None), named("PSU A")]));
        m.apply(Event::Context(context(1, None)));
        for id in ["a", "b", "manual-1"] {
            m.apply(pricing(1, id, priced(10000)));
        }
        m.apply(Event::Busy(false));
        m.apply(Event::Context(context(2, Some(jiff::civil::date(2023, 5, 1)))));

        // The manual part is replaced by another one that gets the same id.
        m.apply(list(vec![component("a", 1, None), component("b", 1, None)]));
        m.apply(list(vec![component("a", 1, None), component("b", 1, None), named("PSU B")]));
        // Another product is chosen for "b".
        m.forget_today(&ComponentId::new("b"));
        m.apply(pricing(2, "a", priced(12000)));
        m.apply(pricing(2, "b", priced(90000)));
        m.apply(pricing(2, "manual-1", priced(18000)));
        m.apply(Event::Busy(false));
        assert_eq!(m.difference_to_today().map(|d| (d.amount.cents, d.compared, d.complete)), Some((2000, 1, false)));
    }

    #[test]
    fn a_price_from_another_country_in_the_same_currency_is_not_converted() {
        let with = |source_country: Country, currency: Currency| {
            let mut p = priced(10000);
            if let PriceState::Done(PriceStatus::Priced(q)) = &mut p.state {
                q.conversion = Some(wmpcw_model::Conversion {
                    source_country,
                    original_lowest: Money::new(10000, currency),
                    rate: 1.0,
                    rate_date: q.date,
                });
            }
            p
        };
        let mut m = Model::default();
        m.apply(Event::Components { components: vec![component("a", 1, None)], scan_ms: None, warnings: Vec::new() });
        m.apply(Event::Context(context(1, None)));
        m.apply(pricing(1, "a", with(Country::AT, Currency::EUR)));
        assert!(m.hints().converted_from.is_empty());
        m.apply(pricing(1, "a", with(Country::US, Currency::USD)));
        assert_eq!(m.hints().converted_from, vec![Currency::USD]);
    }

    #[test]
    fn no_difference_for_another_country_or_without_common_parts() {
        let mut m = Model::default();
        m.apply(Event::Components { components: vec![component("a", 1, None)], scan_ms: None, warnings: Vec::new() });
        m.apply(Event::Context(context(1, None)));
        m.apply(pricing(1, "a", priced(30000)));
        m.apply(Event::Busy(false));
        let mut past = context(2, Some(jiff::civil::date(2023, 5, 1)));
        past.region.country = Country::AT;
        m.apply(Event::Context(past));
        m.apply(pricing(2, "a", priced(20000)));
        m.apply(Event::Busy(false));
        assert_eq!(m.difference_to_today(), None, "today was priced in another country");

        m.apply(Event::Context(context(3, Some(jiff::civil::date(2023, 5, 1)))));
        m.apply(pricing(3, "a", ComponentPricing { matched: None, state: PriceState::Done(PriceStatus::NoMatch) }));
        m.apply(Event::Busy(false));
        assert_eq!(m.difference_to_today(), None, "nothing priced on both days");
    }

    #[test]
    fn only_the_latest_search_reply_counts() {
        let mut m = Model::default();
        let id = ComponentId::new("a");
        m.search.insert(id.clone(), SearchState::Pending { query: "new".into() });
        m.apply(Event::SearchResults { component: id.clone(), query: "old".into(), result: Ok(Vec::new()) });
        assert!(matches!(m.search.get(&id), Some(SearchState::Pending { .. })));
        m.apply(Event::SearchResults { component: id.clone(), query: "new".into(), result: Err("x".into()) });
        assert!(matches!(m.search.get(&id), Some(SearchState::Done { result: Err(_), .. })));
    }

    #[test]
    fn only_awaited_histories_are_kept() {
        let mut m = Model::default();
        let id = ComponentId::new("a");
        let history = PriceHistory {
            product: ProductRef { provider: "p".into(), id: "1".into(), url: String::new() },
            currency: Currency::EUR,
            points: Vec::new(),
            first_listed: None,
        };
        m.history.insert(id.clone(), HistoryState::Loading);
        m.apply(Event::Context(context(2, None)));
        m.apply(Event::History { component: id.clone(), result: Ok(history.clone()) });
        assert!(m.history.is_empty(), "a reply from before the new run is dropped");
        m.history.insert(id.clone(), HistoryState::Loading);
        m.apply(Event::History { component: id.clone(), result: Ok(history) });
        assert!(matches!(m.history.get(&id), Some(HistoryState::Ready { .. })));
    }

    #[test]
    fn a_new_product_drops_the_old_history() {
        let mut m = Model::default();
        let id = ComponentId::new("a");
        m.apply(Event::Context(context(1, None)));
        let with = |pid: &str| ComponentPricing {
            matched: Some(wmpcw_model::MatchedProduct {
                product: ProductRef { provider: "p".into(), id: pid.into(), url: String::new() },
                title: String::new(),
                image_url: None,
                score: 100,
                pinned: false,
            }),
            state: PriceState::Idle,
        };
        m.apply(pricing(1, "a", with("1")));
        m.history.insert(id.clone(), HistoryState::Loading);
        m.apply(pricing(1, "a", with("1")));
        assert!(m.history.contains_key(&id), "same product: keep the chart");
        m.apply(pricing(1, "a", with("2")));
        assert!(!m.history.contains_key(&id), "another product: the chart is dropped");
    }

    #[test]
    fn day_numbers_round_trip() {
        let d = jiff::civil::date(2025, 3, 6);
        assert_eq!(date_of_day_number(day_number(d)), Some(d));
        assert_eq!(day_number(jiff::civil::date(1970, 1, 2)), 1.0);
        assert_eq!(date_of_day_number(f64::NAN), None);
    }
}
