//! Parser tests against saved Geizhals answers (research/geizhals/samples and verify).
//! No network access.

use jiff::civil::date;
use wmpcw_core::PriceProvider;
use wmpcw_core::stats::summarize_offers;
use wmpcw_model::{Country, Currency, HistoryDepth};
use wmpcw_provider_geizhals::history::{self, DayPrice};
use wmpcw_provider_geizhals::{page, search, site};

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

// ---- /acs autocomplete -------------------------------------------------------------------

#[test]
fn acs_part_number_gives_products_with_clean_titles() {
    let hits = search::parse_acs(&fixture("acs_eu_ct1000mx500ssd1.json"), site::EU, 20).unwrap();
    assert_eq!(hits.len(), 2);
    let first = &hits[0];
    assert_eq!(first.product.id, "1745357");
    assert_eq!(first.product.provider, "geizhals");
    assert_eq!(first.product.url, "https://geizhals.eu/1745357");
    assert_eq!(first.title, "Crucial MX500 1TB, 2.5\" / SATA 6Gb/s (CT1000MX500SSD1)");
    assert_eq!(first.image_url.as_deref(), Some("https://gzhls.at/pix/79/3f/793f3f471918e5a1-t.webp"));
    assert_eq!(first.mpn.as_deref(), Some("CT1000MX500SSD1"));
    assert_eq!(first.score, 0);
    assert!(first.price_hint.is_none());
    assert_eq!(hits[1].product.id, "1819918");
    assert_eq!(hits[1].title, "Crucial MX500 1TB, 2.5\" / SATA 6Gb/s, bulk (CT1000MX500SSD1Z / CT1000MX500SSD1T)");
    assert_eq!(hits[1].mpn.as_deref(), Some("CT1000MX500SSD1Z"));
}

#[test]
fn acs_text_search_keeps_platform_order_and_skips_suggestions() {
    let hits = search::parse_acs(&fixture("acs_eu_rtx3060ti.json"), site::DE, 20).unwrap();
    let ids: Vec<&str> = hits.iter().map(|h| h.product.id.as_str()).collect();
    assert_eq!(ids, ["2551032", "2565230", "2438784", "2458669", "2438785"]);
    assert!(hits.iter().all(|h| !h.title.contains('<') && !h.title.contains("&quot;")));
    assert!(hits.iter().all(|h| h.product.url == format!("https://geizhals.de/{}", h.product.id)));
    assert_eq!(
        hits[1].title,
        "GIGABYTE GeForce RTX 3060 Ti Gaming OC 8G (Rev. 2.0) (LHR), 8GB GDDR6, 2x HDMI, 2x DP (GV-N306TGAMING OC-8GD 2.0)"
    );
    assert_eq!(hits[1].mpn.as_deref(), Some("GV-N306TGAMING OC-8GD 2.0"));
    // The limit is honoured.
    assert_eq!(search::parse_acs(&fixture("acs_eu_rtx3060ti.json"), site::DE, 2).unwrap().len(), 2);
}

#[test]
fn acs_live_motherboard_titles_end_with_the_socket_not_an_mpn() {
    // Live geizhals.eu answer of 2026-12-19.
    let hits = search::parse_acs(&fixture("acs_eu_z790_aorus_elite_ax_20261219.json"), site::EU, 20).unwrap();
    let ids: Vec<&str> = hits.iter().map(|h| h.product.id.as_str()).collect();
    assert_eq!(ids, ["2819887", "2951602", "2824703", "3026716", "3034938"]);
    assert_eq!(hits[0].title, "GIGABYTE Z790 AORUS Elite AX (Intel 1700)");
    assert_eq!(hits[0].product.url, "https://geizhals.eu/2819887");
    assert!(hits.iter().all(|h| h.mpn.is_none()), "{:?}", hits.iter().map(|h| &h.mpn).collect::<Vec<_>>());
}

