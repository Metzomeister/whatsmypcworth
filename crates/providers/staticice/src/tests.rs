//! Provider-level tests on saved pages; nothing here touches the network.

use super::*;
use wmpcw_model::{Currency, Money};

fn fixture(name: &str) -> Page {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let text: String = bytes.iter().map(|&b| char::from(b)).collect();
    parse_page(&text).expect("fixture parses")
}

fn q(text: &str) -> Query {
    Query::parse(text).expect("query")
}

fn capture(date: Date, original: &str) -> Capture {
    Capture {
        timestamp: format!("{:04}{:02}{:02}120000", date.year(), date.month(), date.day()),
        date,
        original: original.to_string(),
        status: 200,
        mime: "text/html".to_string(),
    }
}

#[test]
fn info_is_au_archive_only() {
    assert_eq!(INFO.id, "staticice");
    assert_eq!(INFO.history, HistoryDepth::ArchiveOnly);
    assert_eq!(MARKETS[0].currency, Currency::AUD);
    assert_eq!(MARKETS[0].country, AU);
}

#[test]
fn part_numbers() {
    assert_eq!(mpn_of("AMD Ryzen 5 5600X (100-100000065BOX)").as_deref(), Some("100-100000065BOX"));
    assert_eq!(mpn_of("Crucial MX500 1TB [CT1000MX500SSD1]").as_deref(), Some("CT1000MX500SSD1"));
    assert_eq!(mpn_of("DDR4 Kit (3600MHz)"), None);
    assert_eq!(mpn_of("Cooler (Black)"), None);
    assert_eq!(mpn_of("No brackets 100-100000065BOX"), None);
    // Leading brackets, and the first bracket that looks like a part number.
    assert_eq!(mpn_of("[100-100000065BOX] AMD Ryzen 5 5600X (3.7GHz)").as_deref(), Some("100-100000065BOX"));
    assert_eq!(mpn_of("Cooler (Black) [AB-12345] [Avail: In Stock]").as_deref(), Some("AB-12345"));
    // Specifications are no part numbers.
    assert_eq!(mpn_of("Corsair 16GB (2x8GB) DDR4"), None);
    assert_eq!(mpn_of("Kingston Fury [DDR4-3200] 16GB"), None);
    assert_eq!(mpn_of("Samsung SSD (500GB)"), None);
    assert_eq!(mpn_of("AMD Ryzen 5 (5600X) CPU"), None);
}

#[test]
fn candidates_are_unique_per_product_id() {
    let page = fixture("staticice_search_5600x.html");
    let list = candidates(&q("ryzen 5 5600x"), &page.rows, Date::constant(2026, 12, 19));
    let mut ids: Vec<&str> = list.iter().map(|c| c.product.id.as_str()).collect();
    let before = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), before, "two candidates must never stand for the same product reference");
    // The part number candidate shows its cheapest row (rows are cheapest first).
    let boxed = list.iter().find(|c| c.mpn.is_some()).expect("a candidate with a part number");
    assert_eq!(boxed.price_hint, Some(Money::new(16400, Currency::AUD)));
    // Rows of other products (5600XT, complete PCs, 30+ day old rows) are not candidates.
    assert!(list.iter().all(|c| !c.title.contains("5600XT") && !c.title.contains("Gaming PC")));
}

#[test]
fn price_on_far_future_is_no_data_without_a_request() {
    let http = Http::new(wmpcw_core::HttpConfig::default()).expect("client");
    let provider = StaticIce::new(&http, &Wayback::new(http.clone()));
    let product = product_ref("ryzen 5 5600x");
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    let far = shift_days(today(), 10);
    let answer = runtime.block_on(provider.price_on(AU, &product, far)).expect("answer");
    assert!(matches!(answer, DatedPrice::NoData { .. }), "{answer:?}");
    // Another country and another platform are refused before any request.
    let de = Country::from_code(*b"DE");
    assert!(matches!(runtime.block_on(provider.current(de, &product)), Err(ProviderError::Unsupported(_))));
    let foreign = ProductRef { provider: "geizhals".to_string(), ..product };
    assert!(matches!(runtime.block_on(provider.current(AU, &foreign)), Err(ProviderError::NotFound)));
    assert_eq!(http.stats().network_requests, 0);
}

#[test]
fn candidates_group_by_part_number() {
    let page = fixture("staticice_search_5600x.html");
    let today = Date::constant(2026, 12, 19);
    let list = candidates(&q("ryzen 5 5600x"), &page.rows, today);
    assert!(!list.is_empty() && list.len() <= MAX_CANDIDATES);
    let with_mpn: Vec<_> = list.iter().filter(|c| c.mpn.as_deref() == Some("100-100000065BOX")).collect();
    assert_eq!(with_mpn.len(), 1, "one candidate per part number");
    assert_eq!(with_mpn[0].product.id, "100-100000065box");
    assert_eq!(with_mpn[0].price_hint, Some(Money::new(16400, Currency::AUD)));
    assert!(list.iter().all(|c| c.score == 0 && c.image_url.is_none() && c.product.provider == ID));
    assert!(list[0].product.url.starts_with("https://www.staticice.com.au/cgi-bin/search.cgi?q="));
}

#[test]
fn current_summary_of_the_5600x_page() {
    let page = fixture("staticice_search_5600x.html");
    let today = Date::constant(2026, 12, 19);
    let summary = summarize(&q("ryzen 5 5600x"), &page.rows, today).expect("summary");
    assert_eq!(summary.stats.lowest, Money::new(16400, Currency::AUD));
    assert!(summary.stats.cheapest.len() <= MAX_OFFERS);
    assert!(summary.stats.cheapest.windows(2).all(|w| w[0].price.cents <= w[1].price.cents));
    assert!(summary.stats.average.cents >= summary.stats.lowest.cents);
    assert!(summary.title.contains("5600X"));
    let quote = summary.into_quote(&product_ref("ryzen 5 5600x"), today, QuoteBasis::LiveOffers);
    assert_eq!(quote.basis, QuoteBasis::LiveOffers);
    assert_eq!(quote.date, today);
    assert!(quote.image_url.is_none());
}

