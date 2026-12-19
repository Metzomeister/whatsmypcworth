//! Live check against www.staticice.com.au: search -> current -> price_on.
//!
//! ```text
//! cargo run -p wmpcw-provider-staticice --example live -- "<search text>" [YYYY-MM-DD]
//! ```
//!
//! Requests: one search page (current reads it from the cache), plus for a date in the past one
//! index query and up to two page downloads from web.archive.org. Uses a temporary cache directory.

use std::process::ExitCode;
use wmpcw_archive::Wayback;
use wmpcw_core::{Http, HttpConfig, PriceProvider};
use wmpcw_model::{ComponentKind, DatedPrice, PriceQuote, QueryKind, SearchQuery};
use wmpcw_provider_staticice::{AU, StaticIce};

fn print_quote(quote: &PriceQuote) {
    println!("  title    : {}", quote.title.as_deref().unwrap_or("-"));
    println!("  date     : {} ({:?})", quote.date, quote.basis);
    println!("  lowest   : {}", quote.lowest.major());
    println!("  average  : {:?}", quote.average.map(|m| m.major()));
    println!("  offers   : {:?} of {:?}", quote.offers.len(), quote.offer_count);
    for offer in &quote.offers {
        println!("    {:>9.2} {} {}", offer.price.major(), offer.merchant, offer.url.as_deref().unwrap_or("-"));
    }
    println!("  picture  : {}", quote.image_url.as_deref().unwrap_or("none (StaticICE has no pictures)"));
}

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
    let provider = StaticIce::new(&http, &Wayback::new(http.clone()));

    let query = SearchQuery::new(text.clone(), QueryKind::Model);
    let candidates = match provider.search(AU, &query, ComponentKind::Other).await {
        Ok(list) => list,
        Err(e) => {
            eprintln!("search failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("search \"{text}\": {} candidates", candidates.len());
    for c in &candidates {
        println!(
            "  id={:?} mpn={:?} hint={:?} picture={:?}\n    {}",
            c.product.id,
            c.mpn,
            c.price_hint.map(|m| m.major()),
            c.image_url,
            c.title
        );
    }
    // The first candidate is what the engine would pin without scoring; here the search text itself is used as well.
    let product = candidates.first().map(|c| c.product.clone());
    let Some(product) = product else {
        println!("nothing found");
        return ExitCode::SUCCESS;
    };
    println!("\ncurrent for {:?} ({})", product.id, product.url);
    match provider.current(AU, &product).await {
        Ok(quote) => print_quote(&quote),
        Err(e) => println!("  current failed: {e}"),
    }
    if let Some(date) = date {
        println!("\nprice_on {date}");
        match provider.price_on(AU, &product, date).await {
            Ok(DatedPrice::Price(quote)) => print_quote(&quote),
            Ok(DatedPrice::NotYetListed { first_listed, .. }) => println!("  not yet listed (first {first_listed})"),
            Ok(DatedPrice::NoData { reason }) => println!("  no data: {reason}"),
            Err(e) => println!("  price_on failed: {e}"),
        }
    }
    println!("\nnetwork requests: {}", http.stats().network_requests);
    ExitCode::SUCCESS
}
