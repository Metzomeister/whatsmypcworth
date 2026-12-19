//! Live check against the real platforms (makes one request per platform; the second call of
//! each platform is answered from the temporary cache).
//!
//! ```text
//! cargo run -p wmpcw-provider-taiwan --example live -- "Ryzen 5 5600X" [YYYY-MM-DD] [--kind cpu] [--dump DIR]
//! ```
//!
//! Runs search -> current -> price_on for BigGo and PChome and prints titles, ids, prices and
//! picture addresses. `--kind` is a component kind key (`cpu`, `gpu`, `storage` ...; default
//! `other`). `--dump DIR` writes the raw answers (from the cache, no extra request) to `DIR`.

use std::process::ExitCode;
use std::time::Duration;

use wmpcw_core::{Http, HttpConfig, Request};
use wmpcw_model::{ComponentKind, Country, DatedPrice, QueryKind, SearchQuery};
use wmpcw_provider_taiwan::{Biggo, Pchome, providers};

#[tokio::main]
async fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut text: Option<String> = None;
    let mut date: Option<wmpcw_model::Date> = None;
    let mut kind = ComponentKind::Other;
    let mut dump: Option<std::path::PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--kind" => match args.next().as_deref().and_then(ComponentKind::from_key) {
                Some(k) => kind = k,
                None => return usage("--kind needs a component kind key such as cpu or storage"),
            },
            "--dump" => match args.next() {
                Some(dir) => dump = Some(dir.into()),
                None => return usage("--dump needs a directory"),
            },
            _ if text.is_none() => text = Some(arg),
            _ if date.is_none() => match arg.parse() {
                Ok(d) => date = Some(d),
                Err(e) => return usage(&format!("bad date {arg:?}: {e}")),
            },
            _ => return usage(&format!("unexpected argument {arg:?}")),
        }
    }
    let Some(text) = text else { return usage("missing search text") };

    let cache = match tempfile::tempdir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("cannot create a temporary cache directory: {e}");
            return ExitCode::FAILURE;
        }
    };
    let config = HttpConfig { cache_dir: Some(cache.path().to_path_buf()), ..HttpConfig::default() };
    let http = match Http::new(config) {
        Ok(http) => http,
        Err(e) => {
            eprintln!("cannot build the HTTP client: {e}");
            return ExitCode::FAILURE;
        }
    };
    let tw = Country::from_code(*b"TW");
    let query = SearchQuery::new(text.clone(), QueryKind::Model);
    let today = jiff::ZonedDateTime::now().date();
    let date = date.unwrap_or(today);

    for provider in providers(&http) {
        let info = provider.info();
        println!("=== {} ({}) - search {:?} as {}", info.name, info.id, text, kind.key());
        let candidates = match provider.search(tw, &query, kind).await {
            Ok(c) => c,
            Err(e) => {
                println!("search failed: {e}");
                continue;
            }
        };
        if candidates.is_empty() {
            println!("no matching listing");
            continue;
        }
        for c in &candidates {
            println!("candidate: {}", c.title);
            println!("  id:      {}", c.product.id);
            println!("  url:     {}", c.product.url);
            println!("  price:   {}", c.price_hint.map_or("-".to_string(), |m| m.to_string()));
            println!("  picture: {}", c.image_url.as_deref().unwrap_or("-"));
        }
        let Some(first) = candidates.first() else { continue };
        match provider.current(tw, &first.product).await {
            Ok(q) => {
                println!("current ({}):", q.date);
                println!("  title:   {}", q.title.as_deref().unwrap_or("-"));
                println!("  lowest:  {}", q.lowest);
                println!("  average: {}", q.average.map_or("-".to_string(), |m| m.to_string()));
                println!("  offers:  {}", q.offer_count.map_or("-".to_string(), |n| n.to_string()));
                println!("  picture: {}", q.image_url.as_deref().unwrap_or("-"));
                for o in &q.offers {
                    println!("    {:>12}  {}  {}", o.price.to_string(), o.merchant, o.url.as_deref().unwrap_or("-"));
                }
            }
            Err(e) => println!("current failed: {e}"),
        }
        match provider.price_on(tw, &first.product, date).await {
            Ok(DatedPrice::Price(q)) => {
                println!(
                    "price on {date}: lowest {} average {:?} ({:?})",
                    q.lowest,
                    q.average.map(|m| m.to_string()),
                    q.basis
                )
            }
            Ok(DatedPrice::NotYetListed { first_listed, first_price }) => {
                println!("price on {date}: not yet listed (first {first_listed}, {first_price:?})")
            }
            Ok(DatedPrice::NoData { reason }) => println!("price on {date}: no data - {reason}"),
            Err(e) => println!("price on {date} failed: {e}"),
        }
    }

    if let Some(dir) = dump {
        // Same requests as above (the providers collapse whitespace first): answered from the cache.
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for (name, url) in [("biggo.html", Biggo::search_url(&text)), ("pchome.json", Pchome::search_api_url(&text))] {
            match http.send(Request::get(url).cache_for(Duration::from_secs(6 * 3600))).await {
                Ok(r) if r.from_cache => match std::fs::write(dir.join(name), &r.body) {
                    Ok(()) => println!("wrote {}", dir.join(name).display()),
                    Err(e) => eprintln!("cannot write {name}: {e}"),
                },
                Ok(_) => eprintln!("{name}: not in the cache, fetched again"),
                Err(e) => eprintln!("{name}: {e}"),
            }
        }
    }

    let stats = http.stats();
    println!(
        "--- network requests {}, cache hits {}, bytes {}",
        stats.network_requests, stats.cache_hits, stats.bytes_downloaded
    );
    ExitCode::SUCCESS
}

fn usage(problem: &str) -> ExitCode {
    eprintln!("{problem}");
    eprintln!("usage: live <search text> [YYYY-MM-DD] [--kind <kind key>] [--dump <dir>]");
    ExitCode::from(2)
}
