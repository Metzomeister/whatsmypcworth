//! Provider tests against a local server that serves the saved fixtures. They never touch the internet.

use super::*;
use jiff::civil::date;
use std::sync::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use wmpcw_core::{HttpConfig, HttpError};
use wmpcw_model::{Money, QueryKind};

const SEARCH: &str = include_str!("../tests/fixtures/search_rm750x.html");
const PRODUCT: &str = include_str!("../tests/fixtures/product_5600x.json");
const LIGHT: &str = include_str!("../tests/fixtures/product_light.json");
const TREND: &str = include_str!("../tests/fixtures/pricetrend_72m.json");

const SLUG: &str = "amd-ryzen-5-5600x-100-100000065box";
const PRODUCT_PATH: &str =
    "/api/v3/product/amd-ryzen-5-5600x-100-100000065box/?filterFields=%24all%24&limitCheapOffers=-1&limitTopOffers=100";
const LIGHT_PATH: &str = "/api/v3/product/amd-ryzen-5-5600x-100-100000065box/";
const TREND_PATH: &str = "/api/v3/pricetrend/product-v3/6564785";

/// One request as the test server saw it.
#[derive(Clone, Debug)]
struct Hit {
    method: String,
    path: String,
    body: String,
}

/// A canned answer.
struct Reply {
    status: u16,
    body: String,
}

/// Minimal HTTP/1.1 server on 127.0.0.1 that answers from a routing function.
struct Server {
    base: String,
    hits: Arc<Mutex<Vec<Hit>>>,
}

impl Server {
    async fn start(route: impl Fn(&Hit) -> Reply + Send + Sync + 'static) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(Mutex::new(Vec::new()));
        let route = Arc::new(route);
        let seen = Arc::clone(&hits);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { return };
                let (route, seen) = (Arc::clone(&route), Arc::clone(&seen));
                tokio::spawn(async move {
                    let _ = answer(stream, route.as_ref(), &seen).await;
                });
            }
        });
        Server { base, hits }
    }

    fn hits(&self) -> Vec<Hit> {
        self.hits.lock().unwrap().clone()
    }
}

async fn answer(
    mut stream: TcpStream,
    route: &(dyn Fn(&Hit) -> Reply + Send + Sync),
    seen: &Mutex<Vec<Hit>>,
) -> std::io::Result<()> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut parts = head.lines().next().unwrap_or_default().split(' ');
    let (method, path) = (parts.next().unwrap_or_default().to_string(), parts.next().unwrap_or_default().to_string());
    let length: usize = head
        .lines()
        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0)))
        .unwrap_or(0);
    while buf.len() < head_end + length {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = String::from_utf8_lossy(&buf[head_end..]).to_string();
    let hit = Hit { method, path, body };
    seen.lock().unwrap().push(hit.clone());
    let reply = route(&hit);
    let text = if reply.status == 204 { "No Content" } else { "OK" };
    let response = format!(
        "HTTP/1.1 {} {text}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        reply.status,
        reply.body.len(),
        reply.body
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

fn ok(body: &str) -> Reply {
    Reply { status: 200, body: body.to_string() }
}

/// The normal site: search page, product, light product, price trend.
fn site(hit: &Hit) -> Reply {
    match (hit.method.as_str(), hit.path.as_str()) {
        ("GET", p) if p.starts_with("/hledej/") => ok(SEARCH),
        ("GET", PRODUCT_PATH) => ok(PRODUCT),
        ("GET", LIGHT_PATH) => ok(LIGHT),
        ("POST", TREND_PATH) => ok(TREND),
        _ => Reply { status: 404, body: String::new() },
    }
}

fn provider(server: &Server, cache: Option<&std::path::Path>) -> Zbozi {
    let config = HttpConfig {
        cache_dir: cache.map(|p| p.to_path_buf()),
        page_policy: HostPolicy { min_interval: Duration::ZERO, max_concurrent: 4 },
        ..HttpConfig::default()
    };
    Zbozi::new(Http::new(config).unwrap(), server.base.clone())
}

fn product() -> ProductRef {
    parse::product_ref(SLUG)
}

#[tokio::test]
async fn search_fetches_the_search_page_once_and_lists_products() {
    let server = Server::start(site).await;
    let zbozi = provider(&server, None);
    let query = SearchQuery::new("Corsair RM750x", QueryKind::Model);
    let found = zbozi.search(CZ, &query, ComponentKind::PowerSupply).await.unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].product.id, "corsair-rm750x-cp-9020285-eu");
    let hits = server.hits();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "/hledej/?q=Corsair%20RM750x");
}

