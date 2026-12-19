//! A built-in backend with made-up data, so the whole user interface can be used offline.
//!
//! It answers every [`Command`] like the real engine would, but from a fixed gaming PC with
//! deterministic prices. Events are delivered with small delays from a worker thread that wakes
//! the user interface, just like the engine does.

mod catalog;
mod picture;

use catalog::{Behaviour, Market, Part, Run};
use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use wmpcw_model::{
    Backend, Command, ComponentId, ComponentPricing, Country, Date, Event, NoticeLevel, PriceState, PriceStatus,
    PricingContext, Region, RegionSource, SkipReason, Waker,
};

/// Settings of the demo backend.
#[derive(Clone, Debug)]
pub struct DemoConfig {
    /// The country "detected from the IP address".
    pub home_country: Country,
    /// Today's date (prices of today and the history end here).
    pub today: Date,
    /// Multiplier for all simulated delays (0 = instant, for tests).
    pub delay_scale: f32,
}

impl Default for DemoConfig {
    fn default() -> Self {
        DemoConfig { home_country: Country::DE, today: jiff::ZonedDateTime::now().date(), delay_scale: 1.0 }
    }
}

/// The demo backend. Dropping it stops its worker thread.
pub struct DemoBackend {
    commands: Option<Sender<Command>>,
    events: Receiver<Event>,
    worker: Option<JoinHandle<()>>,
}

impl DemoBackend {
    /// Starts the worker thread. `waker` is called whenever events were queued.
    pub fn new(waker: Waker, config: DemoConfig) -> DemoBackend {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (ev_tx, ev_rx) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("demo-backend".to_string())
            .spawn(move || Worker::new(config, ev_tx, waker).run(cmd_rx))
            .map_err(|e| log::error!("demo backend thread could not start: {e}"))
            .ok();
        DemoBackend { commands: Some(cmd_tx), events: ev_rx, worker }
    }
}

impl Backend for DemoBackend {
    fn send(&self, command: Command) {
        if let Some(tx) = &self.commands {
            // A send only fails when the worker is gone; there is nobody left to tell.
            let _ = tx.send(command);
        }
    }

    fn try_recv(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }
}

