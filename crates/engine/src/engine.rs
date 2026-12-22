//! The engine loop: owns the component list, the saved state and the pricing generation, runs
//! every job on the tokio runtime and reports to the UI through `protocol::Event`s.

use crate::pricing::Run;
use crate::state::{ComponentMark, ManualEntry, Pin, QuantityOverride, SavedState};
use crate::util::{self, AbortOnDrop};
use crate::{EngineConfig, EngineHandle, PriceRequest, Pricer, images};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::sync::mpsc::{UnboundedReceiver, WeakUnboundedSender};
use tokio::task::JoinHandle;
use wmpcw_model::{
    Command, Component, ComponentId, ComponentKind, ComponentPricing, Date, Event, HardwareSnapshot, MatchedProduct,
    NoticeLevel, PriceState, PriceStatus, ProductCandidate, Region, RegionSource, SkipReason, Waker,
};

/// Pictures downloaded and decoded at the same time.
const IMAGE_CONCURRENCY: usize = 4;

/// Everything the engine loop reacts to: UI commands and results of its own jobs.
pub(crate) enum Msg {
    Cmd(Command),
    Scanned(HardwareSnapshot),
    /// A region lookup finished; the number identifies the lookup (older ones are ignored).
    Region(Region, u64),
    /// A pricing task ended; `seq` identifies the task.
    PricingDone {
        seq: u64,
        component: ComponentId,
        pricing: ComponentPricing,
    },
}

/// Queues events for the UI and wakes it.
#[derive(Clone)]
pub(crate) struct Emitter {
    tx: std::sync::mpsc::Sender<Event>,
    waker: Waker,
}

impl Emitter {
    pub fn emit(&self, event: Event) {
        if self.tx.send(event).is_ok() {
            (self.waker)();
        }
    }

    fn notice(&self, level: NoticeLevel, key: &str, message: impl Into<String>) {
        self.emit(Event::Notice { level, key: key.to_string(), message: message.into() });
    }
}

/// Forwards pricing events of the current task of a component only, so that an aborted or
/// replaced task can never overwrite a newer state (checked and sent under one lock; the lock
/// is never held across an `.await`).
#[derive(Clone)]
struct Gate {
    current: Arc<Mutex<HashMap<ComponentId, u64>>>,
    events: Emitter,
}

impl Gate {
    /// Lets no task through any more (a new generation starts).
    fn clear(&self) {
        self.current.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    fn set(&self, component: &ComponentId, seq: Option<u64>) {
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        match seq {
            Some(seq) => current.insert(component.clone(), seq),
            None => current.remove(component),
        };
    }

    fn pricing(&self, seq: u64, component: &ComponentId, generation: u64, pricing: ComponentPricing) {
        let sent = {
            let current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
            current.get(component) == Some(&seq)
                && self.events.tx.send(Event::Pricing { generation, component: component.clone(), pricing }).is_ok()
        };
        if sent {
            (self.events.waker)();
        }
    }
}

/// Starts the engine thread. `pricer` replaces the one built from `config` (tests).
pub(crate) fn spawn(config: EngineConfig, waker: Waker, pricer: Option<Pricer>) -> EngineHandle {
    let (event_tx, event_rx) = std::sync::mpsc::channel();
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let events = Emitter { tx: event_tx, waker };
    let weak = cmd_tx.downgrade();
    let thread_events = events.clone();
    let started = std::thread::Builder::new()
        .name("wmpcw-engine".into())
        .spawn(move || run_thread(config, pricer, thread_events, weak, cmd_rx));
    if let Err(e) = started {
        events.notice(NoticeLevel::Error, "engine-failed", format!("cannot start the engine thread: {e}"));
    }
    EngineHandle { commands: cmd_tx, events: event_rx }
}

fn run_thread(
    config: EngineConfig,
    pricer: Option<Pricer>,
    events: Emitter,
    weak: WeakUnboundedSender<Msg>,
    rx: UnboundedReceiver<Msg>,
) {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("wmpcw-worker")
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            events.notice(NoticeLevel::Error, "engine-failed", format!("cannot start the async runtime: {e}"));
            return;
        }
    };
    let pricer = match pricer.map_or_else(|| Pricer::new(&config), Ok) {
        Ok(p) => p,
        Err(e) => {
            events.notice(NoticeLevel::Error, "engine-failed", e);
            return;
        }
    };
    let engine = Engine::new(config, pricer, events, weak);
    runtime.block_on(engine.run(rx));
    runtime.shutdown_timeout(Duration::from_secs(1));
}

