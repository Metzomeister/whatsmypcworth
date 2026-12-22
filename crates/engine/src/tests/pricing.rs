//! The pricing algorithm against scripted platforms.

use super::mock::{Fail, Mock, dated_quote, hit, money, quote, share};
use crate::pricing::Run;
use crate::rates::fixed::FixedRates;
use crate::registry::Registry;
use crate::{PriceRequest, Pricer};
use jiff::civil::date;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wmpcw_core::{Http, HttpConfig, PriceProvider};
use wmpcw_model::component::attr;
use wmpcw_model::{
    Component, ComponentId, ComponentKind, ComponentPricing, Country, Currency, DatedPrice, HistoryDepth, HistoryPoint,
    IdentityQuality, MatchedProduct, Origin, PriceHistory, PriceState, PriceStatus, QuoteBasis, SkipReason,
};

const CPU_TITLE: &str = "Intel Core i5-14600K, 6C+8c/20T, 3.50-5.30GHz, boxed ohne Kühler";

fn cpu() -> Component {
    wmpcw_identify::manual_component(ComponentId::new("cpu-0"), ComponentKind::Cpu, "Intel Core i5-14600K", 1)
}

fn gpu() -> Component {
    let mut attrs = BTreeMap::new();
    attrs.insert(attr::CHIP.to_string(), "Radeon RX 9070 XT".to_string());
    Component {
        id: ComponentId::new("gpu-0"),
        kind: ComponentKind::Gpu,
        vendor: Some("ASUS".into()),
        name: "ASUS Prime Radeon RX 9070 XT OC".into(),
        part_number: None,
        quantity: 1,
        summary: String::new(),
        attrs,
        origin: Origin::Detected,
        identity: IdentityQuality::Model,
        skip: None,
        raw: Vec::new(),
    }
}

fn http() -> Http {
    Http::new(HttpConfig::default()).expect("http")
}

fn pricer_with(http: Http, providers: Vec<Arc<dyn PriceProvider>>, rates: FixedRates) -> Pricer {
    Pricer::with_rates(http, Registry::with_providers(providers), Arc::new(rates))
}

fn pricer(providers: Vec<Arc<dyn PriceProvider>>) -> Pricer {
    pricer_with(http(), providers, FixedRates::default())
}

fn request(country: Country) -> PriceRequest {
    PriceRequest { country, currency: country.currency(), date: None, pinned: None, refresh: false }
}

fn past(country: Country, day: wmpcw_model::Date) -> PriceRequest {
    PriceRequest { date: Some(day), ..request(country) }
}

/// Prices and returns the result plus every progress state.
async fn run(pricer: &Pricer, component: &Component, request: &PriceRequest) -> (ComponentPricing, Vec<PriceState>) {
    let seen = Mutex::new(Vec::new());
    let on_progress = |p: ComponentPricing| seen.lock().unwrap().push(p.state);
    let result = pricer.price(component, request, &on_progress).await;
    (result, seen.into_inner().unwrap())
}

fn status(p: &ComponentPricing) -> &PriceStatus {
    match &p.state {
        PriceState::Done(s) => s,
        other => panic!("not done: {other:?}"),
    }
}

fn priced(p: &ComponentPricing) -> &wmpcw_model::PriceQuote {
    match status(p) {
        PriceStatus::Priced(q) => q,
        other => panic!("not priced: {other:?}"),
    }
}

#[tokio::test]
async fn skipped_component_is_not_searched() {
    let (a, pa) = share(Mock::new("a", &[("DE", "EUR")], HistoryDepth::Full));
    let pricer = pricer(vec![pa]);
    let mut c = cpu();
    c.skip = Some(SkipReason::IntegratedGraphics);
    let (result, progress) = run(&pricer, &c, &request(Country::DE)).await;
    assert_eq!(status(&result), &PriceStatus::Skipped(SkipReason::IntegratedGraphics));
    assert!(progress.is_empty());
    assert!(a.calls().is_empty());
}

