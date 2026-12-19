//! End-to-end tests of [`Wayback`] against a tiny local HTTP server that plays the archive with
//! saved answers. Nothing here touches the network.

use super::*;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use wmpcw_core::HttpConfig;

const PM30D: &[u8] = include_bytes!("../tests/fixtures/cdx_geizhals_5600x_pm30d.json");
const EMPTY: &[u8] = include_bytes!("../tests/fixtures/cdx_empty.json");
const OFFLINE: &[u8] = include_bytes!("../tests/fixtures/cdx_503_temporarily_offline.html");
const GEIZHALS: &[u8] = include_bytes!("../tests/fixtures/snapshot_geizhals_5600x_20210616_trimmed.html");
const AMAZON_STUB: &[u8] = include_bytes!("../tests/fixtures/snapshot_amazon_captcha_stub.html");

const PRODUCT: &str = "https://geizhals.de/amd-ryzen-5-5600x-100-100000065box-a2392524.html";

fn d(y: i16, m: i8, day: i8) -> Date {
    Date::new(y, m, day).unwrap()
}

type Reply = (u16, &'static str, Vec<u8>);

/// A local stand-in for the archive: `route` gets the request target and answers; every target is logged.
struct Mock {
    base: String,
    log: Arc<Mutex<Vec<String>>>,
}

impl Mock {
    async fn start(route: impl Fn(&str) -> Reply + Send + Sync + 'static) -> Mock {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let log = Arc::new(Mutex::new(Vec::new()));
        let (route, seen) = (Arc::new(route), log.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { return };
                let (route, seen) = (route.clone(), seen.clone());
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&buf).into_owned();
                    let target = head.split_whitespace().nth(1).unwrap_or("").to_string();
                    seen.lock().unwrap().push(target.clone());
                    let (status, content_type, body) = route(&target);
                    let header = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\nmemento-datetime: Wed, 16 Jun 2021 18:08:26 GMT\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        Mock { base, log }
    }

    fn wayback(&self) -> Wayback {
        let http = Http::new(HttpConfig::default()).unwrap();
        http.set_host_policy("127.0.0.1", HostPolicy { min_interval: Duration::ZERO, max_concurrent: 4 });
        Wayback { http, base: self.base.clone() }
    }

    fn requests(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

const JSON: &str = "application/json";
const HTML: &str = "text/html; charset=iso-8859-1";

#[tokio::test]
async fn captures_asks_the_index_once_and_collapses_days() {
    let mock = Mock::start(|_| (200, JSON, PM30D.to_vec())).await;
    let got = mock.wayback().captures(PRODUCT, d(2021, 5, 19), d(2021, 7, 18)).await.unwrap();
    assert_eq!(got.len(), 9);
    assert_eq!(got[0].raw_url(), format!("https://web.archive.org/web/20210530215544id_/{PRODUCT}"));
    let requests = mock.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    let q = &requests[0];
    assert!(
        q.starts_with("/cdx/search/cdx?url=geizhals.de%2Famd-ryzen-5-5600x-100-100000065box-a2392524.html&"),
        "{q}"
    );
    assert!(q.contains("&from=20210519&to=20210718&output=json&fl=timestamp,original,statuscode,mimetype"), "{q}");
    assert!(q.ends_with("&filter=statuscode:200&collapse=timestamp:8"), "{q}");
}

#[tokio::test]
async fn one_query_covers_both_host_forms() {
    // The index folds `www.`: asked for `geizhals.de/...` it answers with `www.` captures too,
    // and an empty answer is not asked again for the other form.
    let table = br#"[["timestamp","original","statuscode","mimetype"],
        ["20210601010000","https://www.geizhals.de/x-a1.html","200","text/html"],
        ["20210602010000","http://geizhals.de/x-a1.html","200","text/html"]]"#;
    let mock = Mock::start(move |target| {
        if target.contains("from=2021") { (200, JSON, table.to_vec()) } else { (200, JSON, EMPTY.to_vec()) }
    })
    .await;
    let wayback = mock.wayback();
    let got = wayback.captures("https://www.geizhals.de/x-a1.html", d(2021, 6, 1), d(2021, 6, 30)).await.unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].original, "https://www.geizhals.de/x-a1.html");
    assert!(wayback.captures("geizhals.de/x-a1.html", d(2020, 6, 1), d(2020, 6, 30)).await.unwrap().is_empty());
    let requests = mock.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert!(requests[0].contains("url=www.geizhals.de%2Fx-a1.html&"), "{requests:?}");
    assert!(requests[1].contains("url=geizhals.de%2Fx-a1.html&"), "{requests:?}");
}

