//! `Http` against a local server on 127.0.0.1 (no internet).

mod support;

use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use support::{Reply, Server, fixture};
use wmpcw_core::http::DEFAULT_USER_AGENT;
use wmpcw_core::{HostPolicy, Http, HttpConfig, HttpError, Request};

const HOUR: Duration = Duration::from_secs(3600);

/// No spacing, generous concurrency: tests that are not about politeness run fast.
fn config(cache_dir: Option<&std::path::Path>) -> HttpConfig {
    HttpConfig {
        cache_dir: cache_dir.map(|p| p.to_path_buf()),
        page_policy: HostPolicy { min_interval: Duration::ZERO, max_concurrent: 8 },
        asset_policy: HostPolicy { min_interval: Duration::ZERO, max_concurrent: 8 },
        ..HttpConfig::default()
    }
}

fn http(cache_dir: Option<&std::path::Path>) -> Http {
    Http::new(config(cache_dir)).unwrap()
}

fn counter_body(n: usize) -> Vec<u8> {
    format!("answer {n}").into_bytes()
}

fn body_text(r: &wmpcw_core::Response) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

// ---- cache ------------------------------------------------------------------------------------

#[tokio::test]
async fn cache_hit_does_not_touch_the_server_and_survives_a_new_instance() {
    let server = Server::start(|_, n| Reply::ok(counter_body(n)).with_header("content-type", "text/plain")).await;
    let dir = tempfile::tempdir().unwrap();
    let url = server.url("/page");

    let h = http(Some(dir.path()));
    let first = h.send(Request::get(&url).cache_for(HOUR)).await.unwrap();
    assert!(!first.from_cache);
    assert_eq!(body_text(&first), "answer 0");
    let second = h.send(Request::get(&url).cache_for(HOUR)).await.unwrap();
    assert!(second.from_cache);
    assert_eq!(body_text(&second), "answer 0");
    assert_eq!(second.header("content-type"), Some("text/plain"));
    assert_eq!(second.fetched_at, first.fetched_at.min(second.fetched_at));
    assert_eq!(server.count("/page"), 1);
    assert_eq!(h.stats().cache_hits, 1);
    assert_eq!(h.stats().network_requests, 1);

    let restarted = http(Some(dir.path()));
    let third = restarted.send(Request::get(&url).cache_for(HOUR)).await.unwrap();
    assert!(third.from_cache);
    assert_eq!(body_text(&third), "answer 0");
    assert_eq!(server.count("/page"), 1);

    // Without cache_for nothing is read from (or written to) the cache.
    let uncached = restarted.send(Request::get(&url)).await.unwrap();
    assert!(!uncached.from_cache);
    assert_eq!(body_text(&uncached), "answer 1");
}

#[tokio::test]
async fn only_2xx_answers_are_cached() {
    let server = Server::start(|_, n| Reply::status(404, counter_body(n))).await;
    let dir = tempfile::tempdir().unwrap();
    let h = http(Some(dir.path()));
    let url = server.url("/missing");
    assert_eq!(h.send(Request::get(&url).cache_for(HOUR)).await.unwrap().status, 404);
    let again = h.send(Request::get(&url).cache_for(HOUR)).await.unwrap();
    assert!(!again.from_cache);
    assert_eq!(server.count("/missing"), 2);
}

