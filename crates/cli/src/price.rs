//! `price` (the whole PC) and `price-url` (one product page).

use crate::args::{Parsed, Spec};
use crate::common::{
    CliError, CmdResult, Output, block_on, cache_dir, json_text, log_http_stats, make_pricer, no_arguments, skip_text,
    snapshot_or_scan, source_text, today, usage,
};
use crate::table::{Column, Table, key_values};
use serde_json::json;
use std::sync::Arc;
use wmpcw_core::PriceProvider;
use wmpcw_engine::{PriceRequest, Pricer};
use wmpcw_model::pricing::totals;
use wmpcw_model::{
    Component, ComponentPricing, Country, Date, DatedPrice, Money, NumberStyle, PriceQuote, PriceState, PriceStatus,
    PricingContext, ProductRef, QuoteBasis, Region, RegionSource,
};

pub const PRICE_SPEC: Spec =
    Spec { values: &["--country", "--date", "--snapshot"], switches: &["--json", "--refresh"] };
pub const PRICE_URL_SPEC: Spec = Spec { values: &["--date"], switches: &["--json"] };

/// Exit code when parts should have been priced but none could be.
pub const EXIT_NOTHING_PRICED: i32 = 3;

/// `price-url` prints this many offers (a platform may list dozens).
const MAX_OFFERS_SHOWN: usize = 10;

/// Everything a finished pricing run knows.
struct Report<'a> {
    region: Region,
    context: &'a PricingContext,
    /// The day asked for with `--date`, even when it was not in the past.
    asked: Option<Date>,
    scan_ms: f32,
    warnings: &'a [String],
    components: &'a [Component],
    results: &'a [ComponentPricing],
}

/// `wmpcw price [--country XX] [--date D] [--snapshot f.json] [--json] [--refresh]`
pub fn price(parsed: &Parsed) -> CmdResult {
    no_arguments(parsed)?;
    let country = parsed.country("--country").map_err(CliError::Usage)?;
    let date = parsed.date("--date").map_err(CliError::Usage)?;
    let snapshot = snapshot_or_scan(parsed.path("--snapshot"))?;
    let components = wmpcw_identify::identify(&snapshot);
    log::info!(
        "{} components ({} to be priced), scan took {:.1} ms",
        components.len(),
        components.iter().filter(|c| c.is_priceable()).count(),
        snapshot.scan_ms
    );
    let pricer = make_pricer(cache_dir(parsed.cache_dir()))?;
    let refresh = parsed.switch("--refresh");
    let results = block_on(run(&pricer, &components, country, date, refresh))?;
    let (region, context, results) = results;

    log_http_stats(&pricer);

    let report = Report {
        region,
        context: &context,
        asked: date,
        scan_ms: snapshot.scan_ms,
        warnings: &snapshot.warnings,
        components: &components,
        results: &results,
    };
    let sums = sums_of(&report);
    let text = if parsed.switch("--json") { json_report(&report)? } else { text_report(&report) };
    let code = if sums.priceable > 0 && sums.priced == 0 { EXIT_NOTHING_PRICED } else { 0 };
    Ok(Output { text, code })
}

/// Detects the region (unless given), then prices every component concurrently.
async fn run(
    pricer: &Pricer,
    components: &[Component],
    country: Option<Country>,
    date: Option<Date>,
    refresh: bool,
) -> (Region, PricingContext, Vec<ComponentPricing>) {
    let region = match country {
        Some(country) => Region { country, source: RegionSource::Manual },
        None => wmpcw_geo::detect_region(pricer.http()).await,
    };
    let context = pricer.context(region.country, date);
    log::info!(
        "region {} ({:?}), currency {}, {}; platforms: {}",
        region.country,
        region.source,
        context.currency,
        context.date.map_or_else(|| "prices of today".to_string(), |d| format!("prices of {d}")),
        context.providers.iter().map(|p| p.id.as_str()).collect::<Vec<_>>().join(", ")
    );

    let mut tasks = tokio::task::JoinSet::new();
    for (index, component) in components.iter().cloned().enumerate() {
        let pricer = pricer.clone();
        let request = PriceRequest {
            country: region.country,
            currency: context.currency,
            date: context.date,
            pinned: None,
            refresh,
        };
        tasks.spawn(async move {
            let id = component.id.clone();
            let on_progress = move |p: ComponentPricing| match (&p.state, &p.matched) {
                (PriceState::Fetching, Some(m)) => {
                    log::info!("[{id}] matched \"{}\" on {} (score {})", m.title, m.product.provider, m.score)
                }
                (state, _) => log::debug!("[{id}] {state:?}"),
            };
            let pricing = pricer.price(&component, &request, &on_progress).await;
            (index, pricing)
        });
    }
    // A task that ends without an answer (it panicked) leaves a `Failed` result behind, never a
    // seemingly unfinished one, so the totals and the exit code stay honest.
    let lost = || ComponentPricing {
        matched: None,
        state: PriceState::Done(PriceStatus::Failed { message: "internal error while pricing this part".into() }),
    };
    let mut results: Vec<ComponentPricing> = vec![lost(); components.len()];
    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok((index, pricing)) => {
                if let Some(slot) = results.get_mut(index) {
                    *slot = pricing;
                }
            }
            Err(e) => log::error!("a pricing task failed: {e}"),
        }
    }
    (region, context, results)
}

