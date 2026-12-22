//! The engine loop: commands, events, generations and the saved state.

use super::mock::{Fail, Mock, hit, quote, share};
use crate::rates::fixed::FixedRates;
use crate::registry::Registry;
use crate::state::SavedState;
use crate::{EngineConfig, EngineHandle, Pricer};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wmpcw_core::{Http, HttpConfig, PriceProvider};
use wmpcw_model::hardware::{KnownDevice, RawCpu, RawUsbDevice};
use wmpcw_model::{
    Backend, Command, ComponentId, ComponentKind, Country, Currency, Event, HardwareSnapshot, HistoryDepth,
    HistoryPoint, NoticeLevel, PriceHistory, PriceState, PriceStatus, SkipReason,
};

const CPU_TITLE: &str = "Intel Core i5-14600K, 6C+8c/20T, 3.50-5.30GHz, boxed ohne Kühler";
const PSU_TEXT: &str = "be quiet! Pure Power 12 M 750W";

fn snapshot() -> HardwareSnapshot {
    HardwareSnapshot {
        cpus: vec![RawCpu {
            brand: "Intel(R) Core(TM) i5-14600K".into(),
            vendor: "GenuineIntel".into(),
            ..RawCpu::default()
        }],
        scan_ms: 12.5,
        ..HardwareSnapshot::default()
    }
}

fn platform(delay: Duration) -> Mock {
    let eur = Currency::EUR;
    Mock::new("geizhals", &[("DE", "EUR"), ("AT", "EUR")], HistoryDepth::Full)
        .on_search("Intel Core i5-14600K", vec![hit("geizhals", "1", CPU_TITLE)])
        .on_search("Core i5-14600K", vec![hit("geizhals", "1", CPU_TITLE)])
        .on_search(PSU_TEXT, vec![hit("geizhals", "2", "be quiet! Pure Power 12 M 750W ATX 3.0")])
        .on_current(quote("geizhals", "1", eur, 22_900, Some(23_500), &[("S", 22_900)]))
        .on_current(quote("geizhals", "2", eur, 9_900, None, &[("S", 9_900)]))
        .on_current(quote("geizhals", "77", eur, 21_000, None, &[]))
        .on_history(PriceHistory {
            product: super::mock::product("geizhals", "1"),
            currency: eur,
            points: vec![HistoryPoint { date: jiff::civil::date(2024, 1, 1), lowest: super::mock::money(30_000, eur) }],
            first_listed: None,
        })
        .with_urls("geizhals.example", Country::DE)
        .delayed(delay)
}

struct Harness {
    handle: EngineHandle,
    events: Vec<Event>,
    mock: Arc<Mock>,
}

fn start(data_dir: Option<std::path::PathBuf>, delay: Duration) -> Harness {
    start_in(data_dir, delay, Some(Country::DE))
}

/// `country`: the start-up country (`--country`); `None` = the saved one (the tests never let
/// the engine detect the region, which would need the network).
fn start_in(data_dir: Option<std::path::PathBuf>, delay: Duration, country: Option<Country>) -> Harness {
    start_with(platform(delay), snapshot(), data_dir, country)
}

fn start_with(
    mock: Mock,
    snapshot: HardwareSnapshot,
    data_dir: Option<std::path::PathBuf>,
    country: Option<Country>,
) -> Harness {
    let (mock, provider) = share(mock);
    let providers: Vec<Arc<dyn PriceProvider>> = vec![provider];
    let http = Http::new(HttpConfig::default()).unwrap();
    let pricer = Pricer::with_rates(http, Registry::with_providers(providers), Arc::new(FixedRates::default()));
    let config = EngineConfig { data_dir, cache_dir: None, snapshot: Some(snapshot), country };
    let handle = crate::engine::spawn(config, Arc::new(|| {}), Some(pricer));
    Harness { handle, events: Vec::new(), mock }
}

impl Harness {
    fn send(&self, command: Command) {
        self.handle.send(command);
    }

