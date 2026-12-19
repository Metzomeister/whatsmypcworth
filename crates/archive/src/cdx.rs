//! Pure helpers for the CDX index: building query addresses, reading the JSON table, choosing the
//! nearest capture. Nothing here touches the network, so all of it is tested against saved answers.

use crate::{ArchiveError, Capture};
use jiff::ToSpan;
use std::time::Duration;
use wmpcw_core::Response;
use wmpcw_model::Date;

/// Columns requested from the index (`fl=`); the answer's header row is checked against them.
pub(crate) const CDX_FIELDS: &str = "timestamp,original,statuscode,mimetype";

/// Windows ending within this many days of today may still gain captures, so their answer is
/// only cached briefly.
const FRESH_WINDOW_DAYS: i64 = 14;
/// Cache lifetime of the index answer for a window that lies in the past (architecture: CDX 30 days).
const CDX_CACHE_LONG: Duration = Duration::from_secs(30 * 24 * 3600);
/// Cache lifetime for a window that reaches into the last two weeks.
const CDX_CACHE_SHORT: Duration = Duration::from_secs(6 * 3600);

/// The Wayback Machine starts in 1996; nothing earlier can exist, and the index wants four digits.
pub(crate) fn earliest_date() -> Date {
    Date::constant(1996, 1, 1)
}

fn latest_date() -> Date {
    Date::constant(9999, 12, 31)
}

/// `YYYYMMDD` as the index wants it, clamped into the years the index can express.
pub(crate) fn cdx_day(date: Date) -> String {
    let date = date.clamp(earliest_date(), latest_date());
    format!("{:04}{:02}{:02}", date.year(), date.month(), date.day())
}

/// How long the index answer for the window ending on `to` may be cached, seen from `today`.
pub(crate) fn cdx_cache_ttl(to: Date, today: Date) -> Duration {
    match today.checked_sub(FRESH_WINDOW_DAYS.days()) {
        Ok(limit) if to < limit => CDX_CACHE_LONG,
        _ => CDX_CACHE_SHORT,
    }
}

/// `date` shifted by `days` (negative = earlier); saturates at the ends of the calendar.
///
/// `jiff`'s `days()` panics beyond its span limits (about +-7.3 million days), and callers may
/// pass any `u32` window, so the span is built with `try_days`.
pub(crate) fn shift_days(date: Date, days: i64) -> Date {
    let moved = jiff::Span::new().try_days(days).and_then(|span| date.checked_add(span));
    match moved {
        Ok(d) => d,
        Err(_) if days < 0 => Date::MIN,
        Err(_) => Date::MAX,
    }
}

/// Everything after the scheme (and before any `#fragment`) of a product address, lower-casing
/// nothing but the host.
///
/// `https://www.Newegg.com/p/X?a=1#top` becomes `("www.newegg.com", "/p/X?a=1")`.
fn split_address(url: &str) -> (String, String) {
    let mut rest = url.trim();
    if let Some(i) = rest.find('#') {
        rest = &rest[..i];
    }
    let lower = rest.to_ascii_lowercase();
    for scheme in ["https://", "http://", "//"] {
        if lower.starts_with(scheme) {
            rest = &rest[scheme.len()..];
            break;
        }
    }
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(end);
    (host.to_ascii_lowercase(), path.to_string())
}

/// The address to ask the index for: scheme and fragment dropped, host lower-cased, the rest
/// unchanged. `None` when there is no host.
///
/// One form is enough for both host forms: the index folds `www.` (and http/https, and case)
/// into one key, verified live - `newegg.com/...` returned the `https://www.newegg.com/...`
/// captures and `amazon.com/dp/X` those of `https://www.amazon.com/dp/X`. Asking the other
/// `www.` form as well would only repeat the same 1-30 s query.
pub(crate) fn index_address(url: &str) -> Option<String> {
    let (host, path) = split_address(url);
    (!host.is_empty()).then(|| format!("{host}{path}"))
}

/// Percent-encodes everything but the unreserved characters, so the whole address survives as one
/// query value (`?`, `&`, `=` inside the address included).
pub(crate) fn percent_encode(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len() + 8);
    for &b in text.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0x0f)]));
        }
    }
    out
}