fn sums_of(r: &Report) -> wmpcw_model::Totals {
    totals(r.context.currency, r.components.iter().zip(r.results).map(|(c, p)| (c.quantity, p)))
}

fn money(m: Option<Money>, style: NumberStyle) -> String {
    m.map_or_else(|| "-".to_string(), |m| m.format(style))
}

/// Where a priced quote comes from, e.g. `live offers`, `platform history of 2021-06-17`.
fn basis_text(q: &PriceQuote) -> String {
    let mut text = match &q.basis {
        QuoteBasis::LiveOffers => "live offers".to_string(),
        QuoteBasis::PriceHistory => format!("platform history, {}", q.date),
        QuoteBasis::ArchiveSnapshot { captured, .. } => format!("web archive copy of {captured}"),
    };
    if let Some(c) = &q.conversion {
        let source_style = c.source_country.number_style();
        text.push_str(&format!(
            "; converted from {} {} (rate {:.4}, {})",
            c.source_country,
            c.original_lowest.format(source_style),
            c.rate,
            c.rate_date
        ));
    }
    text
}

fn platforms_text(q: &PriceQuote) -> String {
    if q.platforms.is_empty() {
        q.product.provider.clone()
    } else {
        q.platforms.iter().map(|p| p.product.provider.as_str()).collect::<Vec<_>>().join("+")
    }
}

/// One table row of a component: id, qty, part, product / status, platform, cheapest, typical, basis.
fn row(c: &Component, r: &ComponentPricing, style: NumberStyle) -> Vec<String> {
    let matched_provider = r.matched.as_ref().map(|m| m.product.provider.clone()).unwrap_or_default();
    let head = [c.id.as_str().to_string(), c.quantity.to_string(), c.name.clone()];
    let rest: [String; 5] = match &r.state {
        PriceState::Done(PriceStatus::Priced(q)) => {
            let title = q.title.clone().or_else(|| r.matched.as_ref().map(|m| m.title.clone())).unwrap_or_default();
            [title, platforms_text(q), money(Some(q.lowest), style), money(q.average, style), basis_text(q)]
        }
        PriceState::Done(PriceStatus::NotYetAvailable { first_listed, first_price }) => {
            let when = first_listed.map_or_else(|| "unknown".to_string(), |d| d.to_string());
            let first = first_price.map(|p| format!(", first price {}", p.format(style))).unwrap_or_default();
            [
                r.matched.as_ref().map(|m| m.title.clone()).unwrap_or_default(),
                matched_provider,
                "-".into(),
                "-".into(),
                format!("did not exist yet (first listed {when}{first})"),
            ]
        }
        PriceState::Done(PriceStatus::NoData { reason }) => [
            r.matched.as_ref().map(|m| m.title.clone()).unwrap_or_default(),
            matched_provider,
            "-".into(),
            "-".into(),
            format!("no data: {reason}"),
        ],
        PriceState::Done(PriceStatus::NoMatch) => {
            ["-".into(), String::new(), "-".into(), "-".into(), "no matching product found".into()]
        }
        PriceState::Done(PriceStatus::Skipped(reason)) => {
            ["-".into(), String::new(), String::new(), String::new(), format!("not priced: {}", skip_text(*reason))]
        }
        PriceState::Done(PriceStatus::Failed { message }) => [
            r.matched.as_ref().map(|m| m.title.clone()).unwrap_or_default(),
            matched_provider,
            "-".into(),
            "-".into(),
            format!("failed: {message}"),
        ],
        PriceState::Idle | PriceState::Searching | PriceState::Fetching => {
            ["-".into(), String::new(), "-".into(), "-".into(), "unfinished".into()]
        }
    };
    head.into_iter().chain(rest).collect()
}

