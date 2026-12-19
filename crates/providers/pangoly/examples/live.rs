//! Live check against pangoly.com: `search -> current -> price_on`.
//!
//! ```text
//! cargo run -p wmpcw-provider-pangoly --example live -- "ryzen 5 5600x" [YYYY-MM-DD] [COUNTRY] [KIND]
//! ```
//!
//! * the date defaults to one year ago;
//! * the country defaults to `US` (served: US, CA, GB, DE);
//! * the kind (`cpu`, `gpu`, `storage`, ... as in `ComponentKind::key`) defaults to `other` (no filter).
//!
//! Uses `wmpcw_core::Http` with a cache directory under the system temp folder
//! (`wmpcw-pangoly-live`), so running it again for the same part costs no requests.
//! The provider spaces requests to pangoly.com 2 s apart.

use wmpcw_core::{Http, HttpConfig, PriceProvider};
use wmpcw_model::{ComponentKind, Country, Date, DatedPrice, QueryKind, SearchQuery};
use wmpcw_provider_pangoly::Pangoly;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let text = args.next().ok_or("usage: live <search text> [YYYY-MM-DD] [COUNTRY] [KIND]")?;
    let date: Option<Date> = args.next().filter(|d| !d.is_empty() && d != "-").map(|d| d.parse()).transpose()?;
    let country = Country::parse(&args.next().unwrap_or_else(|| "US".into())).ok_or("unknown country code")?;
    let kind = match args.next() {
        Some(k) => ComponentKind::from_key(&k).ok_or("unknown component kind")?,
        None => ComponentKind::Other,
    };

    let dir = std::env::temp_dir().join("wmpcw-pangoly-live");
    std::fs::create_dir_all(&dir)?;
    let http = Http::new(HttpConfig { cache_dir: Some(dir.clone()), ..HttpConfig::default() })?;
    let provider = Pangoly::new(http.clone());
    println!("cache: {}", dir.display());

    let query = SearchQuery::new(text.clone(), QueryKind::Model);
    let hits = provider.search(country, &query, kind).await?;
    println!("search {text:?} in {country}: {} candidates", hits.len());
    for hit in &hits {
        let price = hit.price_hint.map(|m| m.to_string()).unwrap_or_else(|| "-".into());
        println!("  {:<48} {:>10}  {}", hit.product.id, price, hit.title);
        println!("  {:<48} mpn {}", "", hit.mpn.as_deref().unwrap_or("-"));
        println!("  {:<48} {}", "", hit.image_url.as_deref().unwrap_or("(no picture)"));
    }
    let Some(first) = hits.first() else {
        println!("nothing found");
        return Ok(());
    };

    let quote = provider.current(country, &first.product).await?;
    println!("\ncurrent ({}) for {}:", quote.date, quote.product.id);
    println!("  title    {}", quote.title.as_deref().unwrap_or("-"));
    println!(
        "  lowest   {}   average {}   shops {:?}",
        quote.lowest,
        quote.average.map(|m| m.to_string()).unwrap_or_else(|| "-".into()),
        quote.offer_count
    );
    for offer in &quote.offers {
        println!(
            "  offer    {:<18} {:>10}  in stock {:<11} {}",
            offer.merchant,
            offer.price.to_string(),
            format!("{:?}", offer.in_stock),
            offer.url.as_deref().unwrap_or("-")
        );
    }
    println!("  picture  {}", quote.image_url.as_deref().unwrap_or("-"));
    println!("  page     {}", quote.product.url);

    let day = match date {
        Some(d) => d,
        None => quote.date.checked_sub(jiff::Span::new().years(1))?,
    };
    match provider.price_on(country, &first.product, day).await? {
        DatedPrice::Price(q) => println!(
            "\nprice_on {day}: lowest {}  average {}  shops {:?}  (recorded {}, basis {:?})",
            q.lowest,
            q.average.map(|m| m.to_string()).unwrap_or_else(|| "-".into()),
            q.offer_count,
            q.date,
            q.basis
        ),
        DatedPrice::NotYetListed { first_listed, .. } => {
            println!("\nprice_on {day}: not yet listed (since {first_listed})")
        }
        DatedPrice::NoData { reason } => println!("\nprice_on {day}: no data - {reason}"),
    }
    let history = provider.history(country, &first.product).await?;
    if let (Some(a), Some(b)) = (history.points.first(), history.points.last()) {
        println!(
            "history: {} days with a price, {} ({}) .. {} ({})",
            history.points.len(),
            a.date,
            a.lowest,
            b.date,
            b.lowest
        );
    }
    println!("\nhttp stats: {:?}", http.stats());
    Ok(())
}
