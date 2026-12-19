//! Prices this PC (or a saved snapshot) on the platforms of a country, today or on a past day.
//!
//! ```text
//! cargo run -p wmpcw-engine --example price_pc -- [--country DE] [--date 2021-06-18]
//!     [--snapshot snapshot.json] [--cache-dir DIR] [--list]
//! ```
//!
//! Without `--country` the region is detected from the IP address; without `--snapshot` the
//! hardware of this machine is scanned. The HTTP cache (default: the application's cache folder)
//! is kept, so a second run asks the platforms only for what is not cached yet.

use std::path::PathBuf;
use std::time::Instant;
use wmpcw_engine::{EngineConfig, PriceRequest, Pricer};
use wmpcw_model::{
    Component, ComponentPricing, Country, Date, HardwareSnapshot, Money, NumberStyle, PriceState, PriceStatus, Region,
    RegionSource,
};

struct Args {
    country: Option<Country>,
    date: Option<Date>,
    snapshot: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    /// Only list the components and their search queries (no network).
    list: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args =
        Args { country: None, date: None, snapshot: None, cache_dir: wmpcw_core::paths::cache_dir(), list: false };
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--country" => {
                let v = value()?;
                args.country = Some(Country::parse(&v).ok_or_else(|| format!("not a country code: {v}"))?);
            }
            "--date" => {
                let v = value()?;
                args.date = Some(v.parse::<Date>().map_err(|e| format!("not a date: {v} ({e})"))?);
            }
            "--snapshot" => args.snapshot = Some(PathBuf::from(value()?)),
            "--cache-dir" => args.cache_dir = Some(PathBuf::from(value()?)),
            "--list" => args.list = true,
            "-h" | "--help" => {
                return Err(
                    "usage: price_pc [--country XX] [--date YYYY-MM-DD] [--snapshot FILE] [--cache-dir DIR] [--list]"
                        .into(),
                );
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(args)
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("cannot start the runtime: {e}");
            std::process::exit(1);
        }
    };
    if let Err(e) = runtime.block_on(run(args)) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