#[test]
fn acs_without_hits_is_empty_and_garbage_is_a_parse_error() {
    assert!(search::parse_acs(&fixture("acs_eu_ean_empty.json"), site::EU, 20).unwrap().is_empty());
    assert!(search::parse_acs("<html>challenge</html>", site::EU, 20).is_err());
    assert!(search::parse_acs("{\"a\":1}", site::EU, 20).is_err());
    assert!(search::parse_acs("[]", site::EU, 20).unwrap().is_empty());
}

// ---- product page ------------------------------------------------------------------------

#[test]
fn product_page_2026_layout() {
    let html = fixture("page_5600x_tray_20261217_product.html");
    let p = page::parse_product_page(&html, "2392521").unwrap();
    assert_eq!(p.id, "2392521");
    assert_eq!(p.title.as_deref(), Some("AMD Ryzen 5 5600X, 6C/12T, 3.70-4.60GHz, tray"));
    assert_eq!(p.slug_path.as_deref(), Some("/amd-ryzen-5-5600x-100-000000065-a2392521.html"));
    assert_eq!(p.image_url.as_deref(), Some("https://gzhls.at/pix/e1/03/e1036384a3d82e61-l.webp"));
    assert_eq!(p.mpn.as_deref(), Some("100-000000065"));
    assert_eq!(p.gtin.as_deref(), Some("8592978285074"));
    assert_eq!(p.currency, Currency::EUR);
    assert_eq!(p.low_price, Some(11_922));
    assert_eq!(p.offer_count, Some(24));
    assert_eq!(p.offers.len(), 18);
    let first = &p.offers[0];
    assert_eq!(first.merchant, "Proshop.de");
    assert_eq!(first.price.cents, 11_922);
    assert_eq!(first.in_stock, Some(true));
    assert!(first.url.as_deref().unwrap().starts_with("https://geizhals.de/redir/"));
    // ampel 2 = in stock; ampel 1 and 0 (short or long delivery time) make no claim
    assert_eq!(p.offers[4].merchant, "electronis.de");
    assert_eq!(p.offers[4].in_stock, None);
    assert_eq!(p.offers[11].merchant, "Senetic.de");
    assert_eq!(p.offers[11].in_stock, None);

    // Verified numbers: lowest 119.22, mean of the 5 cheapest 120.71.
    let stats = summarize_offers(&p.offers, 5).unwrap();
    assert_eq!(stats.lowest.cents, 11_922);
    assert_eq!(stats.average.cents, 12_071);
    assert_eq!(stats.cheapest.len(), 5);
    assert!(stats.cheapest.windows(2).all(|w| w[0].price.cents <= w[1].price.cents));
}

#[test]
fn product_page_ignores_click_tracking_blocks() {
    // The tracking objects carry the id as a string and no offers; they come first on the page.
    let decoy = fixture("page_i5_eu_20261219_tracking_decoy.html");
    assert!(decoy.contains("id: '2659495'"));
    assert!(page::parse_product_page(&decoy, "2659495").is_err());

    let html = format!("{decoy}\n{}\n{decoy}", fixture("page_5600x_tray_20261217_product.html"));
    let p = page::parse_product_page(&html, "2392521").unwrap();
    assert_eq!(p.offers.len(), 18);
    // A redirect to another product still yields that product's block.
    let p = page::parse_product_page(&html, "2392524").unwrap();
    assert_eq!(p.id, "2392521");
}

#[test]
fn product_page_of_a_product_without_offers() {
    // Live geizhals.eu page of 2026-12-19 (product block only): discontinued SSD, no offers.
    let p = page::parse_product_page(&fixture("page_p1_eu_20261219_no_offers.html"), "1907687").unwrap();
    assert_eq!(p.title.as_deref(), Some("Crucial P1 SSD 1TB, M.2 2280 / M-Key / PCIe 3.0 x4"));
    assert_eq!(p.slug_path.as_deref(), Some("/crucial-p1-ssd-1tb-ct1000p1ssd8-a1907687.html"));
    assert_eq!(p.image_url.as_deref(), Some("https://gzhls.at/pix/31/51/31516d3f00388996-l.webp"));
    assert_eq!(p.mpn.as_deref(), Some("CT1000P1SSD8"));
    assert_eq!(p.gtin, None);
    assert_eq!(p.low_price, None);
    assert_eq!(p.offer_count, Some(0));
    assert!(p.offers.is_empty());
    assert!(summarize_offers(&p.offers, 5).is_none());
}

