//! The provider end to end against a local HTTP server that serves the fixtures
//! (no network: everything stays on 127.0.0.1).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wmpcw_core::{HostPolicy, Http, HttpConfig, PriceProvider, ProviderError};
use wmpcw_model::{ComponentKind, Country, Currency, DatedPrice, Money, QueryKind, QuoteBasis, SearchQuery};
use wmpcw_provider_pangoly::Pangoly;

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// One request as the server saw it: request target and whether the XHR header was sent.
#[derive(Clone, Debug)]
struct Seen {
    target: String,
    xhr: bool,
}

/// Starts a server on a free port; returns its base address and the log of requests.
fn serve() -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let log2 = Arc::clone(&log);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let log = Arc::clone(&log2);
            std::thread::spawn(move || handle(stream, &log));
        }
    });
    (base, log)
}

fn handle(mut stream: TcpStream, log: &Mutex<Vec<Seen>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let target = line.split_whitespace().nth(1).unwrap_or("").to_string();
    let mut xhr = false;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
            break;
        }
        let lower = header.to_ascii_lowercase();
        if lower.starts_with("x-requested-with:") && lower.contains("xmlhttprequest") {
            xhr = true;
        }
    }
    log.lock().unwrap().push(Seen { target: target.clone(), xhr });

    let (status, content_type, body) = route(&target, xhr);
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
    let _ = stream.flush();
    let _ = reader.read(&mut [0u8; 1]);
}

fn route(target: &str, xhr: bool) -> (&'static str, &'static str, Vec<u8>) {
    const HTML: &str = "text/html; charset=utf-8";
    const JSON: &str = "application/json; charset=utf-8";
    let ok = "200 OK";
    if target.starts_with("/en/browse?q=mismatch") {
        // Pangoly ignoring the region: euro prices for a US request.
        return (ok, HTML, fixture("browse_5600x_de.html"));
    }
    if target.starts_with("/en/browse?q=nothing") {
        return (ok, HTML, b"<html><body><strong>0 Products</strong></body></html>".to_vec());
    }
    if target.starts_with("/en/browse?") && target.ends_with("&r=US") {
        return (ok, HTML, fixture("browse_mz-v7s1t0bw_us.html"));
    }
    if target.starts_with("/en/browse?") && target.ends_with("&r=UK") {
        return (ok, HTML, fixture("browse_5600x_gb.html"));
    }
    if target == "/en/product/amd-ryzen-5-5600x?r=US" {
        return (ok, HTML, fixture("product_5600x_us_head.html"));
    }
    if target == "/en/product/amd-ryzen-5-5600x?r=CA" {
        return (ok, HTML, fixture("product_5600x_ca_head.html"));
    }
    if target.starts_with("/en/price-chart/1263985b-811f-eb11-828f-12c3a5b6f281?range=730&r=") {
        if !xhr {
            return (ok, HTML, fixture("chart_noxhr_home_head.html"));
        }
        let name = if target.ends_with("r=CA") { "chart_5600x_ca_730.json" } else { "chart_5600x_us_730.json" };
        return (ok, JSON, fixture(name));
    }
    ("404 Not Found", HTML, b"<html><body>not found</body></html>".to_vec())
}

fn provider(base: &str) -> Pangoly {
    let config = HttpConfig {
        page_policy: HostPolicy { min_interval: Duration::ZERO, max_concurrent: 4 },
        ..HttpConfig::default()
    };
    // The fixtures were saved on 2026-12-19: pin "today" so that the 730-day window stays put.
    Pangoly::with_base_url(Http::new(config).unwrap(), base).with_today(jiff::civil::date(2026, 12, 19))
}

