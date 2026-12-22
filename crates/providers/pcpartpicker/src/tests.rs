//! Parser and logic tests against real pages saved during research (tests/fixtures, trimmed to the
//! head scripts, the country selector and the offers table; bytes of each fragment unchanged).

use super::*;
use crate::chart::DayPrices;
use crate::market::{is_archived_product_page, parse_product_url, site_for};
use crate::page::{PageKind, parse_amount, parse_page};
use wmpcw_core::HttpConfig;
use wmpcw_model::{Currency, QueryKind};

const US_5600X_730: &str = include_str!("../tests/fixtures/us_5600x_history730.html");
const DE_5600X: &str = include_str!("../tests/fixtures/de_5600x.html");
const DK_5600X: &str = include_str!("../tests/fixtures/dk_5600x.html");
const NO_5600X: &str = include_str!("../tests/fixtures/no_5600x.html");
const CZ_NO_OFFERS: &str = include_str!("../tests/fixtures/cz_5600x_no_offers.html");
const US_MX500: &str = include_str!("../tests/fixtures/us_mx500_amazon_plus.html");
const US_3060TI_GONE: &str = include_str!("../tests/fixtures/us_3060ti_discontinued.html");
const WB_5600X_2021: &str = include_str!("../tests/fixtures/wb_20210630142409_5600x.html");
const WB_RAM_2019: &str = include_str!("../tests/fixtures/wb_20190301182114_ram_legacy.html");
const IN_REGION_GONE: &str = include_str!("../tests/fixtures/in_region_not_available.html");
const US_NOT_FOUND: &str = include_str!("../tests/fixtures/us_page_not_found.html");
const WB_BLOCK_PAGE: &str = include_str!("../tests/fixtures/wb_unavailable_blockpage.html");
const US_CHALLENGE: &str = include_str!("../tests/fixtures/us_403_challenge.html");
const CDX_5600X: &str = include_str!("../tests/fixtures/cdx_g94BD3_all.txt");

fn day(y: i16, m: i8, d: i8) -> Date {
    Date::constant(y, m, d)
}

fn site(code: &[u8; 2]) -> &'static Site {
    site_for(Country::from_code(*code)).expect("site exists")
}

fn prices(answer: DayPrices) -> Vec<(String, i64)> {
    match answer {
        DayPrices::Prices(values) => values,
        other => panic!("expected prices, got {other:?}"),
    }
}

fn quote(answer: Result<DatedPrice, ChartGap>) -> PriceQuote {
    match answer {
        Ok(DatedPrice::Price(q)) => q,
        other => panic!("expected a price, got {other:?}"),
    }
}

// ---------------------------------------------------------------- live product page

#[test]
fn us_page_title_picture_region() {
    let page = parse_page(US_5600X_730, "pcpartpicker.com");
    assert_eq!(page.kind, PageKind::Product);
    assert_eq!(page.title.as_deref(), Some("AMD Ryzen 5 5600X 3.7 GHz 6-Core Processor (100-100000065BOX)"));
    assert_eq!(
        page.image_url.as_deref(),
        Some("https://cdna.pcpartpicker.com/static/forever/images/product/3ef757133d38ac40afe75da691ba7d60.1600.jpg")
    );
    assert_eq!(page.region.as_deref(), Some("us"));
}

#[test]
fn us_page_offers_item_price_is_base_minus_promo() {
    let page = parse_page(US_5600X_730, "pcpartpicker.com");
    let summary: Vec<(&str, i64, Option<i64>, Option<bool>)> =
        page.offers.iter().map(|o| (o.merchant.as_str(), o.item_cents, o.total_cents, o.in_stock)).collect();
    assert_eq!(
        summary,
        vec![
            ("Newegg", 13400, Some(13400), Some(true)),
            ("Amazon", 15980, Some(15980), Some(true)),
            // "Available soon" is not deliverable now.
            ("MemoryC", 18505, Some(18505), Some(false)),
            // `alt="B&amp;H"` is decoded.
            ("B&H", 29900, Some(29900), Some(true)),
        ]
    );
    let newegg = page.offers.first().and_then(|o| o.url.as_deref()).unwrap_or("");
    assert!(newegg.starts_with("https://click.linksynergy.com/deeplink?id=8BacdVP0GFs&mid=44583&murl="), "{newegg}");
    assert!(page.offers.iter().all(|o| o.total_complete));
}