/// A running pricing task of one component.
struct Task {
    seq: u64,
    handle: JoinHandle<()>,
}

struct Engine {
    pricer: Pricer,
    data_dir: Option<PathBuf>,
    fixed_snapshot: Option<HardwareSnapshot>,
    fixed_country: Option<wmpcw_model::Country>,
    events: Emitter,
    gate: Gate,
    /// For jobs to report back; weak so that dropping the handle ends the loop.
    back: WeakUnboundedSender<Msg>,
    state: SavedState,
    /// `MatchStore::version` at the last save.
    saved_matches: u64,
    /// Components as identified from the last scan (before the user's edits).
    detected: Vec<Component>,
    scan_ms: Option<f32>,
    warnings: Vec<String>,
    /// The list as shown (detected minus removed, plus manual, with the user's settings).
    components: Vec<Component>,
    have_scan: bool,
    region: Option<Region>,
    date: Option<Date>,
    generation: u64,
    refresh: bool,
    run: Arc<Run>,
    tasks: HashMap<ComponentId, Task>,
    next_seq: u64,
    /// Last final pricing per component (for `LoadHistory`).
    last: HashMap<ComponentId, ComponentPricing>,
    /// The price-history request of a component in flight (the newest one only).
    history_tasks: HashMap<ComponentId, JoinHandle<()>>,
    scanning: bool,
    /// The region lookup in flight, if any.
    detecting: Option<u64>,
    detect_counter: u64,
    busy: bool,
    images: Arc<Semaphore>,
}

impl Engine {
    fn new(config: EngineConfig, pricer: Pricer, events: Emitter, back: WeakUnboundedSender<Msg>) -> Engine {
        let state = config.data_dir.as_deref().map(SavedState::load).unwrap_or_default();
        pricer.matches.load(state.matches.clone());
        let saved_matches = pricer.matches.version();
        let gate = Gate { current: Arc::new(Mutex::new(HashMap::new())), events: events.clone() };
        Engine {
            pricer,
            data_dir: config.data_dir,
            fixed_snapshot: config.snapshot,
            fixed_country: config.country,
            events,
            gate,
            back,
            state,
            saved_matches,
            detected: Vec::new(),
            scan_ms: None,
            warnings: Vec::new(),
            components: Vec::new(),
            have_scan: false,
            region: None,
            date: None,
            generation: 0,
            refresh: false,
            run: Arc::new(Run::silent()),
            tasks: HashMap::new(),
            next_seq: 0,
            last: HashMap::new(),
            history_tasks: HashMap::new(),
            scanning: false,
            detecting: None,
            detect_counter: 0,
            busy: false,
            images: Arc::new(Semaphore::new(IMAGE_CONCURRENCY)),
        }
    }