#[tokio::test]
async fn two_platforms_are_combined() {
    let eur = Currency::EUR;
    let (a, pa) = share(
        Mock::new("a", &[("DE", "EUR")], HistoryDepth::Full)
            .on_search("Intel Core i5-14600K", vec![hit("a", "1", CPU_TITLE)])
            .on_current(quote("a", "1", eur, 10_000, Some(11_000), &[("S1", 10_000), ("S2", 11_000), ("S3", 12_000)])),
    );
    let (b, pb) = share(
        Mock::new("b", &[("DE", "EUR")], HistoryDepth::None)
            .on_search("Intel Core i5-14600K", vec![hit("b", "7", CPU_TITLE)])
            .on_current(quote("b", "7", eur, 9_500, None, &[("S9", 9_500), ("S1", 10_000), ("S8", 13_000)])),
    );
    let (c, pc) = share(Mock::new("c", &[("DE", "EUR")], HistoryDepth::Full));
    let pricer = pricer(vec![pa, pb, pc]);
    let (result, progress) = run(&pricer, &cpu(), &request(Country::DE)).await;

    let q = priced(&result);
    assert_eq!(q.lowest, money(9_500, eur));
    // Mean of 110.00 and (no average ->) 95.00.
    assert_eq!(q.average, Some(money(10_250, eur)));
    assert_eq!(q.product.provider, "b");
    assert_eq!(q.title.as_deref(), Some("b title 7"));
    let prices: Vec<i64> = q.offers.iter().map(|o| o.price.cents).collect();
    // Merged cheapest first, the identical S1 offer once, at most five.
    assert_eq!(prices, vec![9_500, 10_000, 11_000, 12_000, 13_000]);
    assert_eq!(q.platforms.len(), 2);
    assert_eq!(q.platforms[0].product.provider, "b");
    assert_eq!(q.platforms[1].lowest, money(10_000, eur));
    assert_eq!(q.offer_count, Some(3));
    assert!(q.conversion.is_none());
    assert_eq!(result.matched.as_ref().map(|m| m.product.provider.as_str()), Some("b"));
    // Searching, then Fetching exactly once (with a product).
    assert_eq!(progress.first(), Some(&PriceState::Searching));
    assert_eq!(progress.iter().filter(|s| **s == PriceState::Fetching).count(), 1);
    assert_eq!(progress.len(), 2);
    // The third platform is not needed.
    assert!(c.calls().is_empty());
    assert_eq!(a.calls(), vec!["search:DE:Intel Core i5-14600K", "current:DE:1"]);
    assert_eq!(b.calls(), vec!["search:DE:Intel Core i5-14600K", "current:DE:7"]);
}

#[tokio::test]
async fn query_plan_is_tried_in_order_until_a_hit_is_acceptable() {
    let eur = Currency::EUR;
    let (a, pa) = share(
        Mock::new("a", &[("DE", "EUR")], HistoryDepth::Full)
            .on_search("ASUS Prime Radeon RX 9070 XT OC", vec![hit("a", "9", "Sapphire Pulse Radeon RX 9070 XT")])
            .on_search("ASUS Radeon RX 9070 XT", vec![hit("a", "5", "ASUS TUF Gaming Radeon RX 9070 XT OC")])
            .on_search("Radeon RX 9070 XT", vec![hit("a", "6", "ASUS Prime Radeon RX 9070 XT OC")])
            .on_current(quote("a", "5", eur, 70_000, Some(72_000), &[("S", 70_000)])),
    );
    let pricer = pricer(vec![pa]);
    let (result, _) = run(&pricer, &gpu(), &request(Country::DE)).await;
    assert_eq!(priced(&result).product.id, "5");
    assert_eq!(
        a.calls(),
        vec!["search:DE:ASUS Prime Radeon RX 9070 XT OC", "search:DE:ASUS Radeon RX 9070 XT", "current:DE:5"]
    );
}

#[tokio::test]
async fn saved_match_is_reused_and_refresh_searches_again() {
    let (a, pa) = share(
        Mock::new("a", &[("DE", "EUR")], HistoryDepth::Full)
            .on_search("Intel Core i5-14600K", vec![hit("a", "1", CPU_TITLE)])
            .on_current(quote("a", "1", Currency::EUR, 20_000, None, &[])),
    );
    let pricer = pricer(vec![pa]);
    let req = request(Country::DE);
    run(&pricer, &cpu(), &req).await;
    run(&pricer, &cpu(), &req).await;
    assert_eq!(a.calls().iter().filter(|c| c.starts_with("search")).count(), 1);
    assert_eq!(pricer.matches.snapshot().len(), 1);
    // A clone shares the matches.
    run(&pricer.clone(), &cpu(), &req).await;
    assert_eq!(a.calls().iter().filter(|c| c.starts_with("search")).count(), 1);
    // A part with another name under the same id is matched anew.
    let mut other = cpu();
    other.name = "Intel Core i5-14600KF".into();
    run(&pricer, &other, &req).await;
    assert_eq!(a.calls().iter().filter(|c| c.starts_with("search")).count(), 2);
    run(&pricer, &cpu(), &PriceRequest { refresh: true, ..req }).await;
    assert_eq!(a.calls().iter().filter(|c| c.starts_with("search")).count(), 3);
}

#[tokio::test]
async fn pinned_product_is_used_without_searching() {
    let eur = Currency::EUR;
    let (a, pa) = share(Mock::new("a", &[("DE", "EUR")], HistoryDepth::Full));
    let (b, pb) = share(Mock::new("b", &[("DE", "EUR")], HistoryDepth::None).on_current(quote(
        "b",
        "42",
        eur,
        31_000,
        None,
        &[],
    )));
    let pricer = pricer(vec![pa, pb]);
    let pin = MatchedProduct {
        product: super::mock::product("b", "42"),
        title: "https://b.example/42".into(),
        image_url: None,
        score: 100,
        pinned: true,
    };
    let req = PriceRequest { pinned: Some(pin), ..request(Country::DE) };
    let (result, _) = run(&pricer, &cpu(), &req).await;
    assert_eq!(priced(&result).lowest, money(31_000, eur));
    let matched = result.matched.unwrap();
    assert!(matched.pinned);
    assert_eq!(matched.title, "b title 42");
    assert!(a.calls().is_empty());
    assert_eq!(b.calls(), vec!["current:DE:42"]);
}