#[test]
fn us_quote_from_offers() {
    let page = parse_page(US_5600X_730, "pcpartpicker.com");
    let quote = quote_from_offers(site(b"US"), "g94BD3", page, day(2026, 12, 19)).expect("quote");
    assert_eq!(quote.lowest, Money::new(13400, Currency::USD));
    // MemoryC ("Available soon") is left out: mean of 134.00, 159.80, 299.00.
    assert_eq!(quote.average, Some(Money::new(19760, Currency::USD)));
    assert_eq!(quote.offer_count, Some(3));
    assert_eq!(quote.offers.len(), 3);
    assert_eq!(quote.basis, QuoteBasis::LiveOffers);
    assert_eq!(quote.date, day(2026, 12, 19));
    assert_eq!(quote.product.url, "https://pcpartpicker.com/product/g94BD3/");
    assert!(quote.image_url.is_some());
}

#[test]
fn de_offers_exclude_shipping_and_out_of_stock() {
    let page = parse_page(DE_5600X, "de.pcpartpicker.com");
    assert_eq!(page.region.as_deref(), Some("de"));
    assert_eq!(page.offers.len(), 10);
    let proshop = page.offers.iter().find(|o| o.merchant == "Proshop").expect("Proshop row");
    // €144.36 base + €4.99 shipping = €149.35 total; the item price is the base.
    assert_eq!((proshop.item_cents, proshop.total_cents), (14436, Some(14935)));
    let caseking = page.offers.iter().find(|o| o.merchant == "Caseking").expect("Caseking row");
    assert_eq!(caseking.in_stock, Some(false));

    let quote = quote_from_offers(site(b"DE"), "g94BD3", page, day(2026, 12, 19)).expect("quote");
    assert_eq!(quote.lowest, Money::new(14253, Currency::EUR));
    // Mean of the five cheapest in stock: 142.53, 142.53, 144.36, 149.00, 149.30.
    assert_eq!(quote.average, Some(Money::new(14554, Currency::EUR)));
    assert_eq!(quote.offer_count, Some(9));
    assert_eq!(quote.offers.len(), 5);
    assert_eq!(quote.product.url, "https://de.pcpartpicker.com/product/g94BD3/");
}

#[test]
fn nordic_price_signs_before_and_after() {
    let dk = parse_page(DK_5600X, "dk.pcpartpicker.com");
    assert_eq!(dk.offers.iter().map(|o| o.item_cents).collect::<Vec<_>>(), vec![118_900, 125_300]);
    assert_eq!(dk.region.as_deref(), Some("dk"));
    let no = parse_page(NO_5600X, "no.pcpartpicker.com");
    assert_eq!(no.offers.iter().map(|o| o.item_cents).collect::<Vec<_>>(), vec![167_900, 171_000, 200_900]);
    let quote = quote_from_offers(site(b"NO"), "g94BD3", no, day(2026, 12, 19)).expect("quote");
    assert_eq!(quote.lowest, Money::new(167_900, Currency::NOK));
}

#[test]
fn no_offers_and_empty_chart() {
    let page = parse_page(CZ_NO_OFFERS, "cz.pcpartpicker.com");
    assert_eq!(page.kind, PageKind::Product);
    assert!(page.offers.is_empty());
    let chart = page.chart.clone().expect("chart present (empty)");
    assert!(chart.is_empty());
    assert!(matches!(quote_from_offers(site(b"CZ"), "g94BD3", page, day(2026, 12, 19)), Err(ProviderError::NoOffers)));
}

#[test]
fn amazon_total_with_unknown_shipping() {
    let page = parse_page(US_MX500, "pcpartpicker.com");
    let amazon = page.offers.first().expect("one offer");
    assert_eq!(amazon.merchant, "Amazon");
    assert_eq!(amazon.item_cents, 36285);
    assert!(!amazon.total_complete);
    assert_eq!(page.title.as_deref(), Some("Crucial MX500 1 TB 2.5\" Solid State Drive (CT1000MX500SSD1)"));
}

