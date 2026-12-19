//! Live check against Geizhals (run by hand, makes 1-3 requests):
//!
//! ```text
//! cargo run -p wmpcw-provider-geizhals --example live -- "<search text | product URL>" [YYYY-MM-DD] [COUNTRY] [--skip-current]
//! ```
//!
//! Searches (`/acs`), prints the candidates, reads the current offers of the first one and,
//! when a date is given, its price on that day from the price history. A Geizhals product
//! address instead of a search text skips the search. COUNTRY defaults to DE (`geizhals.de`);
//! AT uses `geizhals.at`, the other euro countries `geizhals.eu`. `--skip-current` leaves out
//! the product page (one request less when only the history is of interest).
//! The HTTP cache lives in a temporary directory unless `WMPCW_CACHE_DIR` names one (reusing a
//! directory also keeps a host's block cool-down across runs).

use wmpcw_core::{Http, HttpConfig};
use wmpcw_model::{ComponentKind, Country, DatedPrice, NumberStyle, ProductRef, QueryKind, SearchQuery};

#[tokio::main]
async fn main() {
    if let Err(e) = run(std::env::args().skip(1).collect()).await {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

async fn run(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let mut args = args.into_iter();
    let text =
        args.next().ok_or("usage: live \"<search text | product URL>\" [YYYY-MM-DD] [COUNTRY] [--skip-current]")?;
    let mut date = None;
    let mut country = None;
    let mut skip_current = false;
    for arg in args {
        if arg == "--skip-current" {
            skip_current = true;
        } else if let Ok(d) = arg.parse::<jiff::civil::Date>() {
            date = Some(d);
        } else if let Some(c) = Country::parse(&arg) {
            country = Some(c);
        } else {
            return Err(format!("not a date or country: {arg}").into());
        }
    }

    let temp = tempfile::tempdir()?;
    let cache_dir = std::env::var_os("WMPCW_CACHE_DIR").map(Into::into).unwrap_or_else(|| temp.path().to_path_buf());
    let http = Http::new(HttpConfig { cache_dir: Some(cache_dir), ..HttpConfig::default() })?;
    let provider = wmpcw_provider_geizhals::providers(&http).remove(0);
    let style = NumberStyle::Continental;

    let started = std::time::Instant::now();
    let product: ProductRef = match provider.parse_url(&text) {
        Some((url_country, product)) => {
            let country = *country.get_or_insert(url_country);
            println!("== product {} from the address, priced in {country}", product.id);
            product
        }
        None => {
            let country = *country.get_or_insert(Country::DE);
            println!("== search {text:?} in {country}");
            let query = SearchQuery::new(text.as_str(), QueryKind::Model);
            let candidates = provider.search(country, &query, ComponentKind::Other).await?;
            for c in &candidates {
                println!(
                    "  [{}] {}\n       mpn: {}  url: {}\n       thumbnail: {}",
                    c.product.id,
                    c.title,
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
    let country = country.unwrap_or(Country::DE);

    if skip_current {
        println!("== current offers skipped");
    } else {
        println!("== current offers of {}", product.id);
        print_current(provider.current(country, &product).await, style);
    }

    if let Some(date) = date {
        println!("== price on {date}");
        match provider.price_on(country, &product, date).await {
            Ok(DatedPrice::Price(q)) => println!("  {} (recorded {}, {:?})", q.lowest.format(style), q.date, q.basis),
            Ok(DatedPrice::NotYetListed { first_listed, first_price }) => println!(
                "  not yet listed; first listed {first_listed} at {}",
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

fn print_current(result: Result<wmpcw_model::PriceQuote, wmpcw_core::ProviderError>, style: NumberStyle) {
    match result {
        Ok(q) => {
            println!("  title:   {}", q.title.as_deref().unwrap_or("-"));
            println!("  url:     {}", q.product.url);
            println!("  picture: {}", q.image_url.as_deref().unwrap_or("-"));
            println!(
                "  lowest {}  average of 5 cheapest {}  offers {}  ({})",
                q.lowest.format(style),
                q.average.map(|a| a.format(style)).unwrap_or_else(|| "-".into()),
                q.offer_count.map(|n| n.to_string()).unwrap_or_else(|| "-".into()),
                q.date
            );
            for o in &q.offers {
                let stock = match o.in_stock {
                    Some(true) => "in stock",
                    Some(false) => "not in stock",
                    None => "availability unclear",
                };
                println!("    {:>12}  {}  ({stock})", o.price.format(style), o.merchant);
            }
        }
        Err(e) => println!("  current failed: {e}"),
    }
}
