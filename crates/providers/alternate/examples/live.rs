//! Live check against ALTERNATE: search -> current -> price_on.
//!
//! ```text
//! cargo run -p wmpcw-provider-alternate --example live -- "Intel Core i5-14600K" [YYYY-MM-DD] [DE|AT]
//! ```
//!
//! Makes at most three page requests (listing, product page for `current`; `price_on` for today
//! reuses the cached product page, other days need no request) through `wmpcw_core::Http` with a
//! temporary cache directory.

use wmpcw_core::{Http, HttpConfig, PriceProvider};
use wmpcw_model::{ComponentKind, Country, Date, DatedPrice, QueryKind, SearchQuery};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut args = std::env::args().skip(1);
    let Some(text) = args.next() else {
        eprintln!("usage: live <search text> [YYYY-MM-DD] [DE|AT]");
        std::process::exit(2);
    };
    let mut date: Option<Date> = None;
    let mut country = Country::DE;
    for arg in args {
        if let Ok(d) = arg.parse::<Date>() {
            date = Some(d);
        } else if let Some(c) = Country::parse(&arg) {
            country = c;
        } else {
            eprintln!("cannot read argument {arg:?}");
            std::process::exit(2);
        }
    }

    let dir = tempfile::tempdir().expect("temporary cache directory");
    let http = Http::new(HttpConfig { cache_dir: Some(dir.path().to_path_buf()), ..HttpConfig::default() })
        .expect("http client");
    let provider = wmpcw_provider_alternate::Alternate::new(http.clone());

    let query = SearchQuery::new(text.clone(), QueryKind::Model);
    println!("search {text:?} in {}", country.code());
    let candidates = match provider.search(country, &query, ComponentKind::Cpu).await {
        Ok(c) => c,
        Err(e) => {
            eprintln!("search failed: {e}");
            std::process::exit(1);
        }
    };
    println!("{} candidates", candidates.len());
    for (i, c) in candidates.iter().enumerate() {
        let price = c.price_hint.map_or("-".to_string(), |p| p.format(country.number_style()));
        println!("  {i:>2}  id {:<10} {price:>12}  {}", c.product.id, c.title);
    }
    let Some(first) = candidates.first() else {
        println!("nothing found");
        return;
    };
    println!("first candidate picture: {}", first.image_url.as_deref().unwrap_or("-"));

    println!("\ncurrent {} ({})", first.product.id, first.product.url);
    let quote = match provider.current(country, &first.product).await {
        Ok(q) => q,
        Err(e) => {
            eprintln!("current failed: {e}");
            std::process::exit(1);
        }
    };
    println!("  title    {}", quote.title.as_deref().unwrap_or("-"));
    println!("  lowest   {}", quote.lowest.format(country.number_style()));
    println!("  average  {}", quote.average.map_or("-".to_string(), |a| a.format(country.number_style())));
    println!("  offers   {} (count {:?})", quote.offers.len(), quote.offer_count);
    for o in &quote.offers {
        println!(
            "    {} {} in_stock={:?} {}",
            o.merchant,
            o.price.format(country.number_style()),
            o.in_stock,
            o.url.as_deref().unwrap_or("-")
        );
    }
    println!("  date     {}  basis {:?}", quote.date, quote.basis);
    println!("  picture  {}", quote.image_url.as_deref().unwrap_or("-"));
    match provider.details(country, &first.product).await {
        Ok(d) => println!("  mpn      {}  gtin {}", d.mpn.as_deref().unwrap_or("-"), d.gtin.as_deref().unwrap_or("-")),
        Err(e) => println!("  details failed: {e}"),
    }

    let day = date.unwrap_or_else(|| jiff::ZonedDateTime::now().date());
    println!("\nprice_on {day}");
    match provider.price_on(country, &first.product, day).await {
        Ok(DatedPrice::Price(q)) => {
            println!("  price {} (basis {:?})", q.lowest.format(country.number_style()), q.basis)
        }
        Ok(DatedPrice::NotYetListed { first_listed, .. }) => println!("  not yet listed, first {first_listed}"),
        Ok(DatedPrice::NoData { reason }) => println!("  no data: {reason}"),
        Err(e) => println!("  failed: {e}"),
    }
    let stats = http.stats();
    println!(
        "\nnetwork requests {}  cache hits {}  bytes {}",
        stats.network_requests, stats.cache_hits, stats.bytes_downloaded
    );
}
