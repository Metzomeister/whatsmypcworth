//! Live check against the real shop: `search -> current -> price_on`.
//!
//! ```text
//! cargo run -p wmpcw-provider-canadacomputers --example live -- "ryzen 5 5600x" [YYYY-MM-DD]
//! ```
//!
//! Uses `wmpcw_core::Http` with a temporary cache directory (2 s between requests to the host).

use std::time::Duration;
use wmpcw_core::{HostPolicy, Http, HttpConfig, PriceProvider};
use wmpcw_model::{ComponentKind, Country, Date, DatedPrice, QueryKind, SearchQuery};
use wmpcw_provider_canadacomputers::CanadaComputers;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let text = args.next().ok_or("usage: live <search text> [YYYY-MM-DD]")?;
    let date: Option<Date> = args.next().map(|d| d.parse()).transpose()?;

    let dir = tempfile::tempdir()?;
    let config = HttpConfig {
        cache_dir: Some(dir.path().to_path_buf()),
        page_policy: HostPolicy { min_interval: Duration::from_secs(2), max_concurrent: 1 },
        ..HttpConfig::default()
    };
    let http = Http::new(config)?;
    let provider = CanadaComputers::new(http.clone());
    let country = Country::parse("CA").ok_or("country")?;

    let query = SearchQuery::new(text.clone(), QueryKind::Model);
    let hits = provider.search(country, &query, ComponentKind::Cpu).await?;
    println!("search {text:?}: {} candidates", hits.len());
    for hit in hits.iter().take(8) {
        let price = hit.price_hint.map(|m| m.to_string()).unwrap_or_else(|| "-".into());
        println!(
            "  id {:>7}  {:>12}  mpn {:<18}  {}\n             {}",
            hit.product.id,
            price,
            hit.mpn.as_deref().unwrap_or("-"),
            hit.title,
            hit.image_url.as_deref().unwrap_or("(no picture)")
        );
    }
    let Some(first) = hits.first() else {
        println!("nothing found");
        return Ok(());
    };

    let quote = provider.current(country, &first.product).await?;
    println!("\ncurrent for id {}:", quote.product.id);
    println!("  title   {}", quote.title.as_deref().unwrap_or("-"));
    println!(
        "  lowest  {}   average {:?}   offers {:?}",
        quote.lowest,
        quote.average.map(|m| m.to_string()),
        quote.offer_count
    );
    for offer in &quote.offers {
        println!(
            "  offer   {}  {}  in_stock {:?}  {}",
            offer.merchant,
            offer.price,
            offer.in_stock,
            offer.url.as_deref().unwrap_or("-")
        );
    }
    println!("  picture {}", quote.image_url.as_deref().unwrap_or("-"));
    println!("  page    {}", quote.product.url);

    let day = date.unwrap_or(quote.date);
    match provider.price_on(country, &first.product, day).await? {
        DatedPrice::Price(q) => println!("\nprice_on {day}: {} (basis {:?}, date {})", q.lowest, q.basis, q.date),
        DatedPrice::NotYetListed { first_listed, .. } => {
            println!("\nprice_on {day}: not yet listed (since {first_listed})")
        }
        DatedPrice::NoData { reason } => println!("\nprice_on {day}: no data - {reason}"),
    }
    println!("\nhttp stats: {:?}", http.stats());
    Ok(())
}
