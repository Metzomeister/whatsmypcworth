//! The pricing algorithm of one component (docs/ARCHITECTURE.md 3.7, "Pricing one component").

use crate::PriceRequest;
use crate::Pricer;
use crate::matches::MatchKey;
use crate::registry::REFERENCE_MARKETS;
use crate::util::{self, LocalBoxFuture, next_ready};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use wmpcw_core::{PriceProvider, ProviderError, ProviderInfo};
use wmpcw_model::{
    Component, ComponentPricing, Conversion, Country, Currency, Date, DatedPrice, HistoryDepth, MatchedProduct, Money,
    Offer, PlatformPrice, PriceHistory, PriceQuote, PriceState, PriceStatus, ProductCandidate, QueryKind, SearchQuery,
};

/// At most this many offers are kept in a combined quote.
const MAX_OFFERS: usize = 5;
/// Platforms asked concurrently for today's price in the user's own market.
const TODAY_PLATFORMS: usize = 2;
/// Platforms asked for today's price in a fallback market (the first answer is used).
const FALLBACK_PLATFORMS: usize = 1;

/// Called once per provider and run when the provider turns out to be blocked (info, host).
type BlockedCallback = Box<dyn Fn(&ProviderInfo, &str) + Send + Sync>;

/// One platform's answer to a free-text search.
type SearchAnswer<'a> = (&'a ProviderInfo, Result<Vec<ProductCandidate>, ProviderError>);

/// State shared by all components of one pricing run (one generation).
pub(crate) struct Run {
    /// Platform markets (provider id, country) that refused requests during this run. Keyed by
    /// market because one platform may use a different host per market (geizhals.de / .at / .eu,
    /// pricespy.co.uk / prisjakt.nu): a block of one host says nothing about the others.
    blocked: Mutex<HashSet<(&'static str, Country)>>,
    /// Provider ids already reported as blocked in this run.
    reported: Mutex<HashSet<&'static str>>,
    /// Called once per provider and run when the provider turns out to be blocked.
    on_blocked: BlockedCallback,
}

impl Run {
    /// A run that reports nothing.
    pub fn silent() -> Self {
        Run::new(|_, _| {})
    }

    pub fn new(on_blocked: impl Fn(&ProviderInfo, &str) + Send + Sync + 'static) -> Self {
        Run {
            blocked: Mutex::new(HashSet::new()),
            reported: Mutex::new(HashSet::new()),
            on_blocked: Box::new(on_blocked),
        }
    }

    fn is_blocked(&self, id: &str, country: Country) -> bool {
        self.blocked.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|(b, c)| *b == id && *c == country)
    }

    /// Records a blocked platform market; reports the platform the first time only.
    fn mark_blocked(&self, info: &ProviderInfo, country: Country, host: &str) {
        self.blocked.lock().unwrap_or_else(PoisonError::into_inner).insert((info.id, country));
        let first = self.reported.lock().unwrap_or_else(PoisonError::into_inner).insert(info.id);
        if first {
            (self.on_blocked)(info, host);
        }
    }
}

/// One platform asked in one market.
#[derive(Clone)]
struct Slot {
    provider: Arc<dyn PriceProvider>,
    country: Country,
    /// The market is not the user's own (prices are converted and marked).
    fallback: bool,
}

impl Slot {
    fn info(&self) -> &ProviderInfo {
        self.provider.info()
    }
}

/// What one platform said.
#[derive(Debug)]
enum Outcome {
    Quote {
        matched: MatchedProduct,
        quote: Box<PriceQuote>,
    },
    NotYetListed {
        matched: MatchedProduct,
        first_listed: Date,
        first_price: Option<Money>,
    },
    /// Matched (or not even tried, `matched: None`), but no price for the day.
    NoData {
        matched: Option<MatchedProduct>,
        reason: String,
    },
    /// The platform could not answer for this day at all (no history); nothing was asked.
    Unable {
        reason: String,
    },
    NoMatch,
    Error {
        matched: Option<MatchedProduct>,
        message: String,
    },
}

/// Sends `Fetching` once, with the first matched product.
struct Progress<'a> {
    callback: &'a (dyn Fn(ComponentPricing) + Send + Sync),
    fetching_sent: AtomicBool,
}

impl Progress<'_> {
    fn fetching(&self, matched: &MatchedProduct) {
        if !self.fetching_sent.swap(true, Ordering::AcqRel) {
            (self.callback)(ComponentPricing { matched: Some(matched.clone()), state: PriceState::Fetching });
        }
    }
}

/// Everything one platform call needs to know.
struct Job<'a> {
    component: &'a Component,
    request: &'a PriceRequest,
    /// The past day asked for; `None` = today.
    day: Option<Date>,
    run: &'a Run,
    progress: &'a Progress<'a>,
}