fn text_report(r: &Report) -> String {
    let country = r.region.country;
    let style = country.number_style();
    let currency = r.context.currency;
    let mut out = String::new();

    let day = match r.context.date {
        Some(d) => format!("as of {d}"),
        None => "today".to_string(),
    };
    let platforms: Vec<String> = r
        .context
        .providers
        .iter()
        .map(|p| if p.fallback { format!("{} (fallback)", p.name) } else { p.name.clone() })
        .collect();
    let pairs = [
        ("Region", format!("{} ({}), source: {}", country.name(), country.code(), source_text(r.region.source))),
        ("Currency", currency.to_string()),
        ("Prices", day),
        ("Platforms", platforms.join(", ")),
        ("Scan", format!("{:.1} ms, {} components, {} warning(s)", r.scan_ms, r.components.len(), r.warnings.len())),
    ];
    out.push_str(&key_values(&pairs));
    if let Some(asked) = r.asked.filter(|_| r.context.date.is_none()) {
        out.push_str(&format!("Note: {asked} is not in the past, so today's prices are shown.\n"));
    }
    for w in r.warnings {
        out.push_str(&format!("Scan warning: {w}\n"));
    }
    out.push('\n');

    let mut t = Table::new(vec![
        Column::left("id"),
        Column::right("qty"),
        Column::left("part").max(40),
        Column::left("product").max(48),
        Column::left("platform"),
        Column::right("cheapest"),
        Column::right("typical"),
        Column::left("basis").max(70),
    ]);
    for (c, p) in r.components.iter().zip(r.results) {
        t.row(row(c, p, style));
    }
    out.push_str(&t.render());
    if r.components.iter().zip(r.results).any(|(c, p)| c.quantity > 1 && p.quote().is_some()) {
        out.push_str("(prices are per piece; the totals count the quantities)\n");
    }

    // Combined prices: show what each platform said.
    for (c, p) in r.components.iter().zip(r.results) {
        let Some(q) = p.quote().filter(|q| q.platforms.len() > 1) else { continue };
        out.push_str(&format!("\n{} is priced from {} platforms:\n", c.id.as_str(), q.platforms.len()));
        for pp in &q.platforms {
            out.push_str(&format!(
                "  {:<12} {:>12} {:>12}  {}\n",
                pp.product.provider,
                money(Some(pp.lowest), style),
                money(pp.average, style),
                pp.product.url
            ));
        }
    }

    let sums = sums_of(r);
    out.push('\n');
    let mut lines = vec![
        ("Total cheapest", sums.lowest.format(style)),
        (
            "Total typical",
            format!(
                "{}{}",
                sums.average.format(style),
                if sums.average_incomplete {
                    "  (parts without a typical price count with their cheapest)"
                } else {
                    ""
                }
            ),
        ),
        ("Parts priced", priced_line(r, &sums)),
    ];
    if sums.has_converted {
        lines.push(("Note", "some prices are converted from another market and are estimates".to_string()));
    }
    if sums.priced < sums.priceable {
        lines.push(("Note", "the total only contains the parts that could be priced".to_string()));
    }
    out.push_str(&key_values(&lines));
    out
}

/// `3 of 7 priceable parts priced, 4 did not exist yet, 1 not priced on purpose`.
fn priced_line(r: &Report, sums: &wmpcw_model::Totals) -> String {
    let count = |f: &dyn Fn(&PriceStatus) -> bool| {
        r.results.iter().filter(|p| matches!(&p.state, PriceState::Done(s) if f(s))).count()
    };
    let not_yet = count(&|s| matches!(s, PriceStatus::NotYetAvailable { .. }));
    let skipped = count(&|s| matches!(s, PriceStatus::Skipped(_)));
    let mut text = format!("{} of {} priceable parts", sums.priced, sums.priceable);
    if not_yet > 0 {
        text.push_str(&format!(", {not_yet} did not exist yet"));
    }
    if skipped > 0 {
        text.push_str(&format!(", {skipped} not priced on purpose"));
    }
    text
}

fn json_report(r: &Report) -> Result<String, CliError> {
    let sums = sums_of(r);
    let components: Vec<_> =
        r.components.iter().zip(r.results).map(|(c, p)| json!({"component": c, "pricing": p})).collect();
    json_text(&json!({
        "region": r.region,
        "currency": r.context.currency,
        "date": r.context.date,
        "requested_date": r.asked,
        "providers": r.context.providers,
        "scan_ms": r.scan_ms,
        "warnings": r.warnings,
        "components": components,
        "totals": sums,
    }))
}

