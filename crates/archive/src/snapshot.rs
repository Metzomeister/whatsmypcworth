//! Judging what the archive answered when a captured page is replayed.

use crate::ArchiveError;
use crate::cdx::is_offline_page;
use regex::Regex;
use std::sync::LazyLock;
use wmpcw_core::Response;
use wmpcw_core::http::is_challenge_page;

/// Smaller than this is a stub, not a product page (real captures are tens of kilobytes).
pub(crate) const MIN_SNAPSHOT_BYTES: usize = 2048;

/// Only pages up to this size are searched for captcha / error words: a big page may legitimately
/// mention them (a reCAPTCHA on a newsletter form), a small one that does is a bot-wall stub.
const STUB_SCAN_BYTES: usize = 20_000;

static STUB_WORDS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)captcha|robot check|/errors/validateCaptcha|cf-challenge|access denied|px-captcha|areyouahuman")
        .map_err(|e| log::error!("archive: stub pattern does not compile: {e}"))
        .ok()
});

/// Host part of an address (`https://web.archive.org/x` -> `web.archive.org`), lower-case.
fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host);
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// Is `url` still on the archive (after the redirects `Http` followed)?
fn on_archive(url: &str, base_host: &str) -> bool {
    host_of(url).is_some_and(|h| h == base_host || h == "archive.org" || h.ends_with(".archive.org"))
}