impl Pricer {
    /// [`Pricer::price`] within a run (blocked platforms are shared and reported once per run).
    /// `pin_market` is the market the pinned product was chosen in (saved with the pin), used
    /// when its platform serves that market.
    pub(crate) async fn price_in(
        &self,
        component: &Component,
        request: &PriceRequest,
        pin_market: Option<Country>,
        run: &Run,
        on_progress: &(dyn Fn(ComponentPricing) + Send + Sync),
    ) -> ComponentPricing {
        if let Some(reason) = component.skip {
            return ComponentPricing { matched: None, state: PriceState::Done(PriceStatus::Skipped(reason)) };
        }
        on_progress(ComponentPricing { matched: None, state: PriceState::Searching });
        let progress = Progress { callback: on_progress, fetching_sent: AtomicBool::new(false) };
        if request.refresh {
            wmpcw_core::http::refreshing_prices(self.price_now(component, request, pin_market, run, &progress)).await
        } else {
            self.price_now(component, request, pin_market, run, &progress).await
        }
    }

    async fn price_now(
        &self,
        component: &Component,
        request: &PriceRequest,
        pin_market: Option<Country>,
        run: &Run,
        progress: &Progress<'_>,
    ) -> ComponentPricing {
        let today = util::today();
        let day = request.date.filter(|d| *d < today);
        let job = Job { component, request, day, run, progress };

        let mut outcomes = Vec::new();
        let (slots, allow_fallback) = self.local_slots(request, pin_market, run, &mut outcomes);
        let want = if request.pinned.is_some() { 1 } else { TODAY_PLATFORMS };
        outcomes.extend(self.ask(&slots, &job, want).await);

        let answered = outcomes.iter().any(|o| matches!(o, Outcome::Quote { .. } | Outcome::NotYetListed { .. }));
        if allow_fallback && !answered {
            let fallback = self.fallback_slots(request, &slots, run, &mut outcomes);
            outcomes.extend(self.ask(&fallback, &job, FALLBACK_PLATFORMS).await);
        }
        if let (Some(pin), Some(day)) = (&request.pinned, day)
            && !answered
            && slots.iter().all(|s| !reaches(s.info().history, day, today))
        {
            let found = self.past_of_pin(component, request, pin, day, run, progress).await;
            if found.iter().any(|o| matches!(o, Outcome::Quote { .. } | Outcome::NotYetListed { .. })) {
                return classify(found);
            }
        }
        classify(outcomes)
    }

    /// The past price of a pinned product whose own platform keeps no history back to `day`: the
    /// same product, found by the pin's title, on the user's other platforms.
    async fn past_of_pin(
        &self,
        component: &Component,
        request: &PriceRequest,
        pin: &MatchedProduct,
        day: Date,
        run: &Run,
        progress: &Progress<'_>,
    ) -> Vec<Outcome> {
        // A pin made from an address only has the address as its title until it was priced once.
        if pin.title.trim().is_empty() || pin.title.starts_with("http") {
            return Vec::new();
        }
        let named =
            wmpcw_identify::manual_component(component.id.clone(), component.kind, &pin.title, component.quantity);
        let unpinned = PriceRequest { pinned: None, ..request.clone() };
        let job = Job { component: &named, request: &unpinned, day: Some(day), run, progress };
        let mut outcomes = Vec::new();
        let (slots, _) = self.local_slots(&unpinned, None, run, &mut outcomes);
        let slots: Vec<Slot> = slots.into_iter().filter(|s| s.info().id != pin.product.provider).collect();
        outcomes.extend(self.ask(&slots, &job, 1).await);
        for outcome in &mut outcomes {
            if let Outcome::Quote { matched, .. } | Outcome::NotYetListed { matched, .. } = outcome {
                // Still the user's choice: the part must keep offering to undo it.
                matched.pinned = true;
            }
        }
        outcomes
    }

    /// The user's platforms (or the pinned product's platform). Blocked platforms are left out and
    /// recorded as errors. The flag says whether fallback markets may be used.
    fn local_slots(
        &self,
        request: &PriceRequest,
        pin_market: Option<Country>,
        run: &Run,
        outcomes: &mut Vec<Outcome>,
    ) -> (Vec<Slot>, bool) {
        if let Some(pin) = &request.pinned {
            let Some(provider) = self.registry.by_id(&pin.product.provider) else {
                outcomes.push(Outcome::Error {
                    matched: Some(pin.clone()),
                    message: format!("the platform of the chosen product ({}) is not available", pin.product.provider),
                });
                return (Vec::new(), false);
            };
            // The product id belongs to the market it was chosen in; other markets of the same
            // platform may not know it (or know another product under it).
            let country = pin_market
                .filter(|m| provider.currency(*m).is_some())
                .unwrap_or_else(|| self.registry.market_for(provider.as_ref(), request.country));
            let slot = Slot { provider, country, fallback: country != request.country };
            let slots = Self::usable(vec![slot], run, outcomes);
            return (slots, false);
        }
        let slots = self
            .registry
            .for_country(request.country)
            .into_iter()
            .map(|provider| Slot { provider, country: request.country, fallback: false })
            .collect();
        (Self::usable(slots, run, outcomes), true)
    }

