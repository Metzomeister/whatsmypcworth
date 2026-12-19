//! Live check of the PriceSpy / Prisjakt provider: search -> current -> price_on.
//!
//! ```text
//! cargo run -p wmpcw-provider-pricespy --example live -- [<search text>] [YYYY-MM-DD] [--country GB] [--id 5588360] [--pick N]
//! ```
//!
//! * `--country` is one of GB, SE, NO, DK, FI, FR, NZ (default GB).
//! * `--id` skips the search and uses that product id (saves a request); the search text may
//!   then be left out (`live --id 4644069 2021-06-18 --country SE`).
//! * `--pick` takes the N-th (1-based) search hit instead of the first.
//!
//! Everything goes through `wmpcw_core::Http` with a temporary cache directory, so every run
//! really asks the platform (a handful of requests, 1.5 s apart).

use jiff::civil::Date;
use wmpcw_core::{Http, HttpConfig};
use wmpcw_model::{ComponentKind, Country, DatedPrice, Money, PriceQuote, ProductRef, QueryKind, SearchQuery};

fn usage() -> ! {
    eprintln!("usage: live [<search text>] [YYYY-MM-DD] [--country GB] [--id 5588360] [--pick N]");
    std::process::exit(2)
}

fn money(m: Money) -> String {
    format!("{} ({} {})", m, m.currency, m.major())
}

fn print_quote(quote: &PriceQuote) {
    println!("  title      : {}", quote.title.as_deref().unwrap_or("-"));
    println!("  picture    : {}", quote.image_url.as_deref().unwrap_or("-"));
    println!("  date       : {}   basis: {:?}", quote.date, quote.basis);
    println!("  lowest     : {}", money(quote.lowest));
    println!("  average    : {}", quote.average.map_or("-".to_string(), money));
    println!("  offer count: {}", quote.offer_count.map_or("-".to_string(), |n| n.to_string()));
    for offer in &quote.offers {
        println!("    {:<28} {}  in stock: {:?}", offer.merchant, money(offer.price), offer.in_stock);
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut text: Option<String> = None;
    let mut date: Option<Date> = None;
    let mut country = "GB".to_string();
    let mut id: Option<String> = None;
    let mut pick = 1usize;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--country" => country = args.next().unwrap_or_else(|| usage()),
            "--id" => id = Some(args.next().unwrap_or_else(|| usage())),
            "--pick" => pick = args.next().and_then(|p| p.parse().ok()).unwrap_or_else(|| usage()),
            "-h" | "--help" => usage(),
            _ => match arg.parse::<Date>() {
                Ok(d) if text.is_some() || id.is_some() => date = Some(d),
                _ if text.is_none() => text = Some(arg),
                _ => usage(),
            },
        }
    }
    // The search text may be left out when `--id` names the product.
    let text = text.unwrap_or_default();
    if text.is_empty() && id.is_none() {
        usage()
    }
    let Some(country) = Country::parse(&country) else { usage() };

    let cache = tempfile::tempdir().expect("temp dir");
    let http = Http::new(HttpConfig { cache_dir: Some(cache.path().to_path_buf()), ..HttpConfig::default() })
        .expect("http client");
    let provider = wmpcw_provider_pricespy::providers(&http).pop().expect("provider");
    println!("provider {} ({}), market {}", provider.info().name, provider.info().id, country);

    let product: ProductRef = match id {
        Some(id) => {
            let site_url = provider.parse_url(&format!("https://pricespy.co.uk/product.php?p={id}"));
            site_url.map(|(_, p)| p).unwrap_or_else(|| usage())
        }
        None => {
            println!("\nsearch {text:?}");
            let query = SearchQuery::new(text.clone(), QueryKind::Model);
            let hits = match provider.search(country, &query, ComponentKind::Other).await {
                Ok(hits) => hits,
                Err(e) => {
                    eprintln!("search failed: {e}");
                    std::process::exit(1)
                }
            };
            for (i, hit) in hits.iter().enumerate() {
                println!(
                    "  {:>2}. {:<64} id {:<9} hint {:<14} {}",
                    i + 1,
                    hit.title,
                    hit.product.id,
                    hit.price_hint.map_or("-".to_string(), |m| m.to_string()),
                    hit.image_url.as_deref().unwrap_or("-"),
                );
            }
            let Some(hit) = hits.get(pick.saturating_sub(1)) else {
                eprintln!("no search hit number {pick}");
                std::process::exit(1)
            };
            println!("  -> using {} ({})", hit.title, hit.product.url);
            hit.product.clone()
        }
    };

    println!("\ncurrent offers ({})", product.id);
    match provider.current(country, &product).await {
        Ok(quote) => print_quote(&quote),
        Err(e) => println!("  no current price: {e}"),
    }

    match provider.history(country, &product).await {
        Ok(history) => {
            let first = history.points.first().map(|p| format!("{} {}", p.date, p.lowest));
            let last = history.points.last().map(|p| format!("{} {}", p.date, p.lowest));
            println!(
                "\nhistory: {} points, first listed {:?}, first point {}, last point {}",
                history.points.len(),
                history.first_listed,
                first.as_deref().unwrap_or("-"),
                last.as_deref().unwrap_or("-"),
            );
        }
        Err(e) => println!("\nhistory failed: {e}"),
    }

    if let Some(date) = date {
        println!("\nprice on {date}");
        match provider.price_on(country, &product, date).await {
            Ok(DatedPrice::Price(quote)) => print_quote(&quote),
            Ok(DatedPrice::NotYetListed { first_listed, first_price }) => println!(
                "  not yet listed: first listed {first_listed}, first price {}",
                first_price.map_or("-".to_string(), money)
            ),
            Ok(DatedPrice::NoData { reason }) => println!("  no data: {reason}"),
            Err(e) => println!("  failed: {e}"),
        }
    }
    let stats = http.stats();
    println!("\nrequests: {stats:?}");
}