#[tokio::test]
async fn search_current_and_price_on() {
    let (base, log) = serve();
    let p = provider(&base);
    let query = SearchQuery::new("ryzen 5 5600x", QueryKind::Model);
    let hits = p.search(Country::US, &query, ComponentKind::Cpu).await.unwrap();
    // The US browse fixture of the SSD search holds one SSD tile; a CPU search filters it out.
    assert!(hits.is_empty(), "{hits:?}");
    let hits = p.search(Country::US, &query, ComponentKind::Storage).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].product.id, "samsung-970-evo-plus-1tb");
    assert_eq!(hits[0].product.url, "https://pangoly.com/en/product/samsung-970-evo-plus-1tb?r=US");
    assert_eq!(hits[0].price_hint, Some(Money::new(13_999, Currency::USD)));

    let (_, ryzen) = p.parse_url("https://pangoly.com/en/product/amd-ryzen-5-5600x?r=US").unwrap();
    let quote = p.current(Country::US, &ryzen).await.unwrap();
    assert_eq!(quote.lowest, Money::new(13_400, Currency::USD));
    assert_eq!(quote.offer_count, Some(5));
    assert_eq!(quote.basis, QuoteBasis::LiveOffers);

    let dated = p.price_on(Country::US, &ryzen, jiff::civil::date(2025, 12, 19)).await.unwrap();
    let DatedPrice::Price(q) = dated else { panic!("{dated:?}") };
    assert_eq!(q.basis, QuoteBasis::PriceHistory);
    assert_eq!(q.lowest.currency, Currency::USD);

    let history = p.history(Country::US, &ryzen).await.unwrap();
    assert!(history.points.len() > 300);
    assert!(history.points.windows(2).all(|w| w[0].date < w[1].date));

    let seen = log.lock().unwrap().clone();
    let targets: Vec<&str> = seen.iter().map(|s| s.target.as_str()).collect();
    assert_eq!(targets[0], "/en/browse?q=ryzen+5+5600x&r=US");
    let chart: Vec<&Seen> = seen.iter().filter(|s| s.target.starts_with("/en/price-chart/")).collect();
    assert!(!chart.is_empty() && chart.iter().all(|s| s.xhr), "{seen:?}");
    assert!(chart.iter().all(|s| s.target.contains("range=730&r=US")), "{seen:?}");
}

#[tokio::test]
async fn price_on_learns_the_guid_from_the_product_page() {
    let (base, log) = serve();
    let p = provider(&base);
    let (_, ryzen) = p.parse_url("https://pangoly.com/en/product/amd-ryzen-5-5600x?r=CA").unwrap();
    let ca = Country::parse("CA").unwrap();
    let dated = p.price_on(ca, &ryzen, jiff::civil::date(2025, 12, 19)).await.unwrap();
    let DatedPrice::Price(q) = dated else { panic!("{dated:?}") };
    assert_eq!(q.lowest.currency, Currency::CAD);
    assert!(q.average.is_some() && q.offer_count.unwrap_or(0) >= 2, "{q:?}");
    let targets: Vec<String> = log.lock().unwrap().iter().map(|s| s.target.clone()).collect();
    assert_eq!(targets.len(), 2, "{targets:?}");
    assert_eq!(targets[0], "/en/product/amd-ryzen-5-5600x?r=CA");
    assert!(targets[1].starts_with("/en/price-chart/1263985b-811f-eb11-828f-12c3a5b6f281?range=730&r=CA"));

    // A day older than the 730-day window is answered without asking the server.
    let old = p.price_on(ca, &ryzen, jiff::civil::date(2021, 6, 18)).await.unwrap();
    assert!(matches!(old, DatedPrice::NoData { .. }), "{old:?}");
    // The window ends on the provider's "today" (2026-12-19) and starts 729 days earlier.
    let edge = p.price_on(ca, &ryzen, jiff::civil::date(2024, 12, 19)).await.unwrap();
    assert!(matches!(&edge, DatedPrice::NoData { reason } if reason.contains("since 2024-12-20")), "{edge:?}");
    assert_eq!(log.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn errors_are_reported_honestly() {
    let (base, _log) = serve();
    let p = provider(&base);
    let model = |t: &str| SearchQuery::new(t, QueryKind::Model);

    // Prices in the wrong currency are refused.
    let err = p.search(Country::US, &model("mismatch"), ComponentKind::Cpu).await.unwrap_err();
    assert!(matches!(&err, ProviderError::Parse(m) if m.contains("instead of")), "{err}");
    // An empty result list is not an error.
    assert!(p.search(Country::US, &model("nothing"), ComponentKind::Cpu).await.unwrap().is_empty());
    // A blank query costs nothing.
    assert!(p.search(Country::US, &model("  "), ComponentKind::Cpu).await.unwrap().is_empty());
    // Unknown products are NotFound.
    let (_, missing) = p.parse_url("https://pangoly.com/en/product/no-such-thing?r=US").unwrap();
    assert!(matches!(p.current(Country::US, &missing).await, Err(ProviderError::NotFound)));
    // Countries Pangoly does not serve here.
    let err = p.search(Country::JP, &model("x"), ComponentKind::Cpu).await.unwrap_err();
    assert!(matches!(err, ProviderError::Unsupported(_)));
    // GB is served as Pangoly's region "UK".
    let hits = p.search(Country::GB, &model("ryzen 5 5600x"), ComponentKind::Other).await.unwrap();
    assert!(
        hits.first().is_some_and(
            |h| h.product.url.ends_with("?r=UK") && h.price_hint.is_some_and(|m| m.currency == Currency::GBP)
        )
    );
}