async fn run(args: Args) -> Result<(), String> {
    let started = Instant::now();
    let config =
        EngineConfig { data_dir: None, cache_dir: args.cache_dir.clone(), snapshot: None, country: args.country };
    let pricer = Pricer::new(&config)?;

    let snapshot: HardwareSnapshot = match &args.snapshot {
        Some(path) => {
            let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?
        }
        None => tokio::task::spawn_blocking(wmpcw_hardware::scan).await.map_err(|e| e.to_string())?,
    };
    let components = wmpcw_identify::identify(&snapshot);
    if args.list {
        for c in &components {
            let plan: Vec<String> =
                wmpcw_identify::search_plan(c).into_iter().map(|q| format!("{:?} {:?}", q.kind, q.text)).collect();
            println!(
                "{:<9} {:<12?} {:<44} skip={:?} queries: {}",
                c.id.as_str(),
                c.kind,
                c.name,
                c.skip,
                plan.join(" | ")
            );
        }
        return Ok(());
    }
    let region = match args.country {
        Some(country) => Region { country, source: RegionSource::Manual },
        None => wmpcw_geo::detect_region(pricer.http()).await,
    };
    let context = pricer.context(region.country, args.date);
    let style = region.country.number_style();
    println!(
        "Region {} ({}, {:?}), currency {}, {}",
        region.country.name(),
        region.country,
        region.source,
        context.currency,
        context.date.map_or_else(|| "today".to_string(), |d| format!("as of {d}"))
    );
    let names: Vec<String> = context
        .providers
        .iter()
        .map(|p| if p.fallback { format!("{} (fallback)", p.name) } else { p.name.clone() })
        .collect();
    println!("Platforms: {}", names.join(", "));
    println!(
        "Scan: {:.1} ms, {} components, {} warning(s)",
        snapshot.scan_ms,
        components.len(),
        snapshot.warnings.len()
    );
    for w in &snapshot.warnings {
        println!("  warning: {w}");
    }
    println!();

    let mut tasks = tokio::task::JoinSet::new();
    for (index, component) in components.iter().cloned().enumerate() {
        let pricer = pricer.clone();
        let request = PriceRequest {
            country: region.country,
            currency: context.currency,
            date: context.date,
            pinned: None,
            refresh: false,
        };
        tasks.spawn(async move {
            let id = component.id.clone();
            let on_progress = move |p: ComponentPricing| {
                let what = match (&p.state, &p.matched) {
                    (PriceState::Fetching, Some(m)) => format!("matched {} on {}", m.title, m.product.provider),
                    (state, _) => format!("{state:?}"),
                };
                eprintln!("  [{id}] {what}");
            };
            let pricing = pricer.price(&component, &request, &on_progress).await;
            (index, pricing)
        });
    }
    let mut results: Vec<Option<ComponentPricing>> = vec![None; components.len()];
    while let Some(joined) = tasks.join_next().await {
        let (index, pricing) = joined.map_err(|e| e.to_string())?;
        if let Some(slot) = results.get_mut(index) {
            *slot = Some(pricing);
        }
    }
    println!();
    print_table(&components, &results, style);

    let items: Vec<(u32, &ComponentPricing)> =
        components.iter().zip(results.iter()).filter_map(|(c, r)| r.as_ref().map(|r| (c.quantity, r))).collect();
    let totals = wmpcw_model::pricing::totals(context.currency, items);
    println!();
    println!(
        "Total cheapest: {}   typical: {}{}   ({} of {} priceable parts priced{})",
        totals.lowest.format(style),
        totals.average.format(style),
        if totals.average_incomplete { " (some parts without a typical price)" } else { "" },
        totals.priced,
        totals.priceable,
        if totals.has_converted { ", some converted from another market" } else { "" }
    );
    let stats = pricer.http().stats();
    println!(
        "HTTP: {} network requests, {} cache hits, {} refused (cool-down), {:.1} kB downloaded; {:.1} s",
        stats.network_requests,
        stats.cache_hits,
        stats.refused_blocked,
        stats.bytes_downloaded as f64 / 1024.0,
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

fn print_table(components: &[Component], results: &[Option<ComponentPricing>], style: NumberStyle) {
    println!(
        "{:<9} {:<3} {:<42} {:<12} {:>12} {:>12}  status / product",
        "id", "qty", "component", "platform", "cheapest", "typical"
    );
    println!("{}", "-".repeat(130));
    let money = |m: Option<Money>| m.map_or_else(|| "-".to_string(), |m| m.format(style));
    for (c, r) in components.iter().zip(results) {
        let Some(r) = r else { continue };
        let (platform, lowest, average, status) = match &r.state {
            PriceState::Done(PriceStatus::Priced(q)) => {
                let platforms: Vec<&str> = q.platforms.iter().map(|p| p.product.provider.as_str()).collect();
                let mut text = q.title.clone().unwrap_or_default();
                if let Some(conv) = &q.conversion {
                    text = format!(
                        "{text} [from {} {}, rate {:.4}]",
                        conv.source_country, conv.original_lowest, conv.rate
                    );
                }
                if let wmpcw_model::QuoteBasis::ArchiveSnapshot { captured, .. } = &q.basis {
                    text = format!("{text} [archive copy {captured}]");
                }
                (platforms.join("+"), money(Some(q.lowest)), money(q.average), format!("{} ({})", text, q.date))
            }
            PriceState::Done(PriceStatus::NotYetAvailable { first_listed, first_price }) => (
                provider(r),
                "-".into(),
                "-".into(),
                format!(
                    "NotYetAvailable (first listed {}, first price {})",
                    first_listed.map_or_else(|| "?".to_string(), |d| d.to_string()),
                    money(*first_price)
                ),
            ),
            PriceState::Done(PriceStatus::NoData { reason }) => {
                (provider(r), "-".into(), "-".into(), format!("NoData: {reason}"))
            }
            PriceState::Done(PriceStatus::NoMatch) => (String::new(), "-".into(), "-".into(), "NoMatch".into()),
            PriceState::Done(PriceStatus::Skipped(reason)) => {
                (String::new(), "".into(), "".into(), format!("Skipped ({reason:?})"))
            }
            PriceState::Done(PriceStatus::Failed { message }) => {
                (provider(r), "-".into(), "-".into(), format!("Failed: {message}"))
            }
            other => (String::new(), "-".into(), "-".into(), format!("{other:?}")),
        };
        println!(
            "{:<9} {:<3} {:<42} {:<12} {:>12} {:>12}  {}",
            c.id.as_str(),
            c.quantity,
            truncate(&c.name, 42),
            platform,
            lowest,
            average,
            status
        );
        // The per-platform breakdown of a combined price.
        if let PriceState::Done(PriceStatus::Priced(q)) = &r.state
            && q.platforms.len() > 1
        {
            for p in &q.platforms {
                println!(
                    "{:<56} {:<12} {:>12} {:>12}  {}",
                    "",
                    p.product.provider,
                    money(Some(p.lowest)),
                    money(p.average),
                    p.product.url
                );
            }
        }
    }
}

fn provider(r: &ComponentPricing) -> String {
    r.matched.as_ref().map(|m| m.product.provider.clone()).unwrap_or_default()
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max - 1).chain(std::iter::once('…')).collect()
    }
}