    /// Collects events until `done` holds for the events received since the call (10 s at most).
    fn until(&mut self, done: impl Fn(&[Event]) -> bool) -> Vec<Event> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut fresh = Vec::new();
        loop {
            while let Some(e) = self.handle.try_recv() {
                fresh.push(e);
            }
            if done(&fresh) {
                break;
            }
            assert!(Instant::now() < deadline, "timed out; events so far: {fresh:#?}");
            std::thread::sleep(Duration::from_millis(5));
        }
        self.events.extend(fresh.iter().cloned());
        fresh
    }

    fn until_idle(&mut self) -> Vec<Event> {
        self.until(|e| matches!(e.last(), Some(Event::Busy(false))))
    }

    /// Lets the engine handle queued commands that produce no Busy pair.
    fn settle(&mut self) -> Vec<Event> {
        std::thread::sleep(Duration::from_millis(150));
        self.until(|_| true)
    }
}

fn last_components(events: &[Event]) -> Vec<wmpcw_model::Component> {
    events
        .iter()
        .rev()
        .find_map(|e| match e {
            Event::Components { components, .. } => Some(components.clone()),
            _ => None,
        })
        .expect("a component list")
}

fn final_status(events: &[Event], id: &str) -> Option<PriceStatus> {
    events.iter().rev().find_map(|e| match e {
        Event::Pricing { component, pricing, .. } if component.as_str() == id => match &pricing.state {
            PriceState::Done(s) => Some(s.clone()),
            _ => None,
        },
        _ => None,
    })
}

fn assert_busy_pairs(events: &[Event]) {
    let busy: Vec<bool> = events.iter().filter_map(|e| if let Event::Busy(b) = e { Some(*b) } else { None }).collect();
    assert!(!busy.is_empty());
    for (i, b) in busy.iter().enumerate() {
        assert_eq!(*b, i % 2 == 0, "Busy events must alternate true/false: {busy:?}");
    }
}

#[test]
fn start_scans_prices_and_pairs_busy_events() {
    let mut h = start(None, Duration::ZERO);
    h.send(Command::Start);
    let events = h.until_idle();
    assert!(matches!(events.first(), Some(Event::ScanStarted)));
    assert!(matches!(events.get(1), Some(Event::Busy(true))));
    let comps = last_components(&events);
    assert_eq!(comps.len(), 1);
    assert_eq!(comps[0].id.as_str(), "cpu-0");
    let (pos_components, pos_context) = (
        events.iter().position(|e| matches!(e, Event::Components { scan_ms: Some(ms), .. } if *ms == 12.5)).unwrap(),
        events.iter().position(|e| matches!(e, Event::Context(c) if c.generation == 1)).unwrap(),
    );
    assert!(pos_components < pos_context);
    let states: Vec<&PriceState> = events
        .iter()
        .filter_map(|e| match e {
            Event::Pricing { generation: 1, pricing, .. } => Some(&pricing.state),
            _ => None,
        })
        .collect();
    assert_eq!(states.first(), Some(&&PriceState::Searching));
    assert_eq!(states.get(1), Some(&&PriceState::Fetching));
    match final_status(&events, "cpu-0") {
        Some(PriceStatus::Priced(q)) => assert_eq!(q.lowest.cents, 22_900),
        other => panic!("{other:?}"),
    }
    assert_busy_pairs(&h.events);
}

#[test]
fn new_generation_aborts_the_old_one() {
    let mut h = start(None, Duration::from_millis(400));
    h.send(Command::Start);
    // Wait until generation 1 is under way, then change the country.
    h.until(|e| e.iter().any(|e| matches!(e, Event::Pricing { generation: 1, .. })));
    h.send(Command::SetCountry(Country::AT));
    let events = h.until_idle();
    let contexts: Vec<u64> =
        h.events.iter().filter_map(|e| if let Event::Context(c) = e { Some(c.generation) } else { None }).collect();
    assert_eq!(contexts, vec![1, 2]);
    let done_gen1 = h.events.iter().any(
        |e| matches!(e, Event::Pricing { generation: 1, pricing, .. } if matches!(pricing.state, PriceState::Done(_))),
    );
    assert!(!done_gen1, "the aborted generation must not finish");
    assert!(matches!(final_status(&events, "cpu-0"), Some(PriceStatus::Priced(_))));
    assert!(h.mock.calls().iter().any(|c| c.starts_with("current:AT:")));
    assert!(!h.mock.calls().iter().any(|c| c.starts_with("current:DE:")), "{:?}", h.mock.calls());
    assert_busy_pairs(&h.events);
}

