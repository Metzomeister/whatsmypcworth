//! Provider behaviour against a tiny local HTTP server that replays the saved fixtures.
//! Nothing here leaves the machine (rule R8).

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wmpcw_core::{HostPolicy, Http, HttpConfig, PriceProvider, ProviderError};
use wmpcw_model::{
    ComponentKind, Country, Currency, DatedPrice, HistoryDepth, Money, ProductRef, QueryKind, QuoteBasis, SearchQuery,
};
use wmpcw_provider_canadacomputers::CanadaComputers;

const FIVE: &str = include_str!("fixtures/search_5600x.json");
const MZ: &str = include_str!("fixtures/search_mz_v7s1t0bw.json");
const EMPTY: &str = include_str!("fixtures/search_empty.json");
const BY_ID: &str = include_str!("fixtures/search_by_id_183432.json");

/// Starts a server; `routes` maps the decoded `s=` value to (status, content type, body).
/// Returns the base address and the list of raw request heads it received.
fn serve(routes: Vec<(&'static str, u16, &'static str, &'static str)>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut head = Vec::new();
            let mut buf = [0u8; 1024];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => head.extend_from_slice(&buf[..n]),
                }
            }
            let head = String::from_utf8_lossy(&head).to_string();
            let target = head.lines().next().unwrap_or("").to_string();
            let value = target.split("s=").nth(1).and_then(|r| r.split('&').next()).unwrap_or("").to_string();
            log.lock().unwrap().push(head);
            let (status, ctype, body) = routes
                .iter()
                .find(|(s, ..)| *s == value)
                .map(|(_, st, ct, b)| (*st, *ct, *b))
                .unwrap_or((404, "text/plain", "no route"));
            let response = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    (base, seen)
}

fn provider(base: &str) -> CanadaComputers {
    let config = HttpConfig {
        page_policy: HostPolicy { min_interval: Duration::ZERO, max_concurrent: 1 },
        ..HttpConfig::default()
    };
    CanadaComputers::with_base_url(Http::new(config).unwrap(), base)
}

fn ca() -> Country {
    Country::parse("CA").unwrap()
}

fn ryzen_ref() -> ProductRef {
    ProductRef { provider: "canadacomputers".into(), id: "183432".into(), url: String::new() }
}

#[tokio::test]
async fn search_drops_open_box_and_sends_json_accept() {
    let (base, seen) = serve(vec![("ryzen+5+5600X", 200, "application/json", FIVE)]);
    let p = provider(&base);
    let query = SearchQuery::new("ryzen 5 5600X", QueryKind::Model);
    let hits = p.search(ca(), &query, ComponentKind::Cpu).await.unwrap();
    let ids: Vec<&str> = hits.iter().map(|c| c.product.id.as_str()).collect();
    assert!(ids.contains(&"183432"), "{ids:?}");
    assert!(!ids.contains(&"201528"), "open-box twin must be filtered: {ids:?}");
    let first = hits.iter().find(|c| c.product.id == "183432").unwrap();
    assert_eq!(first.price_hint, Some(Money::new(17_999, Currency::CAD)));
    assert_eq!(first.mpn.as_deref(), Some("100-100000065BOX"));
    assert_eq!(first.score, 0);
    assert!(first.image_url.as_deref().is_some_and(|u| u.starts_with("https://ccimg1.canadacomputers.com/")));
    assert_eq!(first.product.provider, "canadacomputers");
    assert!(first.product.url.ends_with(".html"));

    let heads = seen.lock().unwrap();
    assert_eq!(heads.len(), 1, "exactly one request");
    let head = heads[0].to_lowercase();
    assert!(head.contains("accept: application/json"), "{head}");
    assert!(head.contains("ajaxtrue=1") && head.contains("onlyjson=1"), "{head}");
    assert!(!head.contains("cookie"), "{head}");
}