#[tokio::test]
async fn cache_entries_expire() {
    let server = Server::start(|_, n| Reply::ok(counter_body(n))).await;
    let dir = tempfile::tempdir().unwrap();
    let h = http(Some(dir.path()));
    let url = server.url("/short");
    h.send(Request::get(&url).cache_for(Duration::from_millis(300))).await.unwrap();
    assert!(h.send(Request::get(&url).cache_for(Duration::from_millis(300))).await.unwrap().from_cache);
    tokio::time::sleep(Duration::from_millis(400)).await;
    let r = h.send(Request::get(&url).cache_for(Duration::from_millis(300))).await.unwrap();
    assert!(!r.from_cache);
    assert_eq!(body_text(&r), "answer 1");

    // A caller asking for a shorter lifetime than the stored one does not get older data.
    h.send(Request::get(server.url("/long")).cache_for(HOUR)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;
    let r = h.send(Request::get(server.url("/long")).cache_for(Duration::from_millis(20))).await.unwrap();
    assert!(!r.from_cache);
    assert_eq!(server.count("/long"), 2);
}

#[tokio::test]
async fn refresh_fetches_again_and_stores_the_new_answer() {
    let server = Server::start(|_, n| Reply::ok(counter_body(n))).await;
    let dir = tempfile::tempdir().unwrap();
    let h = http(Some(dir.path()));
    let url = server.url("/r");
    h.send(Request::get(&url).cache_for(HOUR)).await.unwrap();
    let fresh = h.send(Request::get(&url).cache_for(HOUR).refresh(true)).await.unwrap();
    assert!(!fresh.from_cache);
    assert_eq!(body_text(&fresh), "answer 1");
    let cached = h.send(Request::get(&url).cache_for(HOUR)).await.unwrap();
    assert!(cached.from_cache);
    assert_eq!(body_text(&cached), "answer 1");
    assert_eq!(server.count("/r"), 2);
}

#[tokio::test]
async fn a_price_refresh_reuses_answers_of_the_last_minutes() {
    let server = Server::start(|_, n| Reply::ok(counter_body(n))).await;
    let dir = tempfile::tempdir().unwrap();
    let h = http(Some(dir.path()));
    let url = server.url("/young");
    h.send(Request::get(&url).cache_for(HOUR)).await.unwrap();
    let again = wmpcw_core::http::refreshing_prices(h.send(Request::get(&url).cache_for(HOUR))).await.unwrap();
    assert!(again.from_cache, "a second click must not ask the platform again");
    assert_eq!(server.count("/young"), 1);
}

#[tokio::test]
async fn post_bodies_are_part_of_the_cache_key() {
    let server = Server::start(|hit, n| {
        assert_eq!(hit.method, "POST");
        let mut body = hit.body.clone();
        body.extend_from_slice(format!(" #{n}").as_bytes());
        Reply::ok(body)
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let h = http(Some(dir.path()));
    let url = server.url("/search");
    let a = h.send(Request::post_json(&url, &serde_json::json!({"q": "a"})).cache_for(HOUR)).await.unwrap();
    let b = h.send(Request::post_json(&url, &serde_json::json!({"q": "b"})).cache_for(HOUR)).await.unwrap();
    let a2 = h.send(Request::post_json(&url, &serde_json::json!({"q": "a"})).cache_for(HOUR)).await.unwrap();
    assert_eq!(body_text(&a), r#"{"q":"a"} #0"#);
    assert_eq!(body_text(&b), r#"{"q":"b"} #1"#);
    assert!(a2.from_cache);
    assert_eq!(body_text(&a2), r#"{"q":"a"} #0"#);
    assert_eq!(server.count("/search"), 2);
    let hits = server.hits();
    assert_eq!(hits[0].header("content-type"), Some("application/json"));
}

#[tokio::test]
async fn corrupt_cache_entries_are_misses_and_clear_cache_empties_it() {
    let server = Server::start(|_, n| Reply::ok(counter_body(n))).await;
    let dir = tempfile::tempdir().unwrap();
    let h = http(Some(dir.path()));
    let url = server.url("/c");
    h.send(Request::get(&url).cache_for(HOUR)).await.unwrap();
    let files: Vec<_> = std::fs::read_dir(dir.path().join("http")).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(files.len(), 1, "one file per entry, no temp files left: {files:?}");
    std::fs::write(&files[0], b"WMPCWHC1\xff\xff\xff\xffnot json").unwrap();
    let r = h.send(Request::get(&url).cache_for(HOUR)).await.unwrap();
    assert!(!r.from_cache);
    assert_eq!(body_text(&r), "answer 1");

    let freed = h.clear_cache().unwrap();
    assert!(freed > 8, "freed {freed}");
    assert_eq!(std::fs::read_dir(dir.path().join("http")).unwrap().count(), 0);
    assert!(!h.send(Request::get(&url).cache_for(HOUR)).await.unwrap().from_cache);
    assert_eq!(http(None).clear_cache().unwrap(), 0);
}

// ---- politeness -------------------------------------------------------------------------------

#[tokio::test]
async fn min_interval_spaces_request_starts_on_the_server() {
    let server = Server::start(|_, _| Reply::ok("x").delayed(Duration::from_millis(30))).await;
    let h = Http::new(HttpConfig {
        page_policy: HostPolicy { min_interval: Duration::from_millis(250), max_concurrent: 4 },
        ..config(None)
    })
    .unwrap();
    let started = Instant::now();
    let mut tasks = Vec::new();
    for i in 0..4 {
        let h = h.clone();
        let url = server.url(&format!("/p{i}"));
        tasks.push(tokio::spawn(async move { h.send(Request::get(url)).await.map(|r| r.status) }));
    }
    for t in tasks {
        assert_eq!(t.await.unwrap().unwrap(), 200);
    }
    let mut at: Vec<Instant> = server.hits().iter().map(|h| h.at).collect();
    at.sort();
    for pair in at.windows(2) {
        let gap = pair[1] - pair[0];
        assert!(gap >= Duration::from_millis(240), "gap {gap:?}");
    }
    assert!(started.elapsed() >= Duration::from_millis(740));
}

#[tokio::test]
async fn default_page_policy_is_one_at_a_time() {
    let server = Server::start(|_, _| Reply::ok("x").delayed(Duration::from_millis(150))).await;
    let h = Http::new(HttpConfig {
        page_policy: HostPolicy { min_interval: Duration::ZERO, max_concurrent: 1 },
        ..config(None)
    })
    .unwrap();
    let tasks: Vec<_> = (0..4)
        .map(|i| {
            let h = h.clone();
            let url = server.url(&format!("/one{i}"));
            tokio::spawn(async move { h.send(Request::get(url)).await.map(|r| r.status) })
        })
        .collect();
    for t in tasks {
        assert_eq!(t.await.unwrap().unwrap(), 200);
    }
    assert_eq!(server.total(), 4);
    assert_eq!(server.max_in_flight(), 1);
}

#[tokio::test]
async fn max_concurrent_per_host_is_honoured_for_assets_and_overrides() {
    let server = Server::start(|_, _| Reply::ok("x").delayed(Duration::from_millis(200))).await;
    let h = Http::new(HttpConfig {
        asset_policy: HostPolicy { min_interval: Duration::ZERO, max_concurrent: 2 },
        ..config(None)
    })
    .unwrap();
    let run = |h: Http, prefix: &'static str, asset: bool, n: usize| {
        let server_url = server.url("");
        async move {
            let tasks: Vec<_> = (0..n)
                .map(|i| {
                    let h = h.clone();
                    let url = format!("{server_url}/{prefix}{i}");
                    tokio::spawn(async move {
                        let r = Request::get(url);
                        let r = if asset { r.asset() } else { r };
                        h.send(r).await.map(|r| r.status)
                    })
                })
                .collect();
            for t in tasks {
                assert_eq!(t.await.unwrap().unwrap(), 200);
            }
        }
    };
    let started = Instant::now();
    run(h.clone(), "a", true, 6).await;
    assert_eq!(server.max_in_flight(), 2);
    assert!(started.elapsed() >= Duration::from_millis(590), "{:?}", started.elapsed());

    // A host override applies to page and asset requests together (one queue).
    let server2 = Server::start(|_, _| Reply::ok("x").delayed(Duration::from_millis(200))).await;
    let h2 = http(None);
    h2.set_host_policy("127.0.0.1", HostPolicy { min_interval: Duration::ZERO, max_concurrent: 3 });
    let tasks: Vec<_> = (0..8)
        .map(|i| {
            let h = h2.clone();
            let url = server2.url(&format!("/o{i}"));
            tokio::spawn(async move {
                let r = if i % 2 == 0 { Request::get(url).asset() } else { Request::get(url) };
                h.send(r).await.map(|r| r.status)
            })
        })
        .collect();
    for t in tasks {
        assert_eq!(t.await.unwrap().unwrap(), 200);
    }
    assert_eq!(server2.max_in_flight(), 3);
}

#[tokio::test]
async fn cache_hits_do_not_wait_for_the_spacing() {
    let server = Server::start(|_, n| Reply::ok(counter_body(n))).await;
    let dir = tempfile::tempdir().unwrap();
    let h = Http::new(HttpConfig {
        page_policy: HostPolicy { min_interval: Duration::from_secs(2), max_concurrent: 1 },
        ..config(Some(dir.path()))
    })
    .unwrap();
    let url = server.url("/hit");
    h.send(Request::get(&url).cache_for(HOUR)).await.unwrap();
    let started = Instant::now();
    for _ in 0..5 {
        assert!(h.send(Request::get(&url).cache_for(HOUR)).await.unwrap().from_cache);
    }
    assert!(started.elapsed() < Duration::from_millis(500), "{:?}", started.elapsed());
}

#[tokio::test]
async fn identical_concurrent_requests_are_coalesced() {
    for with_dir in [true, false] {
        let server = Server::start(|_, n| Reply::ok(counter_body(n)).delayed(Duration::from_millis(200))).await;
        let dir = tempfile::tempdir().unwrap();
        let h = http(with_dir.then_some(dir.path()));
        let url = server.url("/same");
        let tasks: Vec<_> = (0..5)
            .map(|_| {
                let h = h.clone();
                let url = url.clone();
                tokio::spawn(async move { h.send(Request::get(url).cache_for(HOUR)).await })
            })
            .collect();
        let mut from_cache = 0;
        for t in tasks {
            let r = t.await.unwrap().unwrap();
            assert_eq!(body_text(&r), "answer 0");
            from_cache += usize::from(r.from_cache);
        }
        assert_eq!(server.count("/same"), 1, "with_dir={with_dir}");
        assert_eq!(from_cache, 4);
        assert_eq!(h.stats().network_requests, 1);
    }
}

// ---- blocks -----------------------------------------------------------------------------------

#[tokio::test]
async fn status_429_blocks_the_host_and_the_next_send_stays_local() {
    let server = Server::start(|_, _| Reply::status(429, fixture("block_geizhals_429_too_fast.html"))).await;
    let h = http(None);
    let before = SystemTime::now();
    let err = h.send(Request::get(server.url("/a"))).await.unwrap_err();
    let HttpError::Blocked { host, status, until } = err else { panic!("{err:?}") };
    assert_eq!((host.as_str(), status), ("127.0.0.1", Some(429)));
    let cooldown = until.duration_since(before).unwrap();
    assert!(cooldown >= Duration::from_secs(15 * 60) && cooldown < Duration::from_secs(15 * 60 + 5), "{cooldown:?}");
    assert_eq!(h.blocked_until("127.0.0.1"), Some(until));
    assert_eq!(h.blocked_until("localhost"), None, "hosts are compared exactly");

    let err = h.send(Request::get(server.url("/other")).retries(3)).await.unwrap_err();
    assert!(matches!(err, HttpError::Blocked { status: Some(429), .. }), "{err:?}");
    assert_eq!(server.total(), 1, "no connection during the cool-down");
    let stats = h.stats();
    assert_eq!((stats.network_requests, stats.refused_blocked), (1, 1));
}

#[tokio::test]
async fn queued_requests_do_not_go_out_after_a_block() {
    let server = Server::start(|_, _| Reply::status(429, "slow down").delayed(Duration::from_millis(100))).await;
    let h = Http::new(HttpConfig {
        page_policy: HostPolicy { min_interval: Duration::from_millis(50), max_concurrent: 1 },
        ..config(None)
    })
    .unwrap();
    let tasks: Vec<_> = (0..4)
        .map(|i| {
            let h = h.clone();
            let url = server.url(&format!("/q{i}"));
            tokio::spawn(async move { h.send(Request::get(url)).await })
        })
        .collect();
    for t in tasks {
        assert!(matches!(t.await.unwrap(), Err(HttpError::Blocked { .. })));
    }
    assert_eq!(server.total(), 1);
}

#[tokio::test]
async fn challenge_pages_and_cf_mitigated_are_blocks() {
    let cases: Vec<(&str, Reply)> = vec![
        // 403 with cf-mitigated (geizhals, saved with its real headers).
        (
            "/gh403",
            Reply::status(403, fixture("block_geizhals_403_cf_mitigated.html"))
                .with_header("cf-mitigated", "challenge"),
        ),
        // 503 + cf-mitigated.
        ("/cf503", Reply::status(503, "x").with_header("cf-mitigated", "challenge")),
        // Challenge markers with a status that is no block by itself.
        ("/jam200", Reply::status(200, fixture("block_pcpartpicker_429_just_a_moment.html"))),
        ("/attention", Reply::status(200, fixture("block_pcpartpicker_403_attention_required.html"))),
        ("/datadome", Reply::status(200, fixture("block_kelkoo_datadome.html"))),
        ("/akamai", Reply::status(200, fixture("block_danawa_akamai_access_denied.html"))),
        ("/recaptcha", Reply::status(404, "<form><div class=\"g-recaptcha\" data-sitekey=\"x\"></div></form>")),
        ("/hcaptcha", Reply::status(200, "<script src=\"https://js.hcaptcha.com/1/api.js\"></script>")),
        ("/cfchl", Reply::status(200, "<div id=\"cf-challenge-running\"></div>")),
        // Any other 403.
        ("/plain403", Reply::status(403, "Forbidden")),
    ];
    for (path, reply) in cases {
        let reply = Arc::new(std::sync::Mutex::new(Some(reply)));
        let server =
            Server::start(move |_, _| reply.lock().unwrap().take().unwrap_or_else(|| Reply::ok("again"))).await;
        let h = http(None);
        let err = h.send(Request::get(server.url(path))).await.unwrap_err();
        assert!(matches!(err, HttpError::Blocked { .. }), "{path}: {err:?}");
        assert!(h.blocked_until("127.0.0.1").is_some(), "{path}");
    }
}

#[tokio::test]
async fn ordinary_error_pages_are_not_blocks() {
    let server = Server::start(|hit, _| match hit.path.as_str() {
        // Newegg's 400 page carries Cloudflare's passive beacon script; it is no challenge.
        "/newegg400" => Reply::status(400, fixture("notblock_newegg_400_cf_precursor_script.html")),
        "/gone" => Reply::status(410, "gone"),
        _ => Reply::status(503, "Internet Archive: Temporarily Offline"),
    })
    .await;
    let h = http(None);
    assert_eq!(h.send(Request::get(server.url("/newegg400"))).await.unwrap().status, 400);
    assert_eq!(h.send(Request::get(server.url("/gone"))).await.unwrap().status, 410);
    assert_eq!(h.send(Request::get(server.url("/503")).retries(0)).await.unwrap().status, 503);
    assert_eq!(h.blocked_until("127.0.0.1"), None);
}

#[tokio::test]
async fn allow_status_exempts_the_status_but_not_the_markers() {
    let server = Server::start(|hit, _| match hit.path.as_str() {
        "/nosuch" => Reply::status(403, "no such product"),
        _ => Reply::status(403, fixture("block_pcpartpicker_403_challenge.html")),
    })
    .await;
    let h = http(None);
    let r = h.send(Request::get(server.url("/nosuch")).allow_status(403)).await.unwrap();
    assert_eq!(r.status, 403);
    assert!(matches!(r.ok(), Err(HttpError::Status { status: 403, .. })));
    assert_eq!(h.blocked_until("127.0.0.1"), None);
    let err = h.send(Request::get(server.url("/challenge")).allow_status(403)).await.unwrap_err();
    assert!(matches!(err, HttpError::Blocked { status: Some(403), .. }));
}

#[tokio::test]
async fn retry_after_extends_the_cooldown_up_to_six_hours() {
    let server = Server::start(|hit, _| match hit.path.as_str() {
        "/hour" => Reply::status(429, "").with_header("Retry-After", "3600"),
        _ => Reply::status(429, "").with_header("Retry-After", "100000"),
    })
    .await;
    let short = HttpConfig { block_cooldown: Duration::from_secs(60), ..config(None) };
    let h = Http::new(short.clone()).unwrap();
    let now = SystemTime::now();
    let Err(HttpError::Blocked { until, .. }) = h.send(Request::get(server.url("/hour"))).await else { panic!() };
    let d = until.duration_since(now).unwrap();
    assert!(d >= Duration::from_secs(3600) && d < Duration::from_secs(3605), "{d:?}");

    let h = Http::new(short).unwrap();
    let Err(HttpError::Blocked { until, .. }) = h.send(Request::get(server.url("/long"))).await else { panic!() };
    let d = until.duration_since(now).unwrap();
    assert!(d >= Duration::from_secs(6 * 3600) && d < Duration::from_secs(6 * 3600 + 5), "{d:?}");
}

#[tokio::test]
async fn the_block_list_survives_a_restart() {
    let server = Server::start(|_, _| Reply::status(429, "")).await;
    let dir = tempfile::tempdir().unwrap();
    let until = {
        let h = http(Some(dir.path()));
        let Err(HttpError::Blocked { until, .. }) = h.send(Request::get(server.url("/x"))).await else { panic!() };
        until
    };
    assert!(dir.path().join("blocked.json").exists());
    let h = http(Some(dir.path()));
    let restored = h.blocked_until("127.0.0.1").unwrap();
    let diff = until.duration_since(restored).unwrap_or_else(|e| e.duration());
    assert!(diff < Duration::from_millis(2), "{diff:?}");
    assert!(matches!(h.send(Request::get(server.url("/y"))).await, Err(HttpError::Blocked { status: Some(429), .. })));
    assert_eq!(server.total(), 1);
    assert_eq!(h.stats().refused_blocked, 1);

    // clear_cache keeps the block list.
    h.clear_cache().unwrap();
    assert!(http(Some(dir.path())).blocked_until("127.0.0.1").is_some());
}

#[tokio::test]
async fn cache_hits_are_served_during_a_cooldown() {
    let server = Server::start(|hit, _| match hit.path.as_str() {
        "/cached" => Reply::ok("kept"),
        _ => Reply::status(429, ""),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let h = http(Some(dir.path()));
    h.send(Request::get(server.url("/cached")).cache_for(HOUR)).await.unwrap();
    assert!(h.send(Request::get(server.url("/ban"))).await.is_err());
    let r = h.send(Request::get(server.url("/cached")).cache_for(HOUR)).await.unwrap();
    assert!(r.from_cache);
    assert_eq!(body_text(&r), "kept");
}

// ---- retries ----------------------------------------------------------------------------------

#[tokio::test]
async fn get_is_retried_once_after_a_5xx_with_a_pause() {
    let server = Server::start(|_, n| if n == 0 { Reply::status(502, "bad gateway") } else { Reply::ok("fine") }).await;
    let h = http(None);
    let started = Instant::now();
    let r = h.send(Request::get(server.url("/flaky"))).await.unwrap();
    assert_eq!((r.status, body_text(&r).as_str()), (200, "fine"));
    assert_eq!(server.count("/flaky"), 2);
    let hits = server.hits();
    let pause = hits[1].at - hits[0].at;
    assert!(pause >= Duration::from_millis(990), "{pause:?}");
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn retries_give_up_with_the_last_answer() {
    let server = Server::start(|_, _| Reply::status(500, "broken")).await;
    let h = http(None);
    // Default for GET: 1 retry -> 2 attempts; the 500 is returned, not an error.
    assert_eq!(h.send(Request::get(server.url("/g"))).await.unwrap().status, 500);
    assert_eq!(server.count("/g"), 2);
    // Default for POST: no retry.
    assert_eq!(h.send(Request::post(server.url("/p"), "x", "text/plain")).await.unwrap().status, 500);
    assert_eq!(server.count("/p"), 1);
    // Explicit count.
    assert_eq!(h.send(Request::get(server.url("/z")).retries(0)).await.unwrap().status, 500);
    assert_eq!(server.count("/z"), 1);
    let started = Instant::now();
    assert_eq!(h.send(Request::get(server.url("/two")).retries(2)).await.unwrap().status, 500);
    assert_eq!(server.count("/two"), 3);
    assert!(started.elapsed() >= Duration::from_millis(3990), "1 s + 3 s: {:?}", started.elapsed());
}

#[tokio::test]
async fn a_long_retry_after_on_5xx_is_not_waited_for() {
    let server = Server::start(|_, _| Reply::status(503, "later").with_header("Retry-After", "600")).await;
    let h = http(None);
    let started = Instant::now();
    assert_eq!(h.send(Request::get(server.url("/later"))).await.unwrap().status, 503);
    assert_eq!(server.count("/later"), 1);
    assert!(started.elapsed() < Duration::from_millis(900));
    assert_eq!(h.blocked_until("127.0.0.1"), None);
}

#[tokio::test]
async fn connection_resets_are_retried() {
    let server = Server::start(|_, n| if n == 0 { Reply::Reset } else { Reply::ok("after reset") }).await;
    let h = http(None);
    let r = h.send(Request::get(server.url("/reset"))).await.unwrap();
    assert_eq!(body_text(&r), "after reset");
    assert_eq!(server.count("/reset"), 2);

    let always = Server::start(|_, _| Reply::Reset).await;
    let err = h.send(Request::get(always.url("/reset")).retries(0)).await.unwrap_err();
    assert!(matches!(err, HttpError::Network { .. }), "{err:?}");
}

#[tokio::test]
async fn timeouts_are_reported() {
    let server = Server::start(|_, _| Reply::ok("late").delayed(Duration::from_secs(3))).await;
    let h = http(None);
    let started = Instant::now();
    let err =
        h.send(Request::get(server.url("/slow")).timeout(Duration::from_millis(300)).retries(0)).await.unwrap_err();
    assert!(matches!(err, HttpError::Timeout { .. }), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(2));
}

// ---- body handling ----------------------------------------------------------------------------

#[tokio::test]
async fn gzip_is_decoded_with_and_without_content_encoding() {
    let page = fixture("geizhals_5600x_microdata_og.html");
    let packed = gzip(&page);
    let server = Server::start(move |hit, _| match hit.path.as_str() {
        "/declared" => Reply::ok(packed.clone()).with_header("Content-Encoding", "gzip"),
        _ => Reply::ok(packed.clone()).with_header("Content-Type", "text/html; charset=iso-8859-1"),
    })
    .await;
    let h = http(None);
    let declared = h.send(Request::get(server.url("/declared"))).await.unwrap();
    assert_eq!(declared.body.as_ref(), page.as_slice());
    let sniffed = h.send(Request::get(server.url("/sniffed"))).await.unwrap();
    assert_eq!(sniffed.body.as_ref(), page.as_slice());
    assert!(sniffed.text().contains("og:price:amount"));
    // The client asks for compression.
    let ae = server.hits()[0].header("accept-encoding").unwrap_or("").to_string();
    assert!(ae.contains("gzip") && ae.contains("br"), "{ae}");
}

#[tokio::test]
async fn max_bytes_limits_plain_and_gzip_bodies() {
    let big = vec![b'a'; 100_000];
    let packed = gzip(&big);
    assert!(packed.len() < 1_000);
    let server = Server::start(move |hit, _| match hit.path.as_str() {
        "/big" => Reply::ok(big.clone()),
        _ => Reply::ok(packed.clone()),
    })
    .await;
    let h = http(None);
    let err = h.send(Request::get(server.url("/big")).max_bytes(10_000)).await.unwrap_err();
    assert!(matches!(err, HttpError::TooLarge { limit: 10_000, .. }), "{err:?}");
    assert_eq!(h.send(Request::get(server.url("/big")).max_bytes(100_000)).await.unwrap().body.len(), 100_000);
    let err = h.send(Request::get(server.url("/bomb")).max_bytes(10_000)).await.unwrap_err();
    assert!(matches!(err, HttpError::TooLarge { .. }), "{err:?}");
}

#[tokio::test]
async fn redirects_are_followed_unless_asked_not_to() {
    let server = Server::start(|hit, _| match hit.path.as_str() {
        "/old" => Reply::status(302, "").with_header("Location", "/new"),
        "/loop" => Reply::status(302, "").with_header("Location", "/loop"),
        _ => Reply::ok("new place"),
    })
    .await;
    let h = http(None);
    let followed = h.send(Request::get(server.url("/old"))).await.unwrap();
    assert_eq!(followed.status, 200);
    assert_eq!(followed.url, server.url("/new"));
    let raw = h.send(Request::get(server.url("/old")).no_redirects()).await.unwrap();
    assert_eq!(raw.status, 302);
    assert_eq!(raw.header("location"), Some("/new"));
    assert_eq!(raw.url, server.url("/old"));
    let err = h.send(Request::get(server.url("/loop"))).await.unwrap_err();
    assert!(matches!(err, HttpError::Network { .. }), "{err:?}");
    assert_eq!(server.count("/loop"), 9, "first request + 8 redirects, no retry of a redirect loop");
}

#[tokio::test]
async fn honest_headers_and_no_cookies() {
    let server = Server::start(|_, _| Reply::ok("x").with_header("Set-Cookie", "session=abc; Path=/")).await;
    let dir = tempfile::tempdir().unwrap();
    let h = http(Some(dir.path()));
    h.send(Request::get(server.url("/c1")).cache_for(HOUR)).await.unwrap();
    h.send(Request::get(server.url("/c2")).header("Accept-Language", "de-DE")).await.unwrap();
    let hits = server.hits();
    assert_eq!(hits[0].header("user-agent"), Some(DEFAULT_USER_AGENT));
    assert!(DEFAULT_USER_AGENT.starts_with("WhatsMyPCWorth/"));
    assert_eq!(hits[1].header("cookie"), None);
    assert_eq!(hits[0].header("accept-language"), None);
    assert_eq!(hits[1].header("accept-language"), Some("de-DE"));
    // Set-Cookie is not written to the cache.
    let cached = h.send(Request::get(server.url("/c1")).cache_for(HOUR)).await.unwrap();
    assert!(cached.from_cache);
    assert_eq!(cached.header("set-cookie"), None);
}

#[tokio::test]
async fn invalid_urls_fail_without_network() {
    let h = http(None);
    assert!(matches!(h.send(Request::get("notaurl")).await, Err(HttpError::InvalidUrl(_))));
    assert!(matches!(h.send(Request::get("file:///c:/x")).await, Err(HttpError::InvalidUrl(_))));
    assert_eq!(h.stats().network_requests, 0);
}

#[tokio::test]
async fn bytes_downloaded_are_counted() {
    let server = Server::start(|_, _| Reply::ok(vec![b'z'; 1234])).await;
    let h = http(None);
    h.send(Request::get(server.url("/b"))).await.unwrap();
    assert_eq!(h.stats().bytes_downloaded, 1234);
}
