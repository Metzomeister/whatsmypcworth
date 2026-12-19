//! Country of the public IP address.
//!
//! The services below answer with the caller's IP address next to the country. That address is
//! never parsed, logged or stored: only the country field is read, the requests bypass the disk
//! cache, and the result is kept in memory only.

use serde::Deserialize;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use wmpcw_core::{Http, Request};
use wmpcw_model::Country;

/// Per-service time-out; the services answer in 0.1-0.5 s when they are up.
const TIMEOUT: Duration = Duration::from_secs(3);
/// How long a successful answer is reused.
const MEMORY_TTL: Duration = Duration::from_secs(60 * 60);

/// How a service delivers the country.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    /// Cloudflare's `key=value` diagnostics page; the country is the `loc=` line.
    Trace,
    /// A JSON object with the country in `country` (or `country_code`).
    Json,
}

/// One IP-to-country service.
#[derive(Clone, Debug)]
pub(crate) struct Service {
    pub url: String,
    pub format: Format,
}

/// The services in the order they are asked: the first usable answer wins.
pub(crate) fn default_services() -> Vec<Service> {
    // NOTE(terms): all three are key-less public endpoints; the Cloudflare trace page is an undocumented but
    // stable diagnostics endpoint, ipinfo.io's free tier is meant for low volume (one request per hour at most here).
    vec![
        Service { url: "https://1.1.1.1/cdn-cgi/trace".into(), format: Format::Trace },
        Service { url: "https://api.country.is/".into(), format: Format::Json },
        Service { url: "https://ipinfo.io/json".into(), format: Format::Json },
    ]
}

/// The last successful answer and when it was obtained.
static REMEMBERED: Mutex<Option<(Instant, Country)>> = Mutex::new(None);

/// See [`crate::country_from_ip`].
pub(crate) async fn country_from_ip(http: &Http) -> Option<Country> {
    {
        let remembered = REMEMBERED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, country)) = *remembered
            && at.elapsed() < MEMORY_TTL
        {
            return Some(country);
        }
    }
    let country = query_services(http, &default_services()).await?;
    *REMEMBERED.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), country));
    Some(country)
}

/// Asks the services one after the other; the first one that names a real country wins.
pub(crate) async fn query_services(http: &Http, services: &[Service]) -> Option<Country> {
    for service in services {
        // No `cache_for`: the answer contains the IP address and must not reach the disk.
        let request = Request::get(service.url.as_str()).asset().timeout(TIMEOUT).retries(0);
        match http.send(request).await {
            Ok(response) if response.is_success() => {
                let parsed = match service.format {
                    Format::Trace => parse_trace(&response.text()),
                    Format::Json => parse_json(&response.body),
                };
                match parsed {
                    Some(country) => return Some(country),
                    None => log::debug!("country lookup: {} gave no usable country", service.url),
                }
            }
            Ok(response) => log::debug!("country lookup: {} answered HTTP {}", service.url, response.status),
            Err(err) => log::debug!("country lookup: {err}"),
        }
    }
    None
}

/// Codes that mean "no country": unknown, Tor, private/anonymous ranges, and region groups.
const PSEUDO_CODES: [&str; 9] = ["XX", "ZZ", "T1", "A1", "A2", "O1", "AP", "EU", "UN"];

/// A two-letter code that names a real country (case-insensitive); pseudo codes are refused.
pub(crate) fn accept_country(code: &str) -> Option<Country> {
    let country = Country::parse(code)?;
    if PSEUDO_CODES.contains(&country.code()) { None } else { Some(country) }
}

/// Country from a Cloudflare `cdn-cgi/trace` page: only the `loc=` line is read.
pub(crate) fn parse_trace(text: &str) -> Option<Country> {
    text.lines().find_map(|line| line.strip_prefix("loc=")).and_then(accept_country)
}

