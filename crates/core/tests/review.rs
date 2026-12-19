//! Regression tests added in the independent review of `wmpcw-core` (no internet).

mod support;

use std::time::{Duration, SystemTime, UNIX_EPOCH};
use support::{Reply, Server};
use wmpcw_core::http::DEFAULT_USER_AGENT;
use wmpcw_core::{HostPolicy, Http, HttpConfig, HttpError, Request};

const HOUR: Duration = Duration::from_secs(3600);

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

// ---- archived copies ---------------------------------------------------------------------------

/// A Wayback Machine raw playback (`.../web/<ts>id_/<url>`) of a page that was itself a
/// Cloudflare challenge when it was archived. The archive did not block us: the host must not
/// go into a cool-down (the archive crate classifies such a body as `Parse` itself).
#[tokio::test]
async fn challenge_markers_inside_an_archived_copy_do_not_block_the_archive() {
    let challenge = support::fixture("block_pcpartpicker_429_just_a_moment.html");
    let server = Server::start(move |hit, _| {
        if hit.path.starts_with("/web/") {
            Reply::ok(challenge.clone())
                .with_header("content-type", "text/html")
                .with_header("memento-datetime", "Wed, 30 Jun 2021 10:00:00 GMT")
        } else {
            Reply::ok(challenge.clone()).with_header("content-type", "text/html")
        }
    })
    .await;
    let h = http(None);
    let archived = h.send(Request::get(server.url("/web/20210630100000id_/https://x.test/p"))).await.unwrap();
    assert_eq!(archived.status, 200);
    assert!(wmpcw_core::http::is_challenge_page(&archived.body), "the caller can still recognise the page");
    assert!(h.blocked_until(&server.addr.ip().to_string()).is_none());

    // The same body without the memento header is the host's own answer: a block.
    let live = h.send(Request::get(server.url("/live"))).await;
    assert!(matches!(live, Err(HttpError::Blocked { .. })), "{live:?}");
}

/// Status rules still apply to an archive answer (the archive itself rate-limits us).
#[tokio::test]
async fn a_429_from_the_archive_still_blocks() {
    let server = Server::start(|_, _| {
        Reply::status(429, "slow down").with_header("memento-datetime", "Wed, 30 Jun 2021 10:00:00 GMT")
    })
    .await;
    let h = http(None);
    let r = h.send(Request::get(server.url("/web/1id_/https://x.test/"))).await;
    assert!(matches!(r, Err(HttpError::Blocked { status: Some(429), .. })), "{r:?}");
}

// ---- persisted state is untrusted input ---------------------------------------------------------

#[test]
fn a_corrupt_block_list_does_not_panic_and_cannot_block_forever() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("blocked.json"),
        format!(r#"{{"hosts":{{"far.test":{{"until_unix_ms":{},"status":429}},"huge.test":{{"until_unix_ms":{},"status":null}}}}}}"#,
            // 10 years from now
            (SystemTime::now() + Duration::from_secs(10 * 365 * 86_400)).duration_since(UNIX_EPOCH).unwrap().as_millis(),
            u64::MAX),
    )
    .unwrap();
    let h = Http::new(config(Some(dir.path()))).unwrap();
    let latest = SystemTime::now() + Duration::from_secs(6 * 3600 + 60);
    for host in ["far.test", "huge.test"] {
        let until = h.blocked_until(host).expect("still blocked after a restart");
        assert!(until <= latest, "{host} blocked until {until:?}");
    }
}

/// Rewrites the metadata of the only cache entry below `dir`.
fn edit_cache_entry(dir: &std::path::Path, edit: impl Fn(&mut serde_json::Value)) {
    let entry = std::fs::read_dir(dir.join("http")).unwrap().map(|e| e.unwrap().path()).next().unwrap();
    let data = std::fs::read(&entry).unwrap();
    let len = u32::from_le_bytes(data[8..12].try_into().unwrap()) as usize;
    let mut meta: serde_json::Value = serde_json::from_slice(&data[12..12 + len]).unwrap();
    edit(&mut meta);
    let json = serde_json::to_vec(&meta).unwrap();
    let mut out = data[..8].to_vec();
    out.extend_from_slice(&u32::try_from(json.len()).unwrap().to_le_bytes());
    out.extend_from_slice(&json);
    out.extend_from_slice(&data[12 + len..]);
    std::fs::write(&entry, out).unwrap();
}