#[test]
fn edits_change_the_list_and_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = start(Some(dir.path().to_path_buf()), Duration::ZERO);
    h.send(Command::Start);
    h.until_idle();

    // Add a part by hand: listed, saved, priced.
    h.send(Command::AddManual { kind: ComponentKind::PowerSupply, text: format!("  {PSU_TEXT} "), quantity: 0 });
    let events = h.until_idle();
    let comps = last_components(&events);
    let psu = comps.iter().find(|c| c.id.as_str() == "manual-1").expect("manual part");
    assert_eq!((psu.name.as_str(), psu.quantity), (PSU_TEXT, 1));
    assert!(matches!(final_status(&events, "manual-1"), Some(PriceStatus::Priced(q)) if q.lowest.cents == 9_900));
    let state = SavedState::load(dir.path());
    assert_eq!(state.manual.len(), 1);
    assert_eq!(state.matches.len(), 2, "both automatic matches are saved");

    // Quantity: list and state change, nothing is priced again.
    h.send(Command::SetQuantity { component: ComponentId::new("cpu-0"), quantity: 2 });
    let events = h.settle();
    assert_eq!(last_components(&events).iter().find(|c| c.id.as_str() == "cpu-0").unwrap().quantity, 2);
    assert!(!events.iter().any(|e| matches!(e, Event::Pricing { .. })));
    assert_eq!(SavedState::load(dir.path()).quantities.len(), 1);

    // Exclude and include again.
    h.send(Command::SetExcluded { component: ComponentId::new("cpu-0"), excluded: true });
    let events = h.settle();
    assert_eq!(final_status(&events, "cpu-0"), Some(PriceStatus::Skipped(SkipReason::ExcludedByUser)));
    assert_eq!(
        last_components(&events).iter().find(|c| c.id.as_str() == "cpu-0").unwrap().skip,
        Some(SkipReason::ExcludedByUser)
    );
    assert_eq!(SavedState::load(dir.path()).excluded.len(), 1);
    h.send(Command::SetExcluded { component: ComponentId::new("cpu-0"), excluded: false });
    let events = h.until_idle();
    assert!(matches!(final_status(&events, "cpu-0"), Some(PriceStatus::Priced(_))));
    assert!(SavedState::load(dir.path()).excluded.is_empty());

    // Pin by address: unknown address -> notice; known -> pinned product priced.
    h.send(Command::PinUrl { component: ComponentId::new("cpu-0"), url: "https://example.org/x".into() });
    let events = h.settle();
    assert!(events.iter().any(|e| matches!(e,
        Event::Notice { level: NoticeLevel::Warning, key, .. } if key == "pin-url-unknown")));
    h.send(Command::PinUrl { component: ComponentId::new("cpu-0"), url: "https://geizhals.example/77".into() });
    let events = h.until_idle();
    match final_status(&events, "cpu-0") {
        Some(PriceStatus::Priced(q)) => assert_eq!((q.product.id.as_str(), q.lowest.cents), ("77", 21_000)),
        other => panic!("{other:?}"),
    }
    let pins = SavedState::load(dir.path()).pins;
    assert_eq!(pins.len(), 1);
    assert_eq!(pins[0].product.product.id, "77");
    assert_eq!(pins[0].country, Some(Country::DE));

    // Pin a search result instead, then unpin.
    h.send(Command::PinProduct { component: ComponentId::new("cpu-0"), candidate: hit("geizhals", "1", CPU_TITLE) });
    let events = h.until_idle();
    assert!(matches!(final_status(&events, "cpu-0"), Some(PriceStatus::Priced(q)) if q.product.id == "1"));
    assert_eq!(SavedState::load(dir.path()).pins[0].product.product.id, "1");
    h.send(Command::Unpin { component: ComponentId::new("cpu-0") });
    h.until_idle();
    assert!(SavedState::load(dir.path()).pins.is_empty());

    // Country and date.
    h.send(Command::SetCountry(Country::AT));
    let events = h.until_idle();
    assert!(events.iter().any(|e| matches!(e, Event::Context(c) if c.region.country == Country::AT)));
    assert_eq!(SavedState::load(dir.path()).country, Some(Country::AT));
    let day = jiff::civil::date(2021, 6, 18);
    h.send(Command::SetDate(Some(day)));
    let events = h.until_idle();
    assert!(events.iter().any(|e| matches!(e, Event::Context(c) if c.date == Some(day))));

    // Remove the manual part and a detected one.
    h.send(Command::Remove { component: ComponentId::new("manual-1") });
    let events = h.settle();
    assert!(last_components(&events).iter().all(|c| c.id.as_str() != "manual-1"));
    h.send(Command::SetQuantity { component: ComponentId::new("cpu-0"), quantity: 3 });
    h.settle();
    let state = SavedState::load(dir.path());
    assert!(state.manual.is_empty());
    assert_busy_pairs(&h.events);
    drop(h);

    // A new engine on the same folder restores the edits (and the country chosen by hand).
    std::thread::sleep(Duration::from_millis(100));
    let mut h = start_in(Some(dir.path().to_path_buf()), Duration::ZERO, None);
    h.send(Command::Start);
    let events = h.until_idle();
    let comps = last_components(&events);
    assert_eq!(comps.len(), 1);
    assert_eq!(comps[0].quantity, 3);
    assert!(events.iter().any(|e| matches!(e, Event::Context(c) if c.region.country == Country::AT)));
    // The saved match is used: no new search on the platform.
    assert!(!h.mock.calls().iter().any(|c| c.starts_with("search")), "{:?}", h.mock.calls());

    drop(h);

    // A country given at start-up (`--country DE`) wins over the saved one.
    std::thread::sleep(Duration::from_millis(100));
    let mut h = start_in(Some(dir.path().to_path_buf()), Duration::ZERO, Some(Country::DE));
    h.send(Command::Start);
    let events = h.until_idle();
    assert!(events.iter().any(|e| matches!(e, Event::Context(c) if c.region.country == Country::DE)));
    assert!(!events.iter().any(|e| matches!(e, Event::Context(c) if c.region.country == Country::AT)));

    h.send(Command::Remove { component: ComponentId::new("cpu-0") });
    let events = h.settle();
    assert!(last_components(&events).is_empty());
    assert_eq!(SavedState::load(dir.path()).removed.len(), 1);
}