    /// The reference markets that are not the user's own and not used already.
    fn fallback_slots(
        &self,
        request: &PriceRequest,
        local: &[Slot],
        run: &Run,
        outcomes: &mut Vec<Outcome>,
    ) -> Vec<Slot> {
        let mut slots = Vec::new();
        for (code, id) in REFERENCE_MARKETS {
            let Some(country) = Country::parse(code) else { continue };
            if country == request.country {
                continue;
            }
            let Some(provider) = self.registry.by_id(id) else { continue };
            if provider.currency(country).is_none() {
                continue;
            }
            if local.iter().any(|s| s.info().id == provider.info().id && s.country == country) {
                continue;
            }
            slots.push(Slot { provider, country, fallback: true });
        }
        Self::usable(slots, run, outcomes)
    }

    /// Drops the platform markets that refused requests earlier in this run and records why.
    ///
    /// A host in its cool-down is not looked up here on purpose: `Http` refuses requests to it
    /// at once (no network, no waiting in the host queue) with `Blocked`, which [`Self::failure`]
    /// turns into the one report per run - while answers still in the disk cache are served
    /// even during the cool-down (a cached price history makes a second date free). Checking
    /// `ProviderInfo::homepage` instead would be wrong for platforms with one host per market
    /// (a ban of geizhals.de would also drop the geizhals.eu listing of a French user) and would
    /// throw those cached answers away.
    fn usable(slots: Vec<Slot>, run: &Run, outcomes: &mut Vec<Outcome>) -> Vec<Slot> {
        let mut out = Vec::with_capacity(slots.len());
        for slot in slots {
            if run.is_blocked(slot.info().id, slot.country) {
                outcomes.push(Outcome::Error { matched: None, message: blocked_message(slot.info()) });
            } else {
                out.push(slot);
            }
        }
        out
    }

    /// Asks the platforms: today = up to `want` platforms concurrently (the next one starts when
    /// one gives no price); a past day = one after the other until one has a price.
    async fn ask(&self, slots: &[Slot], job: &Job<'_>, want: usize) -> Vec<Outcome> {
        match job.day {
            None => self.ask_today(slots, job, want).await,
            Some(day) => self.ask_past(slots, job, day).await,
        }
    }

    async fn ask_today(&self, slots: &[Slot], job: &Job<'_>, want: usize) -> Vec<Outcome> {
        let mut outcomes = Vec::new();
        let mut next = slots.iter();
        let mut pending: Vec<LocalBoxFuture<'_, Outcome>> = Vec::new();
        let mut quotes = 0usize;
        loop {
            while quotes + pending.len() < want {
                match next.next() {
                    Some(slot) => pending.push(Box::pin(self.today_on(slot, job))),
                    None => break,
                }
            }
            let Some(outcome) = next_ready(&mut pending).await else { break };
            if matches!(outcome, Outcome::Quote { .. }) {
                quotes += 1;
            }
            outcomes.push(outcome);
            if quotes >= want {
                break;
            }
        }
        outcomes
    }

    async fn today_on(&self, slot: &Slot, job: &Job<'_>) -> Outcome {
        let matched = match self.match_on(slot, job).await {
            Ok(Some(m)) => m,
            Ok(None) => return Outcome::NoMatch,
            Err(e) => return self.failure(slot, job, None, e),
        };
        job.progress.fetching(&matched);
        match slot.provider.current(slot.country, &matched.product).await {
            // A listing where every shop is sold out is not a price of today: such rows stay on
            // comparison sites for years after a product was discontinued.
            Ok(quote) if sold_out_everywhere(&quote) => Outcome::NoData {
                reason: format!(
                    "{}: no shop has it in stock any more (last listed price {})",
                    slot.info().name,
                    quote.lowest.format(slot.country.number_style())
                ),
                matched: Some(matched),
            },
            Ok(quote) => match self.convert_quote(quote, slot, job.request.currency, None).await {
                Ok(quote) => Outcome::Quote { matched, quote: Box::new(quote) },
                Err(message) => Outcome::Error { matched: Some(matched), message },
            },
            Err(e) => self.failure(slot, job, Some(matched), e),
        }
    }