#[test]
fn discontinued_product_has_no_chart_answer() {
    let page = parse_page(US_3060TI_GONE, "pcpartpicker.com");
    assert!(page.offers.is_empty());
    let chart = page.chart.as_ref().expect("chart");
    assert!(chart.is_empty());
    // An empty chart says nothing: the caller goes on to the web archive.
    assert_eq!(
        dated_price(site(b"US"), "b6TzK8", &page, chart, day(2025, 6, 1), QuoteBasis::PriceHistory),
        Err(ChartGap::Empty)
    );
}

#[test]
fn page_kinds() {
    assert_eq!(parse_page(IN_REGION_GONE, "in.pcpartpicker.com").kind, PageKind::RegionNotAvailable);
    assert_eq!(parse_page(US_NOT_FOUND, "pcpartpicker.com").kind, PageKind::NotFound);
    assert_eq!(parse_page(WB_BLOCK_PAGE, "de.pcpartpicker.com").kind, PageKind::Unavailable);
    let challenge = parse_page(US_CHALLENGE, "pcpartpicker.com");
    assert_eq!(challenge.kind, PageKind::Other);
    assert!(challenge.title.is_none() && challenge.chart.is_none());
    assert_eq!(parse_page("", "pcpartpicker.com").kind, PageKind::Other);
}

// ---------------------------------------------------------------- live chart (730 days)

#[test]
fn live_chart_window_and_day_values() {
    let page = parse_page(US_5600X_730, "pcpartpicker.com");
    let chart = page.chart.as_ref().expect("chart");
    assert_eq!(chart.window, Some((1_734_582_561_000, 1_797_654_561_000)));
    assert_eq!(chart.series.len(), 6);
    // Reference values (research/pcpartpicker/parse_pcpp.py) for 2025-12-19 12:00 UTC.
    let values = prices(chart.on_day(day(2025, 12, 19)));
    assert_eq!(
        values,
        vec![("GameStop".to_string(), 16598), ("B&H".to_string(), 19999), ("MemoryC".to_string(), 20151)]
    );
    let quote = quote(dated_price(site(b"US"), "g94BD3", &page, chart, day(2025, 12, 19), QuoteBasis::PriceHistory));
    assert_eq!(quote.lowest, Money::new(16598, Currency::USD));
    assert_eq!(quote.average, Some(Money::new(19999, Currency::USD)));
    assert_eq!(quote.offer_count, Some(3));
    assert_eq!(quote.basis, QuoteBasis::PriceHistory);
    assert!(quote.offers.is_empty());
    // Before the window starts.
    assert_eq!(chart.on_day(day(2024, 12, 18)), DayPrices::NotCovered);
    assert_eq!(chart.on_day(day(2026, 12, 20)), DayPrices::NotCovered);
}

#[test]
fn live_chart_daily_history() {
    let page = parse_page(US_5600X_730, "pcpartpicker.com");
    let history = history_from_chart(site(b"US"), "g94BD3", page.chart.as_ref().expect("chart"));
    let first = history.points.first().expect("points");
    let last = history.points.last().expect("points");
    assert_eq!(first.date, day(2024, 12, 19));
    assert_eq!(last.date, day(2026, 12, 19));
    assert!(history.points.len() > 700 && history.points.len() <= 731, "{}", history.points.len());
    assert!(history.points.windows(2).all(|w| w[0].date < w[1].date));
    // The window start carries the price valid then: the product is older than the chart.
    assert_eq!(history.first_listed, None);
    assert_eq!(history.at(day(2025, 12, 19), 0).map(|p| p.lowest.cents), Some(16598));
}

