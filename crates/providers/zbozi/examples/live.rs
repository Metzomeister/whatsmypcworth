//! Live check against Zboží.cz: search -> current -> price_on.
//!
//! ```text
//! cargo run -p wmpcw-provider-zbozi --example live -- "Ryzen 5 5600X" [YYYY-MM-DD]
//! ```
//!
//! Without a date the day 180 days ago is used. Four requests at most (search, product, product
//! identity, price trend), 2 s apart, cached in a temporary directory that is removed afterwards.

use jiff::ToSpan;
use jiff::civil::Date;
use wmpcw_core::{Http, HttpConfig};
use wmpcw_model::{ComponentKind, Country, DatedPrice, Money, PriceQuote, QueryKind, SearchQuery};

fn czk(money: Money) -> String {
    format!("{:.2} {}", money.major(), money.currency.code())
}

fn print_quote(quote: &PriceQuote) {
    println!("  date:      {}", quote.date);
    println!("  basis:     {:?}", quote.basis);
    println!("  lowest:    {}", czk(quote.lowest));
    if let Some(average) = quote.average {
        println!("  typical:   {}", czk(average));
    }
    if let Some(count) = quote.offer_count {
        println!("  offers:    {count}");
    }
    for offer in &quote.offers {
        println!("    {:>14}  {}  stock={:?}", czk(offer.price), offer.merchant, offer.in_stock);
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let Some(text) = args.next() else {
        eprintln!("usage: live <search text> [YYYY-MM-DD]");
        std::process::exit(2);
    };
    let today = jiff::ZonedDateTime::now().date();
    let date: Date = match args.next() {
        Some(raw) => raw.parse()?,
        None => today.checked_sub(180.days())?,
    };

    let cache = tempfile::tempdir()?;
    let http = Http::new(HttpConfig { cache_dir: Some(cache.path().to_path_buf()), ..HttpConfig::default() })?;
    let provider = wmpcw_provider_zbozi::providers(&http).remove(0);
    let info = provider.info();
    println!("{} ({}), history {:?}", info.name, info.homepage, info.history);
    let cz = Country::parse("CZ").ok_or("no CZ")?;

    println!("\nsearch \"{text}\"");
    let found = provider.search(cz, &SearchQuery::new(text, QueryKind::Model), ComponentKind::Other).await?;
    for (i, c) in found.iter().enumerate() {
        println!(
            "  {:>2}. {} | id={} | hint={} | mpn={:?} | picture={}",
            i + 1,
            c.title,
            c.product.id,
            c.price_hint.map(czk).unwrap_or_else(|| "-".into()),
            c.mpn,
            c.image_url.as_deref().unwrap_or("-"),
        );
    }
    let Some(first) = found.first() else {
        println!("nothing found");
        return Ok(());
    };
    println!("  url: {}", first.product.url);
    if let Some((country, product)) = provider.parse_url(&first.product.url) {
        println!("  parse_url -> {} {}", country.code(), product.id);
    }

    println!("\ncurrent \"{}\"", first.title);
    let quote = provider.current(cz, &first.product).await?;
    println!("  title:     {}", quote.title.as_deref().unwrap_or("-"));
    println!("  picture:   {}", quote.image_url.as_deref().unwrap_or("-"));
    print_quote(&quote);

    println!("\nprice_on {date}");
    match provider.price_on(cz, &first.product, date).await? {
        DatedPrice::Price(quote) => print_quote(&quote),
        DatedPrice::NotYetListed { first_listed, first_price } => {
            println!("  not yet listed; first listed {first_listed}, first price {:?}", first_price.map(czk));
        }
        DatedPrice::NoData { reason } => println!("  no data: {reason}"),
    }
    let stats = http.stats();
    println!(
        "\nnetwork requests: {}, cache hits: {}, bytes: {}",
        stats.network_requests, stats.cache_hits, stats.bytes_downloaded
    );
    Ok(())
}
