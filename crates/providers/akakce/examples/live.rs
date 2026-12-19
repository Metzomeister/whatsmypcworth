//! Live check against www.akakce.com: search -> current -> price_on.
//!
//! ```text
//! cargo run -p wmpcw-provider-akakce --example live -- "<search text>" [YYYY-MM-DD]
//! ```
//!
//! Makes at most two requests (one search, one product page; `price_on` reads the cached
//! product page). Uses a temporary cache directory that is deleted at the end.

use std::process::ExitCode;
use wmpcw_core::{Http, HttpConfig, PriceProvider};
use wmpcw_model::{ComponentKind, DatedPrice, QueryKind, SearchQuery};
use wmpcw_provider_akakce::{Akakce, TR};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(text) = args.next() else {
        eprintln!("usage: live \"<search text>\" [YYYY-MM-DD]");
        return ExitCode::from(2);
    };
    let date = match args.next().map(|d| d.parse::<wmpcw_model::Date>()) {
        None => None,
        Some(Ok(d)) => Some(d),
        Some(Err(e)) => {
            eprintln!("bad date: {e}");
            return ExitCode::from(2);
        }
    };
    let cache = match tempfile::tempdir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("no temp dir: {e}");
            return ExitCode::FAILURE;
        }
    };
    let http = match Http::new(HttpConfig { cache_dir: Some(cache.path().to_path_buf()), ..HttpConfig::default() }) {
        Ok(http) => http,
        Err(e) => {
            eprintln!("cannot create the client: {e}");
            return ExitCode::FAILURE;
        }
    };
    let akakce = Akakce::new(http.clone());

    let query = SearchQuery::new(text.clone(), QueryKind::Model);
    let started = std::time::Instant::now();
    let candidates = match akakce.search(TR, &query, ComponentKind::Cpu).await {
        Ok(c) => c,
        Err(e) => {
            eprintln!("search failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("search {text:?}: {} candidates in {:?}", candidates.len(), started.elapsed());
    for c in candidates.iter().take(8) {
        let price = c.price_hint.map(|m| m.format(TR.number_style())).unwrap_or_else(|| "-".into());
        println!("  {:>11}  {:>14}  {}", c.product.id, price, c.title);
    }
    let Some(first) = candidates.first() else {
        println!("nothing found");
        return ExitCode::SUCCESS;
    };

    let started = std::time::Instant::now();
    match akakce.current(TR, &first.product).await {
        Ok(q) => {
            println!("current {} ({:?}):", q.product.id, started.elapsed());
            println!("  title    : {}", q.title.as_deref().unwrap_or("-"));
            println!("  url      : {}", q.product.url);
            println!("  picture  : {}", q.image_url.as_deref().unwrap_or("-"));
            println!("  lowest   : {}", q.lowest.format(TR.number_style()));
            println!("  average  : {}", q.average.map(|m| m.format(TR.number_style())).unwrap_or_else(|| "-".into()));
            println!("  offers   : {:?} on the platform, date {}", q.offer_count, q.date);
            for o in &q.offers {
                println!("    {:>14}  {}  in stock {:?}", o.price.format(TR.number_style()), o.merchant, o.in_stock);
            }
        }
        Err(e) => println!("current failed: {e}"),
    }

    let day = date.unwrap_or_else(|| jiff::ZonedDateTime::now().date().saturating_sub(jiff::Span::new().days(90)));
    match akakce.price_on(TR, &first.product, day).await {
        Ok(DatedPrice::Price(q)) => println!("price_on {day}: {} ({:?})", q.lowest.format(TR.number_style()), q.basis),
        Ok(DatedPrice::NotYetListed { first_listed, first_price }) => println!(
            "price_on {day}: not yet listed, first listed {first_listed} at {}",
            first_price.map(|m| m.format(TR.number_style())).unwrap_or_else(|| "-".into())
        ),
        Ok(DatedPrice::NoData { reason }) => println!("price_on {day}: no data ({reason})"),
        Err(e) => println!("price_on {day} failed: {e}"),
    }
    match akakce.history(TR, &first.product).await {
        Ok(h) => println!(
            "history: {} change points, {} .. {}, first listed {:?}",
            h.points.len(),
            h.points.first().map(|p| p.date.to_string()).unwrap_or_default(),
            h.points.last().map(|p| p.date.to_string()).unwrap_or_default(),
            h.first_listed
        ),
        Err(e) => println!("history failed: {e}"),
    }
    let stats = http.stats();
    println!(
        "http: {} network requests, {} cache hits, {} bytes",
        stats.network_requests, stats.cache_hits, stats.bytes_downloaded
    );
    ExitCode::SUCCESS
}