#[test]
fn not_yet_listed_needs_a_chart_starting_before() {
    // Window from 2024-01-01; the first merchant point is 2024-06-01 (ms 1717200000000 = 00:00 UTC).
    let json = r#"[{"label":"Shop A","data":[[1717243200000,19999],[1720000000000,18999]]},
                   {"label":"Shop B","data":[[1717300000000,null],[1718000000000,21000]]}]"#;
    let chart = Chart::from_json(json, Some((1_704_067_200_000, 1_735_603_200_000))).expect("chart");
    assert_eq!(
        chart.on_day(day(2024, 3, 1)),
        DayPrices::NotYetListed { first_listed: day(2024, 6, 1), first_price: Some(19999) }
    );
    assert_eq!(chart.first_listed(), Some(day(2024, 6, 1)));
    assert_eq!(prices(chart.on_day(day(2024, 6, 20))), vec![("Shop A".into(), 19999), ("Shop B".into(), 21000)]);

    // Same, but a merchant point (even `null`) at the window start: listed, nothing in stock.
    let json = r#"[{"label":"Shop A","data":[[1704067200000,null],[1717243200000,19999]]}]"#;
    let chart = Chart::from_json(json, Some((1_704_067_200_000, 1_735_603_200_000))).expect("chart");
    assert_eq!(chart.on_day(day(2024, 3, 1)), DayPrices::NoneListed);
    assert_eq!(chart.first_listed(), None);
}

#[test]
fn a_price_of_the_same_week_stands_in_for_an_empty_day() {
    let page = parse_page(US_5600X_730, "pcpartpicker.com");
    let json = r#"[{"label":"Shop A","data":[[1717243200000,19999],[1720000000000,18999]]}]"#;
    let chart = Chart::from_json(json, Some((1_704_067_200_000, 1_735_603_200_000))).expect("chart");
    let ask = |d: Date| dated_price(site(b"US"), "g94BD3", &page, &chart, d, QuoteBasis::PriceHistory);
    // Four days before the first price: the first price, dated with its real day (a later one).
    let quote = quote(ask(day(2024, 5, 28)));
    assert_eq!(quote.lowest, Money::new(19999, Currency::USD));
    assert!(quote.date >= day(2024, 5, 29) && quote.date <= day(2024, 6, 4), "{}", quote.date);
    // Three weeks before: still not listed.
    assert!(matches!(ask(day(2024, 5, 10)), Ok(DatedPrice::NotYetListed { .. })));
}

#[test]
fn an_earlier_copy_gives_its_latest_price_of_the_week_before() {
    let page = parse_page(US_5600X_730, "pcpartpicker.com");
    // Prices from 2024-06-01 on; the copy's chart ends on 2024-07-03.
    let json = r#"[{"label":"Shop A","data":[[1717243200000,19999],[1720000000000,18999]]}]"#;
    let chart = Chart::from_json(json, Some((1_704_067_200_000, 1_720_051_200_000))).expect("chart");
    let ask = |newest: Date, oldest: Date| {
        last_price_before(site(b"US"), "g94BD3", &page, &chart, newest, oldest, &QuoteBasis::PriceHistory)
    };
    let Some(DatedPrice::Price(found)) = ask(day(2024, 6, 20), day(2024, 6, 15)) else { panic!("no price") };
    assert_eq!((found.date, found.lowest), (day(2024, 6, 20), Money::new(19999, Currency::USD)));
    // Nothing older than the week is used.
    assert!(ask(day(2024, 5, 20), day(2024, 5, 15)).is_none());
}

#[test]
fn chart_tolerates_odd_points() {
    let json = r#"[{"label":" X ","data":[[1704067200000,1000.4],["bad"],[1704153600000,-5],[1704240000000,2000]]},
                   {"label":"Empty","data":[]}]"#;
    let chart = Chart::from_json(json, None).expect("chart");
    assert_eq!(chart.series.len(), 1);
    assert_eq!(chart.series[0].label, "X");
    assert_eq!(
        chart.series[0].points,
        vec![(1_704_067_200_000, Some(1000)), (1_704_153_600_000, None), (1_704_240_000_000, Some(2000))]
    );
    assert_eq!(chart.span(), Some((1_704_067_200_000, 1_704_240_000_000)));
    assert!(Chart::from_json("[{]", None).is_err());
}

// ---------------------------------------------------------------- archived copies