    async fn ask_past(&self, slots: &[Slot], job: &Job<'_>, day: Date) -> Vec<Outcome> {
        let today = util::today();
        let mut ordered: Vec<&Slot> = slots.iter().collect();
        // Platforms whose history cannot reach the day go last (stable sort keeps the preference).
        ordered.sort_by_key(|s| !reaches(s.info().history, day, today));
        let mut outcomes = Vec::new();
        let mut not_yet_listed = false;
        for slot in ordered {
            // A platform that has seen the product appear says it did not exist yet; a platform
            // whose history does not even reach the day could only guess from web archives.
            if not_yet_listed && !reaches(slot.info().history, day, today) {
                continue;
            }
            let outcome = self.past_on(slot, job, day).await;
            let priced = matches!(outcome, Outcome::Quote { .. });
            not_yet_listed |= matches!(outcome, Outcome::NotYetListed { .. });
            outcomes.push(outcome);
            if priced {
                break;
            }
        }
        outcomes
    }

    async fn past_on(&self, slot: &Slot, job: &Job<'_>, day: Date) -> Outcome {
        let info = slot.info();
        if info.history == HistoryDepth::None && job.request.pinned.is_none() {
            // Nothing to ask: the platform only knows today's offers.
            return Outcome::Unable { reason: format!("{} keeps no price history", info.name) };
        }
        let matched = match self.match_on(slot, job).await {
            Ok(Some(m)) => m,
            Ok(None) => return Outcome::NoMatch,
            Err(e) => return self.failure(slot, job, None, e),
        };
        job.progress.fetching(&matched);
        match slot.provider.price_on(slot.country, &matched.product, day).await {
            Ok(DatedPrice::Price(quote)) => {
                let rate_day = Some(quote.date.min(day));
                match self.convert_quote(quote, slot, job.request.currency, rate_day).await {
                    Ok(quote) => Outcome::Quote { matched, quote: Box::new(quote) },
                    Err(message) => Outcome::Error { matched: Some(matched), message },
                }
            }
            Ok(DatedPrice::NotYetListed { first_listed, first_price }) => {
                let first_price = match first_price {
                    Some(p) => self.convert_money(p, job.request.currency, Some(first_listed)).await,
                    None => None,
                };
                Outcome::NotYetListed { matched, first_listed, first_price }
            }
            Ok(DatedPrice::NoData { reason }) => {
                Outcome::NoData { matched: Some(matched), reason: format!("{}: {reason}", info.name) }
            }
            Err(e) => self.failure(slot, job, Some(matched), e),
        }
    }

    /// The product of `job.component` on the slot's platform: the pinned product, else the saved
    /// match, else the best acceptable search hit of the first query that has one (then saved).
    async fn match_on(&self, slot: &Slot, job: &Job<'_>) -> Result<Option<MatchedProduct>, ProviderError> {
        let info = slot.info();
        if let Some(pin) = &job.request.pinned {
            return Ok((pin.product.provider == info.id).then(|| pin.clone()));
        }
        let key = MatchKey::new(job.component, info.id, slot.country);
        if !job.request.refresh
            && let Some(saved) = self.matches.get(&key)
        {
            return Ok(Some(saved));
        }
        if !info.searchable {
            return Ok(None);
        }
        for query in wmpcw_identify::search_plan(job.component) {
            let candidates = match slot.provider.search(slot.country, &query, job.component.kind).await {
                Ok(c) => c,
                Err(ProviderError::Unsupported(_)) => return Ok(None),
                Err(e) => return Err(e),
            };
            let ranked = wmpcw_identify::rank_candidates(job.component, &query, candidates);
            if let Some(best) = ranked.into_iter().next() {
                let matched = MatchedProduct {
                    product: best.product,
                    title: best.title,
                    image_url: best.image_url,
                    score: best.score,
                    pinned: false,
                };
                self.matches.insert(key, matched.clone());
                return Ok(Some(matched));
            }
        }
        Ok(None)
    }

    /// Turns a provider error into an outcome; remembers blocks and forgets vanished products.
    fn failure(&self, slot: &Slot, job: &Job<'_>, matched: Option<MatchedProduct>, error: ProviderError) -> Outcome {
        let info = slot.info();
        match error {
            ProviderError::Blocked { host } => {
                job.run.mark_blocked(info, slot.country, &host);
                Outcome::Error { matched, message: blocked_message(info) }
            }
            ProviderError::NotFound => {
                if matched.as_ref().is_some_and(|m| !m.pinned) {
                    self.matches.remove(&MatchKey::new(job.component, info.id, slot.country));
                }
                match matched {
                    Some(m) => Outcome::NoData {
                        matched: Some(m),
                        reason: format!("{}: the product page does not exist any more", info.name),
                    },
                    None => Outcome::NoMatch,
                }
            }
            ProviderError::NoOffers => match matched {
                // The page is there and the match is right: keep it, only today's price is missing.
                Some(m) => {
                    Outcome::NoData { matched: Some(m), reason: format!("{}: no shop offers it right now", info.name) }
                }
                None => Outcome::NoMatch,
            },
            other => {
                log::warn!("{} ({}): {other}", info.id, job.component.id);
                Outcome::Error { matched, message: format!("{}: {other}", info.name) }
            }
        }
    }

