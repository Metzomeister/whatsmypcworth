//! Fetches one URL through `Http` and prints what came back.
//!
//! ```text
//! cargo run -p wmpcw-core --example fetch -- <url> [--cache] [--charset <label>] [--no-redirects] [--asset] [--extract]
//! ```
//!
//! `--extract` also runs the generic product/price extractor on the decoded page.
//! The application's real block list is always honoured (a host the app is keeping away from
//! is not contacted). `--cache` also caches the answer for 6 hours in the application's cache
//! directory; without it no response is stored. Exactly one request is made (no retry).

use std::time::{Duration, Instant};
use wmpcw_core::{Http, HttpConfig, HttpError, Request};

fn usage() -> ! {
    eprintln!("usage: fetch <url> [--cache] [--charset <label>] [--no-redirects] [--asset] [--extract]");
    std::process::exit(2)
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut args = std::env::args().skip(1);
    let mut url = None;
    let mut use_cache = false;
    let mut charset = None;
    let mut no_redirects = false;
    let mut asset = false;
    let mut extract = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--cache" => use_cache = true,
            "--charset" => charset = Some(args.next().unwrap_or_else(|| usage())),
            "--no-redirects" => no_redirects = true,
            "--asset" => asset = true,
            "--extract" => extract = true,
            "-h" | "--help" => usage(),
            _ if url.is_none() => url = Some(arg),
            _ => usage(),
        }
    }
    let Some(url) = url else { usage() };

    // Always the real directory: its blocked.json keeps this tool away from hosts in a cool-down.
    // Responses are only stored when the request asks for it (`--cache`).
    let cache_dir = wmpcw_core::paths::cache_dir();
    let http = match Http::new(HttpConfig { cache_dir: cache_dir.clone(), ..HttpConfig::default() }) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("cannot create the client: {e}");
            std::process::exit(1)
        }
    };
    if let Some(dir) = &cache_dir {
        println!("cache dir : {}", dir.display());
    }

    let mut request = Request::get(&url).retries(0);
    if use_cache {
        request = request.cache_for(Duration::from_secs(6 * 3600));
    }
    if no_redirects {
        request = request.no_redirects();
    }
    if asset {
        request = request.asset();
    }

    let started = Instant::now();
    let result = http.send(request).await;
    let elapsed = started.elapsed();
    let response = match result {
        Ok(r) => r,
        Err(HttpError::Blocked { host, status, until }) => {
            let left = until.duration_since(std::time::SystemTime::now()).unwrap_or_default();
            println!("BLOCKED   : {host} (status {status:?}); cool-down for another {} s", left.as_secs());
            print_stats(&http);
            std::process::exit(3)
        }
        Err(e) => {
            println!("ERROR     : {e} (after {elapsed:?})");
            print_stats(&http);
            std::process::exit(1)
        }
    };

    println!("status    : {}", response.status);
    println!("final url : {}", response.url);
    println!("from cache: {}  ({elapsed:?})", response.from_cache);
    println!("body      : {} bytes (decompressed)", response.body.len());
    for name in ["content-type", "content-length", "server", "cache-control", "location", "retry-after", "cf-mitigated"]
    {
        if let Some(v) = response.header(name) {
            println!("  {name}: {v}");
        }
    }
    println!("headers   : {} in total", response.headers.len());
    let (encoding, source) = response.charset();
    println!("charset   : {} (from {source})", encoding.name());
    let text = match &charset {
        Some(label) => response.text_as(label),
        None => response.text(),
    };
    let preview: String = text.chars().take(300).collect();
    println!("---- first 300 characters ----\n{preview}\n------------------------------");
    if extract {
        let started = Instant::now();
        let found = wmpcw_core::extract::extract_generic(&text);
        println!("extract   : {found:?} ({:?})", started.elapsed());
    }
    print_stats(&http);
}

fn print_stats(http: &Http) {
    let s = http.stats();
    println!(
        "stats     : network {} / cache hits {} / refused (blocked) {} / {} bytes downloaded",
        s.network_requests, s.cache_hits, s.refused_blocked, s.bytes_downloaded
    );
}