#[tokio::test]
async fn nothing_archived_is_an_empty_list_and_none() {
    let mock = Mock::start(|_| (200, JSON, EMPTY.to_vec())).await;
    let wayback = mock.wayback();
    assert!(wayback.captures(PRODUCT, d(2021, 5, 19), d(2021, 7, 18)).await.unwrap().is_empty());
    assert_eq!(wayback.nearest(PRODUCT, d(2021, 6, 18), 30, 30).await.unwrap(), None);
    // from > to and a prefix limit of 0 cost nothing.
    let before = mock.requests().len();
    assert!(wayback.captures(PRODUCT, d(2021, 7, 18), d(2021, 5, 19)).await.unwrap().is_empty());
    assert!(wayback.captures_by_prefix("geizhals.de/a", d(2021, 1, 1), d(2021, 2, 1), 0).await.unwrap().is_empty());
    assert_eq!(mock.requests().len(), before);
}

#[tokio::test]
async fn nearest_queries_the_whole_window_once() {
    let mock = Mock::start(|_| (200, JSON, PM30D.to_vec())).await;
    let got = mock.wayback().nearest(PRODUCT, d(2021, 6, 18), 30, 30).await.unwrap().unwrap();
    assert_eq!(got.timestamp, "20210616180826");
    assert_eq!(got.date, d(2021, 6, 16));
    let requests = mock.requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("&from=20210519&to=20210718&"), "{requests:?}");
}

#[tokio::test]
async fn nearest_window_edges_are_respected() {
    let mock = Mock::start(|_| (200, JSON, PM30D.to_vec())).await;
    let wayback = mock.wayback();
    // Captures on 06-16 (2 before) and 06-23 (5 after) of 06-18.
    assert!(wayback.nearest(PRODUCT, d(2021, 6, 18), 1, 4).await.unwrap().is_none());
    assert_eq!(wayback.nearest(PRODUCT, d(2021, 6, 18), 2, 4).await.unwrap().unwrap().date, d(2021, 6, 16));
    assert_eq!(wayback.nearest(PRODUCT, d(2021, 6, 18), 1, 5).await.unwrap().unwrap().date, d(2021, 6, 23));
}

#[tokio::test]
async fn prefix_queries_use_match_type_and_limit() {
    let table = br#"[["timestamp","original","statuscode","mimetype"],
        ["20210601010000","https://geizhals.de/amd-ryzen-5-5600x-a1.html","200","text/html"],
        ["20210601020000","https://geizhals.de/amd-ryzen-5-5600x-a1.html?hloc=de","200","text/html"],
        ["20210602020000","https://geizhals.de/amd-ryzen-5-5600x-a1.html","200","text/html"]]"#;
    let mock = Mock::start(move |_| (200, JSON, table.to_vec())).await;
    let got = mock
        .wayback()
        .captures_by_prefix("https://geizhals.de/amd-ryzen-5-5600x*", d(2021, 6, 1), d(2021, 6, 30), 2)
        .await
        .unwrap();
    assert_eq!(got.len(), 2);
    let requests = mock.requests();
    assert!(requests[0].contains("url=geizhals.de%2Famd-ryzen-5-5600x&"), "{requests:?}");
    assert!(requests[0].ends_with("&matchType=prefix&limit=2"), "{requests:?}");
}

#[tokio::test]
async fn the_offline_page_is_unavailable() {
    let mock = Mock::start(|_| (503, "text/html", OFFLINE.to_vec())).await;
    let wayback = mock.wayback();
    let err = wayback.captures(PRODUCT, d(2021, 5, 19), d(2021, 7, 18)).await.unwrap_err();
    assert!(matches!(err, ArchiveError::Unavailable(_)), "{err:?}");
    // `Http` retried the 503 once; nothing else was asked.
    assert_eq!(mock.requests().len(), 2, "{:?}", mock.requests());
    let err = wayback.nearest(PRODUCT, d(2021, 6, 18), 30, 30).await.unwrap_err();
    assert!(matches!(err, ArchiveError::Unavailable(_)), "{err:?}");
}

#[tokio::test]
async fn html_or_garbage_instead_of_the_table_is_a_parse_error() {
    let mock = Mock::start(|_| (200, "text/html", b"<html><body>hello</body></html>".to_vec())).await;
    let err = mock.wayback().captures(PRODUCT, d(2021, 5, 19), d(2021, 7, 18)).await.unwrap_err();
    assert!(matches!(err, ArchiveError::Parse(_)), "{err:?}");
}