    async fn run(mut self, mut rx: UnboundedReceiver<Msg>) {
        while let Some(msg) = rx.recv().await {
            self.handle(msg);
            self.update_busy();
        }
        for (_, task) in self.tasks.drain() {
            task.handle.abort();
        }
        self.save_if_matches_changed();
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Cmd(command) => self.command(command),
            Msg::Scanned(snapshot) => self.scanned(snapshot),
            Msg::Region(region, id) => {
                if self.detecting == Some(id) {
                    self.detecting = None;
                    self.region = Some(region);
                    if self.have_scan {
                        self.new_generation();
                    }
                }
            }
            Msg::PricingDone { seq, component, pricing } => {
                if self.tasks.get(&component).is_some_and(|t| t.seq == seq) {
                    self.tasks.remove(&component);
                    self.last.insert(component.clone(), pricing.clone());
                    // Reported only now, so that a `LoadHistory` sent in reply finds the product
                    // in `last`; `Busy(false)` still follows (see `run`).
                    self.gate.pricing(seq, &component, self.generation, pricing);
                }
                if self.tasks.is_empty() {
                    self.save_if_matches_changed();
                }
            }
        }
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Start => self.start(),
            Command::ScanHardware => self.scan(),
            Command::DetectRegion => {
                self.state.country = None;
                self.save();
                self.detect_region();
            }
            Command::SetCountry(country) => {
                self.state.country = Some(country);
                self.save();
                self.detecting = None;
                self.region = Some(Region { country, source: RegionSource::Manual });
                if self.have_scan {
                    self.new_generation();
                }
            }
            Command::SetDate(date) => {
                self.date = date.filter(|d| *d < util::today());
                if self.ready() {
                    self.new_generation();
                }
            }
            Command::PriceAll { force_refresh } => {
                if self.ready() {
                    self.refresh = force_refresh;
                    self.new_generation();
                    self.refresh = false;
                }
            }
            Command::Reprice { component } => {
                if let Some(c) = self.find(&component).cloned() {
                    self.run = self.new_run();
                    self.price_component(&c);
                }
            }
            Command::SearchProducts { component, query } => self.search(component, query),
            Command::PinProduct { component, candidate } => self.pin_candidate(component, candidate),
            Command::PinUrl { component, url } => self.pin_url(component, url),
            Command::Unpin { component } => {
                if let Some(c) = self.find(&component).cloned() {
                    self.state.pins.retain(|p| p.component != c.id.0);
                    self.edited(Some(&component));
                }
            }
            Command::AddManual { kind, text, quantity } => self.add_manual(kind, text, quantity),
            Command::Remove { component } => self.remove(component),
            Command::SetQuantity { component, quantity } => {
                if let Some(c) = self.find(&component).cloned() {
                    self.state.quantities.retain(|q| q.component != c.id.0);
                    self.state.quantities.push(QuantityOverride {
                        component: c.id.0.clone(),
                        name: c.name.clone(),
                        quantity: quantity.max(1),
                    });
                    // The unit price does not change: no new pricing needed.
                    self.edited(None);
                }
            }
            Command::SetExcluded { component, excluded } => {
                if let Some(c) = self.find(&component).cloned() {
                    self.state.excluded.retain(|m| m.component != c.id.0);
                    if excluded {
                        self.state.excluded.push(ComponentMark { component: c.id.0.clone(), name: c.name.clone() });
                    }
                    self.edited(Some(&component));
                }
            }
            Command::LoadImage { url, max_px } => self.load_image(url, max_px),
            Command::LoadHistory { component } => self.load_history(component),
            Command::ClearCache => {
                let http = self.pricer.http.clone();
                let events = self.events.clone();
                tokio::spawn(async move {
                    match tokio::task::spawn_blocking(move || http.clear_cache()).await {
                        Ok(Ok(bytes)) => events.notice(
                            NoticeLevel::Info,
                            "cache-cleared",
                            format!("Deleted {:.1} MB of cached downloads.", bytes as f64 / 1_048_576.0),
                        ),
                        Ok(Err(e)) => events.notice(
                            NoticeLevel::Error,
                            "cache-clear-failed",
                            format!("Cannot clear the cache: {e}"),
                        ),
                        Err(e) => events.notice(
                            NoticeLevel::Error,
                            "cache-clear-failed",
                            format!("Cannot clear the cache: {e}"),
                        ),
                    }
                });
            }
        }
    }

    fn ready(&self) -> bool {
        self.have_scan && self.region.is_some()
    }

    fn find(&self, id: &ComponentId) -> Option<&Component> {
        self.components.iter().find(|c| c.id == *id)
    }

    // ---- start-up, scan, region ------------------------------------------------------------

    fn start(&mut self) {
        self.scan();
        // A country given at start-up (`--country`) wins over the one saved from the last session.
        let manual = self.fixed_country.or(self.state.country);
        match manual {
            Some(country) => self.region = Some(Region { country, source: RegionSource::Manual }),
            None => self.detect_region(),
        }
    }

    fn scan(&mut self) {
        if self.scanning {
            return;
        }
        self.scanning = true;
        self.events.emit(Event::ScanStarted);
        let back = self.back.clone();
        let fixed = self.fixed_snapshot.clone();
        tokio::spawn(async move {
            let snapshot = match fixed {
                Some(s) => s,
                None => match tokio::task::spawn_blocking(wmpcw_hardware::scan).await {
                    Ok(s) => s,
                    Err(e) => HardwareSnapshot {
                        warnings: vec![format!("the hardware scan stopped unexpectedly: {e}")],
                        ..HardwareSnapshot::default()
                    },
                },
            };
            if let Some(tx) = back.upgrade() {
                let _ = tx.send(Msg::Scanned(snapshot));
            }
        });
    }

    fn scanned(&mut self, snapshot: HardwareSnapshot) {
        self.scanning = false;
        self.detected = wmpcw_identify::identify(&snapshot);
        self.scan_ms = Some(snapshot.scan_ms);
        self.warnings = snapshot.warnings;
        self.have_scan = true;
        self.rebuild();
        self.emit_components();
        if self.region.is_some() {
            self.new_generation();
        }
    }

    fn detect_region(&mut self) {
        self.detect_counter += 1;
        let id = self.detect_counter;
        self.detecting = Some(id);
        let http = self.pricer.http.clone();
        let back = self.back.clone();
        tokio::spawn(async move {
            let region = wmpcw_geo::detect_region(&http).await;
            if let Some(tx) = back.upgrade() {
                let _ = tx.send(Msg::Region(region, id));
            }
        });
    }

    // ---- the component list ----------------------------------------------------------------

    /// Recomputes the shown list from the scan and the saved edits.
    fn rebuild(&mut self) {
        let mut list: Vec<Component> =
            self.detected.iter().filter(|c| !self.state.is_removed(&c.id.0, &c.name)).cloned().collect();
        list.extend(
            self.state
                .manual
                .iter()
                .map(|m| wmpcw_identify::manual_component(ComponentId::new(m.id.clone()), m.kind, &m.text, m.quantity)),
        );
        for c in &mut list {
            if let Some(q) = self.state.quantity(&c.id.0, &c.name) {
                c.quantity = q.max(1);
            }
            // The user chose the exact product of a part the scan could not name.
            if c.skip == Some(SkipReason::Unidentified) && self.state.pin(&c.id.0, &c.name).is_some() {
                c.skip = None;
            }
            if self.state.is_excluded(&c.id.0, &c.name) {
                c.skip = Some(SkipReason::ExcludedByUser);
            }
        }
        // Components that disappeared: stop their work.
        let gone: Vec<ComponentId> =
            self.tasks.keys().filter(|id| !list.iter().any(|c| c.id == **id)).cloned().collect();
        for id in gone {
            self.stop(&id);
        }
        self.last.retain(|id, _| list.iter().any(|c| c.id == *id));
        self.components = list;
    }

    fn emit_components(&self) {
        self.events.emit(Event::Components {
            components: self.components.clone(),
            scan_ms: self.scan_ms,
            warnings: self.warnings.clone(),
        });
    }

    /// After an edit: save, rebuild, report the list and price `reprice` again.
    fn edited(&mut self, reprice: Option<&ComponentId>) {
        self.save();
        self.rebuild();
        self.emit_components();
        if let Some(id) = reprice
            && let Some(c) = self.find(id).cloned()
        {
            self.run = self.new_run();
            self.price_component(&c);
        }
    }

    fn add_manual(&mut self, kind: ComponentKind, text: String, quantity: u32) {
        let text = text.trim().to_string();
        if text.is_empty() {
            self.events.notice(NoticeLevel::Warning, "manual-empty", "Type the name of the part to add it.");
            return;
        }
        let mut n = self.state.manual.len() + 1;
        let id = loop {
            let candidate = format!("manual-{n}");
            let taken = self.state.manual.iter().any(|m| m.id == candidate)
                || self.detected.iter().any(|c| c.id.0 == candidate);
            if !taken {
                break candidate;
            }
            n += 1;
        };
        self.state.forget_component(&id);
        self.pricer.matches.remove_component(&id);
        self.state.manual.push(ManualEntry { id: id.clone(), kind, text, quantity: quantity.max(1) });
        self.edited(Some(&ComponentId::new(id)));
    }

    fn remove(&mut self, id: ComponentId) {
        let Some(c) = self.find(&id).cloned() else { return };
        let manual = self.state.manual.iter().any(|m| m.id == id.0);
        if manual {
            self.state.manual.retain(|m| m.id != id.0);
        } else {
            self.state.removed.retain(|m| m.component != id.0);
            self.state.removed.push(ComponentMark { component: id.0.clone(), name: c.name.clone() });
        }
        self.state.forget_component(&id.0);
        self.pricer.matches.remove_component(&id.0);
        self.stop(&id);
        self.last.remove(&id);
        self.edited(None);
    }

    fn pin_candidate(&mut self, id: ComponentId, candidate: ProductCandidate) {
        let Some(c) = self.find(&id).cloned() else { return };
        let product = MatchedProduct {
            product: candidate.product,
            title: candidate.title,
            image_url: candidate.image_url,
            score: candidate.score,
            pinned: true,
        };
        // The market the candidate was found in: the user's own when its platform serves it,
        // else the reference market `search` used (see `Registry::market_for`).
        let country = self.region.and_then(|r| {
            let provider = self.pricer.registry.by_id(&product.product.provider)?;
            Some(self.pricer.registry.market_for(provider.as_ref(), r.country))
        });
        self.set_pin(&c, product, country);
    }

    fn pin_url(&mut self, id: ComponentId, url: String) {
        let Some(c) = self.find(&id).cloned() else { return };
        let Some((provider, country, product)) = self.pricer.registry.parse_url(url.trim()) else {
            self.events.notice(
                NoticeLevel::Warning,
                "pin-url-unknown",
                format!("{} is not a product page of a supported price platform.", url.trim()),
            );
            return;
        };
        log::info!("pinned {} product {} for {}", provider.info().id, product.id, c.id);
        // The title is filled in from the platform's page when the product is priced.
        let title = product.url.clone();
        let matched = MatchedProduct { product, title, image_url: None, score: 100, pinned: true };
        self.set_pin(&c, matched, Some(country));
    }

    fn set_pin(&mut self, c: &Component, product: MatchedProduct, country: Option<wmpcw_model::Country>) {
        self.state.pins.retain(|p| p.component != c.id.0);
        self.state.pins.push(Pin { component: c.id.0.clone(), name: c.name.clone(), product, country });
        self.edited(Some(&c.id));
    }

    // ---- pricing ----------------------------------------------------------------------------

    /// Shared state for a pricing run. A part priced again on the user's request gets a new one,
    /// so that a platform that blocked earlier is asked again (`Http` knows when its cool-down
    /// ends and refuses without network until then).
    fn new_run(&self) -> Arc<Run> {
        let events = self.events.clone();
        Arc::new(Run::new(move |info, host| {
            events.notice(
                NoticeLevel::Warning,
                "provider-blocked",
                format!("{} ({host}) is refusing automated requests right now and is skipped for a while.", info.name),
            );
        }))
    }

    /// Starts a new pricing run: aborts the old one, reports the new context, prices everything.
    fn new_generation(&mut self) {
        let Some(region) = self.region else { return };
        // Close the gate first so that no event of the old generation slips through while its
        // tasks are being aborted.
        self.gate.clear();
        for (_, task) in self.tasks.drain() {
            task.handle.abort();
        }
        for (_, history) in self.history_tasks.drain() {
            history.abort();
        }
        self.generation += 1;
        self.run = self.new_run();
        let mut context = self.pricer.context(region.country, self.date);
        context.generation = self.generation;
        context.region = region;
        self.events.emit(Event::Context(context));
        self.last.clear();
        for c in self.components.clone() {
            self.price_component(&c);
        }
    }

    fn stop(&mut self, id: &ComponentId) {
        self.gate.set(id, None);
        if let Some(task) = self.tasks.remove(id) {
            task.handle.abort();
        }
        self.stop_history(id);
    }

    /// Drops a running price-history request: its answer would belong to an earlier product.
    fn stop_history(&mut self, id: &ComponentId) {
        if let Some(history) = self.history_tasks.remove(id) {
            history.abort();
        }
    }

    /// (Re)prices one component within the current generation.
    fn price_component(&mut self, component: &Component) {
        let Some(region) = self.region else { return };
        if !self.have_scan || self.generation == 0 {
            return;
        }
        // Open the gate for the new task before stopping the old one: an old task that is just
        // running on a worker can then no longer get an event through.
        self.next_seq += 1;
        let seq = self.next_seq;
        self.gate.set(&component.id, Some(seq));
        if let Some(old) = self.tasks.remove(&component.id) {
            old.handle.abort();
        }
        self.stop_history(&component.id);
        self.last.remove(&component.id);
        let generation = self.generation;
        if let Some(reason) = component.skip {
            let pricing = ComponentPricing { matched: None, state: PriceState::Done(PriceStatus::Skipped(reason)) };
            self.gate.pricing(seq, &component.id, generation, pricing.clone());
            self.last.insert(component.id.clone(), pricing);
            return;
        }
        let pin = self.state.pin(&component.id.0, &component.name);
        let pin_market = pin.and_then(|p| p.country);
        let pin = pin.map(|p| p.product.clone());
        let request = PriceRequest {
            country: region.country,
            currency: region.country.currency(),
            date: self.date,
            pinned: pin,
            refresh: self.refresh,
        };
        let pricer = self.pricer.clone();
        let run = Arc::clone(&self.run);
        let component = component.clone();
        let id = component.id.clone();
        let progress_gate = self.gate.clone();
        let progress_id = id.clone();
        let inner = tokio::spawn(async move {
            let on_progress = move |p: ComponentPricing| progress_gate.pricing(seq, &progress_id, generation, p);
            pricer.price_in(&component, &request, pin_market, &run, &on_progress).await
        });
        let back = self.back.clone();
        let task_id = id.clone();
        let handle = tokio::spawn(async move {
            let mut inner = AbortOnDrop(inner);
            let pricing = match (&mut inner.0).await {
                Ok(p) => p,
                Err(e) if e.is_cancelled() => return,
                Err(e) => {
                    log::error!("pricing task of {task_id} failed: {e}");
                    ComponentPricing {
                        matched: None,
                        state: PriceState::Done(PriceStatus::Failed { message: "internal error while pricing".into() }),
                    }
                }
            };
            // The engine loop reports the final state (see `handle`).
            if let Some(tx) = back.upgrade() {
                let _ = tx.send(Msg::PricingDone { seq, component: task_id, pricing });
            }
        });
        self.tasks.insert(id, Task { seq, handle });
    }

    fn update_busy(&mut self) {
        let busy = self.scanning || self.detecting.is_some() || !self.tasks.is_empty();
        if busy != self.busy {
            self.busy = busy;
            self.events.emit(Event::Busy(busy));
        }
    }

    // ---- search, pictures, history -------------------------------------------------------------

    fn search(&self, id: ComponentId, query: String) {
        let events = self.events.clone();
        let (Some(component), Some(region)) = (self.find(&id).cloned(), self.region) else {
            let message = if self.region.is_none() { "the region is not known yet" } else { "unknown component" };
            events.emit(Event::SearchResults { component: id, query, result: Err(message.into()) });
            return;
        };
        let pricer = self.pricer.clone();
        tokio::spawn(async move {
            let result = pricer.search_in(&component, region.country, &query).await;
            events.emit(Event::SearchResults { component: id, query, result });
        });
    }

    fn load_image(&self, url: String, max_px: u32) {
        let http = self.pricer.http.clone();
        let events = self.events.clone();
        let permits = Arc::clone(&self.images);
        tokio::spawn(async move {
            let result = match permits.acquire_owned().await {
                Ok(_permit) => images::load(&http, &url, max_px).await,
                Err(_) => Err("the engine is shutting down".into()),
            };
            if let Err(e) = &result {
                log::debug!("picture {url}: {e}");
            }
            events.emit(Event::Image { url, result });
        });
    }

    fn load_history(&mut self, id: ComponentId) {
        let events = self.events.clone();
        let Some(region) = self.region else {
            events.emit(Event::History { component: id, result: Err("the region is not known yet".into()) });
            return;
        };
        let pin = self.find(&id).and_then(|c| self.state.pin(&c.id.0, &c.name));
        // The chart comes from the market the shown price came from: the pin's market, or the
        // market a fallback price was converted from.
        let market = match pin {
            Some(p) => p.country,
            None => {
                self.last.get(&id).and_then(|p| p.quote()).and_then(|q| q.conversion.as_ref()).map(|c| c.source_country)
            }
        };
        let pinned = pin.map(|p| p.product.product.clone());
        let product = pinned.or_else(|| self.last.get(&id).and_then(|p| p.matched.as_ref()).map(|m| m.product.clone()));
        let Some(product) = product else {
            events.emit(Event::History {
                component: id,
                result: Err("no product has been matched to this component yet".into()),
            });
            return;
        };
        let pricer = self.pricer.clone();
        let date = self.date;
        self.stop_history(&id);
        let task_id = id.clone();
        let handle = tokio::spawn(async move {
            let result = pricer.history_in(&product, region.country, market, region.country.currency(), date).await;
            events.emit(Event::History { component: task_id, result });
        });
        self.history_tasks.insert(id, handle);
    }

    // ---- saving -------------------------------------------------------------------------------

    fn save(&mut self) {
        let Some(dir) = self.data_dir.clone() else { return };
        self.state.matches = self.pricer.matches.snapshot();
        self.saved_matches = self.pricer.matches.version();
        if let Err(e) = self.state.save(&dir) {
            log::warn!("cannot save the state: {e}");
            self.events.notice(NoticeLevel::Warning, "state-save-failed", format!("Cannot save your changes: {e}"));
        }
    }

    fn save_if_matches_changed(&mut self) {
        if self.pricer.matches.version() != self.saved_matches {
            self.save();
        }
    }
}