#[test]
fn product_page_without_offers_or_block() {
    let html = "<script>x({\nproduct: {\nid: 123,\nname: 'Old card &amp; co',\nurl: 'https://geizhals.de/old\\u002dcard\\u002da123.html',\nimages: [],\ncurrency: 'EUR',\n},\n});</script>";
    let p = page::parse_product_page(html, "123").unwrap();
    assert_eq!(p.title.as_deref(), Some("Old card & co"));
    assert_eq!(p.slug_path.as_deref(), Some("/old-card-a123.html"));
    assert!(p.offers.is_empty());
    assert!(p.low_price.is_none());
    assert!(p.image_url.is_none());
    assert!(summarize_offers(&p.offers, 5).is_none());

    assert!(page::parse_product_page("<html><title>429 Too Fast</title></html>", "1").is_err());
    assert!(page::parse_product_page("product: { id: 5, name: 'open", "5").is_err());
    let broken_offers = "product: {\nid: 5,\noffers: [{\"raw_price\": },\n}";
    assert!(page::parse_product_page(broken_offers, "5").is_err());
}

#[test]
fn product_page_live_eu_i5_12400f() {
    // Product block of the live geizhals.eu page of 2026-12-19 (research/geizhals/verify/eu_prod.html),
    // verified: lowPrice 139.05, offerCount 81, 30 offers in the array, 5 cheapest average 139.06.
    let p = page::parse_product_page(&fixture("page_i5_12400f_eu_20261219_product.html"), "2659495").unwrap();
    assert_eq!(p.id, "2659495");
    assert_eq!(p.title.as_deref(), Some("Intel Core i5-12400F, 6P/12T, 2.50-4.40GHz, boxed"));
    assert_eq!(p.slug_path.as_deref(), Some("/intel-core-i5-12400f-bx8071512400f-a2659495.html"));
    assert_eq!(p.image_url.as_deref(), Some("https://gzhls.at/pix/5e/e1/5ee193c8532a881e-l.webp"));
    assert_eq!(p.mpn.as_deref(), Some("BX8071512400F"));
    assert_eq!(p.gtin, None);
    assert_eq!(p.low_price, Some(13_905));
    assert_eq!(p.offer_count, Some(81));
    assert_eq!(p.offers.len(), 30);
    assert_eq!(p.offers[0].merchant, "Mindfactory");
    assert_eq!(p.offers[29].merchant, "Cyberport Stores Deutschland");
    assert_eq!(p.offers[29].price.cents, 14_790);
    assert_eq!(p.offers.iter().filter(|o| o.in_stock == Some(true)).count(), 17);
    assert_eq!(p.offers.iter().filter(|o| o.in_stock == Some(false)).count(), 0);
    assert!(p.offers.iter().all(|o| o.price.currency == Currency::EUR));
    assert!(p.offers.iter().all(|o| o.url.as_deref().is_some_and(|u| u.starts_with("https://geizhals.eu/redir/"))));
    let stats = summarize_offers(&p.offers, 5).unwrap();
    assert_eq!(stats.lowest.cents, 13_905);
    assert_eq!(stats.average.cents, 13_906);
    assert_eq!(stats.count, 30);
}