/// Checks the answer to a replay request (`.../web/{timestamp}id_/{original}`).
///
/// * the offline page, 5xx -> [`ArchiveError::Unavailable`]; other non-2xx -> `Http(Status)`
///   (a missing capture is a 404);
/// * a final address off the archive, a body under [`MIN_SNAPSHOT_BYTES`], a block / challenge
///   page or a small page full of captcha words -> [`ArchiveError::Parse`].
pub(crate) fn check_snapshot(response: &Response, base_host: &str) -> Result<(), ArchiveError> {
    if is_offline_page(&response.body) {
        return Err(ArchiveError::Unavailable("the archive answered \"Temporarily Offline\"".into()));
    }
    if (500..600).contains(&response.status) {
        return Err(ArchiveError::Unavailable(format!("the archive answered HTTP {}", response.status)));
    }
    if !response.is_success() {
        return Err(ArchiveError::Http(wmpcw_core::HttpError::Status {
            status: response.status,
            url: response.url.clone(),
        }));
    }
    if !on_archive(&response.url, base_host) {
        return Err(ArchiveError::Parse(format!("the replay ended outside the archive ({})", response.url)));
    }
    let len = response.body.len();
    if len < MIN_SNAPSHOT_BYTES {
        return Err(ArchiveError::Parse(format!(
            "the archived page is only {len} bytes (less than {MIN_SNAPSHOT_BYTES}): a stub, not a product page"
        )));
    }
    if is_challenge_page(&response.body) {
        return Err(ArchiveError::Parse("the archived page is a block or challenge page".into()));
    }
    if len <= STUB_SCAN_BYTES
        && let Some(words) = STUB_WORDS.as_ref()
        && words.is_match(&String::from_utf8_lossy(&response.body))
    {
        return Err(ArchiveError::Parse("the archived page is a small captcha / access-denied page".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    const GEIZHALS: &[u8] = include_bytes!("../tests/fixtures/snapshot_geizhals_5600x_20210616_trimmed.html");
    const NEWEGG: &[u8] = include_bytes!("../tests/fixtures/snapshot_newegg_5600x_20210619_trimmed.html");
    const AMAZON_STUB: &[u8] = include_bytes!("../tests/fixtures/snapshot_amazon_captcha_stub.html");
    const OFFLINE: &[u8] = include_bytes!("../tests/fixtures/cdx_503_temporarily_offline.html");

    fn reply(status: u16, url: &str, body: &[u8]) -> Response {
        Response {
            status,
            url: url.into(),
            headers: Vec::new(),
            body: body.to_vec().into(),
            from_cache: false,
            fetched_at: SystemTime::now(),
        }
    }

    const URL: &str = "https://web.archive.org/web/20210616180826id_/https://geizhals.de/x-a1.html";

    #[test]
    fn real_pages_pass() {
        assert!(check_snapshot(&reply(200, URL, GEIZHALS), "web.archive.org").is_ok());
        assert!(check_snapshot(&reply(200, URL, NEWEGG), "web.archive.org").is_ok());
    }

    #[test]
    fn tiny_bodies_are_parse_errors() {
        for body in [&b""[..], b"<html></html>", &GEIZHALS[..2047]] {
            let r = check_snapshot(&reply(200, URL, body), "web.archive.org");
            assert!(matches!(r, Err(ArchiveError::Parse(_))), "{} bytes: {r:?}", body.len());
        }
        assert!(check_snapshot(&reply(200, URL, &GEIZHALS[..2048]), "web.archive.org").is_ok());
    }

    #[test]
    fn captcha_stubs_are_parse_errors() {
        let r = check_snapshot(&reply(200, URL, AMAZON_STUB), "web.archive.org");
        assert!(matches!(r, Err(ArchiveError::Parse(_))), "{r:?}");

        // A challenge page of normal size is caught by the shared marker list.
        let mut challenge = b"<html><head><title>Just a moment...</title></head><body>".to_vec();
        challenge.resize(5000, b' ');
        let r = check_snapshot(&reply(200, URL, &challenge), "web.archive.org");
        assert!(matches!(r, Err(ArchiveError::Parse(_))), "{r:?}");
    }

    #[test]
    fn a_big_page_may_mention_captchas() {
        let mut page = GEIZHALS.to_vec();
        page.extend_from_slice(b"<script>/* uses captcha for the newsletter form */</script>");
        assert!(page.len() > STUB_SCAN_BYTES);
        assert!(check_snapshot(&reply(200, URL, &page), "web.archive.org").is_ok());
    }

    #[test]
    fn the_offline_page_and_server_errors_are_unavailable() {
        for (status, body) in [(503, OFFLINE), (200, OFFLINE), (502, &b"bad gateway"[..]), (504, &b""[..])] {
            let r = check_snapshot(&reply(status, URL, body), "web.archive.org");
            assert!(matches!(r, Err(ArchiveError::Unavailable(_))), "{status}: {r:?}");
        }
    }

    #[test]
    fn a_product_page_that_says_temporarily_offline_is_still_a_page() {
        // Only the archive's own offline page (by its title) means "archive unavailable".
        let mut page =
            b"<html><head><title>Shop</title></head><body><p>Our partner shop is temporarily offline.</p>".to_vec();
        page.extend_from_slice(GEIZHALS);
        assert!(check_snapshot(&reply(200, URL, &page), "web.archive.org").is_ok());
    }

    #[test]
    fn other_statuses_are_http_errors() {
        let r = check_snapshot(&reply(404, URL, b"not found"), "web.archive.org");
        assert!(matches!(r, Err(ArchiveError::Http(wmpcw_core::HttpError::Status { status: 404, .. }))), "{r:?}");
    }

    #[test]
    fn a_replay_that_left_the_archive_is_rejected() {
        let r = check_snapshot(&reply(200, "https://geizhals.de/x-a1.html", GEIZHALS), "web.archive.org");
        assert!(matches!(r, Err(ArchiveError::Parse(_))), "{r:?}");
        assert!(
            check_snapshot(&reply(200, "https://web.archive.org:443/web/1id_/x", GEIZHALS), "web.archive.org").is_ok()
        );
        assert!(check_snapshot(&reply(200, "https://archive.org/web/1id_/x", GEIZHALS), "web.archive.org").is_ok());
    }

    #[test]
    fn host_parsing() {
        assert_eq!(host_of("https://Web.Archive.org/web/1/x").as_deref(), Some("web.archive.org"));
        assert_eq!(host_of("http://127.0.0.1:8080/a").as_deref(), Some("127.0.0.1"));
        assert_eq!(host_of("https://u:p@h.de?x").as_deref(), Some("h.de"));
        assert_eq!(host_of("no scheme"), None);
    }
}