#[test]
fn archived_2021_copy_gives_price_of_2021_06_18() {
    let page = parse_page(WB_5600X_2021, "pcpartpicker.com");
    assert_eq!(page.kind, PageKind::Product);
    assert_eq!(page.region.as_deref(), Some("us"));
    assert_eq!(page.title.as_deref(), Some("AMD Ryzen 5 5600X 3.7 GHz 6-Core Processor (100-100000065BOX)"));
    // Archived shop links are relative.
    assert_eq!(page.offers.first().and_then(|o| o.url.as_deref()), Some("https://pcpartpicker.com/mr/amazon/g94BD3"));
    let chart = page.chart.as_ref().expect("chart");
    // NOTES 4.4: Newegg 299.99, Adorama 329.99, Walmart 299.99, B&H 299.00, MemoryC 369.99, Best Buy 299.00.
    let values = prices(chart.on_day(day(2021, 6, 18)));
    let mut cents: Vec<i64> = values.iter().map(|(_, v)| *v).collect();
    cents.sort_unstable();
    assert_eq!(cents, vec![29900, 29900, 29999, 29999, 32999, 36999]);

    let basis = QuoteBasis::ArchiveSnapshot {
        captured: day(2021, 6, 30),
        url: "https://web.archive.org/web/20210630142409/https://pcpartpicker.com/product/g94BD3/x".into(),
    };
    let quote = quote(dated_price(site(b"US"), "g94BD3", &page, chart, day(2021, 6, 18), basis.clone()));
    assert_eq!(quote.lowest, Money::new(29900, Currency::USD));
    // Median, not the mean 316.33 that MemoryC pulls up.
    assert_eq!(quote.average, Some(Money::new(29999, Currency::USD)));
    assert_eq!(quote.offer_count, Some(6));
    assert_eq!(quote.date, day(2021, 6, 18));
    assert_eq!(quote.basis, basis);
    // The copy's window (2021-03-02 .. 2021-06-30) does not reach further back.
    assert_eq!(chart.on_day(day(2021, 3, 1)), DayPrices::NotCovered);
}

#[test]
fn legacy_2019_copy_with_phistmulti() {
    let page = parse_page(WB_RAM_2019, "pcpartpicker.com");
    assert_eq!(
        page.title.as_deref(),
        Some("Corsair - Vengeance LPX 16 GB (2 x 8 GB) DDR4-3200 Memory (CMK16GX4M2B3200C16)")
    );
    assert_eq!(
        page.image_url.as_deref(),
        Some("https://cdn.pcpartpicker.com/static/forever/images/product/835ab3efad1be13bbe53beef3e3c6f96.1600.jpg")
    );
    let chart = page.chart.as_ref().expect("phistmulti chart");
    assert_eq!(chart.window, None);
    // NOTES 4.4: Corsair 129.99, Newegg 124.99, Newegg Business 124.99, B&H 144.00.
    let values = prices(chart.on_day(day(2019, 3, 1)));
    assert_eq!(values.first(), Some(&("Newegg".to_string(), 12499)));
    let mut cents: Vec<i64> = values.iter().map(|(_, v)| *v).collect();
    cents.sort_unstable();
    assert_eq!(cents, vec![12499, 12499, 12999, 14400]);
}

#[test]
fn archive_index_rows_filtered_to_the_product_page() {
    let us = site(b"US");
    let originals: Vec<&str> = CDX_5600X.lines().filter_map(|l| l.split_whitespace().nth(1)).collect();
    assert!(originals.len() > 200);
    let accepted: Vec<&str> = originals.iter().copied().filter(|o| is_archived_product_page(o, us, "g94BD3")).collect();
    assert!(accepted.len() >= 150, "{}", accepted.len());
    assert!(accepted.iter().all(|o| !o.contains("/reviews/") && !o.contains('?') && !o.contains('%')));
    assert!(is_archived_product_page("https://pcpartpicker.com/product/g94BD3/", us, "g94BD3"));
    assert!(is_archived_product_page("http://www.pcpartpicker.com/product/g94BD3", us, "g94BD3"));
    assert!(!is_archived_product_page(
        "https://pcpartpicker.com/product/g94BD3/amd-ryzen-5-5600x-37-ghz-6-core-processor-100-100000065box)",
        us,
        "g94BD3"
    ));
    // Ids are case-sensitive; the index is not.
    assert!(!is_archived_product_page("https://pcpartpicker.com/product/G94BD3/", us, "g94BD3"));
    assert!(!is_archived_product_page("https://pcpartpicker.com/product/g94BD3x/", us, "g94BD3"));
    assert!(!is_archived_product_page("https://de.pcpartpicker.com/product/g94BD3/", us, "g94BD3"));
    assert!(is_archived_product_page("https://de.pcpartpicker.com/product/g94BD3/", site(b"DE"), "g94BD3"));
}