// ---------------------------------------------------------------------------------------------
// price-url
// ---------------------------------------------------------------------------------------------

/// The answer for one product page.
enum UrlAnswer {
    Quote(Box<PriceQuote>),
    NotYetListed { first_listed: Date, first_price: Option<Money> },
    NoData(String),
}

/// `wmpcw price-url <url> [--date D] [--json]`
pub fn price_url(parsed: &Parsed) -> CmdResult {
    let [url] = parsed.positionals.as_slice() else {
        return Err(usage("usage: wmpcw price-url <product page address> [--date YYYY-MM-DD]"));
    };
    let date = parsed.date("--date").map_err(CliError::Usage)?;
    let pricer = make_pricer(cache_dir(parsed.cache_dir()))?;
    let recognised = pricer
        .registry()
        .all()
        .iter()
        .find_map(|p| p.parse_url(url).map(|(country, product)| (Arc::clone(p), country, product)));
    let Some((provider, country, product)) = recognised else {
        let names: Vec<&str> = pricer.registry().all().iter().map(|p| p.info().name).collect();
        return Err(usage(format!(
            "no known price platform recognises this address; known platforms: {}",
            names.join(", ")
        )));
    };
    let past = date.filter(|d| *d < today());
    log::info!(
        "{} product {} in {country}, {}",
        provider.info().name,
        product.id,
        past.map_or_else(|| "today".into(), |d| d.to_string())
    );
    let answer = block_on(lookup(provider.as_ref(), country, &product, past))??;
    log_http_stats(&pricer);
    let style = country.number_style();

    if parsed.switch("--json") {
        let result = match &answer {
            UrlAnswer::Quote(q) => json!({"status": "priced", "quote": q}),
            UrlAnswer::NotYetListed { first_listed, first_price } => {
                json!({"status": "not_yet_listed", "first_listed": first_listed, "first_price": first_price})
            }
            UrlAnswer::NoData(reason) => json!({"status": "no_data", "reason": reason}),
        };
        return Ok(Output::ok(json_text(&json!({
            "platform": provider.info().id,
            "country": country,
            "product": product,
            "date": past,
            "result": result,
        }))?));
    }
    let mut out = String::new();
    if let Some(asked) = date.filter(|_| past.is_none()) {
        out.push_str(&format!("Note: {asked} is not in the past, so today's prices are shown.\n\n"));
    }
    match answer {
        UrlAnswer::Quote(q) => out.push_str(&quote_text(provider.info().name, country, &q, style)),
        UrlAnswer::NotYetListed { first_listed, first_price } => {
            out.push_str(&format!(
                "{} did not list this product on {}.\nFirst listed {}{}\n",
                provider.info().name,
                past.map_or_else(String::new, |d| d.to_string()),
                first_listed,
                first_price.map(|p| format!(", first price {}", p.format(style))).unwrap_or_default()
            ));
        }
        UrlAnswer::NoData(reason) => {
            return Ok(Output { text: format!("{}: no price available: {reason}\n", provider.info().name), code: 1 });
        }
    }
    Ok(Output::ok(out))
}

async fn lookup(
    provider: &dyn PriceProvider,
    country: Country,
    product: &ProductRef,
    past: Option<Date>,
) -> Result<UrlAnswer, CliError> {
    let name = provider.info().name;
    let failed = |e: wmpcw_core::ProviderError| CliError::Failed(format!("{name}: {e}"));
    match past {
        None => Ok(UrlAnswer::Quote(Box::new(provider.current(country, product).await.map_err(failed)?))),
        Some(day) => match provider.price_on(country, product, day).await.map_err(failed)? {
            DatedPrice::Price(q) => Ok(UrlAnswer::Quote(Box::new(q))),
            DatedPrice::NotYetListed { first_listed, first_price } => {
                Ok(UrlAnswer::NotYetListed { first_listed, first_price })
            }
            DatedPrice::NoData { reason } => Ok(UrlAnswer::NoData(reason)),
        },
    }
}