/// How an address is matched by the index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Match {
    /// Exactly this address (modulo the index's own normalisation).
    Exact,
    /// Every address starting with this text; `limit` rows at most.
    Prefix { limit: usize },
}

/// The index query for one address form.
pub(crate) fn cdx_query_url(base: &str, address: &str, from: Date, to: Date, how: Match) -> String {
    let mut url = format!(
        "{base}/cdx/search/cdx?url={}&from={}&to={}&output=json&fl={CDX_FIELDS}&filter=statuscode:200",
        percent_encode(address),
        cdx_day(from),
        cdx_day(to),
    );
    match how {
        // One row per capture day. Not for prefix queries: there neighbouring rows may belong to
        // different addresses and would swallow each other.
        Match::Exact => url.push_str("&collapse=timestamp:8"),
        Match::Prefix { limit } => {
            url.push_str("&matchType=prefix&limit=");
            url.push_str(&limit.to_string());
        }
    }
    url
}

/// Is this the archive's own "Temporarily Offline" page (seen with 503)?
///
/// Matched on the page title `Internet Archive: Temporarily Offline` near the start, not on the
/// bare words: the same check runs on replayed product pages, and a shop page may well say
/// "temporarily offline" about itself without the archive being down.
pub(crate) fn is_offline_page(body: &[u8]) -> bool {
    const TITLE: &[u8] = b"internet archive: temporarily offline";
    let head = body.get(..body.len().min(2048)).unwrap_or(body);
    head.windows(TITLE.len()).any(|w| w.eq_ignore_ascii_case(TITLE))
}

/// Turns the answer to an index query into a verdict: the body to parse, or the right error.
///
/// 5xx and the offline page mean "unavailable"; any other non-2xx answer is an HTTP error.
pub(crate) fn check_cdx_response(response: &Response) -> Result<&[u8], ArchiveError> {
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
    Ok(&response.body[..])
}

/// Reads a `timestamp` like `20210616180826` into its day. Only the shape is checked here
/// (14 ASCII digits and a real calendar day); the time of day is kept as text.
fn day_of_timestamp(timestamp: &str) -> Option<Date> {
    if timestamp.len() != 14 || !timestamp.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let year: i16 = timestamp.get(0..4)?.parse().ok()?;
    let month: i8 = timestamp.get(4..6)?.parse().ok()?;
    let day: i8 = timestamp.get(6..8)?.parse().ok()?;
    Date::new(year, month, day).ok()
}

/// Reads the JSON table the index returns for `output=json`: a header row, then one row per
/// capture. `[]` (nothing archived) gives an empty list.
///
/// Only status-200 HTML rows whose day lies in `from..=to` are kept; rows that are too short or
/// have a malformed timestamp are skipped (and counted in the log). The result is ascending by
/// time. With `per_address` false at most one capture per day is kept (the earliest of that day);
/// with it true one per day and address.
pub(crate) fn parse_cdx(body: &[u8], from: Date, to: Date, per_address: bool) -> Result<Vec<Capture>, ArchiveError> {
    let text = std::str::from_utf8(body).map_err(|_| ArchiveError::Parse("the index answer is not UTF-8".into()))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(ArchiveError::Parse("the index answer is empty (no JSON table)".into()));
    }
    let rows: Vec<Vec<String>> = serde_json::from_str(trimmed).map_err(|e| {
        let what = if trimmed.starts_with('<') { "an HTML page instead of the JSON table" } else { "no JSON table" };
        ArchiveError::Parse(format!("the index answer is {what}: {e}"))
    })?;
    let Some((header, data)) = rows.split_first() else {
        return Ok(Vec::new());
    };
    let column = |name: &str| header.iter().position(|h| h == name);
    let (Some(c_ts), Some(c_orig), Some(c_status), Some(c_mime)) =
        (column("timestamp"), column("original"), column("statuscode"), column("mimetype"))
    else {
        return Err(ArchiveError::Parse(format!(
            "the index header row {header:?} lacks one of {CDX_FIELDS} (or the header row is missing)"
        )));
    };
    let mut skipped = 0usize;
    let mut found: Vec<Capture> = Vec::with_capacity(data.len());
    for row in data {
        let (Some(timestamp), Some(original), Some(status), Some(mime)) =
            (row.get(c_ts), row.get(c_orig), row.get(c_status), row.get(c_mime))
        else {
            // `[]` and resume-key rows end up here; they carry no capture.
            skipped += 1;
            continue;
        };
        let Some(date) = day_of_timestamp(timestamp) else {
            skipped += 1;
            continue;
        };
        // A status of `-` (revisit records) is simply not a 200.
        if status.trim() != "200" || !is_html_mime(mime) || original.is_empty() || date < from || date > to {
            continue;
        }
        found.push(Capture {
            timestamp: timestamp.clone(),
            date,
            original: original.clone(),
            status: 200,
            mime: mime.clone(),
        });
    }
    if skipped > 0 {
        log::debug!("cdx: skipped {skipped} rows without a usable capture");
    }
    if found.is_empty() && !data.is_empty() && skipped == data.len() {
        return Err(ArchiveError::Parse("none of the index rows has a valid timestamp".into()));
    }
    found.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then_with(|| a.original.cmp(&b.original)));
    if per_address {
        // One per day and address; two addresses captured on one day interleave in time order.
        let mut seen = std::collections::HashSet::new();
        found.retain(|c| seen.insert((c.date, c.original.clone())));
    } else {
        // One per day: the earliest of the day (sorted ascending, so neighbours).
        found.dedup_by(|later, earlier| later.date == earlier.date);
    }
    Ok(found)
}