#[tokio::test]
async fn fetch_returns_the_original_bytes_of_the_capture() {
    let mock = Mock::start(|_| (200, HTML, GEIZHALS.to_vec())).await;
    let capture = Capture {
        timestamp: "20210616180826".into(),
        date: d(2021, 6, 16),
        original: PRODUCT.into(),
        status: 200,
        mime: "text/html".into(),
    };
    let page = mock.wayback().fetch(&capture).await.unwrap();
    assert_eq!(page.capture, capture);
    assert_eq!(page.response.status, 200);
    assert_eq!(page.response.body.as_ref(), GEIZHALS);
    assert_eq!(mock.requests(), [format!("/web/20210616180826id_/{PRODUCT}")]);
    // The body is decoded with the declared charset.
    assert!(page.response.text().contains("Ryzen 5 5600X"));
}

#[tokio::test]
async fn fetch_refuses_stubs_and_block_pages() {
    let capture = Capture {
        timestamp: "20210204000000".into(),
        date: d(2021, 2, 4),
        original: "https://www.amazon.com/dp/B08166SLDF".into(),
        status: 200,
        mime: "text/html".into(),
    };
    for body in [AMAZON_STUB.to_vec(), b"<html>tiny</html>".to_vec()] {
        let mock = Mock::start(move |_| (200, HTML, body.clone())).await;
        let err = mock.wayback().fetch(&capture).await.unwrap_err();
        assert!(matches!(err, ArchiveError::Parse(_)), "{err:?}");
    }
}

#[tokio::test]
async fn fetch_maps_missing_and_offline() {
    let capture = Capture {
        timestamp: "20210616180826".into(),
        date: d(2021, 6, 16),
        original: PRODUCT.into(),
        status: 200,
        mime: "text/html".into(),
    };
    let mock = Mock::start(|_| (404, "text/html", b"not archived".to_vec())).await;
    let err = mock.wayback().fetch(&capture).await.unwrap_err();
    assert!(matches!(err, ArchiveError::Http(HttpError::Status { status: 404, .. })), "{err:?}");
    let mock = Mock::start(|_| (503, "text/html", OFFLINE.to_vec())).await;
    let err = mock.wayback().fetch(&capture).await.unwrap_err();
    assert!(matches!(err, ArchiveError::Unavailable(_)), "{err:?}");
}

/// A mock whose answers follow a script: the n-th request gets `script[n]` (the last one repeats).
async fn scripted(script: Vec<Reply>) -> Mock {
    let calls = Arc::new(Mutex::new(0usize));
    Mock::start(move |_| {
        let mut n = calls.lock().unwrap();
        let reply = script[(*n).min(script.len() - 1)].clone();
        *n += 1;
        reply
    })
    .await
}

/// Like [`Mock::wayback`] but with a disk cache in `dir`.
fn cached_wayback(mock: &Mock, dir: &std::path::Path) -> Wayback {
    let http = Http::new(HttpConfig { cache_dir: Some(dir.to_path_buf()), ..HttpConfig::default() }).unwrap();
    http.set_host_policy("127.0.0.1", HostPolicy { min_interval: Duration::ZERO, max_concurrent: 4 });
    Wayback { http, base: mock.base.clone() }
}

#[tokio::test]
async fn a_cached_unusable_index_answer_is_asked_again_once() {
    let dir = tempfile::tempdir().unwrap();
    let junk = b"<html><body>Wayback hiccup</body></html>".to_vec();
    let mock = scripted(vec![(200, "text/html", junk), (200, JSON, PM30D.to_vec())]).await;
    let wayback = cached_wayback(&mock, dir.path());
    // Fresh junk: refused, not asked again.
    let err = wayback.captures(PRODUCT, d(2021, 5, 19), d(2021, 7, 18)).await.unwrap_err();
    assert!(matches!(err, ArchiveError::Parse(_)), "{err:?}");
    assert_eq!(mock.requests().len(), 1);
    // The junk sits in the cache; the next call asks the network once and gets the table.
    let got = wayback.captures(PRODUCT, d(2021, 5, 19), d(2021, 7, 18)).await.unwrap();
    assert_eq!(got.len(), 9);
    assert_eq!(mock.requests().len(), 2);
    // The good answer replaced the junk: served from the cache now.
    assert_eq!(wayback.captures(PRODUCT, d(2021, 5, 19), d(2021, 7, 18)).await.unwrap().len(), 9);
    assert_eq!(mock.requests().len(), 2, "{:?}", mock.requests());
}

