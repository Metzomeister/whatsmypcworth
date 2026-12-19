//! Live check against kakaku.com: search -> current -> price_on.
//!
//! ```text
//! cargo run -p wmpcw-provider-kakaku --example live -- "<search text | kakaku item address>" [YYYY-MM-DD] [kind]
//! ```
//!
//! `kind` is a component key (`cpu`, `gpu`, `storage`, ... default `cpu`). Without a date the
//! day 90 days ago is asked for. Requests: one search (skipped for an item address), one item
//! page, one price-history page and - for days older than the live chart - one archive index
//! query plus at most two archive downloads. A temporary cache directory is used and deleted.

use std::process::ExitCode;
use wmpcw_archive::Wayback;
use wmpcw_core::{Http, HttpConfig, PriceProvider};
use wmpcw_model::{ComponentKind, DatedPrice, Money, NumberStyle, QueryKind, SearchQuery};
use wmpcw_provider_kakaku::{JP, Kakaku, today_jst};

fn yen(m: Money) -> String {
    m.format(NumberStyle::English)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(text) = args.next() else {
        eprintln!("usage: live \"<search text | item address>\" [YYYY-MM-DD] [kind]");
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
    let kind = match args.next() {
        None => ComponentKind::Cpu,
        Some(k) => match ComponentKind::from_key(&k) {
            Some(kind) => kind,
            None => {
                eprintln!("unknown kind {k:?}");
                return ExitCode::from(2);
            }
        },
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
    let kakaku = Kakaku::new(http.clone(), Wayback::new(http.clone()));

    let product = if let Some((_, product)) = kakaku.parse_url(&text) {
        println!("address {text} -> {}", product.id);
        product
    } else {
        let query = SearchQuery::new(text.clone(), QueryKind::Model);
        let started = std::time::Instant::now();
        let candidates = match kakaku.search(JP, &query, kind).await {
            Ok(c) => c,
            Err(e) => {
                eprintln!("search failed: {e}");
                return ExitCode::FAILURE;
            }
        };
        println!("search {text:?} ({kind:?}): {} candidates in {:?}", candidates.len(), started.elapsed());
        for c in candidates.iter().take(8) {
            let price = c.price_hint.map(yen).unwrap_or_else(|| "-".into());
            println!("  {}  {:>10}  {}", c.product.id, price, c.title);
            println!("               picture {}", c.image_url.as_deref().unwrap_or("-"));
        }
        let Some(first) = candidates.into_iter().next() else {
            println!("nothing found");
            return ExitCode::SUCCESS;
        };
        first.product
    };

    let started = std::time::Instant::now();
    match kakaku.current(JP, &product).await {
        Ok(q) => {
            println!("current {} ({:?}):", q.product.id, started.elapsed());
            println!("  title    : {}", q.title.as_deref().unwrap_or("-"));
            println!("  url      : {}", q.product.url);
            println!("  picture  : {}", q.image_url.as_deref().unwrap_or("-"));
            println!("  lowest   : {}", yen(q.lowest));
            println!("  average  : {}", q.average.map(yen).unwrap_or_else(|| "-".into()));
            println!("  shops    : {:?}, date {}", q.offer_count, q.date);
            for o in &q.offers {
                println!("    {:>10}  {}  in stock {:?}", yen(o.price), o.merchant, o.in_stock);
            }
        }
        Err(e) => println!("current failed: {e}"),
    }

    let day = date.unwrap_or_else(|| today_jst().saturating_sub(jiff::Span::new().days(90)));
    let started = std::time::Instant::now();
    match kakaku.price_on(JP, &product, day).await {
        Ok(DatedPrice::Price(q)) => println!(
            "price_on {day}: lowest {} average {} (price of {}, {:?}) in {:?}",
            yen(q.lowest),
            q.average.map(yen).unwrap_or_else(|| "-".into()),
            q.date,
            q.basis,
            started.elapsed()
        ),
        Ok(DatedPrice::NotYetListed { first_listed, first_price }) => println!(
            "price_on {day}: not yet listed, first listed {first_listed} at {} ({:?})",
            first_price.map(yen).unwrap_or_else(|| "-".into()),
            started.elapsed()
        ),
        Ok(DatedPrice::NoData { reason }) => println!("price_on {day}: no data ({reason})"),
        Err(e) => println!("price_on {day} failed: {e}"),
    }
    match kakaku.history(JP, &product).await {
        Ok(h) => println!(
            "history: {} priced days, {} .. {}, first listed {:?}",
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