#[test]
fn usable_captures_one_per_day_oldest_first() {
    let capture = |ts: &str, original: &str, status: u16| Capture {
        timestamp: ts.to_string(),
        date: Date::strptime("%Y%m%d", ts.get(..8).unwrap_or("")).expect("date"),
        original: original.to_string(),
        status,
        mime: "text/html".to_string(),
    };
    let page = "https://pcpartpicker.com/product/g94BD3/amd-ryzen-5-5600x";
    let rows = vec![
        capture("20210702100000", page, 200),
        capture("20210630142409", page, 200),
        capture("20210630200000", "https://pcpartpicker.com/product/g94BD3/", 200),
        capture("20210625000000", "https://pcpartpicker.com/product/g94BD3/reviews/amd", 200),
        capture("20210624000000", page, 404),
    ];
    let usable = usable_captures(&rows, site(b"US"), "g94BD3");
    let stamps: Vec<&str> = usable.iter().map(|c| c.timestamp.as_str()).collect();
    assert_eq!(stamps, vec!["20210630142409", "20210702100000"]);
}

// ---------------------------------------------------------------- addresses and markets

#[test]
fn product_addresses_of_every_site() {
    let cases = [
        ("https://pcpartpicker.com/product/g94BD3/amd-ryzen-5-5600x-37-ghz", "US", "g94BD3"),
        ("pcpartpicker.com/product/g94BD3", "US", "g94BD3"),
        ("HTTPS://WWW.PCPartPicker.com/product/g94BD3/?history_days=730#prices", "US", "g94BD3"),
        ("https://de.pcpartpicker.com/product/g94BD3/", "DE", "g94BD3"),
        ("https://uk.pcpartpicker.com/product/WRrYcf/msi-geforce-rtx-3070", "GB", "WRrYcf"),
        ("http://se.pcpartpicker.com/product/g94BD3/reviews/", "SE", "g94BD3"),
        ("  https://sa.pcpartpicker.com/product/p6RFf7  ", "SA", "p6RFf7"),
    ];
    for (url, country, id) in cases {
        let (site, parsed) = parse_product_url(url).unwrap_or_else(|| panic!("{url} not recognised"));
        assert_eq!((site.country.code(), parsed), (country, id), "{url}");
    }
    for url in [
        "https://in.pcpartpicker.com/product/g94BD3/",
        "https://pcpartpicker.com/list/abc123",
        "https://pcpartpicker.com/product/g94BD/",
        "https://pcpartpicker.com/product/g94-D3/",
        "https://pcpartpicker.com.evil.example/product/g94BD3/",
        "https://geizhals.de/product/g94BD3/",
        "",
    ] {
        assert!(parse_product_url(url).is_none(), "{url} accepted");
    }
}

#[test]
fn markets_match_sites() {
    assert_eq!(MARKETS.len(), SITES.len());
    for (market, site) in MARKETS.iter().zip(SITES.iter()) {
        assert_eq!((market.country, market.currency), (site.country, site.currency));
        assert!(site.host.ends_with("pcpartpicker.com"));
    }
    assert_eq!(site(b"GB").host, "uk.pcpartpicker.com");
    assert_eq!(site(b"US").currency, Currency::USD);
    assert!(site_for(Country::JP).is_none());
}

#[test]
fn amounts() {
    assert_eq!(parse_amount("$179.00"), Some(17900));
    assert_eq!(parse_amount("-$45.00"), Some(4500));
    assert_eq!(parse_amount("€142.53"), Some(14253));
    assert_eq!(parse_amount("kr1679.00"), Some(167_900));
    assert_eq!(parse_amount("1189.00kr"), Some(118_900));
    assert_eq!(parse_amount("695.00zł"), Some(69500));
    assert_eq!(parse_amount("1000.74RON"), Some(100_074));
    assert_eq!(parse_amount("$2,024.5"), Some(202_450));
    assert_eq!(parse_amount("$362.85 +"), Some(36285));
    assert_eq!(parse_amount("+FREE s/h"), None);
    assert_eq!(parse_amount(""), None);
}

