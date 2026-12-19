//! Live check against price.enuri.com: `search -> current -> price_on`.
//!
//! ```text
//! cargo run -p wmpcw-provider-enuri --example live -- "Ryzen 5 5600X" [YYYY-MM-DD]
//! ```
//!
//! Uses a temporary cache directory, so every run really talks to the platform
//! (3 requests at most: search page, catalog page; `price_on` of today reuses the cached catalog page).

use std::time::Duration;

use wmpcw_core::{HostPolicy, Http, HttpConfig};
use wmpcw_model::{ComponentKind, Country, DatedPrice, Money, PriceQuote, QueryKind, SearchQuery};

fn show(money: Money) -> String {
    format!("{} KRW", money.cents / 100)
}

fn print_quote(quote: &PriceQuote) {
    println!("  title      : {}", quote.title.as_deref().unwrap_or("-"));
    println!("  id / url   : {} / {}", quote.product.id, quote.product.url);
    println!("  picture    : {}", quote.image_url.as_deref().unwrap_or("-"));
    println!("  date       : {}", quote.date);
    println!("  lowest     : {}", show(quote.lowest));
    println!("  typical    : {}", quote.average.map_or("-".to_string(), show));
    println!("  shops      : {}", quote.offer_count.map_or("-".to_string(), |n| n.to_string()));
    println!("  basis      : {:?}", quote.basis);
    for offer in &quote.offers {
        println!("    {:>12}  {}", show(offer.price), offer.merchant);
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let text = args.next().ok_or("usage: live <search text> [YYYY-MM-DD]")?;
    let date: Option<wmpcw_model::Date> = args.next().map(|d| d.parse()).transpose()?;

    let cache = tempfile::tempdir()?;
    let config = HttpConfig {
        cache_dir: Some(cache.path().to_path_buf()),
        // Gentle while developing: one request at a time, 2 s apart.
        page_policy: HostPolicy { min_interval: Duration::from_secs(2), max_concurrent: 1 },
        ..HttpConfig::default()
    };
    let http = Http::new(config)?;
    let provider = wmpcw_provider_enuri::providers(&http).remove(0);
    let kr = Country::from_code(*b"KR");

    println!("== search \"{text}\"");
    let hits = provider.search(kr, &SearchQuery::new(text.clone(), QueryKind::Model), ComponentKind::Cpu).await?;
    println!("{} candidates", hits.len());
    for (i, hit) in hits.iter().enumerate() {
        println!(
            "{:>2}. [{}] {}  hint {}  pic {}",
            i + 1,
            hit.product.id,
            hit.title,
            hit.price_hint.map_or("-".to_string(), show),
            hit.image_url.as_deref().unwrap_or("-")
        );
    }
    let Some(first) = hits.first() else {
        println!("nothing found");
        return Ok(());
    };

    println!("== current {}", first.product.url);
    let quote = provider.current(kr, &first.product).await?;
    print_quote(&quote);

    if let Some(date) = date {
        println!("== price_on {date}");
        match provider.price_on(kr, &first.product, date).await? {
            DatedPrice::Price(q) => print_quote(&q),
            DatedPrice::NotYetListed { first_listed, first_price } => {
                println!("  not yet listed, first listed {first_listed}, first price {first_price:?}")
            }
            DatedPrice::NoData { reason } => println!("  no data: {reason}"),
        }
    }
    let stats = http.stats();
    println!(
        "== http: {} network requests, {} cache hits, {} bytes",
        stats.network_requests, stats.cache_hits, stats.bytes_downloaded
    );
    Ok(())
}