#[tokio::test]
async fn a_pin_without_history_gets_its_past_price_from_another_platform() {
    let eur = Currency::EUR;
    let day = date(2024, 6, 18);
    let pin = MatchedProduct {
        product: super::mock::product("shop", "42"),
        title: CPU_TITLE.into(),
        image_url: None,
        score: 100,
        pinned: true,
    };
    let (_, shop) = share(Mock::new("shop", &[("DE", "EUR")], HistoryDepth::None));
    let queries = wmpcw_identify::search_plan(&wmpcw_identify::manual_component(
        ComponentId::new("cpu-0"),
        ComponentKind::Cpu,
        CPU_TITLE,
        1,
    ));
    let mut mock = Mock::new("hist", &[("DE", "EUR")], HistoryDepth::Full);
    for q in &queries {
        mock = mock.on_search(&q.text, vec![hit("hist", "7", CPU_TITLE)]);
    }
    let (_, hist) = share(mock.on_date("7", DatedPrice::Price(dated_quote("hist", "7", eur, 29_024, day))));
    let req = PriceRequest { pinned: Some(pin), date: Some(day), ..request(Country::DE) };
    let (result, _) = run(&pricer(vec![shop, hist]), &cpu(), &req).await;
    assert_eq!(priced(&result).lowest, money(29_024, eur));
    assert!(result.matched.unwrap().pinned);
}

#[tokio::test]
async fn pinned_product_of_an_unknown_platform_fails() {
    let pricer = pricer(vec![]);
    let pin = MatchedProduct {
        product: super::mock::product("gone", "1"),
        title: "x".into(),
        image_url: None,
        score: 100,
        pinned: true,
    };
    let (result, _) = run(&pricer, &cpu(), &PriceRequest { pinned: Some(pin), ..request(Country::DE) }).await;
    assert!(matches!(status(&result), PriceStatus::Failed { message } if message.contains("gone")));
}

#[tokio::test]
async fn a_failing_platform_is_replaced_by_the_next() {
    let eur = Currency::EUR;
    let (_, pa) = share(
        Mock::new("a", &[("DE", "EUR")], HistoryDepth::Full)
            .on_search("Intel Core i5-14600K", vec![hit("a", "1", CPU_TITLE)])
            .current_fails("1", Fail::Parse),
    );
    let (_, pb) = share(
        Mock::new("b", &[("DE", "EUR")], HistoryDepth::Full)
            .on_search("Intel Core i5-14600K", vec![hit("b", "2", CPU_TITLE)])
            .on_current(quote("b", "2", eur, 30_000, Some(31_000), &[])),
    );
    let (c, pc) = share(
        Mock::new("c", &[("DE", "EUR")], HistoryDepth::Full)
            .on_search("Intel Core i5-14600K", vec![hit("c", "3", CPU_TITLE)])
            .on_current(quote("c", "3", eur, 29_000, Some(30_000), &[])),
    );
    let pricer = pricer(vec![pa, pb, pc]);
    let (result, _) = run(&pricer, &cpu(), &request(Country::DE)).await;
    let q = priced(&result);
    assert_eq!(q.lowest, money(29_000, eur));
    assert_eq!(q.average, Some(money(30_500, eur)));
    assert_eq!(q.platforms.len(), 2);
    assert_eq!(c.calls().len(), 2);
}