#[tokio::test]
async fn cache_entries_with_impossible_times_are_misses_not_panics() {
    let server = Server::start(|_, n| Reply::ok(format!("answer {n}"))).await;
    let dir = tempfile::tempdir().unwrap();
    let url = server.url("/t");
    let h = http(Some(dir.path()));
    h.send(Request::get(&url).cache_for(HOUR)).await.unwrap();

    // Far beyond what SystemTime can represent.
    edit_cache_entry(dir.path(), |m| {
        m["fetched_unix_ms"] = serde_json::json!(u64::MAX - 1);
        m["expires_unix_ms"] = serde_json::json!(u64::MAX);
    });
    let r = h.send(Request::get(&url).cache_for(HOUR)).await.unwrap();
    assert!(!r.from_cache);
    assert_eq!(&r.body[..], b"answer 1");

    // Fetched "tomorrow" (clock moved back): not trusted either.
    let tomorrow = (SystemTime::now() + Duration::from_secs(86_400)).duration_since(UNIX_EPOCH).unwrap().as_millis();
    edit_cache_entry(dir.path(), |m| {
        m["fetched_unix_ms"] = serde_json::json!(tomorrow as u64);
        m["expires_unix_ms"] = serde_json::json!(tomorrow as u64 + 3_600_000);
    });
    let r = h.send(Request::get(&url).cache_for(HOUR)).await.unwrap();
    assert!(!r.from_cache);
    assert_eq!(server.count("/t"), 3);
}

// ---- politeness ---------------------------------------------------------------------------------

/// Calling `set_host_policy` again (e.g. a provider or the archive handle constructed a second
/// time) must not reset the host's spacing.
#[tokio::test]
async fn repeating_set_host_policy_keeps_the_spacing() {
    let server = Server::start(|_, n| Reply::ok(format!("{n}"))).await;
    let h = http(None);
    let host = server.addr.ip().to_string();
    let policy = HostPolicy { min_interval: Duration::from_millis(600), max_concurrent: 1 };
    h.set_host_policy(&host, policy);
    h.send(Request::get(server.url("/a"))).await.unwrap();
    h.set_host_policy(&host, policy);
    h.send(Request::get(server.url("/b"))).await.unwrap();
    // A changed policy keeps the last start too.
    h.set_host_policy(&host, HostPolicy { min_interval: Duration::from_millis(500), max_concurrent: 2 });
    h.send(Request::get(server.url("/c"))).await.unwrap();
    let hits = server.hits();
    let gap1 = hits[1].at.duration_since(hits[0].at);
    let gap2 = hits[2].at.duration_since(hits[1].at);
    assert!(gap1 >= Duration::from_millis(590), "gap after identical policy {gap1:?}");
    assert!(gap2 >= Duration::from_millis(490), "gap after changed policy {gap2:?}");
}

// ---- honesty --------------------------------------------------------------------------------------

#[tokio::test]
async fn callers_cannot_replace_the_user_agent_or_send_cookies() {
    let server = Server::start(|_, _| Reply::ok("x")).await;
    let h = http(None);
    h.send(
        Request::get(server.url("/h"))
            .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/131")
            .header("Cookie", "session=1")
            .header("accept-language", "de"),
    )
    .await
    .unwrap();
    let hit = &server.hits()[0];
    assert_eq!(hit.header("user-agent"), Some(DEFAULT_USER_AGENT));
    assert_eq!(hit.header("cookie"), None);
    assert_eq!(hit.header("accept-language"), Some("de"), "other headers still go out");
}

// ---- extraction -----------------------------------------------------------------------------------

/// `<meta itemprop="price">` without `content=` has no text of its own: the text after it (here
/// a shipping cost) must not be read as the product price.
#[test]
fn microdata_void_elements_without_content_have_no_value() {
    let html = r#"<div itemscope itemtype="https://schema.org/Offer"><meta itemprop="price"><meta itemprop="priceCurrency" content="EUR">
        <span class="ship">Versand 4,99 €</span></div>"#;
    assert_eq!(wmpcw_core::extract::extract_generic(html), None);
    // With a value further down, that value wins.
    let html = format!(r#"{html}<span itemprop="price">279,-</span>"#);
    let p = wmpcw_core::extract::extract_generic(&html).unwrap();
    assert_eq!((p.low_cents, p.source), (Some(27900), "microdata"));
}