    /// Converts a platform's quote into `to` and marks prices from another market. `day` is the
    /// day of the exchange rate (`None` = latest).
    async fn convert_quote(
        &self,
        mut quote: PriceQuote,
        slot: &Slot,
        to: Currency,
        day: Option<Date>,
    ) -> Result<PriceQuote, String> {
        let from = quote.lowest.currency;
        if from == to && !slot.fallback {
            return Ok(quote);
        }
        let (rate, rate_date) = if from == to {
            (1.0, day.unwrap_or(quote.date))
        } else {
            let fx = self.rates.rate(from, to, day).await?;
            if !(fx.rate.is_finite() && fx.rate > 0.0) {
                return Err(format!("unusable exchange rate {from}->{to}: {}", fx.rate));
            }
            (fx.rate, fx.date)
        };
        let convert = |m: Money| -> Option<Money> {
            if m.currency == to {
                Some(m)
            } else if m.currency == from {
                Some(m.convert(rate, to))
            } else {
                None
            }
        };
        let original = quote.lowest;
        quote.lowest = original.convert(rate, to);
        quote.average = quote.average.and_then(convert);
        quote.offers = std::mem::take(&mut quote.offers)
            .into_iter()
            .filter_map(|o| convert(o.price).map(|price| Offer { price, ..o }))
            .collect();
        quote.platforms = std::mem::take(&mut quote.platforms)
            .into_iter()
            .filter_map(|p| {
                let lowest = convert(p.lowest)?;
                Some(PlatformPrice { lowest, average: p.average.and_then(convert), ..p })
            })
            .collect();
        quote.conversion =
            Some(Conversion { source_country: slot.country, original_lowest: original, rate, rate_date });
        Ok(quote)
    }

    async fn convert_money(&self, amount: Money, to: Currency, day: Option<Date>) -> Option<Money> {
        if amount.currency == to {
            return Some(amount);
        }
        let fx = self.rates.rate(amount.currency, to, day).await.ok()?;
        (fx.rate.is_finite() && fx.rate > 0.0).then(|| amount.convert(fx.rate, to))
    }

    /// Free-text search on the platforms of `country` (the reference markets when the country has
    /// no searchable platform), scored against `component`, best first.
    pub(crate) async fn search_in(
        &self,
        component: &Component,
        country: Country,
        text: &str,
    ) -> Result<Vec<ProductCandidate>, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("the search text is empty".into());
        }
        let run = Run::silent();
        let mut skipped = Vec::new();
        let local: Vec<Slot> = self
            .registry
            .for_country(country)
            .into_iter()
            .filter(|p| p.info().searchable)
            .map(|provider| Slot { provider, country, fallback: false })
            .collect();
        let mut slots = Self::usable(local, &run, &mut skipped);
        if slots.is_empty() {
            let request =
                PriceRequest { country, currency: country.currency(), date: None, pinned: None, refresh: false };
            slots = self
                .fallback_slots(&request, &[], &run, &mut skipped)
                .into_iter()
                .filter(|s| s.info().searchable)
                .collect();
        }
        if slots.is_empty() {
            return Err(match skipped.into_iter().next() {
                Some(Outcome::Error { message, .. }) => message,
                _ => format!("no price platform with a product search serves {}", country.name()),
            });
        }
        let query = SearchQuery::new(wmpcw_identify::search_text(text), QueryKind::Model);
        let mut pending: Vec<LocalBoxFuture<'_, SearchAnswer<'_>>> = slots
            .iter()
            .map(|slot| {
                let query = &query;
                let fut: LocalBoxFuture<'_, _> =
                    Box::pin(
                        async move { (slot.info(), slot.provider.search(slot.country, query, component.kind).await) },
                    );
                fut
            })
            .collect();
        let mut found = Vec::new();
        let mut errors = Vec::new();
        let mut answered = false;
        while let Some((info, result)) = next_ready(&mut pending).await {
            match result {
                Ok(candidates) => {
                    answered = true;
                    found.extend(candidates);
                }
                Err(e) => errors.push(format!("{}: {e}", info.name)),
            }
        }
        if !answered && let Some(first) = errors.into_iter().next() {
            return Err(first);
        }
        for c in &mut found {
            c.score = wmpcw_identify::score(component, &c.title, c.mpn.as_deref());
        }
        found.sort_by(|a, b| {
            b.score.cmp(&a.score).then_with(|| {
                let pa = a.price_hint.map(|m| m.cents).unwrap_or(i64::MAX);
                let pb = b.price_hint.map(|m| m.cents).unwrap_or(i64::MAX);
                pa.cmp(&pb)
            })
        });
        Ok(found)
    }

    /// The platform's price history of `product`, converted into `currency` with the rate of
    /// `day` (`None` = latest).
    pub(crate) async fn history_in(
        &self,
        product: &wmpcw_model::ProductRef,
        country: Country,
        market: Option<Country>,
        currency: Currency,
        day: Option<Date>,
    ) -> Result<PriceHistory, String> {
        let provider = self
            .registry
            .by_id(&product.provider)
            .ok_or_else(|| format!("unknown price platform {}", product.provider))?;
        // The market the shown price came from, when the platform serves it; else the usual one.
        let market = match market {
            Some(m) if provider.currency(m).is_some() => m,
            _ => self.registry.market_for(provider.as_ref(), country),
        };
        let mut history = provider.history(market, product).await.map_err(|e| match e {
            ProviderError::Unsupported(_) => format!("{} keeps no price history", provider.info().name),
            other => format!("{}: {other}", provider.info().name),
        })?;
        if history.currency != currency {
            let fx = self.rates.rate(history.currency, currency, day).await?;
            if !(fx.rate.is_finite() && fx.rate > 0.0) {
                return Err(format!("unusable exchange rate {}->{currency}", history.currency));
            }
            for p in &mut history.points {
                if p.lowest.currency == history.currency {
                    p.lowest = p.lowest.convert(fx.rate, currency);
                }
            }
            history.points.retain(|p| p.lowest.currency == currency);
            history.currency = currency;
        }
        Ok(history)
    }
}