#[test]
fn product_page_live_at_i5_12400f() {
    // Product block of the live geizhals.at page of 2026-12-19 (research/geizhals/verify/at_prod.html):
    // Austrian merchants only, verified lowPrice 140.23.
    let p = page::parse_product_page(&fixture("page_i5_12400f_at_20261219_product.html"), "2659495").unwrap();
    assert_eq!(p.slug_path.as_deref(), Some("/intel-core-i5-12400f-bx8071512400f-a2659495.html"));
    assert_eq!(p.gtin.as_deref(), Some("5032037237758"));
    assert_eq!(p.low_price, Some(14_023));
    assert_eq!(p.offer_count, Some(22));
    assert_eq!(p.offers.len(), 21);
    assert!(p.offers.iter().all(|o| o.url.as_deref().is_some_and(|u| u.starts_with("https://geizhals.at/redir/"))));
    let stats = summarize_offers(&p.offers, 5).unwrap();
    assert_eq!(stats.lowest.cents, 14_023);
    // 140.23, 140.23, 140.24, 140.26, 140.60 (four offers with a long delivery time make no stock claim and stay in).
    assert_eq!(stats.average.cents, 14_031);
    assert_eq!(stats.count, 21);
    // The quote's product address is the slug page on the country's own site.
    let r = site::product_ref(site::AT, &p.id, p.slug_path.as_deref());
    assert_eq!(r.url, "https://geizhals.at/intel-core-i5-12400f-bx8071512400f-a2659495.html");
}

// ---- price history -----------------------------------------------------------------------

#[test]
fn history_ryzen_5600x_loc_de() {
    let series = history::parse_history(&fixture("ph_de_2392524.json")).unwrap();
    assert_eq!(series.days.len(), 2235);
    assert_eq!(series.first_listed, Some(date(2020, 11, 5)));
    assert_eq!(series.current_best, Some(14_253));
    // Verified: 279.00 EUR on 2021-06-18 (loc=de), 171.00 on 2023-03-01.
    assert_eq!(series.price_on(date(2021, 6, 18)), DayPrice::Price { date: date(2021, 6, 18), cents: 27_900 });
    assert_eq!(series.price_on(date(2023, 3, 1)), DayPrice::Price { date: date(2023, 3, 1), cents: 17_100 });
    // Before the first listing: positive evidence, with the first price (299 on 2020-11-05).
    assert_eq!(
        series.price_on(date(2019, 3, 1)),
        DayPrice::NotYetListed { first_listed: date(2020, 11, 5), first_cents: Some(29_900) }
    );
    // 2020-11-09 has no offer (null row): the nearest earlier priced day is used.
    assert!(matches!(
        series.price_on(date(2020, 11, 9)),
        DayPrice::Price { date: d, .. } if d < date(2020, 11, 9) && d >= date(2020, 11, 5)
    ));
    // The series ends 2026-12-18; the next seven days get the last price, later days nothing.
    assert_eq!(series.price_on(date(2026, 12, 19)), DayPrice::Price { date: date(2026, 12, 18), cents: 14_253 });
    assert_eq!(series.price_on(date(2026, 12, 25)), DayPrice::Price { date: date(2026, 12, 18), cents: 14_253 });
    assert!(matches!(series.price_on(date(2026, 12, 26)), DayPrice::NoData(_)));
}

#[test]
fn history_day_boundaries() {
    let series = history::parse_history(&fixture("ph_de_2392524.json")).unwrap();
    // The listing day itself is priced, the day before is not yet listed.
    assert_eq!(series.price_on(date(2020, 11, 5)), DayPrice::Price { date: date(2020, 11, 5), cents: 29_900 });
    // The day before the listing takes the first price of that week; weeks earlier it is not yet listed.
    assert_eq!(series.price_on(date(2020, 11, 4)), DayPrice::Price { date: date(2020, 11, 5), cents: 29_900 });
    assert!(matches!(series.price_on(date(2020, 10, 20)), DayPrice::NotYetListed { .. }));
    // Leap day and year boundaries are ordinary rows (UTC midnight timestamps).
    assert!(matches!(series.price_on(date(2024, 2, 29)), DayPrice::Price { date: d, .. } if d == date(2024, 2, 29)));
    assert!(matches!(series.price_on(date(2022, 1, 1)), DayPrice::Price { date: d, .. } if d == date(2022, 1, 1)));
    // Every row is one day apart.
    assert!(series.days.windows(2).all(|w| (w[1].0 - w[0].0).get_days() == 1));
}