#[tokio::test]
async fn a_cached_stub_snapshot_is_not_fetched_again() {
    let dir = tempfile::tempdir().unwrap();
    let mock = scripted(vec![(200, HTML, AMAZON_STUB.to_vec()), (200, HTML, GEIZHALS.to_vec())]).await;
    let wayback = cached_wayback(&mock, dir.path());
    let capture = Capture {
        timestamp: "20210204000000".into(),
        date: d(2021, 2, 4),
        original: "https://www.amazon.com/dp/B08166SLDF".into(),
        status: 200,
        mime: "text/html".into(),
    };
    for _ in 0..2 {
        let err = wayback.fetch(&capture).await.unwrap_err();
        assert!(matches!(err, ArchiveError::Parse(_)), "{err:?}");
    }
    // The stub is what was archived: the second answer came from the cache.
    assert_eq!(mock.requests().len(), 1);
}

#[tokio::test]
async fn a_cached_offline_page_is_not_served_for_a_year() {
    let dir = tempfile::tempdir().unwrap();
    let mock = scripted(vec![(200, "text/html", OFFLINE.to_vec()), (200, HTML, GEIZHALS.to_vec())]).await;
    let wayback = cached_wayback(&mock, dir.path());
    let capture = Capture {
        timestamp: "20210616180826".into(),
        date: d(2021, 6, 16),
        original: PRODUCT.into(),
        status: 200,
        mime: "text/html".into(),
    };
    let err = wayback.fetch(&capture).await.unwrap_err();
    assert!(matches!(err, ArchiveError::Unavailable(_)), "{err:?}");
    let page = wayback.fetch(&capture).await.unwrap();
    assert_eq!(page.response.body.as_ref(), GEIZHALS);
    assert_eq!(mock.requests().len(), 2);
}

#[tokio::test]
async fn huge_windows_do_not_panic() {
    let mock = Mock::start(|_| (200, JSON, PM30D.to_vec())).await;
    let got = mock.wayback().nearest(PRODUCT, d(2021, 6, 18), u32::MAX, u32::MAX).await.unwrap().unwrap();
    assert_eq!(got.timestamp, "20210616180826");
    let requests = mock.requests();
    let q = &requests[0];
    assert!(q.contains("&from=19960101&to=99991231&"), "{q}");
}

#[tokio::test]
async fn a_refused_connection_is_unavailable() {
    // Nothing listens on the port any more.
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let http = Http::new(HttpConfig::default()).unwrap();
    http.set_host_policy("127.0.0.1", HostPolicy { min_interval: Duration::ZERO, max_concurrent: 4 });
    let wayback = Wayback { http, base: format!("http://127.0.0.1:{port}") };
    let err = wayback.captures(PRODUCT, d(2021, 5, 19), d(2021, 7, 18)).await.unwrap_err();
    assert!(matches!(err, ArchiveError::Unavailable(_)), "{err:?}");
}

#[test]
fn timeouts_and_network_errors_are_unavailable_blocks_are_not() {
    let timeout = HttpError::Timeout { url: "u".into() };
    assert!(matches!(classify(timeout), ArchiveError::Unavailable(_)));
    let network = HttpError::Network { url: "u".into(), message: "reset".into() };
    assert!(matches!(classify(network), ArchiveError::Unavailable(_)));
    let blocked =
        HttpError::Blocked { host: "web.archive.org".into(), status: Some(429), until: std::time::SystemTime::now() };
    assert!(matches!(classify(blocked), ArchiveError::Http(HttpError::Blocked { .. })));
}

#[test]
fn new_sets_the_host_policy_and_urls_are_exact() {
    let wayback = Wayback::new(Http::new(HttpConfig::default()).unwrap());
    assert_eq!(wayback.base, "https://web.archive.org");
    let capture = Capture {
        timestamp: "20210616180826".into(),
        date: d(2021, 6, 16),
        original: "https://www.newegg.com/crucial-mx500-1tb/p/N82E16820156174?".into(),
        status: 200,
        mime: "text/html".into(),
    };
    assert_eq!(
        capture.raw_url(),
        "https://web.archive.org/web/20210616180826id_/https://www.newegg.com/crucial-mx500-1tb/p/N82E16820156174?"
    );
    assert_eq!(
        capture.view_url(),
        "https://web.archive.org/web/20210616180826/https://www.newegg.com/crucial-mx500-1tb/p/N82E16820156174?"
    );
    assert_eq!(base_host("http://127.0.0.1:8080"), "127.0.0.1");
    assert_eq!(base_host(ARCHIVE_BASE), "web.archive.org");
}