fn blocked_message(info: &ProviderInfo) -> String {
    format!("{} is not accepting requests right now", info.name)
}

/// `true` when a platform with this history depth can tell the price on `day`.
fn reaches(depth: HistoryDepth, day: Date, today: Date) -> bool {
    match depth {
        HistoryDepth::None => false,
        HistoryDepth::Days(n) => (today - day).get_days() <= i32::try_from(n).unwrap_or(i32::MAX),
        HistoryDepth::Full | HistoryDepth::ArchiveOnly => true,
    }
}

/// The final result from what the platforms said (ARCHITECTURE 3.7 step 7).
fn classify(outcomes: Vec<Outcome>) -> ComponentPricing {
    let mut quotes = Vec::new();
    let mut not_yet: Option<(MatchedProduct, Date, Option<Money>)> = None;
    let mut no_data: Option<(MatchedProduct, String)> = None;
    let mut unable: Option<String> = None;
    let mut errors: Vec<(Option<MatchedProduct>, String)> = Vec::new();
    let mut no_match = false;
    for outcome in outcomes {
        match outcome {
            Outcome::Quote { matched, quote } => quotes.push((matched, *quote)),
            Outcome::NotYetListed { matched, first_listed, first_price } => {
                if not_yet.as_ref().is_none_or(|(_, d, _)| first_listed < *d) {
                    not_yet = Some((matched, first_listed, first_price));
                }
            }
            Outcome::NoData { matched: Some(m), reason } => {
                if no_data.is_none() {
                    no_data = Some((m, reason));
                }
            }
            Outcome::NoData { matched: None, reason } | Outcome::Unable { reason } => {
                unable.get_or_insert(reason);
            }
            Outcome::NoMatch => no_match = true,
            Outcome::Error { matched, message } => errors.push((matched, message)),
        }
    }
    let done = |matched: Option<MatchedProduct>, status: PriceStatus| ComponentPricing {
        matched,
        state: PriceState::Done(status),
    };
    if let Some((matched, quote)) = combine(quotes) {
        return done(Some(matched), PriceStatus::Priced(quote));
    }
    if let Some((matched, first_listed, first_price)) = not_yet {
        return done(Some(matched), PriceStatus::NotYetAvailable { first_listed: Some(first_listed), first_price });
    }
    if let Some((matched, reason)) = no_data {
        return done(Some(matched), PriceStatus::NoData { reason });
    }
    let matched_error = errors.iter().position(|(m, _)| m.is_some());
    if !errors.is_empty() && (!no_match || matched_error.is_some()) {
        let (matched, message) = errors.swap_remove(matched_error.unwrap_or(0));
        let message = if matched_error.is_some() { message } else { errors_text(message, &errors) };
        return done(matched, PriceStatus::Failed { message });
    }
    if no_match {
        return done(None, PriceStatus::NoMatch);
    }
    if let Some(reason) = unable {
        return done(None, PriceStatus::NoData { reason });
    }
    done(None, PriceStatus::NoMatch)
}