#[test]
fn history_skips_unreadable_rows() {
    // 2021-06-17, a row without timestamp, a row with a string price, a zero price, a null row.
    let body = r#"{"response":[[1623888000000,279.5,1],[null,1,1],"x",[1623974400000,"281.00",1],
        [1624060800000,0,1],[1624147200000,null,0]],"meta":{"current_best":null,"first_ts":1623888000}}"#;
    let series = history::parse_history(body).unwrap();
    assert_eq!(series.days.len(), 4);
    assert_eq!(series.first_listed, Some(date(2021, 6, 17)));
    assert_eq!(series.price_on(date(2021, 6, 17)), DayPrice::Price { date: date(2021, 6, 17), cents: 27_950 });
    assert_eq!(series.price_on(date(2021, 6, 18)), DayPrice::Price { date: date(2021, 6, 18), cents: 28_100 });
    assert_eq!(series.price_on(date(2021, 6, 19)), DayPrice::Price { date: date(2021, 6, 18), cents: 28_100 });
    assert_eq!(series.price_on(date(2021, 6, 20)), DayPrice::Price { date: date(2021, 6, 18), cents: 28_100 });
    // No offers today: days after the series still get a price at most a week old, later ones nothing.
    assert_eq!(series.price_on(date(2021, 6, 21)), DayPrice::Price { date: date(2021, 6, 18), cents: 28_100 });
    assert!(matches!(series.price_on(date(2021, 6, 26)), DayPrice::NoData(_)));
    assert!(matches!(series.price_on(date(2021, 6, 28)), DayPrice::NoData(_)));
    let points = series.compact(Currency::EUR);
    assert_eq!(points.iter().map(|p| p.lowest.cents).collect::<Vec<_>>(), [27_950, 28_100]);
}

#[test]
fn history_i5_12400f_not_yet_listed_in_2021() {
    let series = history::parse_history(&fixture("ph_eu_2659495.json")).unwrap();
    assert_eq!(series.first_listed, Some(date(2021, 12, 30)));
    assert_eq!(
        series.price_on(date(2021, 6, 18)),
        DayPrice::NotYetListed { first_listed: date(2021, 12, 30), first_cents: Some(29_262) }
    );
    // Verified: 150.43 on 2023-03-01 (equal to the Wayback capture of 2023-02-28).
    assert_eq!(series.price_on(date(2023, 3, 1)), DayPrice::Price { date: date(2023, 3, 1), cents: 15_043 });
}

#[test]
fn history_of_a_delisted_product() {
    let series = history::parse_history(&fixture("ph_eu_2438785_delisted.json")).unwrap();
    assert_eq!(series.current_best, None);
    assert_eq!(series.first_listed, Some(date(2020, 12, 2)));
    assert_eq!(series.days.last().map(|d| d.0), Some(date(2021, 3, 18)));
    assert_eq!(series.price_on(date(2021, 3, 18)), DayPrice::Price { date: date(2021, 3, 18), cents: 149_000 });
    // The week after the series end takes the last price with its real date; later there is none.
    assert_eq!(series.price_on(date(2021, 3, 19)), DayPrice::Price { date: date(2021, 3, 18), cents: 149_000 });
    assert_eq!(series.price_on(date(2021, 3, 25)), DayPrice::Price { date: date(2021, 3, 18), cents: 149_000 });
    assert!(matches!(series.price_on(date(2021, 3, 26)), DayPrice::NoData(_)));
    assert!(matches!(series.price_on(date(2021, 6, 18)), DayPrice::NoData(_)));
    // 2020-12-02 opens with a fractional average-like value: rounded to cents.
    assert_eq!(series.price_on(date(2020, 12, 2)), DayPrice::Price { date: date(2020, 12, 2), cents: 55_810 });
}