#[tokio::test]
async fn part_number_search_returns_the_shops_candidates_unfiltered() {
    // The shop answers a 970 EVO Plus part number with fuzzy hits (it no longer lists that drive). The
    // provider does not judge relevance (the engine scores); it hands over every product with its MPN.
    let (base, _) = serve(vec![
        ("MZ-V7S1T0BW", 200, "application/json", MZ),
        ("Samsung+MZ-V9P1T0B%2FAM", 200, "application/json", MZ),
    ]);
    let p = provider(&base);
    let fuzzy =
        p.search(ca(), &SearchQuery::new("MZ-V7S1T0BW", QueryKind::PartNumber), ComponentKind::Storage).await.unwrap();
    assert_eq!(fuzzy.len(), 12, "{fuzzy:?}");
    assert!(fuzzy.iter().all(|c| c.mpn.is_some() && c.score == 0));
    // A part number with the brand in front (as the identify crate sends it) must still find the drive.
    let hits = p
        .search(ca(), &SearchQuery::new("Samsung MZ-V9P1T0B/AM", QueryKind::PartNumber), ComponentKind::Storage)
        .await
        .unwrap();
    let pro = hits.iter().find(|c| c.product.id == "233285").expect("990 Pro 1TB among the candidates");
    assert_eq!(pro.mpn.as_deref(), Some("MZ-V9P1T0B/AM"));
    assert_eq!(pro.price_hint, Some(Money::new(43_999, Currency::CAD)));
    // The EVO Plus 2TB is on an instant rebate: the hint is the price paid today, not the regular one.
    let evo = hits.iter().find(|c| c.product.id == "265362").unwrap();
    assert_eq!(evo.price_hint, Some(Money::new(49_999, Currency::CAD)));
}

#[tokio::test]
async fn generic_search_is_capped_at_20() {
    let (base, _) = serve(vec![("samsung", 200, "application/json", MZ)]);
    let p = provider(&base);
    let hits = p.search(ca(), &SearchQuery::new("samsung", QueryKind::Generic), ComponentKind::Storage).await.unwrap();
    assert!(!hits.is_empty() && hits.len() <= 20, "{}", hits.len());
}

#[tokio::test]
async fn empty_result_is_not_an_error() {
    let (base, _) = serve(vec![("CT1000MX500SSD1", 200, "application/json", EMPTY)]);
    let p = provider(&base);
    let hits = p
        .search(ca(), &SearchQuery::new("CT1000MX500SSD1", QueryKind::PartNumber), ComponentKind::Storage)
        .await
        .unwrap();
    assert!(hits.is_empty());
    // blank query: no request at all
    assert!(p.search(ca(), &SearchQuery::new("  ", QueryKind::Model), ComponentKind::Cpu).await.unwrap().is_empty());
}