/// The first error message, followed by how many more platforms failed.
fn errors_text(first: String, rest: &[(Option<MatchedProduct>, String)]) -> String {
    if rest.is_empty() { first } else { format!("{first} (and {} more platform(s) failed)", rest.len()) }
}

/// Combines the quotes of several platforms (already in the run's currency): lowest = minimum,
/// average = mean of the averages (lowest where a platform has none), offers merged
/// cheapest-first, product/title/picture from the cheapest platform, `platforms` = breakdown.
fn combine(mut parts: Vec<(MatchedProduct, PriceQuote)>) -> Option<(MatchedProduct, PriceQuote)> {
    parts.sort_by_key(|(_, q)| q.lowest.cents);
    let breakdown: Vec<PlatformPrice> = parts
        .iter()
        .map(|(_, q)| PlatformPrice {
            product: q.product.clone(),
            lowest: q.lowest,
            average: q.average,
            offer_count: q.offer_count,
            basis: q.basis.clone(),
            date: q.date,
        })
        .collect();
    let any_average = parts.iter().any(|(_, q)| q.average.is_some());
    let average =
        if any_average { Money::mean(parts.iter().map(|(_, q)| q.average.unwrap_or(q.lowest))) } else { None };
    let offer_count = parts.iter().filter_map(|(_, q)| q.offer_count).max();
    let date = parts.iter().map(|(_, q)| q.date).max()?;
    let fallback_image = parts.iter().find_map(|(m, q)| q.image_url.clone().or_else(|| m.image_url.clone()));
    let mut offers: Vec<Offer> = Vec::new();
    for (_, q) in &parts {
        for offer in &q.offers {
            let duplicate = offers
                .iter()
                .any(|o| o.price == offer.price && o.merchant.trim().eq_ignore_ascii_case(offer.merchant.trim()));
            if !duplicate {
                offers.push(offer.clone());
            }
        }
    }
    offers.sort_by_key(|o| o.price.cents);
    offers.truncate(MAX_OFFERS);

    let (mut matched, best) = parts.into_iter().next()?;
    if let Some(title) = best.title.as_ref().filter(|t| !t.trim().is_empty())
        && (matched.title.trim().is_empty() || matched.title.starts_with("http"))
    {
        matched.title = title.clone();
    }
    if matched.image_url.is_none() {
        matched.image_url = best.image_url.clone().or_else(|| fallback_image.clone());
    }
    let quote = PriceQuote {
        title: best.title.clone().or_else(|| Some(matched.title.clone())),
        image_url: best.image_url.clone().or(fallback_image),
        date,
        average,
        offer_count,
        offers,
        platforms: breakdown,
        ..best
    };
    Some((matched, quote))
}

