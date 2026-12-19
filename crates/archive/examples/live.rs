//! Live check of the Wayback access (needs network; archive.org is slow and sometimes flaky).
//!
//! ```text
//! cargo run -p wmpcw-archive --example live -- <url> <YYYY-MM-DD> [--no-fetch]
//! ```
//!
//! Lists the captures within 45 days of the date, shows the nearest one, downloads it and prints
//! what `wmpcw_core::extract::extract_generic` finds in it. Requests: one index query and one
//! playback (`nearest` reuses the cached index answer); both are cached in the application's cache
//! directory, so a second run costs nothing.

use std::time::Instant;
use wmpcw_archive::{ArchiveError, Wayback};
use wmpcw_core::{Http, HttpConfig};
use wmpcw_model::Date;

const WINDOW_DAYS: u32 = 45;

fn usage() -> ! {
    eprintln!("usage: live <url> <YYYY-MM-DD> [--no-fetch]");
    std::process::exit(2)
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(url), Some(day)) = (args.next(), args.next()) else { usage() };
    let no_fetch = args.next().as_deref() == Some("--no-fetch");
    let Ok(date) = day.parse::<Date>() else { usage() };

    let cache_dir = wmpcw_core::paths::cache_dir();
    let http = match Http::new(HttpConfig { cache_dir, ..HttpConfig::default() }) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("cannot create the client: {e}");
            std::process::exit(1)
        }
    };
    let wayback = Wayback::new(http.clone());

    println!("url   : {url}");
    println!("date  : {date}  (window +-{WINDOW_DAYS} days)");

    let started = Instant::now();
    let from = date.saturating_sub(jiff::Span::new().days(WINDOW_DAYS));
    let to = date.saturating_add(jiff::Span::new().days(WINDOW_DAYS));
    let captures = match wayback.captures(&url, from, to).await {
        Ok(c) => c,
        Err(e) => return report_error("captures", &e, &http),
    };
    println!("\n{} captures ({:?}):", captures.len(), started.elapsed());
    for c in &captures {
        let delta = c.date.since(date).map(|s| s.get_days()).unwrap_or(0);
        println!("  {}  {:+4} d  {}  {}", c.timestamp, delta, c.mime, c.original);
    }

    let started = Instant::now();
    let nearest = match wayback.nearest(&url, date, WINDOW_DAYS, WINDOW_DAYS).await {
        Ok(n) => n,
        Err(e) => return report_error("nearest", &e, &http),
    };
    let Some(nearest) = nearest else {
        println!("\nnearest: nothing archived in the window ({:?})", started.elapsed());
        return print_stats(&http);
    };
    let delta = nearest.date.since(date).map(|s| s.get_days()).unwrap_or(0);
    println!("\nnearest: {} ({delta:+} days) ({:?})", nearest.timestamp, started.elapsed());
    println!("view   : {}", nearest.view_url());
    println!("raw    : {}", nearest.raw_url());
    if no_fetch {
        return print_stats(&http);
    }

    let started = Instant::now();
    let page = match wayback.fetch(&nearest).await {
        Ok(p) => p,
        Err(e) => return report_error("fetch", &e, &http),
    };
    let elapsed = started.elapsed();
    let r = &page.response;
    let (encoding, source) = r.charset();
    println!(
        "\nfetched: HTTP {} {} bytes, charset {} (from {source}), from cache: {} ({elapsed:?})",
        r.status,
        r.body.len(),
        encoding.name(),
        r.from_cache
    );
    if let Some(when) = r.header("memento-datetime") {
        println!("memento-datetime: {when}");
    }
    let text = r.text();
    let started = Instant::now();
    match wmpcw_core::extract::extract_generic(&text) {
        Some(found) => println!("extract: {found:?} ({:?})", started.elapsed()),
        None => println!("extract: no price found ({:?})", started.elapsed()),
    }
    print_stats(&http);
}

fn report_error(step: &str, error: &ArchiveError, http: &Http) {
    let kind = match error {
        ArchiveError::Unavailable(_) => "UNAVAILABLE",
        ArchiveError::Parse(_) => "PARSE",
        ArchiveError::Http(_) => "HTTP",
    };
    println!("\n{step}: {kind}: {error}");
    print_stats(http);
    std::process::exit(1)
}

fn print_stats(http: &Http) {
    let s = http.stats();
    println!(
        "\nstats: network {} / cache hits {} / refused (blocked) {} / {} bytes downloaded",
        s.network_requests, s.cache_hits, s.refused_blocked, s.bytes_downloaded
    );
}