// ---------------------------------------------------------------- provider without network

fn provider() -> PcPartPicker {
    let http = Http::new(HttpConfig::default()).expect("http client");
    PcPartPicker::new(http.clone(), Wayback::new(http))
}

#[tokio::test]
async fn search_is_unsupported_without_a_request() {
    let p = provider();
    let query = SearchQuery::new("ryzen 5 5600x".to_string(), QueryKind::Model);
    let result = p.search(Country::US, &query, ComponentKind::Cpu).await;
    assert!(matches!(result, Err(ProviderError::Unsupported(_))));
    assert!(!p.info().searchable);
    assert_eq!(p.info().history, HistoryDepth::Days(730));
    assert_eq!(p.http.stats().network_requests, 0);
}

#[tokio::test]
async fn unknown_country_and_foreign_reference_fail_without_a_request() {
    let p = provider();
    let (country, product) = p.parse_url("https://de.pcpartpicker.com/product/g94BD3/").expect("address");
    assert_eq!(country, Country::DE);
    assert_eq!(product.url, "https://de.pcpartpicker.com/product/g94BD3/");
    assert_eq!(p.currency(Country::DE), Some(Currency::EUR));
    assert!(matches!(p.current(Country::JP, &product).await, Err(ProviderError::Unsupported(_))));
    let foreign = ProductRef { provider: "geizhals".into(), id: "g94BD3".into(), url: String::new() };
    assert!(matches!(p.current(Country::DE, &foreign).await, Err(ProviderError::NotFound)));
    let future = p.price_on(Country::DE, &product, day(2999, 1, 1)).await.expect("answer");
    assert!(matches!(future, DatedPrice::NoData { .. }));
    assert_eq!(p.http.stats().network_requests, 0);
}

// ---------------------------------------------------------------- review additions

/// Reads `date` from a trimmed archived copy the way `price_from_archive` does.
fn archived_quote(html: &str, date: Date) -> PriceQuote {
    let page = parse_page(html, "pcpartpicker.com");
    assert_eq!(page.kind, PageKind::Product);
    assert_eq!(page.region.as_deref(), Some("us"));
    let chart = page.chart.as_ref().expect("chart");
    let basis = QuoteBasis::ArchiveSnapshot { captured: date, url: String::new() };
    quote(dated_price(site(b"US"), "abcdef", &page, chart, date, basis))
}

#[test]
fn archived_2021_copies_of_other_parts_match_the_notes() {
    // NOTES 4.4, 2021-06-18 (min over merchants; the median instead of the mean).
    let d = day(2021, 6, 18);
    let usd = |cents| Money::new(cents, Currency::USD);

    // RAM: Corsair 88.99, MemoryC 121.32, Best Buy 88.99, Newegg 88.99. The notes also list
    // Walmart 106.99, but its series reads `[1624015316000,10699],[1624015316000,null]`: the offer
    // ended at 11:21 UTC, before the 12:00 reading.
    let q = archived_quote(include_str!("../tests/fixtures/wb_20210716011231_ram_chart.html"), d);
    assert_eq!((q.lowest, q.average, q.offer_count), (usd(8899), Some(usd(8899)), Some(4)));

    // RTX 3070 Trio: Newegg 809.98, Monoprice 1599.99, Best Buy null.
    let q = archived_quote(include_str!("../tests/fixtures/wb_20210807220355_gpu_chart.html"), d);
    assert_eq!((q.lowest, q.offer_count), (usd(80998), Some(2)));

    // PSU: B&H 139.90 (Newegg Sellers only lists from 2021-07-16 on).
    let q = archived_quote(include_str!("../tests/fixtures/wb_20210815103248_psu_chart.html"), d);
    assert_eq!((q.lowest, q.average, q.offer_count), (usd(13990), Some(usd(13990)), Some(1)));

    // SSD: Adorama / Best Buy / Newegg / B&H 159.99.
    let q = archived_quote(include_str!("../tests/fixtures/wb_20210826081808_ssd_chart.html"), d);
    assert_eq!((q.lowest, q.average, q.offer_count), (usd(15999), Some(usd(15999)), Some(4)));

    // B550-F: Walmart 189.00, Newegg 178.99, Best Buy 178.99, B&H 178.00, Adorama 196.94, ASUS 189.99.
    let q = archived_quote(include_str!("../tests/fixtures/wb_20210826115402_mb_chart.html"), d);
    assert_eq!((q.lowest, q.offer_count), (usd(17800), Some(6)));
    let median = q.average.expect("median").cents;
    assert!((18399..=18400).contains(&median), "{median}");
}

