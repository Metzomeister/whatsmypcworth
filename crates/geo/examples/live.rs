//! Live check against the real services (a handful of requests; run by hand):
//! `cargo run -p wmpcw-geo --example live`
//!
//! Prints the detected region (country code only, never the IP address) and a few exchange rates.

use std::time::Instant;
use wmpcw_core::{Http, HttpConfig};
use wmpcw_geo::{Fx, FxError, FxRate, country_from_ip, detect_region, system_country};
use wmpcw_model::Currency;

fn show(label: &str, started: Instant, result: Result<FxRate, FxError>) {
    match result {
        Ok(r) => println!("{label:<28} {:>12.6}  (rate of {})  [{:?}]", r.rate, r.date, started.elapsed()),
        Err(e) => println!("{label:<28} {e}  [{:?}]", started.elapsed()),
    }
}

#[tokio::main]
async fn main() {
    let dir = std::env::temp_dir().join("wmpcw-geo-live");
    let http = Http::new(HttpConfig { cache_dir: Some(dir), ..HttpConfig::default() }).expect("http client");

    let started = Instant::now();
    let by_ip = country_from_ip(&http).await;
    println!("country from IP     : {:?}  [{:?}]", by_ip.map(|c| c.code().to_string()), started.elapsed());
    println!("system country      : {:?}", system_country().map(|c| c.code().to_string()));
    let region = detect_region(&http).await;
    println!("detected region     : {} ({:?})  [second call is answered from memory]", region.country, region.source);

    let fx = Fx::new(http.clone());
    let day = "2021-06-18".parse().expect("date");
    let t = Instant::now();
    show("EUR->USD latest", t, fx.rate(Currency::EUR, Currency::USD, None).await);
    let t = Instant::now();
    show("EUR->USD 2021-06-18", t, fx.rate(Currency::EUR, Currency::USD, Some(day)).await);
    let t = Instant::now();
    show("USD->JPY 2021-06-18", t, fx.rate(Currency::USD, Currency::JPY, Some(day)).await);
    let t = Instant::now();
    show("EUR->CNY latest", t, fx.rate(Currency::EUR, Currency::CNY, None).await);
    let t = Instant::now();
    show("USD->TWD latest", t, fx.rate(Currency::USD, Currency::TWD, None).await);
    let t = Instant::now();
    show("USD->TWD 2021-06-18", t, fx.rate(Currency::USD, Currency::TWD, Some(day)).await);
    let t = Instant::now();
    let recent = "2025-06-18".parse().expect("date");
    show("USD->TWD 2025-06-18 (daily)", t, fx.rate(Currency::USD, Currency::TWD, Some(recent)).await);
    let t = Instant::now();
    show(
        "EUR->USD 1998-12-31",
        t,
        fx.rate(Currency::EUR, Currency::USD, Some("1998-12-31".parse().expect("date"))).await,
    );
    let stats = http.stats();
    println!(
        "network requests: {}, cache hits: {}, bytes: {}",
        stats.network_requests, stats.cache_hits, stats.bytes_downloaded
    );
}