#[test]
fn compact_history_keeps_changes_first_and_last() {
    let series = history::parse_history(&fixture("ph_de_2392524.json")).unwrap();
    let points = series.compact(Currency::EUR);
    let priced: Vec<(jiff::civil::Date, i64)> = series.days.iter().filter_map(|(d, p)| p.map(|p| (*d, p))).collect();
    assert_eq!(points.first().map(|p| (p.date, p.lowest.cents)), priced.first().copied());
    assert_eq!(points.last().map(|p| (p.date, p.lowest.cents)), priced.last().copied());
    assert!(points.len() < priced.len() / 2, "{} of {}", points.len(), priced.len());
    assert!(points.windows(2).all(|w| w[0].date < w[1].date));
    // Every kept point except the last differs from its predecessor.
    assert!(points.windows(2).take(points.len().saturating_sub(2)).all(|w| w[0].lowest != w[1].lowest));
    // Replaying the step function gives every recorded day's price.
    for (day, cents) in &priced {
        let idx = points.partition_point(|p| p.date <= *day);
        assert_eq!(points[idx - 1].lowest.cents, *cents, "{day}");
    }
    assert!(points.iter().all(|p| p.lowest.currency == Currency::EUR));
}

#[test]
fn history_errors() {
    assert!(history::parse_history(&fixture("ph_eu_400_days366.json")).is_err());
    assert!(history::parse_history("not json").is_err());
    assert!(history::parse_history("{\"meta\":{}}").is_err());
    let empty = history::parse_history("{\"response\":[],\"meta\":{\"current_best\":null}}").unwrap();
    assert!(matches!(empty.price_on(date(2021, 6, 18)), DayPrice::NoData(_)));
    assert!(empty.compact(Currency::EUR).is_empty());
}