#[test]
fn archive_index_rows_with_default_port() {
    // 2016 captures of the RAM page are indexed as `http://pcpartpicker.com:80/...`.
    let us = site(b"US");
    let original = "http://pcpartpicker.com:80/product/p6RFf7/corsair-memory-cmk16gx4m2b3200c16";
    assert!(is_archived_product_page(original, us, "p6RFf7"));
    assert!(is_archived_product_page("https://www.pcpartpicker.com:443/product/p6RFf7/", us, "p6RFf7"));
    assert!(!is_archived_product_page("http://pcpartpicker.com:8080/product/p6RFf7/", us, "p6RFf7"));
    let (site, id) = parse_product_url("https://pcpartpicker.com:443/product/p6RFf7/").expect("address");
    assert_eq!((site.country, id), (Country::US, "p6RFf7"));
}

#[test]
fn block_page_text_found_when_2k_cut_falls_inside_a_character() {
    let mut html = String::from("<html><body>PCPartPicker is unavailable. Refcode: X1 ");
    if (2048 - html.len()) % 2 == 0 {
        html.push(' ');
    }
    while html.len() < 3000 {
        html.push('é');
    }
    assert!(!html.is_char_boundary(2048));
    assert_eq!(parse_page(&html, "pcpartpicker.com").kind, PageKind::Unavailable);
}

#[test]
fn cached_page_refreshed_when_older_than_the_callers_lifetime() {
    let hours = |h: u64| Some(Duration::from_secs(h * 3600));
    // A copy stored by `history` (12 h) is too old for `current` (6 h) after 7 hours ...
    assert!(needs_refresh(true, hours(7), PageKind::Product, PRODUCT_TTL));
    // ... but still fine for `history` and `price_on`.
    assert!(!needs_refresh(true, hours(7), PageKind::Product, HISTORY_TTL));
    assert!(!needs_refresh(true, hours(5), PageKind::Product, PRODUCT_TTL));
    // A fresh download is never fetched twice; an unknown age counts as fresh.
    assert!(!needs_refresh(false, hours(30), PageKind::Product, PRODUCT_TTL));
    assert!(!needs_refresh(true, None, PageKind::Unavailable, PRODUCT_TTL));
    // A cached block page is asked for again after 15 minutes.
    let minutes = |m: u64| Some(Duration::from_secs(m * 60));
    assert!(needs_refresh(true, minutes(16), PageKind::Unavailable, HISTORY_TTL));
    assert!(!needs_refresh(true, minutes(14), PageKind::Unavailable, HISTORY_TTL));
}

#[test]
fn damaged_chart_times_are_dropped() {
    // A window ending at i64::MAX used to overflow `start + DAY_MS` and make `daily_lowest` walk
    // ~10^14 days; a point in the year 30000 did the same through the span of the points.
    let json = r#"[{"label":"A","data":[[1704067200000,10000],[900000000000000,20000],[-5,1]]}]"#;
    let chart = Chart::from_json(json, Some((0, i64::MAX))).expect("chart");
    assert_eq!(chart.window, None);
    assert_eq!(chart.series.first().map(|s| s.points.len()), Some(1));
    assert_eq!(chart.span(), Some((1704067200000, 1704067200000)));
    assert_eq!(chart.daily_lowest().len(), 1);
    assert_eq!(chart.on_day(day(2024, 1, 1)), DayPrices::Prices(vec![("A".to_string(), 10000)]));
    assert_eq!(chart.first_listed(), None);
}
