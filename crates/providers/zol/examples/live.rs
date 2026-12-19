//! Live check against ZOL (run by hand; a handful of requests):
//!
//! ```text
//! cargo run -p wmpcw-provider-zol --example live -- "<search text | ZOL product URL>" [YYYY-MM-DD] [KIND] [--lists]
//! ```
//!
//! Searches (built-in table, else one listing page), prints the candidates, reads the current
//! offers of the first one and, when a date is given, its price on that day (live series or
//! Wayback copies). KIND is `cpu` (default), `gpu`, `motherboard`, `memory`, `storage`, `psu`,
//! `cooler`. `--lists` skips the built-in table and always reads a listing page. The HTTP
//! cache lives in a temporary directory unless `WMPCW_CACHE_DIR` names one (reusing a directory
//! avoids repeating requests and keeps block cool-downs across runs).

use wmpcw_archive::Wayback;
use wmpcw_core::{Http, HttpConfig, PriceProvider};
use wmpcw_model::{ComponentKind, Country, DatedPrice, NumberStyle, ProductRef, QueryKind, SearchQuery};
use wmpcw_provider_zol::Zol;

#[tokio::main]
async fn main() {
    if let Err(e) = run(std::env::args().skip(1).collect()).await {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn kind_of(arg: &str) -> Option<ComponentKind> {
    Some(match arg {
        "cpu" => ComponentKind::Cpu,
        "gpu" => ComponentKind::Gpu,
        "motherboard" | "board" => ComponentKind::Motherboard,
        "memory" | "ram" => ComponentKind::Memory,
        "storage" | "ssd" | "hdd" => ComponentKind::Storage,
        "psu" => ComponentKind::PowerSupply,
        "cooler" => ComponentKind::Cooler,
        _ => return None,
    })
}

async fn run(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let mut args = args.into_iter();
    let text = args.next().ok_or("usage: live \"<search text | ZOL URL>\" [YYYY-MM-DD] [KIND] [--lists]")?;
    let mut date = None;
    let mut kind = ComponentKind::Cpu;
    let mut lists_only = false;
    for arg in args {
        if arg == "--lists" {
            lists_only = true;
        } else if let Ok(d) = arg.parse::<jiff::civil::Date>() {
            date = Some(d);
        } else if let Some(k) = kind_of(&arg) {
            kind = k;
        } else {
            return Err(format!("not a date or kind: {arg}").into());
        }
    }

    let temp = tempfile::tempdir()?;
    let cache_dir = std::env::var_os("WMPCW_CACHE_DIR").map(Into::into).unwrap_or_else(|| temp.path().to_path_buf());
    let http = Http::new(HttpConfig { cache_dir: Some(cache_dir), ..HttpConfig::default() })?;
    let wayback = Wayback::new(http.clone());
    let zol = Zol::new(&http, &wayback);
    let country = Country::CN;
    let style = NumberStyle::English;
    let started = std::time::Instant::now();

    let product: ProductRef = match zol.parse_url(&text) {
        Some((_, product)) => {
            println!("== product {} from the address", product.id);
            product
        }
        None => {
            println!("== search {text:?} ({kind:?}){}", if lists_only { " on listing pages only" } else { "" });
            let candidates = if lists_only {
                zol.search_lists(&text, kind).await?
            } else {
                zol.search(country, &SearchQuery::new(text.as_str(), QueryKind::Model), kind).await?
            };
            for c in &candidates {
                println!(
                    "  [{}] {}\n       hint: {}  mpn: {}  url: {}\n       thumbnail: {}",
                    c.product.id,
                    c.title,
                    c.price_hint.map(|p| p.format(style)).unwrap_or_else(|| "-".into()),
                    c.mpn.as_deref().unwrap_or("-"),
                    c.product.url,
                    c.image_url.as_deref().unwrap_or("-")
                );
            }
            let Some(first) = candidates.into_iter().next() else {
                println!("  no products found");
                return Ok(());
            };
            first.product
        }
    };

    println!("== current offers of {}", product.id);
    match zol.current(country, &product).await {
        Ok(q) => {
            println!("  title:   {}", q.title.as_deref().unwrap_or("-"));
            println!("  url:     {}", q.product.url);
            println!("  picture: {}", q.image_url.as_deref().unwrap_or("-"));
            println!(
                "  lowest {}  typical {}  offers {}  ({})",
                q.lowest.format(style),
                q.average.map(|a| a.format(style)).unwrap_or_else(|| "-".into()),
                q.offer_count.map(|c| c.to_string()).unwrap_or_else(|| "-".into()),
                q.date
            );
            for o in &q.offers {
                println!("    {:>12}  {}  {}", o.price.format(style), o.merchant, o.url.as_deref().unwrap_or("-"));
            }
        }
        Err(e) => println!("  current failed: {e}"),
    }

    if let Some(date) = date {
        println!("== price on {date}");
        match zol.price_on(country, &product, date).await {
            Ok(DatedPrice::Price(q)) => {
                println!(
                    "  {} (typical {}) valid {}, {:?}",
                    q.lowest.format(style),
                    q.average.map(|a| a.format(style)).unwrap_or_else(|| "-".into()),
                    q.date,
                    q.basis
                );
                for o in &q.offers {
                    println!("    {:>12}  {}", o.price.format(style), o.merchant);
                }
            }
            Ok(DatedPrice::NotYetListed { first_listed, first_price }) => println!(
                "  not yet on sale; first priced copy {first_listed} at {}",
                first_price.map(|p| p.format(style)).unwrap_or_else(|| "-".into())
            ),
            Ok(DatedPrice::NoData { reason }) => println!("  no data: {reason}"),
            Err(e) => println!("  price_on failed: {e}"),
        }
    }

    let stats = http.stats();
    println!(
        "== {} network requests, {} cache hits, {} refused (blocked), {} bytes, {:.1} s",
        stats.network_requests,
        stats.cache_hits,
        stats.refused_blocked,
        stats.bytes_downloaded,
        started.elapsed().as_secs_f64()
    );
    Ok(())
}