fn quote_text(platform: &str, country: Country, q: &PriceQuote, style: NumberStyle) -> String {
    let mut pairs = vec![
        (
            "Product",
            q.title.clone().unwrap_or_else(|| format!("product {} (no title in the price history)", q.product.id)),
        ),
        ("Platform", format!("{platform} ({})", country.code())),
        ("Address", q.product.url.clone()),
        ("Price date", q.date.to_string()),
        ("Cheapest", q.lowest.format(style)),
        ("Typical", money(q.average, style)),
        ("Basis", basis_text(q)),
    ];
    if let Some(n) = q.offer_count {
        pairs.push(("Offers", n.to_string()));
    }
    let mut out = key_values(&pairs);
    if !q.offers.is_empty() {
        out.push('\n');
        let mut t = Table::new(vec![
            Column::left("merchant").max(40),
            Column::right("price"),
            Column::left("stock"),
            Column::left("address").max(70),
        ]);
        for o in q.offers.iter().take(MAX_OFFERS_SHOWN) {
            t.row([
                o.merchant.clone(),
                o.price.format(style),
                o.in_stock.map_or("?", |s| if s { "in stock" } else { "out of stock" }).to_string(),
                o.url.clone().unwrap_or_default(),
            ]);
        }
        out.push_str(&t.render());
        if q.offers.len() > MAX_OFFERS_SHOWN {
            out.push_str(&format!("... and {} more offers (--json lists all)\n", q.offers.len() - MAX_OFFERS_SHOWN));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmpcw_model::{ComponentKind, Currency, MatchedProduct, Offer, ProviderSummary, SkipReason};

    fn product() -> ProductRef {
        ProductRef { provider: "geizhals".into(), id: "1".into(), url: "https://geizhals.de/-a1.html".into() }
    }

    fn quote(lowest: i64, average: Option<i64>, basis: QuoteBasis) -> PriceQuote {
        PriceQuote {
            product: product(),
            title: Some("AMD Ryzen 5 5600X".into()),
            image_url: None,
            date: "2021-06-17".parse().unwrap(),
            lowest: Money::new(lowest, Currency::EUR),
            average: average.map(|a| Money::new(a, Currency::EUR)),
            offer_count: Some(3),
            offers: vec![Offer {
                merchant: "Shop".into(),
                price: Money::new(lowest, Currency::EUR),
                url: None,
                in_stock: Some(true),
            }],
            basis,
            conversion: None,
            platforms: Vec::new(),
        }
    }

    fn component(id: &str, name: &str, qty: u32) -> Component {
        let mut c = wmpcw_identify::manual_component(wmpcw_model::ComponentId::new(id), ComponentKind::Cpu, name, qty);
        c.skip = None;
        c
    }

    fn done(status: PriceStatus) -> ComponentPricing {
        ComponentPricing { matched: None, state: PriceState::Done(status) }
    }

    fn context(date: Option<Date>) -> PricingContext {
        PricingContext {
            generation: 0,
            region: Region { country: Country::DE, source: RegionSource::Manual },
            currency: Currency::EUR,
            date,
            providers: vec![ProviderSummary {
                id: "geizhals".into(),
                name: "Geizhals".into(),
                homepage: "https://geizhals.de".into(),
                history: wmpcw_model::HistoryDepth::Full,
                fallback: false,
            }],
        }
    }

    fn sample() -> (Vec<Component>, Vec<ComponentPricing>) {
        let mut skipped = component("gpu-0", "Radeon Graphics", 1);
        skipped.skip = Some(SkipReason::IntegratedGraphics);
        let components = vec![
            component("cpu-0", "AMD Ryzen 5 5600X", 1),
            component("ram-0", "Kit", 2),
            skipped,
            component("disk-0", "Mystery SSD", 1),
        ];
        let results = vec![
            done(PriceStatus::Priced(quote(12_900, Some(13_500), QuoteBasis::LiveOffers))),
            done(PriceStatus::Priced(quote(5_000, None, QuoteBasis::PriceHistory))),
            done(PriceStatus::Skipped(SkipReason::IntegratedGraphics)),
            done(PriceStatus::NoMatch),
        ];
        (components, results)
    }

    #[test]
    fn text_report_shows_rows_and_totals() {
        let (components, results) = sample();
        let ctx = context(None);
        let report = Report {
            region: ctx.region,
            context: &ctx,
            asked: None,
            scan_ms: 12.5,
            warnings: &[],
            components: &components,
            results: &results,
        };
        let text = text_report(&report);
        assert!(text.contains("Germany (DE)"), "{text}");
        assert!(text.contains("129,00 €"), "{text}");
        assert!(text.contains("live offers"));
        assert!(text.contains("platform history, 2021-06-17"));
        assert!(text.contains("not priced: integrated graphics"));
        assert!(text.contains("no matching product found"));
        // 129,00 + 2 x 50,00 = 229,00 cheapest; typical uses the lowest where no average exists
        assert!(text.contains("Total cheapest  229,00 €"), "{text}");
        assert!(text.contains("Total typical   "), "{text}");
        assert!(text.contains("2 of 3 priceable parts, 1 not priced on purpose"), "{text}");
        // ram-0 has quantity 2: the table shows one piece, the totals count both
        assert!(text.contains("prices are per piece"), "{text}");
        assert!(text.lines().all(|l| l == l.trim_end()));
        assert_eq!(sums_of(&report).priced, 2);
    }

    #[test]
    fn past_date_that_is_not_past_is_explained() {
        let (components, results) = sample();
        let ctx = context(None);
        let asked: Date = "2999-01-01".parse().unwrap();
        let report = Report {
            region: ctx.region,
            context: &ctx,
            asked: Some(asked),
            scan_ms: 1.0,
            warnings: &["w".to_string()],
            components: &components,
            results: &results,
        };
        let text = text_report(&report);
        assert!(text.contains("2999-01-01 is not in the past"));
        assert!(text.contains("Scan warning: w"));
    }

    #[test]
    fn json_report_has_totals_and_components() {
        let (components, results) = sample();
        let ctx = context(Some("2021-06-18".parse().unwrap()));
        let report = Report {
            region: ctx.region,
            context: &ctx,
            asked: ctx.date,
            scan_ms: 1.0,
            warnings: &[],
            components: &components,
            results: &results,
        };
        let value: serde_json::Value = serde_json::from_str(&json_report(&report).unwrap()).unwrap();
        assert_eq!(value["date"], "2021-06-18");
        assert_eq!(value["components"].as_array().map(Vec::len), Some(4));
        assert_eq!(value["totals"]["priced"], 2);
        assert_eq!(value["currency"], "EUR");
    }

    #[test]
    fn converted_and_archived_quotes_are_labelled() {
        let mut q = quote(
            10_000,
            None,
            QuoteBasis::ArchiveSnapshot {
                captured: "2021-06-15".parse().unwrap(),
                url: "https://web.archive.org/x".into(),
            },
        );
        assert_eq!(basis_text(&q), "web archive copy of 2021-06-15");
        q.basis = QuoteBasis::LiveOffers;
        q.conversion = Some(wmpcw_model::Conversion {
            source_country: Country::US,
            original_lowest: Money::new(11_000, Currency::USD),
            rate: 0.9,
            rate_date: "2021-06-17".parse().unwrap(),
        });
        let text = basis_text(&q);
        assert!(text.contains("converted from US $110.00 (rate 0.9000, 2021-06-17)"), "{text}");
    }

    #[test]
    fn unfinished_and_failed_parts_do_not_break_the_row() {
        let c = component("cpu-0", "X", 1);
        let failed = done(PriceStatus::Failed { message: "all platforms errored".into() });
        let r = row(&c, &failed, NumberStyle::English);
        assert_eq!(r.len(), 8);
        assert!(r[7].contains("failed: all platforms errored"));
        let pending = ComponentPricing {
            matched: Some(MatchedProduct {
                product: product(),
                title: "T".into(),
                image_url: None,
                score: 90,
                pinned: false,
            }),
            state: PriceState::Searching,
        };
        assert_eq!(row(&c, &pending, NumberStyle::English).len(), 8);
        let early =
            done(PriceStatus::NotYetAvailable { first_listed: Some("2020-11-05".parse().unwrap()), first_price: None });
        assert!(row(&c, &early, NumberStyle::English)[7].contains("first listed 2020-11-05"));
    }

    #[test]
    fn quote_text_lists_offers() {
        let q = quote(12_900, Some(13_500), QuoteBasis::LiveOffers);
        let text = quote_text("Geizhals", Country::DE, &q, NumberStyle::Continental);
        assert!(text.contains("Cheapest    129,00 €"), "{text}");
        assert!(text.contains("in stock"));
        assert!(text.contains("Offers      3"));
    }

    #[test]
    fn price_url_checks_its_arguments() {
        let none = Parsed::default();
        assert!(matches!(price_url(&none), Err(CliError::Usage(_))));
        let bad = Parsed { positionals: vec!["https://example.org/x".into(), "y".into()], ..Parsed::default() };
        assert!(matches!(price_url(&bad), Err(CliError::Usage(_))));
    }
}