/// True when the platform lists offers and marks every one of them as out of stock.
fn sold_out_everywhere(quote: &PriceQuote) -> bool {
    !quote.offers.is_empty() && quote.offers.iter().all(|o| o.in_stock == Some(false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmpcw_model::{ProductRef, QuoteBasis};

    fn product(provider: &str, id: &str) -> ProductRef {
        ProductRef { provider: provider.into(), id: id.into(), url: format!("https://{provider}.example/{id}") }
    }

    fn matched(provider: &str, id: &str, title: &str) -> MatchedProduct {
        MatchedProduct {
            product: product(provider, id),
            title: title.into(),
            image_url: None,
            score: 90,
            pinned: false,
        }
    }

    fn eur(cents: i64) -> Money {
        Money::new(cents, Currency::EUR)
    }

    fn quote(provider: &str, lowest: i64, average: Option<i64>, offers: &[(&str, i64)]) -> PriceQuote {
        PriceQuote {
            product: product(provider, "1"),
            title: Some(format!("{provider} page title")),
            image_url: None,
            date: jiff::civil::date(2026, 12, 19),
            lowest: eur(lowest),
            average: average.map(eur),
            offer_count: Some(offers.len() as u32),
            offers: offers
                .iter()
                .map(|(m, c)| Offer { merchant: (*m).into(), price: eur(*c), url: None, in_stock: Some(true) })
                .collect(),
            basis: QuoteBasis::LiveOffers,
            conversion: None,
            platforms: Vec::new(),
        }
    }

    #[test]
    fn history_depth_reaches_its_last_day_and_not_one_more() {
        let today = jiff::civil::date(2026, 12, 19);
        let edge = today.checked_sub(jiff::Span::new().days(730)).unwrap();
        let beyond = today.checked_sub(jiff::Span::new().days(731)).unwrap();
        assert!(reaches(HistoryDepth::Days(730), edge, today));
        assert!(!reaches(HistoryDepth::Days(730), beyond, today));
        assert!(!reaches(HistoryDepth::None, today, today));
        assert!(reaches(HistoryDepth::ArchiveOnly, beyond, today));
        assert!(reaches(HistoryDepth::Days(u32::MAX), beyond, today));
    }

    #[test]
    fn combination_merges_offers_and_takes_the_product_of_the_cheapest() {
        let a = quote("a", 10_500, Some(11_000), &[("Shop X", 10_500), ("Shop Y", 10_900), ("Shop Z", 12_000)]);
        let b =
            quote("b", 9_900, None, &[("shop x", 10_500), ("Shop V", 9_900), ("Shop W", 13_000), ("Shop U", 9_950)]);
        // The pinned-by-URL case: the matched title is still the address.
        let parts = vec![(matched("a", "1", "A title"), a), (matched("b", "1", "https://b.example/1"), b)];
        let (m, q) = combine(parts).unwrap();
        assert_eq!(m.product.provider, "b");
        assert_eq!(m.title, "b page title");
        assert_eq!(q.lowest, eur(9_900));
        // (11_000 + 9_900) / 2: a platform without an average counts with its lowest.
        assert_eq!(q.average, Some(eur(10_450)));
        let offers: Vec<(String, i64)> = q.offers.iter().map(|o| (o.merchant.clone(), o.price.cents)).collect();
        assert_eq!(
            offers,
            vec![
                ("Shop V".to_string(), 9_900),
                ("Shop U".to_string(), 9_950),
                ("shop x".to_string(), 10_500),
                ("Shop Y".to_string(), 10_900),
                ("Shop Z".to_string(), 12_000),
            ],
            "duplicates (same shop, same price) merged, cheapest first, at most {MAX_OFFERS}"
        );
        let breakdown: Vec<(&str, i64)> =
            q.platforms.iter().map(|p| (p.product.provider.as_str(), p.lowest.cents)).collect();
        assert_eq!(breakdown, vec![("b", 9_900), ("a", 10_500)]);
        assert_eq!(q.offer_count, Some(4));
        assert!(combine(Vec::new()).is_none());
    }

    #[test]
    fn classification_order() {
        let failed = |p: ComponentPricing| match p.state {
            PriceState::Done(PriceStatus::Failed { message }) => message,
            other => panic!("not failed: {other:?}"),
        };
        // A blocked platform next to platforms without a match: nothing says the part exists.
        let p = classify(vec![Outcome::Error { matched: None, message: "A blocked".into() }, Outcome::NoMatch]);
        assert_eq!(p.state, PriceState::Done(PriceStatus::NoMatch));
        // A matched product whose price failed is reported with that platform's message.
        let p = classify(vec![
            Outcome::NoMatch,
            Outcome::Error { matched: None, message: "A blocked".into() },
            Outcome::Error { matched: Some(matched("b", "1", "B")), message: "B: parse".into() },
        ]);
        assert_eq!(p.matched.as_ref().map(|m| m.product.provider.as_str()), Some("b"));
        assert_eq!(failed(p), "B: parse");
        // Every platform failed: the first message and how many more.
        let p = classify(vec![
            Outcome::Error { matched: None, message: "A blocked".into() },
            Outcome::Error { matched: None, message: "B blocked".into() },
            Outcome::Error { matched: None, message: "C blocked".into() },
        ]);
        assert_eq!(failed(p), "A blocked (and 2 more platform(s) failed)");
        // NoData of a matched product beats errors; earliest NotYetListed beats NoData.
        let p = classify(vec![
            Outcome::Error { matched: None, message: "A blocked".into() },
            Outcome::NoData { matched: Some(matched("b", "1", "B")), reason: "B: gap".into() },
        ]);
        assert_eq!(p.state, PriceState::Done(PriceStatus::NoData { reason: "B: gap".into() }));
        let early = jiff::civil::date(2022, 9, 27);
        let p = classify(vec![
            Outcome::NoData { matched: Some(matched("b", "1", "B")), reason: "B: gap".into() },
            Outcome::NotYetListed {
                matched: matched("a", "1", "A"),
                first_listed: jiff::civil::date(2023, 1, 1),
                first_price: None,
            },
            Outcome::NotYetListed { matched: matched("c", "1", "C"), first_listed: early, first_price: Some(eur(1)) },
        ]);
        assert_eq!(
            p.state,
            PriceState::Done(PriceStatus::NotYetAvailable { first_listed: Some(early), first_price: Some(eur(1)) })
        );
        // Only platforms that cannot answer for the day: NoData with their reason.
        let p = classify(vec![Outcome::Unable { reason: "X keeps no price history".into() }]);
        assert_eq!(p.state, PriceState::Done(PriceStatus::NoData { reason: "X keeps no price history".into() }));
    }
}
