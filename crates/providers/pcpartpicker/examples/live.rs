//! Live check against PCPartPicker: `search -> current -> price_on`.
//!
//! ```text
//! cargo run -p wmpcw-provider-pcpartpicker --example live -- <search text | product page address> [YYYY-MM-DD ...]
//! ```
//!
//! PCPartPicker has no search for automated clients, so `search` reports `Unsupported` (and sends
//! nothing). When the first argument is a product page address
//! (`https://pcpartpicker.com/product/g94BD3/...`, any regional sub-domain), that product is
//! priced: `current`, then `price_on` for every date given (default: one year ago). Days of the
//! last 730 days come from the same product page (cache hit); older days from the web archive.
//!
//! Uses `wmpcw_core::Http` with a cache directory under the system temp folder
//! (`wmpcw-pcpartpicker-live`), so a second run costs no requests. The provider spaces requests
//! to PCPartPicker 8 s apart.

use wmpcw_archive::Wayback;
use wmpcw_core::{Http, HttpConfig, PriceProvider};
use wmpcw_model::{ComponentKind, Country, Date, DatedPrice, QueryKind, SearchQuery};
use wmpcw_provider_pcpartpicker::PcPartPicker;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let text = args.next().ok_or("usage: live <search text | product page address> [YYYY-MM-DD ...]")?;
    let dates: Vec<Date> = args.map(|d| d.parse()).collect::<Result<_, _>>()?;

    let dir = std::env::temp_dir().join("wmpcw-pcpartpicker-live");
    std::fs::create_dir_all(&dir)?;
    let http = Http::new(HttpConfig { cache_dir: Some(dir.clone()), ..HttpConfig::default() })?;
    let provider = PcPartPicker::new(http.clone(), Wayback::new(http.clone()));
    println!("cache: {}", dir.display());

    let pinned = provider.parse_url(&text);
    let country = pinned.as_ref().map_or(Country::US, |(c, _)| *c);
    let query = SearchQuery::new(text.clone(), QueryKind::Model);
    match provider.search(country, &query, ComponentKind::Other).await {
        Ok(hits) => {
            println!("search {text:?} in {country}: {} candidates", hits.len());
            for hit in &hits {
                println!("  {:<10} {}", hit.product.id, hit.title);
            }
        }
        Err(e) => println!("search {text:?} in {country}: {e}"),
    }
    let Some((country, product)) = pinned else {
        println!("not a PCPartPicker product page address - nothing to price");
        return Ok(());
    };
    println!("pinned product {} in {country}: {}", product.id, product.url);

    match provider.current(country, &product).await {
        Ok(quote) => {
            println!("\ncurrent ({}) for {}:", quote.date, quote.product.id);
            println!("  title    {}", quote.title.as_deref().unwrap_or("-"));
            println!(
                "  lowest   {}   average {}   shops {:?}",
                quote.lowest,
                quote.average.map(|m| m.to_string()).unwrap_or_else(|| "-".into()),
                quote.offer_count
            );
            for offer in &quote.offers {
                let url = offer.url.as_deref().unwrap_or("-");
                let url = url.get(..url.len().min(70)).unwrap_or(url);
                println!(
                    "  offer    {:<20} {:>12}  in stock {:<11} {url}",
                    offer.merchant,
                    offer.price.to_string(),
                    format!("{:?}", offer.in_stock)
                );
            }
            println!("  picture  {}", quote.image_url.as_deref().unwrap_or("-"));
            println!("  page     {}", quote.product.url);
        }
        Err(e) => println!("\ncurrent: {e}"),
    }

    let dates = if dates.is_empty() {
        vec![jiff::ZonedDateTime::now().date().checked_sub(jiff::Span::new().years(1))?]
    } else {
        dates
    };
    for day in dates {
        match provider.price_on(country, &product, day).await {
            Ok(DatedPrice::Price(q)) => println!(
                "\nprice_on {day}: lowest {}  median {}  shops {:?}\n  basis {:?}\n  title {}",
                q.lowest,
                q.average.map(|m| m.to_string()).unwrap_or_else(|| "-".into()),
                q.offer_count,
                q.basis,
                q.title.as_deref().unwrap_or("-"),
            ),
            Ok(DatedPrice::NotYetListed { first_listed, first_price }) => {
                println!("\nprice_on {day}: not yet listed (first price {first_listed}: {first_price:?})")
            }
            Ok(DatedPrice::NoData { reason }) => println!("\nprice_on {day}: no data - {reason}"),
            Err(e) => println!("\nprice_on {day}: error - {e}"),
        }
    }
    println!("\nhttp stats: {:?}", http.stats());
    Ok(())
}