#[tokio::test]
async fn blank_search_makes_no_request() {
    let server = Server::start(site).await;
    let zbozi = provider(&server, None);
    let query = SearchQuery::new("   ", QueryKind::Model);
    assert!(zbozi.search(CZ, &query, ComponentKind::Cpu).await.unwrap().is_empty());
    assert!(server.hits().is_empty());
}

#[tokio::test]
async fn current_summarises_the_offers() {
    let server = Server::start(site).await;
    let zbozi = provider(&server, None);
    let quote = zbozi.current(CZ, &product()).await.unwrap();
    assert_eq!(quote.lowest, Money::new(345_900, Currency::CZK));
    // mean of the five cheapest: 345900, 358500, 377900, 387800, 393200
    assert_eq!(quote.average, Some(Money::new(372_660, Currency::CZK)));
    assert_eq!(quote.offer_count, Some(10));
    assert_eq!(quote.offers.len(), 5);
    assert_eq!(quote.offers[0].merchant, "shop.ekok.cz");
    assert_eq!(quote.basis, QuoteBasis::LiveOffers);
    assert_eq!(quote.title.as_deref(), Some("AMD Ryzen 5 5600X (100-100000065BOX)"));
    assert_eq!(quote.image_url.as_deref(), Some("https://d25-a.sdn.cz/d_25/c_img_gW_c/qUysv5.jpeg"));
    assert_eq!(quote.product.url, "https://www.zbozi.cz/vyrobek/amd-ryzen-5-5600x-100-100000065box/");
    assert_eq!(quote.date, parse::today());
    assert_eq!(server.hits().len(), 1);
}