#[test]
fn no_relevant_rows_gives_none() {
    let page = fixture("staticice_search_5600x.html");
    assert!(summarize(&q("rtx 4090"), &page.rows, Date::constant(2026, 12, 19)).is_none());
    // Every row of the page is older than 30 days from a later reference day.
    assert!(summarize(&q("ryzen 5 5600x"), &page.rows, Date::constant(2027, 6, 1)).is_none());
}

#[test]
fn outliers_are_dropped() {
    let row = |cents: i64, title: &str| Row {
        price: Money::new(cents, Currency::AUD),
        title: title.to_string(),
        shop: "S".to_string(),
        url: None,
        updated: None,
    };
    let rows = vec![
        row(15000, "Crucial MX500 1TB"),
        row(15500, "Crucial MX500 1TB"),
        row(16000, "Crucial MX500 1TB"),
        row(90000, "Crucial MX500 1TB"),
    ];
    let kept = relevant_rows(&q("mx500 1tb"), &rows, Date::constant(2026, 12, 19));
    assert_eq!(kept.len(), 3);
}

#[test]
fn archive_candidates_are_first_pages_of_the_same_query() {
    let wanted = Date::constant(2021, 6, 18);
    let query = q("3060ti");
    let caps = vec![
        capture(Date::constant(2021, 6, 24), "https://www.staticice.com.au/cgi-bin/search.cgi?q=3060ti&spos=3"),
        capture(
            Date::constant(2021, 6, 20),
            "https://www.staticice.com.au/cgi-bin/search.cgi?q=3060ti&start=21&links=20",
        ),
        capture(Date::constant(2021, 6, 19), "https://www.staticice.com.au/cgi-bin/search.cgi?q=3060ti%20oc&spos=3"),
        capture(Date::constant(2021, 6, 1), "http://staticice.com.au/cgi-bin/search.cgi?q=3060TI"),
        Capture {
            status: 404,
            ..capture(Date::constant(2021, 6, 18), "https://www.staticice.com.au/cgi-bin/search.cgi?q=3060ti")
        },
    ];
    let list = eligible_captures(&query, &caps, wanted);
    // `start=1` is a first page too; `start=abc` and `start=21` are not.
    let first =
        Capture { status: 200, ..capture(wanted, "https://www.staticice.com.au/cgi-bin/search.cgi?q=3060ti&start=1") };
    let junk = Capture {
        status: 200,
        ..capture(wanted, "https://www.staticice.com.au/cgi-bin/search.cgi?q=3060ti&start=abc")
    };
    assert_eq!(eligible_captures(&query, &[first, junk], wanted).len(), 1);
    let days: Vec<Date> = list.iter().map(|c| c.capture.date).collect();
    assert_eq!(
        days,
        vec![Date::constant(2021, 6, 24), Date::constant(2021, 6, 1)],
        "nearest first: 6 days, then 17 days"
    );
    assert!(list[0].sorted_by_price && !list[1].sorted_by_price);
}

#[test]
fn archived_page_judgement() {
    let page = fixture("verify_staticice_wayback_20210624_3060ti_page1.html");
    let sorted = ArchiveCandidate {
        capture: capture(
            Date::constant(2021, 6, 24),
            "https://www.staticice.com.au/cgi-bin/search.cgi?q=3060ti&spos=3",
        ),
        sorted_by_price: true,
    };
    let summary = judge_archived_page(&q("3060ti"), &page, &sorted).expect("sorted first page is complete");
    assert_eq!(summary.stats.lowest, Money::new(109_900, Currency::AUD));

    // The same page without the price sort and with 66 results is only a sample of the list.
    let unsorted = ArchiveCandidate { sorted_by_price: false, ..sorted.clone() };
    assert!(judge_archived_page(&q("3060ti"), &page, &unsorted).is_err());

    // A deep page is never complete.
    let deep = fixture("verify_staticice_wayback_20230324_ct1000mx500ssd1_start21_plainrows.html");
    assert!(judge_archived_page(&q("ct1000mx500ssd1"), &deep, &sorted).is_err());

    // Whole list on one page: complete even without the sort.
    let small = fixture("staticice_search_ssd_mzv7s1t0bw.html");
    assert!(judge_archived_page(&q("mz-v7s1t0bw"), &small, &unsorted).is_ok());
}

#[test]
fn parse_url_reads_search_addresses() {
    let http = Http::new(wmpcw_core::HttpConfig::default()).expect("client");
    let provider = StaticIce::new(&http, &Wayback::new(http.clone()));
    let (country, product) = provider
        .parse_url("https://www.staticice.com.au/cgi-bin/search.cgi?q=Ryzen+5+5600X&spos=3")
        .expect("recognised");
    assert_eq!(country, AU);
    assert_eq!(product.id, "ryzen 5 5600x");
    assert_eq!(product.url, "https://www.staticice.com.au/cgi-bin/search.cgi?q=ryzen%205%205600x&spos=3");
    assert!(provider.parse_url("https://www.staticice.co.uk/cgi-bin/search.cgi?q=x").is_none());
    assert_eq!(provider.currency(AU), Some(Currency::AUD));
    assert_eq!(provider.currency(Country::from_code(*b"DE")), None);
}