/// Country from a JSON answer (`api.country.is`, `ipinfo.io`, ...): `country`, else `country_code`.
/// Only these fields are deserialized, so the IP address in the answer is skipped over unread.
pub(crate) fn parse_json(body: &[u8]) -> Option<Country> {
    #[derive(Deserialize)]
    struct Answer {
        country: Option<String>,
        country_code: Option<String>,
        success: Option<bool>,
    }
    let answer: Answer = serde_json::from_slice(body).ok()?;
    if answer.success == Some(false) {
        return None;
    }
    // Some services put the country name in `country` ("Germany"), which is not a code: try the next field.
    answer
        .country
        .as_deref()
        .and_then(accept_country)
        .or_else(|| answer.country_code.as_deref().and_then(accept_country))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    #[test]
    fn trace_page() {
        let text = String::from_utf8(fixture("trace-cloudflare.txt")).unwrap();
        assert_eq!(parse_trace(&text), Some(Country::DE));
    }

    #[test]
    fn trace_pseudo_and_broken_codes() {
        assert_eq!(parse_trace("fl=1\nloc=XX\ntls=TLSv1.3\n"), None);
        assert_eq!(parse_trace("loc=T1\n"), None);
        assert_eq!(parse_trace("loc=\n"), None);
        assert_eq!(parse_trace("loc=DEU\n"), None);
        assert_eq!(parse_trace("loc=12\n"), None);
        assert_eq!(parse_trace("ip=203.0.113.1\nh=1.1.1.1\n"), None);
        assert_eq!(parse_trace(""), None);
        assert_eq!(parse_trace("loc=de\r\nx=1\r\n"), Some(Country::DE));
        assert_eq!(parse_trace("Loc=DE\n"), None);
    }

    #[test]
    fn json_answers() {
        assert_eq!(parse_json(&fixture("country-is.json")), Some(Country::DE));
        assert_eq!(parse_json(&fixture("ipinfo.json")), Some(Country::DE));
        // `country` holds the name here, `country_code` the code.
        assert_eq!(parse_json(&fixture("ip-sb.json")), Some(Country::DE));
        assert_eq!(parse_json(&fixture("geojs.json")), Some(Country::DE));
        assert_eq!(parse_json(&fixture("ipwhois.json")), Some(Country::DE));
    }

    #[test]
    fn json_failures() {
        assert_eq!(parse_json(br#"{"success":false,"country_code":"DE"}"#), None);
        assert_eq!(parse_json(br#"{"ip":"1.2.3.4","country":"XX"}"#), None);
        assert_eq!(parse_json(br#"{"ip":"1.2.3.4"}"#), None);
        assert_eq!(parse_json(br#"{"country":"UK"}"#), Some(Country::GB));
        assert_eq!(parse_json(b"not json"), None);
        assert_eq!(parse_json(b""), None);
        assert_eq!(parse_json(br#"{"country":5}"#), None);
    }
}

#[cfg(test)]
mod network_tests {
    use super::*;
    use crate::test_server::TestServer;
    use wmpcw_core::HttpConfig;

    fn services(server: &TestServer, specs: &[(&str, Format)]) -> Vec<Service> {
        specs.iter().map(|(path, format)| Service { url: server.url(path), format: *format }).collect()
    }

    fn http_with_cache(dir: &std::path::Path) -> Http {
        Http::new(HttpConfig { cache_dir: Some(dir.to_path_buf()), ..HttpConfig::default() }).unwrap()
    }

    async fn server() -> TestServer {
        TestServer::start(|path, _| match path {
            "/trace-ok" => (
                200,
                std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/trace-cloudflare.txt")).unwrap(),
            ),
            "/trace-xx" => (200, b"ip=203.0.113.1\nloc=XX\n".to_vec()),
            "/json-ok" => (200, br#"{"ip":"203.0.113.1","country":"AT"}"#.to_vec()),
            "/json-t1" => (200, br#"{"ip":"203.0.113.1","country":"T1"}"#.to_vec()),
            "/slow-block" => (429, b"slow down".to_vec()),
            _ => (500, b"oops".to_vec()),
        })
        .await
    }

    #[tokio::test]
    async fn first_usable_answer_wins() {
        let dir = tempfile::tempdir().unwrap();
        let server = server().await;
        let http = http_with_cache(dir.path());
        let list = services(&server, &[("/trace-ok", Format::Trace), ("/json-ok", Format::Json)]);
        assert_eq!(query_services(&http, &list).await, Some(Country::DE));
        assert_eq!(server.hits("/json-ok"), 0, "the second service is not asked");
    }

    #[tokio::test]
    async fn failures_and_pseudo_codes_fall_through_to_the_next_service() {
        let dir = tempfile::tempdir().unwrap();
        let server = server().await;
        let http = http_with_cache(dir.path());
        let list = services(
            &server,
            &[
                ("/broken", Format::Trace),
                ("/trace-xx", Format::Trace),
                ("/json-t1", Format::Json),
                ("/json-ok", Format::Json),
            ],
        );
        assert_eq!(query_services(&http, &list).await, Some(Country::AT));
    }

    #[tokio::test]
    async fn a_blocked_service_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let server = server().await;
        let http = http_with_cache(dir.path());
        // The block (HTTP 429) cools down the whole host "127.0.0.1"; the next service is on another host name.
        let mut list = services(&server, &[("/slow-block", Format::Json), ("/json-ok", Format::Json)]);
        list[1].url = list[1].url.replace("127.0.0.1", "localhost");
        assert_eq!(query_services(&http, &list).await, Some(Country::AT));
    }

    #[tokio::test]
    async fn nothing_usable_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let server = server().await;
        let http = http_with_cache(dir.path());
        let list = services(&server, &[("/broken", Format::Trace), ("/trace-xx", Format::Trace)]);
        assert_eq!(query_services(&http, &list).await, None);
        assert_eq!(query_services(&http, &[]).await, None);
    }

    #[tokio::test]
    async fn the_answer_with_the_ip_address_never_reaches_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let server = server().await;
        let http = http_with_cache(dir.path());
        let list = services(&server, &[("/trace-ok", Format::Trace)]);
        assert_eq!(query_services(&http, &list).await, Some(Country::DE));
        let mut files = Vec::new();
        let mut stack = vec![dir.path().to_path_buf()];
        while let Some(path) = stack.pop() {
            for entry in std::fs::read_dir(&path).unwrap() {
                let entry = entry.unwrap().path();
                if entry.is_dir() { stack.push(entry) } else { files.push(entry) }
            }
        }
        for file in files {
            let bytes = std::fs::read(&file).unwrap();
            assert!(!bytes.windows(9).any(|w| w == b"203.0.113"), "IP address found in {}", file.display());
        }
    }
}