#[test]
fn search_history_and_pictures_answer_with_their_events() {
    let mut h = start(None, Duration::ZERO);
    h.send(Command::LoadHistory { component: ComponentId::new("cpu-0") });
    let events = h.settle();
    assert!(events.iter().any(|e| matches!(e, Event::History { result: Err(_), .. })));
    h.send(Command::Start);
    h.until_idle();

    h.send(Command::SearchProducts { component: ComponentId::new("cpu-0"), query: "Core i5-14600K".into() });
    let events = h.until(|e| e.iter().any(|e| matches!(e, Event::SearchResults { .. })));
    match events.iter().find(|e| matches!(e, Event::SearchResults { .. })) {
        Some(Event::SearchResults { result: Ok(found), query, .. }) => {
            assert_eq!(query, "Core i5-14600K");
            assert_eq!(found[0].score, 100);
        }
        other => panic!("{other:?}"),
    }
    h.send(Command::LoadHistory { component: ComponentId::new("cpu-0") });
    let events = h.until(|e| e.iter().any(|e| matches!(e, Event::History { .. })));
    assert!(events.iter().any(|e| matches!(e, Event::History { result: Ok(hist), .. } if hist.points.len() == 1)));
    h.send(Command::LoadImage { url: "file:///C:/x.png".into(), max_px: 64 });
    let events = h.until(|e| e.iter().any(|e| matches!(e, Event::Image { .. })));
    assert!(events.iter().any(|e| matches!(e, Event::Image { result: Err(m), .. } if m.contains("web address"))));
    h.send(Command::SearchProducts { component: ComponentId::new("nope"), query: "x".into() });
    let events = h.until(|e| e.iter().any(|e| matches!(e, Event::SearchResults { .. })));
    assert!(events.iter().any(|e| matches!(e, Event::SearchResults { result: Err(_), .. })));
}

fn chart_answers(events: &[Event]) -> Vec<bool> {
    events
        .iter()
        .filter_map(|e| if let Event::History { result, .. } = e { Some(result.is_ok()) } else { None })
        .collect()
}