fn is_html_mime(mime: &str) -> bool {
    let mime = mime.to_ascii_lowercase();
    mime.contains("html")
}

/// The capture closest to `date` (by calendar days) among those at most `before` days earlier and
/// `after` days later. Ties prefer the earlier capture.
pub(crate) fn pick_nearest(captures: &[Capture], date: Date, before: u32, after: u32) -> Option<&Capture> {
    let mut best: Option<(i64, &Capture)> = None;
    for capture in captures {
        let Ok(span) = capture.date.since(date) else { continue };
        let delta = i64::from(span.get_days()); // negative = before `date`
        let allowed = delta.unsigned_abs() <= u64::from(if delta < 0 { before } else { after });
        if !allowed {
            continue;
        }
        let better = match &best {
            None => true,
            Some((best_delta, best_capture)) => {
                let (a, b) = (delta.abs(), best_delta.abs());
                a < b || (a == b && capture.timestamp < best_capture.timestamp)
            }
        };
        if better {
            best = Some((delta, capture));
        }
    }
    best.map(|(_, c)| c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    const PM30D: &[u8] = include_bytes!("../tests/fixtures/cdx_geizhals_5600x_pm30d.json");
    const OFFLINE: &[u8] = include_bytes!("../tests/fixtures/cdx_503_temporarily_offline.html");
    const NO_STATUS_COLUMNS: &[u8] = include_bytes!("../tests/fixtures/cdx_newegg_mx500_slug_lc.json");
    const RESUME_KEY: &[u8] = include_bytes!("../tests/fixtures/cdx_show_resume_key.json");
    const EMPTY: &[u8] = include_bytes!("../tests/fixtures/cdx_empty.json");
    /// Answers to the exact contract query (+-45 days around 2021-06-18), saved live on 2026-12-19.
    const LIVE_GEIZHALS: &[u8] = include_bytes!("../tests/fixtures/cdx_geizhals_5600x_pm45d_live.json");
    const LIVE_NEWEGG: &[u8] = include_bytes!("../tests/fixtures/cdx_newegg_5600x_pm45d_live.json");

    fn d(y: i16, m: i8, day: i8) -> Date {
        Date::new(y, m, day).unwrap()
    }

    fn cap(timestamp: &str, original: &str) -> Capture {
        Capture {
            timestamp: timestamp.into(),
            date: day_of_timestamp(timestamp).unwrap(),
            original: original.into(),
            status: 200,
            mime: "text/html".into(),
        }
    }

    fn response(status: u16, body: &[u8]) -> Response {
        Response {
            status,
            url: "https://web.archive.org/cdx/search/cdx".into(),
            headers: Vec::new(),
            body: body.to_vec().into(),
            from_cache: false,
            fetched_at: SystemTime::now(),
        }
    }

    #[test]
    fn rows_of_a_real_answer_are_read() {
        let got = parse_cdx(PM30D, d(2021, 5, 19), d(2021, 7, 18), false).unwrap();
        // 10 rows in the file, two of them on 2021-06-30 -> 9 days.
        assert_eq!(got.len(), 9);
        let first = &got[0];
        assert_eq!(first.timestamp, "20210530215544");
        assert_eq!(first.date, d(2021, 5, 30));
        assert_eq!(first.original, "https://geizhals.de/amd-ryzen-5-5600x-100-100000065box-a2392524.html");
        assert_eq!(first.status, 200);
        assert_eq!(first.mime, "text/html");
        assert!(got.windows(2).all(|w| w[0].timestamp < w[1].timestamp), "ascending");
    }

    #[test]
    fn one_capture_per_day_keeps_the_earliest() {
        let got = parse_cdx(PM30D, d(2021, 5, 19), d(2021, 7, 18), false).unwrap();
        let on_the_30th: Vec<_> = got.iter().filter(|c| c.date == d(2021, 6, 30)).collect();
        assert_eq!(on_the_30th.len(), 1);
        assert_eq!(on_the_30th[0].timestamp, "20210630200129");
    }

    #[test]
    fn the_window_is_inclusive_at_both_ends_and_filters_locally() {
        let exact = parse_cdx(PM30D, d(2021, 5, 30), d(2021, 7, 16), false).unwrap();
        assert_eq!(exact.first().unwrap().date, d(2021, 5, 30));
        assert_eq!(exact.last().unwrap().date, d(2021, 7, 16));
        let inner = parse_cdx(PM30D, d(2021, 5, 31), d(2021, 7, 15), false).unwrap();
        assert_eq!(inner.first().unwrap().date, d(2021, 6, 2));
        assert_eq!(inner.last().unwrap().date, d(2021, 7, 9));
        assert!(parse_cdx(PM30D, d(2021, 7, 17), d(2021, 8, 1), false).unwrap().is_empty());
    }

    #[test]
    fn empty_table_means_nothing_archived() {
        assert!(parse_cdx(EMPTY, d(2021, 1, 1), d(2021, 12, 31), false).unwrap().is_empty());
        assert!(parse_cdx(b" [ ] \n", d(2021, 1, 1), d(2021, 12, 31), false).unwrap().is_empty());
        // Header only.
        let header_only = br#"[["timestamp","original","statuscode","mimetype"]]"#;
        assert!(parse_cdx(header_only, d(2021, 1, 1), d(2021, 12, 31), false).unwrap().is_empty());
    }

    #[test]
    fn a_table_without_the_requested_columns_is_a_parse_error() {
        let err = parse_cdx(NO_STATUS_COLUMNS, d(2021, 1, 1), d(2021, 12, 31), false).unwrap_err();
        assert!(matches!(err, ArchiveError::Parse(_)), "{err:?}");
    }

    #[test]
    fn resume_key_rows_are_not_captures() {
        // A table with only a `timestamp` column, an empty row and a resume key: not what we asked for.
        let got = parse_cdx(RESUME_KEY, d(2020, 1, 1), d(2021, 1, 1), false);
        assert!(matches!(&got, Err(ArchiveError::Parse(m)) if m.contains("header row")), "{got:?}");

        // With the columns we ask for, the empty row and the resume key are skipped, not errors.
        let table = br#"[["timestamp","original","statuscode","mimetype"],
            ["20201113024135","https://a.de/p","200","text/html"],
            [],
            ["eJwVw0EKgCAUBNCrtA36NX9SoeMYSgZaUC2s04cPXojDFvcv"]]"#;
        let got = parse_cdx(table, d(2020, 1, 1), d(2021, 1, 1), false).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].timestamp, "20201113024135");
    }

    #[test]
    fn odd_but_real_original_values_are_kept_byte_for_byte() {
        // Seen in verified answers: a bare trailing `?`, an escaped quote in a query, upper-case slugs.
        let table = br#"[["timestamp","original","statuscode","mimetype"],
            ["20210601000000","https://www.newegg.com/crucial-mx500-1tb/p/N82E16820156174?","200","text/html"],
            ["20210602000000","https://geizhals.de/x-a2501839.html?hloc=de&hloc=at%22,","200","Text/HTML"],
            ["20210603000000","https://www.newegg.com/Crucial-MX500-1TB/p/N82E16820156174","200","text/html"]]"#;
        let got = parse_cdx(table, d(2021, 6, 1), d(2021, 6, 3), false).unwrap();
        let originals: Vec<_> = got.iter().map(|c| c.original.as_str()).collect();
        assert_eq!(
            originals,
            [
                "https://www.newegg.com/crucial-mx500-1tb/p/N82E16820156174?",
                "https://geizhals.de/x-a2501839.html?hloc=de&hloc=at%22,",
                "https://www.newegg.com/Crucial-MX500-1TB/p/N82E16820156174",
            ]
        );
    }

    #[test]
    fn non_json_answers_are_parse_errors() {
        for body in [&b""[..], b"   ", b"<html>nope</html>", b"{\"a\":1}", b"[[1,2]]", b"\xff\xfe"] {
            let r = parse_cdx(body, d(2021, 1, 1), d(2021, 12, 31), false);
            assert!(matches!(r, Err(ArchiveError::Parse(_))), "{:?} -> {r:?}", String::from_utf8_lossy(body));
        }
    }

    #[test]
    fn rows_that_are_not_status_200_html_are_dropped() {
        let table = br#"[["timestamp","original","statuscode","mimetype"],
            ["20210601000000","https://a.de/x","301","text/html"],
            ["20210602000000","https://a.de/x","200","image/png"],
            ["20210603000000","https://a.de/x","-","warc/revisit"],
            ["2021060300","https://a.de/x","200","text/html"],
            ["20210231000000","https://a.de/x","200","text/html"],
            ["20210604000000","https://a.de/x","200","text/html"],
            ["20210605000000","https://a.de/x","200","application/xhtml+xml"]]"#;
        let got = parse_cdx(table, d(2021, 1, 1), d(2021, 12, 31), false).unwrap();
        let days: Vec<_> = got.iter().map(|c| c.timestamp.as_str()).collect();
        assert_eq!(days, ["20210604000000", "20210605000000"]);
    }

    #[test]
    fn columns_are_found_by_name_not_position() {
        let table = br#"[["mimetype","statuscode","original","timestamp"],
            ["text/html","200","https://a.de/p","20210601120000"]]"#;
        let got = parse_cdx(table, d(2021, 6, 1), d(2021, 6, 1), false).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].original, "https://a.de/p");
        assert_eq!(got[0].date, d(2021, 6, 1));
    }

    #[test]
    fn prefix_results_keep_one_row_per_day_and_address() {
        let table = br#"[["timestamp","original","statuscode","mimetype"],
            ["20210601010000","https://a.de/p/1-x","200","text/html"],
            ["20210601020000","https://a.de/p/2-y","200","text/html"],
            ["20210601030000","https://a.de/p/1-x","200","text/html"],
            ["20210602030000","https://a.de/p/1-x","200","text/html"]]"#;
        let by_address = parse_cdx(table, d(2021, 6, 1), d(2021, 6, 30), true).unwrap();
        let got: Vec<_> = by_address.iter().map(|c| c.timestamp.as_str()).collect();
        assert_eq!(got, ["20210601010000", "20210601020000", "20210602030000"]);
        let by_day = parse_cdx(table, d(2021, 6, 1), d(2021, 6, 30), false).unwrap();
        assert_eq!(by_day.len(), 2);
    }

    #[test]
    fn www_and_scheme_handling() {
        assert_eq!(
            index_address("https://www.newegg.com/p/N82E1?Item=1#x").as_deref(),
            Some("www.newegg.com/p/N82E1?Item=1")
        );
        assert_eq!(index_address("geizhals.de/x-a1.html").as_deref(), Some("geizhals.de/x-a1.html"));
        assert_eq!(index_address("HTTP://Geizhals.DE/X-a1.html").as_deref(), Some("geizhals.de/X-a1.html"));
        assert_eq!(index_address("//www.example.co.uk/a").as_deref(), Some("www.example.co.uk/a"));
        assert_eq!(index_address(" https://m.newegg.com/p/1 ").as_deref(), Some("m.newegg.com/p/1"));
        assert_eq!(
            index_address("https://kakaku.com/item/K0001/?lid=a").as_deref(),
            Some("kakaku.com/item/K0001/?lid=a")
        );
        assert_eq!(index_address("https://ä.example/ü").as_deref(), Some("ä.example/ü"));
        assert_eq!(index_address("   "), None);
        assert_eq!(index_address("https://"), None);
        assert_eq!(index_address("https://#frag"), None);
    }

    #[test]
    fn query_url_is_the_contract_template() {
        let url = cdx_query_url(
            "https://web.archive.org",
            "www.newegg.com/p/N82E16820156174?Item=1&x=y z",
            d(2021, 5, 19),
            d(2021, 7, 18),
            Match::Exact,
        );
        assert_eq!(
            url,
            "https://web.archive.org/cdx/search/cdx?url=www.newegg.com%2Fp%2FN82E16820156174%3FItem%3D1%26x%3Dy%20z\
             &from=20210519&to=20210718&output=json&fl=timestamp,original,statuscode,mimetype\
             &filter=statuscode:200&collapse=timestamp:8"
        );
        let prefix = cdx_query_url(
            "https://web.archive.org",
            "geizhals.de/amd-ryzen",
            d(2021, 1, 1),
            d(2021, 12, 31),
            Match::Prefix { limit: 20 },
        );
        assert!(prefix.ends_with("&filter=statuscode:200&matchType=prefix&limit=20"), "{prefix}");
        assert!(!prefix.contains("collapse"));
    }

    #[test]
    fn dates_are_clamped_into_what_the_index_can_express() {
        assert_eq!(cdx_day(d(2021, 6, 18)), "20210618");
        assert_eq!(cdx_day(d(1980, 3, 4)), "19960101");
        assert_eq!(cdx_day(Date::MAX), "99991231");
        assert_eq!(shift_days(d(2021, 3, 1), -1), d(2021, 2, 28));
        assert_eq!(shift_days(d(2020, 3, 1), -1), d(2020, 2, 29));
        assert_eq!(shift_days(Date::MIN, -5), Date::MIN);
        assert_eq!(shift_days(Date::MAX, 5), Date::MAX);
        // Windows far beyond jiff's span limits saturate instead of panicking.
        assert_eq!(shift_days(d(2021, 6, 18), -i64::from(u32::MAX)), Date::MIN);
        assert_eq!(shift_days(d(2021, 6, 18), i64::from(u32::MAX)), Date::MAX);
        assert_eq!(shift_days(d(2021, 6, 18), i64::MIN), Date::MIN);
    }

    #[test]
    fn percent_encoding_is_utf8_aware() {
        assert_eq!(percent_encode("a-b_c.d~e"), "a-b_c.d~e");
        assert_eq!(percent_encode("a/b?c=d&e"), "a%2Fb%3Fc%3Dd%26e");
        assert_eq!(percent_encode("ä"), "%C3%A4");
    }

    #[test]
    fn recent_windows_are_cached_briefly() {
        let today = d(2026, 12, 19);
        assert_eq!(cdx_cache_ttl(d(2021, 6, 18), today), CDX_CACHE_LONG);
        assert_eq!(cdx_cache_ttl(d(2026, 12, 4), today), CDX_CACHE_LONG);
        assert_eq!(cdx_cache_ttl(d(2026, 12, 5), today), CDX_CACHE_SHORT);
        assert_eq!(cdx_cache_ttl(d(2027, 1, 30), today), CDX_CACHE_SHORT);
    }

    #[test]
    fn live_answers_to_the_contract_query_parse() {
        let (from, day, to) = (d(2021, 5, 4), d(2021, 6, 18), d(2021, 8, 2));
        let geizhals = parse_cdx(LIVE_GEIZHALS, from, to, false).unwrap();
        assert_eq!(geizhals.len(), 14);
        assert_eq!(geizhals[0].timestamp, "20210509214250");
        assert_eq!(geizhals[13].timestamp, "20210730041647");
        // -2 days beats +5 days.
        assert_eq!(pick_nearest(&geizhals, day, 45, 45).unwrap().timestamp, "20210616180826");

        let newegg = parse_cdx(LIVE_NEWEGG, from, to, false).unwrap();
        assert_eq!(newegg.len(), 12);
        // +1 day beats -2 days; the original keeps its `www.`.
        let nearest = pick_nearest(&newegg, day, 45, 45).unwrap();
        assert_eq!(nearest.timestamp, "20210619180255");
        assert_eq!(
            nearest.raw_url(),
            "https://web.archive.org/web/20210619180255id_/https://www.newegg.com/amd-ryzen-5-5600x/p/N82E16819113666"
        );
        // A bare trailing `?` is kept byte for byte.
        let odd = newegg.iter().find(|c| c.timestamp == "20210719105305").unwrap();
        assert_eq!(odd.original, "https://www.newegg.com/amd-ryzen-5-5600x/p/N82E16819113666?");
        // Only the days before the date allowed: the -2 day capture.
        assert_eq!(pick_nearest(&newegg, day, 45, 0).unwrap().timestamp, "20210616193903");
        // A gap: nothing within +-10 days of 2021-07-09 (captures on 06-29 and 07-19).
        assert!(pick_nearest(&newegg, d(2021, 7, 9), 9, 9).is_none());
    }

    #[test]
    fn nearest_picks_the_closest_day() {
        let got = parse_cdx(PM30D, d(2021, 5, 19), d(2021, 7, 18), false).unwrap();
        // 2021-06-18: 06-16 is 2 days before, 06-23 is 5 after.
        let n = pick_nearest(&got, d(2021, 6, 18), 30, 30).unwrap();
        assert_eq!(n.timestamp, "20210616180826");
        // 2021-06-20: 06-16 is 4 before, 06-23 is 3 after.
        assert_eq!(pick_nearest(&got, d(2021, 6, 20), 30, 30).unwrap().date, d(2021, 6, 23));
    }

    #[test]
    fn nearest_tie_prefers_the_earlier_capture() {
        let caps = [cap("20210610120000", "https://a.de/p"), cap("20210614120000", "https://a.de/p")];
        // 2021-06-12 is 2 days from both.
        let n = pick_nearest(&caps, d(2021, 6, 12), 10, 10).unwrap();
        assert_eq!(n.timestamp, "20210610120000");
        // The order of the input does not matter.
        let reversed = [caps[1].clone(), caps[0].clone()];
        assert_eq!(pick_nearest(&reversed, d(2021, 6, 12), 10, 10).unwrap().timestamp, "20210610120000");
        // A tie where only the later one is allowed.
        assert_eq!(pick_nearest(&caps, d(2021, 6, 12), 1, 10).unwrap().timestamp, "20210614120000");
    }

    #[test]
    fn nearest_respects_the_window_edges_asymmetrically() {
        let caps = [cap("20210601000000", "https://a.de/p"), cap("20210625000000", "https://a.de/p")];
        let day = d(2021, 6, 18);
        // before: 17 days, after: 7 days
        assert!(pick_nearest(&caps, day, 16, 6).is_none());
        assert_eq!(pick_nearest(&caps, day, 17, 6).unwrap().date, d(2021, 6, 1));
        assert_eq!(pick_nearest(&caps, day, 16, 7).unwrap().date, d(2021, 6, 25));
        // both allowed: the later one is nearer
        assert_eq!(pick_nearest(&caps, day, 17, 7).unwrap().date, d(2021, 6, 25));
        // zero-width window: only the day itself
        assert!(pick_nearest(&caps, day, 0, 0).is_none());
        assert_eq!(pick_nearest(&caps, d(2021, 6, 25), 0, 0).unwrap().date, d(2021, 6, 25));
        assert!(pick_nearest(&[], day, 100, 100).is_none());
    }

    #[test]
    fn the_offline_page_is_unavailable_whatever_the_status() {
        for status in [503, 200, 502] {
            let resp = response(status, OFFLINE);
            let r = check_cdx_response(&resp);
            assert!(matches!(r, Err(ArchiveError::Unavailable(_))), "{status}: {r:?}");
        }
        assert!(matches!(check_cdx_response(&response(504, b"gateway timeout")), Err(ArchiveError::Unavailable(_))));
        assert!(matches!(check_cdx_response(&response(404, b"nope")), Err(ArchiveError::Http(_))));
        assert_eq!(check_cdx_response(&response(200, PM30D)).unwrap(), PM30D);
    }
}