#[tokio::test]
async fn all_platforms_failing_is_failed_with_the_first_message() {
    let (_, pa) =
        share(Mock::new("a", &[("DE", "EUR")], HistoryDepth::Full).search_fails("Intel Core i5-14600K", Fail::Parse));
    let (_, pb) =
        share(Mock::new("b", &[("DE", "EUR")], HistoryDepth::Full).search_fails("Intel Core i5-14600K", Fail::Parse));
    let pricer = pricer(vec![pa, pb]);
    let (result, _) = run(&pricer, &cpu(), &request(Country::DE)).await;
    match status(&result) {
        PriceStatus::Failed { message } => {
            assert!(message.contains("Mock a") || message.contains("Mock b"), "{message}");
            assert!(message.contains("price table missing"), "{message}");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn nothing_found_is_no_match() {
    let (_, pa) = share(Mock::new("a", &[("DE", "EUR")], HistoryDepth::Full));
    let (_, pb) = share(Mock::new("b", &[("DE", "EUR")], HistoryDepth::Full).unsearchable());
    let pricer = pricer(vec![pa, pb]);
    let (result, _) = run(&pricer, &cpu(), &request(Country::DE)).await;
    assert_eq!(status(&result), &PriceStatus::NoMatch);
    assert!(result.matched.is_none());
}

/// An `Http` whose cool-down list (`blocked.json` in its cache folder) holds `hosts`.
fn http_with_blocked_hosts(dir: &std::path::Path, hosts: &[&str]) -> Http {
    let until =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64 + 600_000;
    let entries: Vec<String> =
        hosts.iter().map(|h| format!(r#""{h}":{{"until_unix_ms":{until},"status":429}}"#)).collect();
    std::fs::write(dir.join("blocked.json"), format!(r#"{{"hosts":{{{}}}}}"#, entries.join(","))).unwrap();
    let http = Http::new(HttpConfig { cache_dir: Some(dir.to_path_buf()), ..HttpConfig::default() }).unwrap();
    for h in hosts {
        // Guard: the requests below must be refused by the cool-down, never reach the network.
        assert!(http.blocked_until(h).is_some(), "{h} must be cooling down");
    }
    http
}

/// A platform that really sends its search through `Http` (to its own host), like the real ones.
struct ViaHttp {
    info: wmpcw_core::ProviderInfo,
    http: Http,
    calls: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl PriceProvider for ViaHttp {
    fn info(&self) -> &wmpcw_core::ProviderInfo {
        &self.info
    }

    async fn search(
        &self,
        _country: Country,
        _query: &wmpcw_model::SearchQuery,
        _kind: ComponentKind,
    ) -> Result<Vec<wmpcw_model::ProductCandidate>, wmpcw_core::ProviderError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let request =
            wmpcw_core::Request::get("https://a.example/search?q=x").cache_for(std::time::Duration::from_secs(86_400));
        self.http.send(request).await?;
        Ok(Vec::new())
    }

    async fn current(
        &self,
        _country: Country,
        _product: &wmpcw_model::ProductRef,
    ) -> Result<wmpcw_model::PriceQuote, wmpcw_core::ProviderError> {
        Err(wmpcw_core::ProviderError::NotFound)
    }
}

#[tokio::test]
async fn host_in_cool_down_is_refused_without_network_and_reported_once() {
    let eur = Currency::EUR;
    let dir = tempfile::tempdir().unwrap();
    let http = http_with_blocked_hosts(dir.path(), &["a.example"]);
    let a = Arc::new(ViaHttp {
        info: wmpcw_core::ProviderInfo {
            id: "a",
            name: "Platform A",
            homepage: "https://a.example/",
            markets: Box::leak(vec![wmpcw_core::Market::new(*b"DE", *b"EUR")].into_boxed_slice()),
            history: HistoryDepth::Full,
            searchable: true,
        },
        http: http.clone(),
        calls: Default::default(),
    });
    let (_, pb) = share(
        Mock::new("b", &[("DE", "EUR")], HistoryDepth::Full)
            .on_search("Intel Core i5-14600K", vec![hit("b", "2", CPU_TITLE)])
            .on_current(quote("b", "2", eur, 30_000, None, &[])),
    );
    let pa: Arc<dyn PriceProvider> = a.clone();
    let pricer = pricer_with(http.clone(), vec![pa, pb], FixedRates::default());
    let reports = Arc::new(Mutex::new(Vec::new()));
    let sink = reports.clone();
    let run_ctx = Run::new(move |info, host| sink.lock().unwrap().push(format!("{}@{host}", info.id)));
    let started = std::time::Instant::now();
    for _ in 0..2 {
        let result = pricer.price_in(&cpu(), &request(Country::DE), None, &run_ctx, &|_| {}).await;
        assert_eq!(priced(&result).lowest, money(30_000, eur));
    }
    // Refused at once (no host queue, no network), asked once per run, reported once.
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    assert_eq!(http.stats().network_requests, 0);
    assert_eq!(a.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(*reports.lock().unwrap(), vec!["a@a.example".to_string()]);
}

#[tokio::test]
async fn cool_down_of_the_homepage_host_keeps_markets_on_other_hosts() {
    // Like geizhals: homepage geizhals.de, but French prices come from geizhals.eu. A ban of the
    // homepage host must not drop the platform for a French user.
    let eur = Currency::EUR;
    let dir = tempfile::tempdir().unwrap();
    let http = http_with_blocked_hosts(dir.path(), &["g.example"]);
    let (g, pg) = share(
        Mock::new("g", &[("DE", "EUR"), ("FR", "EUR")], HistoryDepth::Full)
            .on_search("Intel Core i5-14600K", vec![hit("g", "1", CPU_TITLE)])
            .on_current(quote("g", "1", eur, 25_000, None, &[])),
    );
    let pricer = pricer_with(http, vec![pg], FixedRates::default());
    let (result, _) = run(&pricer, &cpu(), &request(Country::parse("FR").unwrap())).await;
    assert_eq!(priced(&result).lowest, money(25_000, eur));
    assert!(g.calls().iter().any(|c| c == "current:FR:1"), "{:?}", g.calls());
}

#[tokio::test]
async fn a_block_in_one_market_does_not_skip_the_platform_in_another() {
    // The local market of `g` refuses; its reference market (another host) still answers.
    let eur = Currency::EUR;
    let (g, pg) = share(
        Mock::new("geizhals", &[("DE", "EUR"), ("AT", "EUR")], HistoryDepth::Full)
            .search_fails("Intel Core i5-14600K", Fail::Blocked)
            .on_current(quote("geizhals", "9", eur, 27_000, None, &[])),
    );
    let pricer = pricer(vec![pg]);
    let run_ctx = Run::silent();
    let result = pricer.price_in(&cpu(), &request(Country::AT), None, &run_ctx, &|_| {}).await;
    // Search is scripted per text only, so the DE market is refused too; what matters is that it
    // was asked at all after the AT market refused.
    assert!(matches!(status(&result), PriceStatus::Failed { .. }), "{result:?}");
    let searched: Vec<String> = g.calls().into_iter().filter(|c| c.starts_with("search:")).collect();
    assert!(searched.iter().any(|c| c.starts_with("search:AT:")), "{searched:?}");
    assert!(searched.iter().any(|c| c.starts_with("search:DE:")), "{searched:?}");
}

#[tokio::test]
async fn pinned_product_is_priced_in_the_market_it_was_chosen_in() {
    // A product pinned from the Swedish page of a platform that does not serve the user's
    // country: priced in SE (converted), not in the platform's first market.
    let (p, pp) = share(Mock::new("pricespy", &[("GB", "GBP"), ("SE", "SEK")], HistoryDepth::Full).on_current(quote(
        "pricespy",
        "5",
        Currency::SEK,
        300_000,
        None,
        &[],
    )));
    let rates = FixedRates::with(&[(Currency::SEK, Currency::EUR, 0.09)]);
    let pricer = pricer_with(http(), vec![pp], rates);
    let pin = MatchedProduct {
        product: super::mock::product("pricespy", "5"),
        title: "x".into(),
        image_url: None,
        score: 100,
        pinned: true,
    };
    let req = PriceRequest { pinned: Some(pin), ..request(Country::DE) };
    let result = pricer.price_in(&cpu(), &req, Some(Country::parse("SE").unwrap()), &Run::silent(), &|_| {}).await;
    let q = priced(&result);
    assert_eq!(q.lowest, money(27_000, Currency::EUR));
    assert_eq!(q.conversion.as_ref().map(|c| c.source_country), Some(Country::parse("SE").unwrap()));
    assert_eq!(p.calls(), vec!["current:SE:5".to_string()]);
    // A saved market the platform does not serve is ignored (platform's market choice instead).
    let result = pricer.price_in(&cpu(), &req, Some(Country::JP), &Run::silent(), &|_| {}).await;
    assert!(matches!(status(&result), PriceStatus::Priced(_)), "{result:?}");
    assert_eq!(p.calls().last().map(String::as_str), Some("current:GB:5"));
}

#[tokio::test]
async fn platform_blocking_during_a_run_is_not_asked_again_in_that_run() {
    let eur = Currency::EUR;
    let (a, pa) =
        share(Mock::new("a", &[("DE", "EUR")], HistoryDepth::Full).search_fails("Intel Core i5-14600K", Fail::Blocked));
    let (_, pb) = share(
        Mock::new("b", &[("DE", "EUR")], HistoryDepth::Full)
            .on_search("Intel Core i5-14600K", vec![hit("b", "2", CPU_TITLE)])
            .on_current(quote("b", "2", eur, 30_000, None, &[])),
    );
    let pricer = pricer(vec![pa, pb]);
    let reports = Arc::new(Mutex::new(0));
    let sink = reports.clone();
    let run_ctx = Run::new(move |_, _| *sink.lock().unwrap() += 1);
    for _ in 0..3 {
        let result = pricer.price_in(&cpu(), &request(Country::DE), None, &run_ctx, &|_| {}).await;
        assert_eq!(priced(&result).lowest, money(30_000, eur));
    }
    assert_eq!(a.calls().len(), 1);
    assert_eq!(*reports.lock().unwrap(), 1);
    // Everything blocked: Failed, with the platform named.
    let only_a =
        pricer_with(http(), vec![share(Mock::new("a", &[("DE", "EUR")], HistoryDepth::Full)).1], FixedRates::default());
    let result = only_a.price_in(&cpu(), &request(Country::DE), None, &run_ctx, &|_| {}).await;
    assert!(matches!(status(&result), PriceStatus::Failed { message } if message.contains("not accepting")));
}

#[tokio::test]
async fn past_day_uses_history_and_tries_short_histories_last() {
    let eur = Currency::EUR;
    let day = date(2021, 6, 18);
    let (short, ps) = share(
        Mock::new("short", &[("DE", "EUR")], HistoryDepth::Days(30))
            .on_search("Intel Core i5-14600K", vec![hit("short", "1", CPU_TITLE)]),
    );
    let (none, pn) = share(
        Mock::new("none", &[("DE", "EUR")], HistoryDepth::None)
            .on_search("Intel Core i5-14600K", vec![hit("none", "1", CPU_TITLE)]),
    );
    let (full, pf) = share(
        Mock::new("full", &[("DE", "EUR")], HistoryDepth::Full)
            .on_search("Intel Core i5-14600K", vec![hit("full", "4", CPU_TITLE)])
            .on_date("4", DatedPrice::Price(dated_quote("full", "4", eur, 27_900, date(2021, 6, 17)))),
    );
    let pricer = pricer(vec![ps, pn, pf]);
    let (result, progress) = run(&pricer, &cpu(), &past(Country::DE, day)).await;
    let q = priced(&result);
    assert_eq!(q.lowest, money(27_900, eur));
    assert_eq!(q.basis, QuoteBasis::PriceHistory);
    assert_eq!(q.date, date(2021, 6, 17));
    assert_eq!(q.platforms.len(), 1);
    assert!(progress.contains(&PriceState::Fetching));
    assert_eq!(full.calls(), vec!["search:DE:Intel Core i5-14600K", "price_on:DE:4:2021-06-18"]);
    assert!(short.calls().is_empty(), "short history asked before the full one");
    assert!(none.calls().is_empty());
}

#[tokio::test]
async fn past_day_not_yet_listed_wins_over_no_data_and_skips_the_fallback() {
    let eur = Currency::EUR;
    let day = date(2021, 6, 18);
    let (_, pa) = share(
        Mock::new("a", &[("AT", "EUR")], HistoryDepth::Full)
            .on_search("Intel Core i5-14600K", vec![hit("a", "1", CPU_TITLE)])
            .on_date(
                "1",
                DatedPrice::NotYetListed { first_listed: date(2023, 10, 17), first_price: Some(money(41_900, eur)) },
            ),
    );
    let (_, pb) = share(
        Mock::new("b", &[("AT", "EUR")], HistoryDepth::Full)
            .on_search("Intel Core i5-14600K", vec![hit("b", "2", CPU_TITLE)])
            .on_date("2", DatedPrice::NotYetListed { first_listed: date(2023, 10, 16), first_price: None }),
    );
    let (fallback, pg) = share(Mock::new("geizhals", &[("DE", "EUR")], HistoryDepth::Full));
    let (short, ps) = share(
        Mock::new("short", &[("AT", "EUR")], HistoryDepth::Days(30))
            .on_search("Intel Core i5-14600K", vec![hit("short", "3", CPU_TITLE)]),
    );
    let pricer = pricer(vec![ps, pa, pb, pg]);
    let (result, _) = run(&pricer, &cpu(), &past(Country::AT, day)).await;
    assert_eq!(
        status(&result),
        &PriceStatus::NotYetAvailable { first_listed: Some(date(2023, 10, 16)), first_price: None }
    );
    assert_eq!(result.matched.unwrap().product.provider, "b");
    assert!(fallback.calls().is_empty());
    // After positive evidence, a platform whose history cannot reach the day is not asked.
    assert!(short.calls().is_empty());
}

#[tokio::test]
async fn past_day_without_any_price_is_no_data() {
    let day = date(2021, 6, 18);
    let (_, pa) = share(
        Mock::new("a", &[("DE", "EUR")], HistoryDepth::Full)
            .on_search("Intel Core i5-14600K", vec![hit("a", "1", CPU_TITLE)])
            .on_date("1", DatedPrice::NoData { reason: "no price recorded close to 2021-06-18".into() }),
    );
    let (_, pb) = share(
        Mock::new("b", &[("DE", "EUR")], HistoryDepth::None)
            .on_search("Intel Core i5-14600K", vec![hit("b", "1", CPU_TITLE)]),
    );
    let pricer = pricer(vec![pa, pb]);
    let (result, _) = run(&pricer, &cpu(), &past(Country::DE, day)).await;
    match status(&result) {
        PriceStatus::NoData { reason } => assert!(reason.contains("close to 2021-06-18"), "{reason}"),
        other => panic!("{other:?}"),
    }
    assert!(result.matched.is_some());
    // Only platforms without any history: nothing is asked, the reason says why.
    let (only_none, pn) = share(Mock::new("b", &[("DE", "EUR")], HistoryDepth::None));
    let (result, _) = run(&pricer_with(http(), vec![pn], FixedRates::default()), &cpu(), &past(Country::DE, day)).await;
    assert!(matches!(status(&result), PriceStatus::NoData { reason } if reason.contains("no price history")));
    assert!(only_none.calls().is_empty());
}

#[tokio::test]
async fn country_without_platforms_uses_the_reference_market_converted() {
    let (de, pg) = share(
        Mock::new("geizhals", &[("DE", "EUR"), ("AT", "EUR")], HistoryDepth::Full)
            .on_search("Intel Core i5-14600K", vec![hit("geizhals", "1", CPU_TITLE)])
            .on_current(quote("geizhals", "1", Currency::EUR, 20_000, Some(21_000), &[("S", 20_000)])),
    );
    let (us, pp) = share(Mock::new("pangoly", &[("US", "USD")], HistoryDepth::Days(730)));
    let rates = FixedRates::with(&[(Currency::EUR, Currency::CHF, 0.95)]);
    let pricer = pricer_with(http(), vec![pg, pp], rates);
    let ch = Country::parse("CH").unwrap();
    let (result, _) = run(&pricer, &cpu(), &request(ch)).await;
    let q = priced(&result);
    assert_eq!(q.lowest, money(19_000, Currency::CHF));
    assert_eq!(q.average, Some(money(19_950, Currency::CHF)));
    assert_eq!(q.offers[0].price, money(19_000, Currency::CHF));
    let conv = q.conversion.as_ref().unwrap();
    assert_eq!(conv.source_country, Country::DE);
    assert_eq!(conv.original_lowest, money(20_000, Currency::EUR));
    assert!((conv.rate - 0.95).abs() < 1e-12);
    assert_eq!(q.platforms[0].lowest, money(19_000, Currency::CHF));
    assert_eq!(de.calls(), vec!["search:DE:Intel Core i5-14600K", "current:DE:1"]);
    // The first reference market answered: the second is not asked.
    assert!(us.calls().is_empty());
}

#[tokio::test]
async fn reference_market_in_the_same_currency_is_still_marked() {
    let (_, pa) = share(Mock::new("alternate", &[("AT", "EUR")], HistoryDepth::None));
    let (_, pg) = share(
        Mock::new("geizhals", &[("DE", "EUR")], HistoryDepth::Full)
            .on_search("Intel Core i5-14600K", vec![hit("geizhals", "1", CPU_TITLE)])
            .on_current(quote("geizhals", "1", Currency::EUR, 20_000, None, &[])),
    );
    let pricer = pricer(vec![pa, pg]);
    let (result, _) = run(&pricer, &cpu(), &request(Country::AT)).await;
    let q = priced(&result);
    assert_eq!(q.lowest, money(20_000, Currency::EUR));
    let conv = q.conversion.as_ref().unwrap();
    assert_eq!((conv.source_country, conv.rate), (Country::DE, 1.0));
}

#[tokio::test]
async fn past_day_fallback_converts_with_the_rate_of_that_day() {
    let day = date(2021, 6, 18);
    let (_, pg) = share(
        Mock::new("geizhals", &[("DE", "EUR")], HistoryDepth::Full)
            .on_search("Intel Core i5-14600K", vec![hit("geizhals", "1", CPU_TITLE)])
            .on_date("1", DatedPrice::Price(dated_quote("geizhals", "1", Currency::EUR, 10_000, date(2021, 6, 17)))),
    );
    let rates = Arc::new(FixedRates::with(&[(Currency::EUR, Currency::GBP, 0.86)]));
    let pricer = Pricer::with_rates(http(), Registry::with_providers(vec![pg]), rates.clone());
    let (result, _) = run(&pricer, &cpu(), &past(Country::GB, day)).await;
    assert_eq!(priced(&result).lowest, money(8_600, Currency::GBP));
    assert_eq!(rates.calls(), vec![(Currency::EUR, Currency::GBP, Some(date(2021, 6, 17)))]);
}

#[tokio::test]
async fn foreign_currency_platform_is_converted() {
    let (_, pp) = share(
        Mock::new("pangoly", &[("DE", "USD")], HistoryDepth::Days(730))
            .on_search("Intel Core i5-14600K", vec![hit("pangoly", "p", CPU_TITLE)])
            .on_current(quote("pangoly", "p", Currency::USD, 30_000, Some(32_000), &[("Amazon", 30_000)])),
    );
    let rates = FixedRates::with(&[(Currency::EUR, Currency::USD, 1.25)]);
    let pricer = pricer_with(http(), vec![pp], rates);
    let (result, _) = run(&pricer, &cpu(), &request(Country::DE)).await;
    let q = priced(&result);
    // 300 USD at 0.8 EUR per USD.
    assert_eq!(q.lowest, money(24_000, Currency::EUR));
    assert_eq!(q.average, Some(money(25_600, Currency::EUR)));
    let conv = q.conversion.as_ref().unwrap();
    assert_eq!(conv.source_country, Country::DE);
    assert_eq!(conv.original_lowest, money(30_000, Currency::USD));
    // No rate available -> that platform fails (nothing is reported in the wrong currency).
    let (_, pp) = share(
        Mock::new("pangoly", &[("DE", "USD")], HistoryDepth::Days(730))
            .on_search("Intel Core i5-14600K", vec![hit("pangoly", "p", CPU_TITLE)])
            .on_current(quote("pangoly", "p", Currency::USD, 30_000, None, &[])),
    );
    let (result, _) = run(&pricer_with(http(), vec![pp], FixedRates::default()), &cpu(), &request(Country::DE)).await;
    assert!(matches!(status(&result), PriceStatus::Failed { message } if message.contains("exchange rate")));
}

#[tokio::test]
async fn vanished_product_forgets_the_saved_match() {
    let (a, pa) = share(
        Mock::new("a", &[("DE", "EUR")], HistoryDepth::Full)
            .on_search("Intel Core i5-14600K", vec![hit("a", "1", CPU_TITLE)])
            .current_fails("1", Fail::NotFound),
    );
    let pricer = pricer(vec![pa]);
    let (result, _) = run(&pricer, &cpu(), &request(Country::DE)).await;
    assert!(matches!(status(&result), PriceStatus::NoData { reason } if reason.contains("does not exist")));
    assert!(pricer.matches.snapshot().is_empty());
    run(&pricer, &cpu(), &request(Country::DE)).await;
    assert_eq!(a.calls().iter().filter(|c| c.starts_with("search")).count(), 2);
}

#[tokio::test]
async fn free_text_search_merges_and_scores() {
    let mut cheap = hit("b", "3", CPU_TITLE);
    cheap.price_hint = Some(money(25_000, Currency::EUR));
    let (_, pa) = share(
        Mock::new("a", &[("DE", "EUR")], HistoryDepth::Full)
            .on_search("14600K", vec![hit("a", "1", "Intel Core i7-14700K"), hit("a", "2", CPU_TITLE)]),
    );
    let (_, pb) = share(Mock::new("b", &[("DE", "EUR")], HistoryDepth::Full).on_search("14600K", vec![cheap]));
    let (_, pc) = share(Mock::new("c", &[("DE", "EUR")], HistoryDepth::Full).search_fails("14600K", Fail::Parse));
    let pricer = pricer(vec![pa, pb, pc]);
    let found = pricer.search(&cpu(), Country::DE, " 14600K ").await.unwrap();
    assert_eq!(found.len(), 3);
    assert_eq!(found[0].product.id, "3", "same score, cheaper first");
    assert_eq!(found[1].product.id, "2");
    assert_eq!(found[0].score, 100);
    assert_eq!(found[2].score, 0);
    assert!(pricer.search(&cpu(), Country::DE, "  ").await.is_err());
    let failing = pricer_with(
        http(),
        vec![share(Mock::new("c", &[("DE", "EUR")], HistoryDepth::Full).search_fails("x", Fail::Parse)).1],
        FixedRates::default(),
    );
    assert!(failing.search(&cpu(), Country::DE, "x").await.unwrap_err().contains("price table missing"));
    assert!(pricer.search(&cpu(), Country::JP, "x").await.unwrap_err().contains("Japan"));
}

#[tokio::test]
async fn history_is_converted_into_the_run_currency() {
    let product = super::mock::product("pangoly", "p");
    let history = PriceHistory {
        product: product.clone(),
        currency: Currency::USD,
        points: vec![HistoryPoint { date: date(2025, 1, 1), lowest: money(10_000, Currency::USD) }],
        first_listed: None,
    };
    let (_, pp) = share(Mock::new("pangoly", &[("US", "USD")], HistoryDepth::Days(730)).on_history(history));
    let rates = FixedRates::with(&[(Currency::USD, Currency::EUR, 0.9)]);
    let pricer = pricer_with(http(), vec![pp], rates);
    let h = pricer.history_in(&product, Country::DE, None, Currency::EUR, None).await.unwrap();
    assert_eq!(h.currency, Currency::EUR);
    assert_eq!(h.points[0].lowest, money(9_000, Currency::EUR));
    let missing = super::mock::product("pangoly", "nope");
    assert!(
        pricer
            .history_in(&missing, Country::US, None, Currency::USD, None)
            .await
            .unwrap_err()
            .contains("no price history")
    );
}

#[test]
fn context_lists_own_platforms_then_reference_markets() {
    let (_, pa) = share(Mock::new("alternate", &[("DE", "EUR"), ("AT", "EUR")], HistoryDepth::None));
    let (_, pg) = share(Mock::new("geizhals", &[("DE", "EUR"), ("AT", "EUR")], HistoryDepth::Full));
    let (_, pp) = share(Mock::new("pangoly", &[("US", "USD"), ("DE", "EUR")], HistoryDepth::Days(730)));
    let pricer = pricer(vec![pa, pg, pp]);
    let ctx = pricer.context(Country::AT, Some(date(2021, 6, 18)));
    let ids: Vec<(&str, bool)> = ctx.providers.iter().map(|p| (p.id.as_str(), p.fallback)).collect();
    assert_eq!(ids, vec![("geizhals", false), ("alternate", false), ("pangoly", true)]);
    assert_eq!(ctx.currency, Currency::EUR);
    assert_eq!(ctx.date, Some(date(2021, 6, 18)));
    let ctx = pricer.context(Country::DE, Some(date(2999, 1, 1)));
    assert_eq!(ctx.date, None, "a day that is not in the past means today");
    let ids: Vec<&str> = ctx.providers.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, vec!["geizhals", "alternate", "pangoly"]);
}

#[tokio::test]
async fn a_date_of_today_or_later_is_priced_as_today() {
    let eur = Currency::EUR;
    let (a, pa) = share(
        Mock::new("a", &[("DE", "EUR")], HistoryDepth::Full)
            .on_search("Intel Core i5-14600K", vec![hit("a", "1", CPU_TITLE)])
            .on_current(quote("a", "1", eur, 25_000, None, &[])),
    );
    let pricer = pricer(vec![pa]);
    let today = crate::util::today();
    for day in [today, today.tomorrow().unwrap()] {
        let (result, _) = run(&pricer, &cpu(), &past(Country::DE, day)).await;
        assert_eq!(priced(&result).lowest, money(25_000, eur));
    }
    assert!(a.calls().iter().all(|c| !c.starts_with("price_on")), "{:?}", a.calls());
    // Yesterday is a past day.
    let (_, _) = run(&pricer, &cpu(), &past(Country::DE, today.yesterday().unwrap())).await;
    assert!(a.calls().iter().any(|c| c.starts_with("price_on")), "{:?}", a.calls());
}