impl Drop for DemoBackend {
    fn drop(&mut self) {
        // Closing the channel ends the worker's loop at once, even while it waits.
        self.commands = None;
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

/// An event waiting for its delivery time.
struct Scheduled {
    at: Instant,
    seq: u64,
    event: Event,
}

impl Scheduled {
    /// Pricing work that keeps the backend busy.
    fn is_work(&self) -> bool {
        matches!(self.event, Event::ScanStarted | Event::Components { .. } | Event::Context(_) | Event::Pricing { .. })
    }
}

impl PartialEq for Scheduled {
    fn eq(&self, other: &Self) -> bool {
        self.at == other.at && self.seq == other.seq
    }
}
impl Eq for Scheduled {}
impl PartialOrd for Scheduled {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Scheduled {
    // Reversed: the earliest event is the greatest, so `BinaryHeap` pops it first.
    fn cmp(&self, other: &Self) -> Ordering {
        other.at.cmp(&self.at).then_with(|| other.seq.cmp(&self.seq))
    }
}

struct Worker {
    config: DemoConfig,
    out: Sender<Event>,
    waker: Waker,
    queue: BinaryHeap<Scheduled>,
    seq: u64,
    busy: bool,
    parts: Vec<Part>,
    next_manual: u32,
    country: Country,
    source: RegionSource,
    date: Option<Date>,
    market: Market,
    generation: u64,
    started: bool,
    /// When the current scan "finishes"; pricing starts after it.
    ready_at: Instant,
}

impl Worker {
    fn new(config: DemoConfig, out: Sender<Event>, waker: Waker) -> Worker {
        let country = config.home_country;
        let mut parts = catalog::detected_parts();
        parts.extend(catalog::manual_parts());
        Worker {
            out,
            waker,
            queue: BinaryHeap::new(),
            seq: 0,
            busy: false,
            next_manual: 4,
            parts,
            country,
            source: RegionSource::IpGeolocation,
            date: None,
            market: catalog::market(country),
            generation: 0,
            started: false,
            ready_at: Instant::now(),
            config,
        }
    }

    fn run(mut self, commands: Receiver<Command>) {
        loop {
            let next = self.queue.peek().map(|s| s.at.saturating_duration_since(Instant::now()));
            let received = match next {
                Some(wait) => commands.recv_timeout(wait),
                None => commands.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match received {
                Ok(command) => self.handle(command),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            self.deliver_due();
        }
    }

    fn delay(&self, ms: u64) -> Duration {
        Duration::from_secs_f32(ms as f32 / 1000.0 * self.config.delay_scale.max(0.0))
    }

    fn schedule_at(&mut self, at: Instant, event: Event) {
        self.seq += 1;
        let item = Scheduled { at, seq: self.seq, event };
        if item.is_work() && !self.busy {
            self.busy = true;
            self.schedule_now(Event::Busy(true));
        }
        self.queue.push(item);
    }

    fn schedule_in(&mut self, ms: u64, event: Event) {
        let at = Instant::now() + self.delay(ms);
        self.schedule_at(at, event);
    }

    fn schedule_now(&mut self, event: Event) {
        self.seq += 1;
        self.queue.push(Scheduled { at: Instant::now(), seq: self.seq, event });
    }

    fn deliver_due(&mut self) {
        let now = Instant::now();
        let mut delivered = false;
        while self.queue.peek().is_some_and(|s| s.at <= now) {
            if let Some(item) = self.queue.pop() {
                delivered |= self.out.send(item.event).is_ok();
            }
        }
        if self.busy && !self.queue.iter().any(Scheduled::is_work) {
            self.busy = false;
            delivered |= self.out.send(Event::Busy(false)).is_ok();
        }
        if delivered {
            (self.waker)();
        }
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Start => {
                if self.started {
                    return;
                }
                self.started = true;
                self.scan();
                self.source = RegionSource::IpGeolocation;
                self.new_generation(520);
            }
            Command::ScanHardware => {
                let manual: Vec<Part> =
                    self.parts.drain(..).filter(|p| p.component.origin == wmpcw_model::Origin::Manual).collect();
                self.parts = catalog::detected_parts();
                self.parts.extend(manual);
                self.scan();
                self.new_generation(450);
            }
            Command::DetectRegion => {
                self.country = self.config.home_country;
                self.source = RegionSource::IpGeolocation;
                self.new_generation(300);
            }
            Command::SetCountry(country) => {
                self.country = country;
                self.source = RegionSource::Manual;
                self.new_generation(60);
            }
            Command::SetDate(date) => {
                self.date = date.filter(|d| *d < self.config.today);
                self.new_generation(60);
            }
            Command::PriceAll { .. } => self.new_generation(60),
            Command::Reprice { component } => {
                if let Some(idx) = self.index(&component) {
                    self.price_parts(&[idx], 40);
                }
            }
            Command::SearchProducts { component, query } => {
                let result = match self.index(&component) {
                    Some(idx) => Ok(catalog::search(&self.parts[idx], &self.market, &query)),
                    None => Err("unknown component".to_string()),
                };
                self.schedule_in(650, Event::SearchResults { component, query, result });
            }
            Command::PinProduct { component, candidate } => self.pin(&component, &candidate),
            Command::PinUrl { component, url } => {
                let candidate = self
                    .index(&component)
                    .and_then(|i| catalog::candidate_from_url(&self.parts[i], &self.market, &url));
                match candidate {
                    Some(c) => self.pin(&component, &c),
                    None => self.schedule_in(
                        150,
                        Event::Notice {
                            level: NoticeLevel::Warning,
                            key: "pin-url-unknown".to_string(),
                            message: format!("{url} does not belong to a supported price platform."),
                        },
                    ),
                }
            }
            Command::Unpin { component } => {
                if let Some(idx) = self.index(&component) {
                    let part = &mut self.parts[idx];
                    if let Some(automatic) = part.automatic.take() {
                        part.behaviour = automatic;
                    }
                    self.price_parts(&[idx], 40);
                }
            }
            Command::AddManual { kind, text, quantity } => {
                let part = catalog::manual_part(self.next_manual, kind, &text, quantity);
                self.next_manual += 1;
                self.parts.push(part);
                self.emit_components(80);
                let idx = self.parts.len() - 1;
                self.price_parts(&[idx], 120);
            }
            Command::Remove { component } => {
                if let Some(idx) = self.index(&component) {
                    self.parts.remove(idx);
                    self.emit_components(60);
                }
            }
            Command::SetQuantity { component, quantity } => {
                if let Some(idx) = self.index(&component) {
                    self.parts[idx].component.quantity = quantity.clamp(1, 999);
                    self.emit_components(30);
                }
            }
            Command::SetExcluded { component, excluded } => {
                if let Some(idx) = self.index(&component) {
                    let part = &mut self.parts[idx];
                    if excluded && part.component.skip != Some(SkipReason::ExcludedByUser) {
                        part.skip_before_exclude = part.component.skip;
                        part.component.skip = Some(SkipReason::ExcludedByUser);
                    } else if !excluded && part.component.skip == Some(SkipReason::ExcludedByUser) {
                        part.component.skip = part.skip_before_exclude.take();
                    }
                    self.emit_components(30);
                    self.price_parts(&[idx], 40);
                }
            }
            Command::LoadImage { url, max_px } => {
                let result = match picture::parse_url(&url) {
                    Some((kind, variant)) => Ok(picture::render(kind, variant, max_px)),
                    None => Err("the demo has no network access".to_string()),
                };
                let ms = 90 + u64::from(catalog::seed(&url) % 260);
                self.schedule_in(ms, Event::Image { url, result });
            }
            Command::LoadHistory { component } => {
                let result = match self.index(&component) {
                    Some(idx) => catalog::history(&self.parts[idx], &self.market, self.config.today),
                    None => Err("unknown component".to_string()),
                };
                self.schedule_in(420, Event::History { component, result });
            }
            Command::ClearCache => self.schedule_in(
                200,
                Event::Notice {
                    level: NoticeLevel::Info,
                    key: "cache-cleared".to_string(),
                    message: "All cached downloads were deleted.".to_string(),
                },
            ),
        }
    }

    fn index(&self, id: &ComponentId) -> Option<usize> {
        self.parts.iter().position(|p| &p.component.id == id)
    }

    fn scan(&mut self) {
        self.schedule_now(Event::ScanStarted);
        self.ready_at = Instant::now() + self.delay(380);
        let at = self.ready_at;
        let event = self.components_event(Some(38.4));
        self.schedule_at(at, event);
    }

    fn components_event(&self, scan_ms: Option<f32>) -> Event {
        Event::Components {
            components: self.parts.iter().map(|p| p.component.clone()).collect(),
            scan_ms,
            warnings: Vec::new(),
        }
    }

    fn emit_components(&mut self, ms: u64) {
        let event = self.components_event(None);
        self.schedule_in(ms, event);
    }

    /// Region or date changed: a new pricing run that replaces everything still queued.
    fn new_generation(&mut self, context_ms: u64) {
        self.generation += 1;
        let current = self.generation;
        let queue = std::mem::take(&mut self.queue);
        self.queue = queue
            .into_iter()
            .filter(|s| match &s.event {
                Event::Context(c) => c.generation == current,
                Event::Pricing { generation, .. } => *generation == current,
                _ => true,
            })
            .collect();
        self.market = catalog::market(self.country);
        let context = PricingContext {
            generation: current,
            region: Region { country: self.country, source: self.source },
            currency: self.market.currency,
            date: self.date,
            providers: self.market.providers.clone(),
        };
        let at = self.ready_at.max(Instant::now()) + self.delay(context_ms);
        self.schedule_at(at, Event::Context(context));
        let all: Vec<usize> = (0..self.parts.len()).collect();
        self.price_parts(&all, context_ms + 40);
    }

    /// Queues searching -> fetching -> result for the given parts, staggered like real work.
    fn price_parts(&mut self, indices: &[usize], start_ms: u64) {
        let run = Run { market: &self.market, today: self.config.today, date: self.date };
        let generation = self.generation;
        let base = self.ready_at.max(Instant::now()) + self.delay(start_ms);
        // Steps still queued for these parts belong to their previous pricing (before a pin,
        // an exclusion or a retry); delivered late they would overwrite the new result.
        let ids: Vec<ComponentId> =
            indices.iter().filter_map(|&i| self.parts.get(i)).map(|p| p.component.id.clone()).collect();
        let queue = std::mem::take(&mut self.queue);
        self.queue = queue
            .into_iter()
            .filter(|s| !matches!(&s.event, Event::Pricing { component, .. } if ids.contains(component)))
            .collect();
        let mut plan = Vec::new();
        for (n, &idx) in indices.iter().enumerate() {
            let Some(part) = self.parts.get(idx) else { continue };
            let id = part.component.id.clone();
            let result = catalog::price(part, &run);
            if part.component.skip.is_some() || part.behaviour == Behaviour::Skip {
                let reason = part.component.skip.unwrap_or(SkipReason::Onboard);
                let pricing = ComponentPricing { matched: None, state: PriceState::Done(PriceStatus::Skipped(reason)) };
                plan.push((base, Event::Pricing { generation, component: id, pricing }));
                continue;
            }
            let n = n as u64;
            let jitter = u64::from(catalog::seed(id.as_str()) % 5) * 45;
            let searching = base + self.delay(n * 70);
            let fetching = searching + self.delay(220 + jitter);
            let finished = fetching + self.delay(260 + jitter + n * 25);
            let searching_ev = ComponentPricing { matched: None, state: PriceState::Searching };
            plan.push((searching, Event::Pricing { generation, component: id.clone(), pricing: searching_ev }));
            if result.matched.is_some() {
                let fetching_ev = ComponentPricing { matched: result.matched.clone(), state: PriceState::Fetching };
                plan.push((fetching, Event::Pricing { generation, component: id.clone(), pricing: fetching_ev }));
            }
            plan.push((finished, Event::Pricing { generation, component: id, pricing: result }));
        }
        for (at, event) in plan {
            self.schedule_at(at, event);
        }
    }

    fn pin(&mut self, component: &ComponentId, candidate: &wmpcw_model::ProductCandidate) {
        let Some(idx) = self.index(component) else { return };
        let behaviour = catalog::pinned_behaviour(&self.parts[idx], &self.market, candidate);
        let part = &mut self.parts[idx];
        if part.automatic.is_none() {
            part.automatic = Some(part.behaviour.clone());
        }
        part.behaviour = behaviour;
        self.price_parts(&[idx], 40);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    fn backend() -> (DemoBackend, Arc<AtomicUsize>) {
        backend_with_delays(0.0)
    }

    fn backend_with_delays(delay_scale: f32) -> (DemoBackend, Arc<AtomicUsize>) {
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = wakes.clone();
        let waker: Waker = Arc::new(move || {
            counter.fetch_add(1, AtomicOrdering::SeqCst);
        });
        let config = DemoConfig { home_country: Country::DE, today: jiff::civil::date(2026, 12, 19), delay_scale };
        (DemoBackend::new(waker, config), wakes)
    }

    /// Collects events until `done` says so or a second passed.
    fn collect(b: &DemoBackend, mut done: impl FnMut(&[Event]) -> bool) -> Vec<Event> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut events = Vec::new();
        while Instant::now() < deadline {
            while let Some(e) = b.try_recv() {
                events.push(e);
            }
            if done(&events) {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        events
    }

    fn idle(events: &[Event]) -> bool {
        events.iter().any(|e| matches!(e, Event::Busy(true))) && matches!(events.last(), Some(Event::Busy(false)))
    }

    #[test]
    fn start_scans_detects_and_prices_everything() {
        let (b, wakes) = backend();
        b.send(Command::Start);
        let events = collect(&b, idle);
        assert!(idle(&events), "backend did not become idle: {events:?}");
        assert!(wakes.load(AtomicOrdering::SeqCst) > 0, "the waker was never called");
        let Some(Event::Components { components, .. }) = events.iter().find(|e| matches!(e, Event::Components { .. }))
        else {
            panic!("no components");
        };
        let context = events.iter().find_map(|e| if let Event::Context(c) = e { Some(c.clone()) } else { None });
        let context = context.expect("context");
        assert_eq!(context.region.country, Country::DE);
        // Every component ends with a final state of the current generation.
        for c in components {
            let last = events.iter().rev().find_map(|e| match e {
                Event::Pricing { generation, component, pricing }
                    if component == &c.id && *generation == context.generation =>
                {
                    Some(pricing.clone())
                }
                _ => None,
            });
            assert!(matches!(last.map(|p| p.state), Some(PriceState::Done(_))), "{} not finished", c.id);
        }
    }

    #[test]
    fn a_new_country_replaces_the_old_run() {
        // Real (shortened) delays, so the second command arrives while the first run is queued.
        let (b, _) = backend_with_delays(0.2);
        b.send(Command::Start);
        b.send(Command::SetCountry(Country::GB));
        let events = collect(&b, idle);
        let contexts: Vec<&PricingContext> =
            events.iter().filter_map(|e| if let Event::Context(c) = e { Some(c) } else { None }).collect();
        assert_eq!(contexts.len(), 1, "the first run's context must be dropped");
        assert_eq!(contexts[0].region.country, Country::GB);
        assert_eq!(contexts[0].currency, wmpcw_model::Currency::GBP);
        assert!(events.iter().all(|e| !matches!(e, Event::Pricing { generation: 1, .. })));
    }

    #[test]
    fn edits_search_pin_images_and_history() {
        let (b, _) = backend();
        b.send(Command::Start);
        collect(&b, idle);
        let gpu = ComponentId::new("gpu-0");
        b.send(Command::SearchProducts { component: gpu.clone(), query: "RX 9070 XT".into() });
        let events = collect(&b, |e| e.iter().any(|e| matches!(e, Event::SearchResults { .. })));
        let Some(Event::SearchResults { result: Ok(hits), .. }) = events.last() else { panic!("no results") };
        b.send(Command::PinProduct { component: gpu.clone(), candidate: hits[1].clone() });
        let events = collect(&b, idle);
        let pinned = events.iter().rev().find_map(|e| match e {
            Event::Pricing { component, pricing, .. } if component == &gpu => pricing.matched.clone(),
            _ => None,
        });
        assert!(pinned.expect("matched").pinned);

        b.send(Command::PinUrl { component: gpu.clone(), url: "https://example.com/gpu".into() });
        let events = collect(&b, |e| e.iter().any(|e| matches!(e, Event::Notice { .. })));
        assert!(matches!(events.last(), Some(Event::Notice { key, .. }) if key == "pin-url-unknown"));

        b.send(Command::AddManual {
            kind: wmpcw_model::ComponentKind::SoundCard,
            text: "Creative Sound Blaster AE-5 Plus".into(),
            quantity: 1,
        });
        let events = collect(&b, idle);
        assert!(events.iter().any(
            |e| matches!(e, Event::Components { components, .. } if components.iter().any(|c| c.name.contains("AE-5")))
        ));

        b.send(Command::LoadImage { url: "demo://picture/gpu/1".into(), max_px: 96 });
        b.send(Command::LoadImage { url: "https://example.com/x.jpg".into(), max_px: 96 });
        let events = collect(&b, |e| e.iter().filter(|e| matches!(e, Event::Image { .. })).count() == 2);
        let images: Vec<bool> = events
            .iter()
            .filter_map(|e| {
                if let Event::Image { url, result } = e {
                    Some(url.starts_with("demo") == result.is_ok())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(images, vec![true, true]);

        b.send(Command::LoadHistory { component: gpu.clone() });
        let events = collect(&b, |e| e.iter().any(|e| matches!(e, Event::History { .. })));
        assert!(matches!(events.last(), Some(Event::History { result: Ok(h), .. }) if h.points.len() > 100));
    }

    #[test]
    fn excluding_and_quantities() {
        let (b, _) = backend();
        b.send(Command::Start);
        collect(&b, idle);
        let cpu = ComponentId::new("cpu-0");
        b.send(Command::SetExcluded { component: cpu.clone(), excluded: true });
        b.send(Command::SetQuantity { component: cpu.clone(), quantity: 2 });
        let both_applied = |events: &[Event]| {
            events.iter().any(|e| {
                matches!(e, Event::Components { components, .. } if components.iter().any(|c| c.id == cpu && c.quantity == 2 && c.skip == Some(SkipReason::ExcludedByUser)))
            }) && idle(events)
        };
        let events = collect(&b, both_applied);
        let last_components = events
            .iter()
            .rev()
            .find_map(|e| if let Event::Components { components, .. } = e { Some(components.clone()) } else { None });
        let cpu_component = last_components.unwrap().into_iter().find(|c| c.id == cpu).unwrap();
        assert_eq!(cpu_component.skip, Some(SkipReason::ExcludedByUser));
        assert_eq!(cpu_component.quantity, 2);
        assert!(events.iter().any(|e| matches!(e, Event::Pricing { component, pricing, .. } if component == &cpu && pricing.state == PriceState::Done(PriceStatus::Skipped(SkipReason::ExcludedByUser)))));
    }

    #[test]
    fn an_edit_during_a_run_is_not_overwritten_by_the_old_result() {
        // Real delays, so the first run is still queued when the part is excluded.
        let (b, _) = backend_with_delays(0.3);
        b.send(Command::Start);
        let cpu = ComponentId::new("cpu-0");
        collect(&b, |e| e.iter().any(|e| matches!(e, Event::Context(_))));
        b.send(Command::SetExcluded { component: cpu.clone(), excluded: true });
        let events = collect(&b, idle);
        let last = events.iter().rev().find_map(|e| match e {
            Event::Pricing { component, pricing, .. } if component == &cpu => Some(pricing.state.clone()),
            _ => None,
        });
        assert_eq!(last, Some(PriceState::Done(PriceStatus::Skipped(SkipReason::ExcludedByUser))));
    }
}