#[test]
fn a_chart_can_be_loaded_as_soon_as_the_price_is_final() {
    let cpu = ComponentId::new("cpu-0");
    let mut h = start(None, Duration::from_millis(50));
    h.send(Command::Start);
    h.until(|e| final_status(e, "cpu-0").is_some());
    h.send(Command::LoadHistory { component: cpu.clone() });
    let events = h.until(|e| !chart_answers(e).is_empty());
    assert_eq!(chart_answers(&events), vec![true]);

    // While the part is priced again, its earlier product no longer counts.
    h.send(Command::Reprice { component: cpu.clone() });
    h.send(Command::LoadHistory { component: cpu });
    let events = h.until(|e| !chart_answers(e).is_empty());
    assert_eq!(chart_answers(&events), vec![false]);
}

#[test]
fn a_chart_of_the_previous_product_never_arrives() {
    let cpu = ComponentId::new("cpu-0");
    let mut h = start(None, Duration::from_millis(100));
    h.send(Command::Start);
    h.until_idle();
    h.send(Command::LoadHistory { component: cpu.clone() });
    h.send(Command::PinUrl { component: cpu, url: "https://geizhals.example/77".into() });
    let mut events = h.until_idle();
    events.extend(h.settle());
    assert!(chart_answers(&events).is_empty(), "{events:#?}");
}

#[test]
fn retry_asks_a_platform_again_that_blocked_before() {
    let mock = platform(Duration::ZERO).current_fails("1", Fail::Blocked);
    let mut h = start_with(mock, snapshot(), None, Some(Country::DE));
    let asked = |h: &Harness| h.mock.calls().iter().filter(|c| c.starts_with("current:DE:1")).count();
    h.send(Command::Start);
    let events = h.until_idle();
    assert!(matches!(final_status(&events, "cpu-0"), Some(PriceStatus::Failed { .. })));
    assert_eq!(asked(&h), 1);
    h.send(Command::Reprice { component: ComponentId::new("cpu-0") });
    h.until_idle();
    assert_eq!(asked(&h), 2);
}

#[test]
fn a_chosen_product_makes_an_unidentified_part_priceable() {
    let usb = RawUsbDevice {
        vid: 0x1b1c,
        pid: 0x1c08,
        name: String::new(),
        manufacturer: None,
        known: Some(KnownDevice {
            kind: ComponentKind::PowerSupply,
            vendor: "Corsair".into(),
            model: "RMi series".into(),
            exact: false,
        }),
    };
    let scan = HardwareSnapshot { usb: vec![usb], ..snapshot() };
    let mut h = start_with(platform(Duration::ZERO), scan, None, Some(Country::DE));
    h.send(Command::Start);
    let events = h.until_idle();
    let psu = last_components(&events)
        .into_iter()
        .find(|c| c.kind == ComponentKind::PowerSupply)
        .expect("the power supply is listed");
    assert_eq!(psu.skip, Some(SkipReason::Unidentified));

    h.send(Command::PinProduct { component: psu.id.clone(), candidate: hit("geizhals", "2", PSU_TEXT) });
    let events = h.until_idle();
    assert!(last_components(&events).iter().any(|c| c.id == psu.id && c.skip.is_none()));
    assert!(matches!(final_status(&events, psu.id.as_str()), Some(PriceStatus::Priced(q)) if q.lowest.cents == 9_900));

    h.send(Command::Unpin { component: psu.id.clone() });
    let events = h.settle();
    assert!(last_components(&events).iter().any(|c| c.id == psu.id && c.skip == Some(SkipReason::Unidentified)));
}

#[test]
fn reprice_and_price_all_stay_paired() {
    let mut h = start(None, Duration::from_millis(30));
    h.send(Command::Start);
    h.until_idle();
    h.send(Command::Reprice { component: ComponentId::new("cpu-0") });
    h.send(Command::Reprice { component: ComponentId::new("cpu-0") });
    h.send(Command::PriceAll { force_refresh: true });
    let events = h.until_idle();
    // PriceAll started generation 2; the refresh searched again.
    assert!(events.iter().any(|e| matches!(e, Event::Context(c) if c.generation == 2)));
    assert!(matches!(final_status(&events, "cpu-0"), Some(PriceStatus::Priced(_))));
    assert_eq!(h.mock.calls().iter().filter(|c| c.starts_with("search")).count(), 2);
    let finals = events
        .iter()
        .filter(|e| matches!(e, Event::Pricing { pricing, .. } if matches!(pricing.state, PriceState::Done(_))))
        .count();
    assert_eq!(finals, 1, "replaced tasks must not report a final state: {events:#?}");
    assert_busy_pairs(&h.events);
}