#[tokio::test]
async fn current_has_exactly_one_offer() {
    let (base, seen) = serve(vec![("183432", 200, "application/json", BY_ID)]);
    let p = provider(&base);
    let q = p.current(ca(), &ryzen_ref()).await.unwrap();
    assert_eq!(q.lowest, Money::new(17_999, Currency::CAD));
    assert_eq!(q.average, Some(q.lowest));
    assert_eq!(q.offer_count, Some(1));
    assert_eq!(q.offers.len(), 1);
    assert_eq!(q.offers[0].merchant, "Canada Computers");
    assert_eq!(q.offers[0].in_stock, Some(true));
    assert_eq!(q.basis, QuoteBasis::LiveOffers);
    assert_eq!(q.title.as_deref(), Some("AMD Ryzen 5 5600X 6-Core/12-Thread 7nm ZEN 3 Processor Wraith Stealth"));
    // The product's own picture is the full-size one, not the 250x250 list thumbnail.
    assert_eq!(q.image_url.as_deref(), Some("https://ccimg1.canadacomputers.com/Products/240/381/183432/50656.jpg"));
    assert_eq!(q.product.id, "183432");
    assert!(q.conversion.is_none() && q.platforms.is_empty());
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn current_uses_the_rebated_price_and_finds_the_product_by_url() {
    // 265362 (990 EVO Plus 2TB) is in the saved MZ answer with regular 789.99 and final 499.99.
    let (base, seen) = serve(vec![("265362", 200, "application/json", MZ)]);
    let p = provider(&base);
    let product = ProductRef {
        provider: "canadacomputers".into(),
        id: String::new(),
        url: "https://www.canadacomputers.com/en/desktop-laptop-internal-ssds/265362/x-mz-v9s2t0b-am.html".into(),
    };
    let q = p.current(ca(), &product).await.unwrap();
    assert_eq!(q.lowest, Money::new(49_999, Currency::CAD));
    assert_eq!(q.product.id, "265362");
    assert_eq!(q.offers[0].in_stock, Some(true));
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn current_of_unknown_product_is_not_found() {
    let (base, _) = serve(vec![("999", 200, "application/json", EMPTY), ("183432", 200, "application/json", BY_ID)]);
    let p = provider(&base);
    let gone = ProductRef { id: "999".into(), ..ryzen_ref() };
    assert!(matches!(p.current(ca(), &gone).await, Err(ProviderError::NotFound)));
    // The answer must contain the very product; a different product in the answer is no match.
    let other = ProductRef { id: "183432".into(), ..ryzen_ref() };
    let (base2, _) = serve(vec![("555", 200, "application/json", BY_ID)]);
    let p2 = provider(&base2);
    assert!(matches!(p2.current(ca(), &ProductRef { id: "555".into(), ..other }).await, Err(ProviderError::NotFound)));
    // non-numeric id and no usable url
    let bad = ProductRef { id: "CPAMD00111".into(), ..ryzen_ref() };
    assert!(matches!(p.current(ca(), &bad).await, Err(ProviderError::NotFound)));
}

#[tokio::test]
async fn price_on_today_is_live_and_past_is_no_data() {
    let (base, seen) = serve(vec![("183432", 200, "application/json", BY_ID)]);
    let p = provider(&base);
    let today = jiff::ZonedDateTime::now().date();
    match p.price_on(ca(), &ryzen_ref(), today).await.unwrap() {
        DatedPrice::Price(q) => {
            assert_eq!(q.date, today);
            assert_eq!(q.lowest.cents, 17_999);
        }
        other => panic!("{other:?}"),
    }
    let past = jiff::civil::date(2023, 3, 1);
    assert!(matches!(p.price_on(ca(), &ryzen_ref(), past).await.unwrap(), DatedPrice::NoData { .. }));
    assert_eq!(seen.lock().unwrap().len(), 1, "a past day needs no request");
    assert!(matches!(p.history(ca(), &ryzen_ref()).await, Err(ProviderError::Unsupported(_))));
}

#[tokio::test]
async fn other_countries_are_unsupported() {
    let (base, seen) = serve(vec![]);
    let p = provider(&base);
    let de = Country::parse("DE").unwrap();
    assert!(p.currency(de).is_none());
    assert_eq!(p.currency(ca()), Some(Currency::CAD));
    assert!(matches!(p.current(de, &ryzen_ref()).await, Err(ProviderError::Unsupported(_))));
    assert!(matches!(
        p.search(de, &SearchQuery::new("x", QueryKind::Model), ComponentKind::Cpu).await,
        Err(ProviderError::Unsupported(_))
    ));
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn html_answer_is_a_parse_error_and_server_error_is_http() {
    let (base, _) = serve(vec![
        ("shell", 200, "text/html", "<!doctype html><html lang=\"en-US\"><head></head></html>"),
        ("boom", 500, "text/plain", "x"),
    ]);
    let p = provider(&base);
    let q = |t: &str| SearchQuery::new(t, QueryKind::Model);
    assert!(matches!(p.search(ca(), &q("shell"), ComponentKind::Cpu).await, Err(ProviderError::Parse(_))));
    assert!(matches!(p.search(ca(), &q("boom"), ComponentKind::Cpu).await, Err(ProviderError::Http(_))));
}

#[test]
fn parse_url_and_info() {
    let http = Http::new(HttpConfig::default()).unwrap();
    let p = CanadaComputers::new(http);
    assert_eq!(p.info().id, "canadacomputers");
    assert_eq!(p.info().history, HistoryDepth::None);
    assert!(p.info().searchable);
    let url = "https://www.canadacomputers.com/en/desktop-laptop-internal-ssds/233285/samsung-990-pro-1tb-m-2-nvme-pcie-4-0-solid-state-drive-mz-v9p1t0b-am.html";
    let (country, product) = p.parse_url(url).unwrap();
    assert_eq!(country.code(), "CA");
    assert_eq!(product.id, "233285");
    assert_eq!(product.url, url);
    assert_eq!(product.provider, "canadacomputers");
    assert!(p.parse_url("https://www.canadacomputers.com/en/").is_none());
    assert!(p.parse_url("not a url").is_none());
}