#[tokio::test]
async fn current_of_unknown_or_empty_product_is_not_found() {
    let server = Server::start(|hit| match hit.path.as_str() {
        p if p.contains("empty-answer") => Reply { status: 204, body: String::new() },
        p if p.contains("no-offers") => ok(r#"{"product":{"id":5,"cheapestOffers":{"count":0,"offers":[]}}}"#),
        _ => Reply { status: 404, body: String::new() },
    })
    .await;
    let zbozi = provider(&server, None);
    for slug in ["no-such-product", "empty-answer"] {
        let result = zbozi.current(CZ, &parse::product_ref(slug)).await;
        assert!(matches!(result, Err(ProviderError::NotFound)), "{slug}: {result:?}");
    }
    // The product exists but no shop offers it: the match must stay.
    let result = zbozi.current(CZ, &parse::product_ref("no-offers")).await;
    assert!(matches!(result, Err(ProviderError::NoOffers)), "no-offers: {result:?}");
}

#[tokio::test]
async fn bad_input_is_refused_without_a_request() {
    let server = Server::start(site).await;
    let zbozi = provider(&server, None);
    let foreign = Country::DE;
    assert!(matches!(zbozi.current(foreign, &product()).await, Err(ProviderError::Unsupported(_))));
    let query = SearchQuery::new("x", QueryKind::Model);
    assert!(matches!(zbozi.search(foreign, &query, ComponentKind::Cpu).await, Err(ProviderError::Unsupported(_))));
    let evil = ProductRef { provider: "zbozi".into(), id: "../../etc/passwd".into(), url: String::new() };
    assert!(matches!(zbozi.current(CZ, &evil).await, Err(ProviderError::NotFound)));
    let other = ProductRef { provider: "geizhals".into(), id: "12345".into(), url: String::new() };
    assert!(matches!(zbozi.history(CZ, &other).await, Err(ProviderError::NotFound)));
    assert!(server.hits().is_empty());
}

#[tokio::test]
async fn history_posts_months_back_and_reads_the_release_day() {
    let server = Server::start(site).await;
    let zbozi = provider(&server, None);
    let history = zbozi.history(CZ, &product()).await.unwrap();
    assert_eq!(history.currency, Currency::CZK);
    assert_eq!(history.points.len(), 120);
    assert_eq!(history.first_listed, Some(date(2020, 11, 6)));
    assert_eq!(history.points[0].date, date(2024, 3, 1));
    let hits = server.hits();
    assert_eq!(hits.len(), 2, "identity + price trend");
    assert_eq!((hits[1].method.as_str(), hits[1].path.as_str()), ("POST", TREND_PATH));
    assert_eq!(hits[1].body, r#"{"monthsBack":72}"#);
}

#[tokio::test]
async fn history_of_unknown_product_is_not_found() {
    let server =
        Server::start(|hit| if hit.method == "POST" { Reply { status: 204, body: String::new() } } else { ok(LIGHT) })
            .await;
    let zbozi = provider(&server, None);
    assert!(matches!(zbozi.history(CZ, &product()).await, Err(ProviderError::NotFound)));
}

#[tokio::test]
async fn price_on_answers_from_the_history() {
    let server = Server::start(site).await;
    let zbozi = provider(&server, None);
    let on = |d: Date| {
        let zbozi = &zbozi;
        async move { zbozi.price_on(CZ, &product(), d).await.unwrap() }
    };
    // Inside an old month: that month's single point.
    let DatedPrice::Price(march) = on(date(2024, 3, 17)).await else { panic!("expected a price") };
    assert_eq!(march.lowest, Money::new(329_000, Currency::CZK));
    assert_eq!(march.date, date(2024, 3, 1));
    assert_eq!(march.basis, QuoteBasis::PriceHistory);
    assert_eq!(march.average, None);
    // The last day of the month still belongs to it.
    let DatedPrice::Price(end) = on(date(2024, 3, 31)).await else { panic!("expected a price") };
    assert_eq!(end.lowest.cents, 329_000);
    // A daily point.
    let DatedPrice::Price(recent) = on(date(2026, 12, 18)).await else { panic!("expected a price") };
    assert_eq!(recent.lowest, Money::new(345_900, Currency::CZK));
    // Before the platform's history but after the product's release: no data, not "not listed".
    assert!(matches!(on(date(2024, 2, 10)).await, DatedPrice::NoData { reason } if reason.contains("2024-03-01")));
    // Before the product's release: positive evidence.
    assert_eq!(
        on(date(2020, 1, 1)).await,
        DatedPrice::NotYetListed { first_listed: date(2020, 11, 6), first_price: None }
    );
}

#[tokio::test]
async fn blocked_site_is_reported_as_blocked() {
    let server = Server::start(|_| Reply { status: 429, body: "slow down".into() }).await;
    let zbozi = provider(&server, None);
    let result = zbozi.current(CZ, &product()).await;
    assert!(matches!(result, Err(ProviderError::Blocked { .. })), "{result:?}");
    // The cool-down is remembered: the second call does not reach the server.
    let before = server.hits().len();
    assert!(matches!(zbozi.current(CZ, &product()).await, Err(ProviderError::Blocked { .. })));
    assert_eq!(server.hits().len(), before);
}

#[tokio::test]
async fn garbage_instead_of_json_is_a_parse_error() {
    let server = Server::start(|_| ok("<html><body>maintenance</body></html>")).await;
    let zbozi = provider(&server, None);
    assert!(matches!(zbozi.current(CZ, &product()).await, Err(ProviderError::Parse(_))));
    let query = SearchQuery::new("x", QueryKind::Model);
    assert!(matches!(zbozi.search(CZ, &query, ComponentKind::Cpu).await, Err(ProviderError::Parse(_))));
}

#[tokio::test]
async fn answers_are_cached_on_disk() {
    let server = Server::start(site).await;
    let cache = tempfile::tempdir().unwrap();
    let zbozi = provider(&server, Some(cache.path()));
    zbozi.current(CZ, &product()).await.unwrap();
    zbozi.current(CZ, &product()).await.unwrap();
    zbozi.history(CZ, &product()).await.unwrap();
    zbozi.price_on(CZ, &product(), date(2025, 1, 15)).await.unwrap();
    // product + identity + trend, each only once
    assert_eq!(server.hits().len(), 3);
}

#[test]
fn http_error_type_is_reachable() {
    // `HttpError::Blocked` is what the provider maps to `ProviderError::Blocked`.
    let blocked = HttpError::Blocked { host: HOST.into(), status: Some(429), until: std::time::SystemTime::now() };
    assert!(matches!(ProviderError::from(blocked), ProviderError::Blocked { .. }));
}

#[test]
fn info_describes_the_platform() {
    let http = Http::new(HttpConfig::default()).unwrap();
    let all = providers(&http);
    assert_eq!(all.len(), 1);
    let info = all[0].info();
    assert_eq!((info.id, info.name, info.searchable), ("zbozi", "Zboží.cz", true));
    assert_eq!(info.markets.len(), 1);
    assert_eq!(info.markets[0], Market::new(*b"CZ", *b"CZK"));
    assert_eq!(all[0].currency(CZ), Some(Currency::CZK));
    assert_eq!(all[0].currency(Country::DE), None);
    assert!(matches!(info.history, HistoryDepth::Days(d) if d >= 1000));
    // Registered with the polite policy: nothing to assert on `Http` itself, but the call must not panic twice.
    let _ = providers(&http);
}

#[test]
fn history_days_counts_from_the_floor() {
    assert_eq!(history_days(date(2026, 12, 19)), 1023);
    assert_eq!(history_days(date(2024, 3, 2)), 1);
    assert_eq!(history_days(date(2020, 1, 1)), 1, "never zero");
}

#[test]
fn parse_url_accepts_product_pages() {
    let http = Http::new(HttpConfig::default()).unwrap();
    let zbozi = Zbozi::new(http, SITE.to_string());
    let expect = Some((CZ, product()));
    for url in [
        "https://www.zbozi.cz/vyrobek/amd-ryzen-5-5600x-100-100000065box/",
        "https://www.zbozi.cz/vyrobek/amd-ryzen-5-5600x-100-100000065box",
        "http://zbozi.cz/vyrobek/AMD-Ryzen-5-5600X-100-100000065BOX/?utm_source=x#y",
        "  HTTPS://WWW.ZBOZI.CZ/vyrobek/amd-ryzen-5-5600x-100-100000065box/?q=1  ",
    ] {
        assert_eq!(zbozi.parse_url(url), expect, "{url}");
    }
    for url in [
        "https://www.zbozi.cz/",
        "https://www.zbozi.cz/hledej/?q=ryzen",
        "https://www.zbozi.cz/vyrobek/",
        "https://www.zbozi.cz/vyrobek//",
        "https://www.zbozi.cz/nabidka/95610200884d79963bd8bc0ae9b13a1aa71add73/",
        "https://www.heureka.cz/vyrobek/amd-ryzen/",
        "https://evil.example/www.zbozi.cz/vyrobek/amd/",
        "https://www.zbozi.cz.evil.example/vyrobek/amd/",
        "ftp://www.zbozi.cz/vyrobek/amd/",
        "amd-ryzen-5-5600x",
        "",
    ] {
        assert_eq!(zbozi.parse_url(url), None, "{url}");
    }
}

fn history_of(points: &[(Date, i64)], first_listed: Option<Date>) -> PriceHistory {
    PriceHistory {
        product: product(),
        currency: Currency::CZK,
        points: points
            .iter()
            .map(|&(date, cents)| HistoryPoint { date, lowest: Money::new(cents, Currency::CZK) })
            .collect(),
        first_listed,
    }
}

#[test]
fn monthly_points_cover_their_month_only() {
    let history = history_of(&[(date(2025, 1, 1), 1000), (date(2025, 2, 1), 2000), (date(2025, 6, 1), 3000)], None);
    let price = |d: Date| match dated_price(&history, d) {
        DatedPrice::Price(q) => Some(q.lowest.cents),
        _ => None,
    };
    assert_eq!(price(date(2025, 1, 31)), Some(1000));
    assert_eq!(price(date(2025, 2, 1)), Some(2000));
    // March has no point; February's is 28+ days old, but the 21-day tolerance and the month rule both fail.
    assert_eq!(price(date(2025, 3, 31)), None);
    assert_eq!(price(date(2025, 6, 30)), Some(3000));
    // The ordinary tolerance still applies across a month border (daily section).
    assert_eq!(price(date(2025, 2, 20)), Some(2000));
}

#[test]
fn empty_history_says_so() {
    let history = history_of(&[], None);
    assert!(matches!(dated_price(&history, date(2025, 1, 1)), DatedPrice::NoData { .. }));
    let history = history_of(&[], Some(date(2025, 6, 1)));
    assert!(matches!(dated_price(&history, date(2025, 1, 1)), DatedPrice::NotYetListed { first_price: None, .. }));
}

#[test]
fn a_daily_point_on_the_first_does_not_cover_its_month() {
    // Daily section that ends on the 1st (the product stopped being offered): the last point is
    // one day's price, so four weeks later there is no price, not a stale one.
    let mut days: Vec<(Date, i64)> = vec![(date(2026, 9, 1), 900)];
    let mut day = date(2026, 9, 21);
    while day <= date(2026, 10, 1) {
        days.push((day, 1000));
        day = day.tomorrow().unwrap();
    }
    let history = history_of(&days, None);
    assert!(matches!(dated_price(&history, date(2026, 10, 30)), DatedPrice::NoData { .. }));
    // Within the ordinary tolerance it is still answered.
    assert!(matches!(dated_price(&history, date(2026, 10, 15)), DatedPrice::Price(q) if q.lowest.cents == 1000));
    // The monthly point at the start of the series still covers September up to the daily part.
    assert!(matches!(dated_price(&history, date(2026, 9, 20)), DatedPrice::Price(q) if q.lowest.cents == 900));
}

#[test]
fn a_monthly_point_followed_late_by_the_daily_part_covers_the_gap() {
    // Daily data starting on the 26th: the 23rd is 22 days after the monthly point.
    let history = history_of(&[(date(2026, 8, 1), 800), (date(2026, 9, 1), 900), (date(2026, 9, 26), 1000)], None);
    assert!(matches!(dated_price(&history, date(2026, 9, 23)), DatedPrice::Price(q) if q.lowest.cents == 900));
    // The very first point of a series is judged by its next neighbour.
    let history = history_of(&[(date(2026, 9, 1), 900), (date(2026, 9, 26), 1000)], None);
    assert!(matches!(dated_price(&history, date(2026, 9, 23)), DatedPrice::Price(q) if q.lowest.cents == 900));
}

#[tokio::test]
async fn a_release_day_contradicted_by_the_history_is_not_evidence() {
    // The platform states a release day after its first recorded price.
    let light = r#"{"product":{"id":6564785,"releaseDateUTC":1735686000,"releaseDateSource":"product"}}"#; // 2025-01-01
    let server = Server::start(move |hit| if hit.method == "POST" { ok(TREND) } else { ok(light) }).await;
    let zbozi = provider(&server, None);
    let history = zbozi.history(CZ, &product()).await.unwrap();
    assert_eq!(history.first_listed, None, "a contradicted release day is no evidence");
    // A day the platform has a price for is priced; a day before its retention floor is unknown.
    assert!(matches!(zbozi.price_on(CZ, &product(), date(2024, 6, 10)).await.unwrap(), DatedPrice::Price(_)));
    assert!(matches!(zbozi.price_on(CZ, &product(), date(2024, 2, 1)).await.unwrap(), DatedPrice::NoData { .. }));
}

#[test]
fn parse_url_refuses_dot_segments() {
    let http = Http::new(HttpConfig::default()).unwrap();
    let zbozi = Zbozi::new(http, SITE.to_string());
    for url in
        ["https://www.zbozi.cz/vyrobek/../", "https://www.zbozi.cz/vyrobek/./", "https://www.zbozi.cz/vyrobek/.."]
    {
        assert_eq!(zbozi.parse_url(url), None, "{url}");
    }
}

#[tokio::test]
async fn a_release_in_the_month_of_the_first_point_stays_evidence() {
    // Released 2024-03-15 (Prague); the first, monthly point is 2024-03-01.
    let light = r#"{"product":{"id":6564785,"releaseDateUTC":1710457200,"releaseDateSource":"product"}}"#;
    let server = Server::start(move |hit| if hit.method == "POST" { ok(TREND) } else { ok(light) }).await;
    let zbozi = provider(&server, None);
    assert_eq!(zbozi.history(CZ, &product()).await.unwrap().first_listed, Some(date(2024, 3, 15)));
    assert_eq!(
        zbozi.price_on(CZ, &product(), date(2024, 2, 20)).await.unwrap(),
        DatedPrice::NotYetListed {
            first_listed: date(2024, 3, 15),
            first_price: Some(Money::new(329_000, Currency::CZK))
        }
    );
}

#[test]
fn search_block_attributes_may_come_in_any_order() {
    let page = r#"<script type="application/json" id="__NEXT_DATA__" nonce="x">{"props":{"pageProps":{"data":{"productsResults":{"products":[{"type":"product","name":"A (ABC-123)","normalizedName":"a-abc-123","url":"/vyrobek/a-abc-123/","minPrice":100}]}}}}}</script>"#;
    let found = parse::parse_search(page).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].mpn.as_deref(), Some("ABC-123"));
}

#[tokio::test]
async fn the_real_not_found_answer_is_not_found() {
    // What the product API answered live (2026-12-19) for a slug that does not exist.
    const NOT_FOUND: &str = r#"{"status":404,"statusMessage":"Product Not Found","version":3,"trackerId":"6b95f812-fdca-4cd7-a90f-f1728df19e7b"}"#;
    let server = Server::start(|_| Reply { status: 404, body: NOT_FOUND.into() }).await;
    let zbozi = provider(&server, None);
    let gone = parse::product_ref("amd-ryzen-5-5600x-no-such-variant-xyz");
    assert!(matches!(zbozi.current(CZ, &gone).await, Err(ProviderError::NotFound)));
    assert!(matches!(zbozi.history(CZ, &gone).await, Err(ProviderError::NotFound)));
    assert!(matches!(zbozi.price_on(CZ, &gone, date(2025, 1, 1)).await, Err(ProviderError::NotFound)));
}