#[test]
fn history_request_body() {
    let body = serde_json::to_string(&history::history_request(site::DE, 2392524)).unwrap();
    assert_eq!(body, r#"{"id":2392524,"params":{"days":9999,"loc":"de"}}"#);
    assert_eq!(history::history_url(site::AT), "https://geizhals.at/api/gh0/price_history");
    let eu = serde_json::to_string(&history::history_request(site::EU, 1)).unwrap();
    assert!(eu.contains("\"loc\":\"eu\""));
}

// ---- provider surface (no network) -------------------------------------------------------

fn provider() -> std::sync::Arc<dyn PriceProvider> {
    let http = wmpcw_core::Http::new(wmpcw_core::HttpConfig::default()).unwrap();
    wmpcw_provider_geizhals::providers(&http).remove(0)
}

#[test]
fn info_and_markets() {
    let p = provider();
    let info = p.info();
    assert_eq!(info.id, "geizhals");
    assert_eq!(info.history, HistoryDepth::Full);
    assert!(info.searchable);
    assert_eq!(info.markets.len(), 18);
    for code in
        ["DE", "AT", "NL", "BE", "LU", "FR", "IT", "ES", "PT", "IE", "FI", "GR", "SK", "SI", "EE", "LV", "LT", "HR"]
    {
        assert_eq!(p.currency(Country::parse(code).unwrap()), Some(Currency::EUR), "{code}");
    }
    assert_eq!(p.currency(Country::GB), None);
    assert_eq!(p.currency(Country::parse("PL").unwrap()), None);
}

#[test]
fn parse_url_through_the_provider() {
    let p = provider();
    let (country, r) =
        p.parse_url("https://geizhals.de/amd-ryzen-5-5600x-100-100000065box-a2392524.html?hloc=de").unwrap();
    assert_eq!(country, Country::DE);
    assert_eq!(r.id, "2392524");
    assert_eq!(r.url, "https://geizhals.de/amd-ryzen-5-5600x-100-100000065box-a2392524.html");
    let (country, r) = p.parse_url("https://geizhals.at/a2659495.html").unwrap();
    assert_eq!((country, r.id.as_str()), (Country::AT, "2659495"));
    let (country, r) = p.parse_url("https://www.geizhals.eu/a2659495.html").unwrap();
    assert_eq!(country.code(), "BE");
    assert_eq!(r.url, "https://geizhals.eu/2659495");
    assert!(p.parse_url("https://geizhals.de/?fs=5600x").is_none());
    assert!(p.parse_url("https://www.idealo.de/preisvergleich/OffersOfProduct/1.html").is_none());
}

#[tokio::test]
async fn unsupported_country_and_foreign_ids_fail_without_network() {
    let p = provider();
    let q = wmpcw_model::SearchQuery::new("Ryzen 5 5600X", wmpcw_model::QueryKind::Model);
    let err = p.search(Country::GB, &q, wmpcw_model::ComponentKind::Cpu).await.unwrap_err();
    assert!(matches!(err, wmpcw_core::ProviderError::Unsupported(_)));
    let empty = wmpcw_model::SearchQuery::new("   ", wmpcw_model::QueryKind::Model);
    assert!(p.search(Country::DE, &empty, wmpcw_model::ComponentKind::Cpu).await.unwrap().is_empty());
    let foreign = wmpcw_model::ProductRef { provider: "pricespy".into(), id: "123".into(), url: String::new() };
    assert!(matches!(p.current(Country::DE, &foreign).await, Err(wmpcw_core::ProviderError::NotFound)));
    let bad = wmpcw_model::ProductRef { provider: "geizhals".into(), id: "../x".into(), url: String::new() };
    assert!(matches!(p.price_on(Country::AT, &bad, date(2021, 6, 18)).await, Err(wmpcw_core::ProviderError::NotFound)));
}

// ---- price_on fall-back and outlier filter -------------------------------------------------

/// A history answer with one row per entry of `rows` (day offset from 2021-06-17, price in EUR).
fn synthetic_history(rows: &[(i64, Option<f64>)]) -> history::Series {
    synthetic_history_with_best(rows, "null")
}

/// Like [`synthetic_history`], with `current_best` as JSON text.
fn synthetic_history_with_best(rows: &[(i64, Option<f64>)], current_best: &str) -> history::Series {
    let rows: Vec<String> = rows
        .iter()
        .map(|(day, price)| {
            let ms = 1_623_888_000_000_i64 + day * 86_400_000;
            match price {
                Some(p) => format!("[{ms},{p},1]"),
                None => format!("[{ms},null,0]"),
            }
        })
        .collect();
    let body = format!(
        r#"{{"response":[{}],"meta":{{"current_best":{},"first_ts":{}}}}}"#,
        rows.join(","),
        current_best,
        1_623_888_000_i64 + rows_first_day(&rows) * 86_400
    );
    history::parse_history(&body).unwrap()
}

fn rows_first_day(rows: &[String]) -> i64 {
    let ms: i64 = rows[0].trim_start_matches('[').split(',').next().unwrap().parse().unwrap();
    (ms - 1_623_888_000_000) / 86_400_000
}

fn day(offset: i64) -> jiff::civil::Date {
    date(2021, 6, 17).checked_add(jiff::Span::new().days(offset)).unwrap()
}

#[test]
fn price_on_falls_back_to_a_nearby_priced_day() {
    let mut rows = vec![(0, Some(100.0))];
    rows.extend((1..=9).map(|d| (d, None)));
    rows.push((10, Some(90.0)));
    let series = synthetic_history(&rows);
    // A null day takes the nearest earlier priced day (at most 7 days back) ...
    assert_eq!(series.price_on(day(3)), DayPrice::Price { date: day(0), cents: 10_000 });
    assert_eq!(series.price_on(day(7)), DayPrice::Price { date: day(0), cents: 10_000 });
    // ... else the first priced day at most 7 days later, with its real date.
    assert_eq!(series.price_on(day(8)), DayPrice::Price { date: day(10), cents: 9_000 });
    assert_eq!(series.price_on(day(9)), DayPrice::Price { date: day(10), cents: 9_000 });
}

#[test]
fn price_on_before_the_listing_takes_a_near_first_price() {
    let series = synthetic_history(&[(5, Some(50.0)), (6, Some(51.0))]);
    assert_eq!(series.price_on(day(0)), DayPrice::Price { date: day(5), cents: 5_000 });
    assert!(matches!(series.price_on(day(-10)), DayPrice::NotYetListed { .. }));
}

#[test]
fn price_on_gives_no_data_when_nothing_is_near() {
    let mut rows = vec![(0, Some(100.0))];
    rows.extend((1..=20).map(|d| (d, None)));
    rows.push((21, Some(100.0)));
    let series = synthetic_history(&rows);
    assert!(matches!(series.price_on(day(12)), DayPrice::NoData(_)));
}

#[test]
fn history_drops_a_lone_price_after_a_long_gap() {
    let mut rows: Vec<(i64, Option<f64>)> = (0..40).map(|d| (d, Some(100.0))).collect();
    rows.extend((40..80).map(|d| (d, None)));
    rows.extend([(80, Some(500.0)), (81, Some(500.0))]);
    let series = synthetic_history(&rows);
    assert!(series.days[80..].iter().all(|(_, p)| p.is_none()));
    assert!(series.compact(Currency::EUR).iter().all(|p| p.lowest.cents == 10_000));
    // A run of a similar price, or a run longer than three days, is kept.
    let mut rows: Vec<(i64, Option<f64>)> = (0..40).map(|d| (d, Some(100.0))).collect();
    rows.extend((40..80).map(|d| (d, None)));
    rows.extend([(80, Some(110.0)), (81, Some(110.0))]);
    assert_eq!(synthetic_history(&rows).days[80].1, Some(11_000));
    let mut rows: Vec<(i64, Option<f64>)> = (0..40).map(|d| (d, Some(100.0))).collect();
    rows.extend((40..80).map(|d| (d, None)));
    rows.extend((80..84).map(|d| (d, Some(500.0))));
    assert_eq!(synthetic_history(&rows).days[80].1, Some(50_000));
}

/// 40 days at 100, 40 days without offers.
fn sold_out_history() -> Vec<(i64, Option<f64>)> {
    (0..80).map(|d| (d, (d < 40).then_some(100.0))).collect()
}

#[test]
fn history_keeps_short_runs_that_confirm_each_other() {
    // Back at 230 for two days at a time, with single empty days in between.
    let mut rows = sold_out_history();
    rows.extend((80..110).map(|d| (d, (d % 3 != 1).then_some(230.0))));
    let series = synthetic_history(&rows);
    for (offset, (_, price)) in (80..).zip(&series.days[80..]) {
        assert_eq!(*price, (offset % 3 != 1).then_some(23_000), "day {offset}");
    }
    // A second run too far away, or at another price, confirms nothing.
    for (second_day, second_price) in [(112, 500.0), (90, 1100.0)] {
        let mut rows = sold_out_history();
        rows.extend((80..=second_day).map(|d| {
            let price = if d <= 81 { Some(500.0) } else { (d == second_day).then_some(second_price) };
            (d, price)
        }));
        let series = synthetic_history(&rows);
        assert!(series.days[80..].iter().all(|(_, p)| p.is_none()), "{second_day}: {:?}", &series.days[80..]);
    }
}

#[test]
fn history_keeps_the_newest_run_when_todays_price_confirms_it() {
    let mut rows = sold_out_history();
    rows.extend([(80, Some(230.0)), (81, Some(230.0))]);
    assert_eq!(synthetic_history_with_best(&rows, "225.5").days[81].1, Some(23_000));
    assert_eq!(synthetic_history_with_best(&rows, "100.0").days[81].1, None);
    // Only a run that reaches the end of the series is confirmed by today's price.
    rows.push((82, None));
    assert_eq!(synthetic_history_with_best(&rows, "225.5").days[81].1, None);
}
