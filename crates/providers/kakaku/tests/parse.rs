//! Parser and logic tests against saved kakaku.com pages (research/east-asia samples and
//! verify files, trimmed; original Shift_JIS bytes).

use wmpcw_core::Response;
use wmpcw_model::{ComponentKind, Currency, Date, DatedPrice, Money, QuoteBasis};
use wmpcw_provider_kakaku::chart::{DayAnswer, parse_chart};
use wmpcw_provider_kakaku::parse::{
    self, EXCLUDED_SHOPS, SearchPage, fits_kind, parse_item, parse_item_url, parse_search, search_url,
};
use wmpcw_provider_kakaku::{dated_price, history_from_chart, quote_from_page};

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    // Decode exactly as the provider does: `Response::text_as("shift_jis")`.
    let response = Response {
        status: 200,
        url: "https://kakaku.com/".into(),
        headers: Vec::new(),
        body: bytes.into(),
        from_cache: false,
        fetched_at: std::time::SystemTime::now(),
    };
    response.text_as(parse::CHARSET)
}

fn d(y: i16, m: i8, day: i8) -> Date {
    Date::new(y, m, day).unwrap()
}

fn yen(amount: i64) -> Money {
    Money::new(amount * 100, Currency::JPY)
}

fn hits(name: &str, status: u16) -> Vec<parse::SearchHit> {
    match parse_search(status, &fixture(name)).unwrap() {
        SearchPage::Hits(h) => h,
        SearchPage::NoResults => panic!("{name}: no results"),
    }
}

// ---- addresses --------------------------------------------------------------------------------

#[test]
fn search_url_encodes_path_segment() {
    assert_eq!(search_url("Ryzen 5 5600X"), "https://search.kakaku.com/Ryzen%205%205600X/");
    assert_eq!(search_url("  Core i5-12400F "), "https://search.kakaku.com/Core%20i5-12400F/");
    // A slash would end the path segment.
    assert_eq!(search_url("MZ-V7S1T0B/IT"), "https://search.kakaku.com/MZ-V7S1T0B%20IT/");
    // Non-ASCII text is sent as Shift_JIS bytes ("メモリー" = 83 81 83 82 83 8A 81 5B).
    assert_eq!(search_url("メモリー"), "https://search.kakaku.com/%83%81%83%82%83%8A%81%5B/");
    assert_eq!(search_url("a+b&c"), "https://search.kakaku.com/a%2Bb%26c/");
}

#[test]
fn item_addresses_are_recognised() {
    let canonical = Some(("K0001299539".to_string(), "https://kakaku.com/item/K0001299539/".to_string()));
    for url in [
        "https://kakaku.com/item/K0001299539/",
        "https://kakaku.com/item/K0001299539",
        "http://www.kakaku.com/item/K0001299539/pricehistory/",
        "https://s.kakaku.com/item/K0001299539/?lid=abc",
        "kakaku.com/item/K0001299539/spec/#tab",
        " https://kakaku.com/item/k0001299539/ ",
    ] {
        assert_eq!(parse_item_url(url), canonical, "{url}");
    }
    for url in [
        "https://kakaku.com/item/J0000050667/",
        "https://kakaku.com/item/K000129953/",
        "https://kakaku.com/item/K00012995390/",
        "https://kakaku.com/ksearch/jump/?u=https%3a%2f%2fkakaku.com%2fitem%2fK0001299539%2f",
        "https://example.com/kakaku.com/item/K0001299539/",
        "https://notkakaku.com/item/K0001299539/",
    ] {
        assert_eq!(parse_item_url(url), None, "{url}");
    }
}

#[test]
fn picture_template() {
    assert_eq!(
        parse::picture_url("K0001299539", "ll"),
        "https://img1.kakaku.k-img.com/images/productimage/ll/K0001299539.jpg"
    );
}

// ---- search -----------------------------------------------------------------------------------

#[test]
fn search_keeps_catalog_items_and_drops_ads() {
    let hits = hits("search_ryzen_5600x.html", 200);
    // 8 result cells in the fixture: 2 catalog products, 6 marketplace / affiliate ads.
    let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(ids, ["K0001299539", "K0001661917"]);
    let first = &hits[0];
    assert_eq!(first.title, "AMD Ryzen 5 5600X BOX");
    assert_eq!(first.maker.as_deref(), Some("AMD"));
    assert_eq!(first.category.as_deref(), Some("CPU"));
    assert_eq!(first.price_cents, Some(2_698_000));
    assert_eq!(first.shop_count, Some(4));
    assert_eq!(
        first.image_url.as_deref(),
        Some("https://img1.kakaku.k-img.com/images/productimage/ll/K0001299539.jpg")
    );
    // The neighbour model shows an Amazon picture; it is a real product picture and kept.
    assert_eq!(hits[1].title, "AMD Ryzen 5 5600XT BOX");
    assert_eq!(hits[1].price_cents, Some(2_730_000));
    assert!(hits[1].image_url.as_deref().is_some_and(|u| u.starts_with("https://m.media-amazon.com/")));

    let candidate = hits[0].clone().into_candidate();
    assert_eq!(candidate.product.provider, "kakaku");
    assert_eq!(candidate.product.id, "K0001299539");
    assert_eq!(candidate.product.url, "https://kakaku.com/item/K0001299539/");
    assert_eq!(candidate.price_hint, Some(yen(26_980)));
    assert_eq!(candidate.score, 0);
}

#[test]
fn search_placeholders_and_complete_pcs() {
    let hits = hits("search_12400f.html", 200);
    let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
    // The J-id complete PC is dropped by the parser; BTO PCs with K ids stay until `fits_kind`.
    assert_eq!(ids, ["K0001413995", "K0001787800", "K0001804954", "K0001804956"]);
    let cpu = &hits[0];
    assert_eq!(cpu.title, "Core i5 12400F BOX", "Japanese maker name is not prepended");
    assert_eq!(cpu.maker.as_deref(), Some("インテル"));
    assert_eq!(cpu.price_cents, Some(2_597_000));
    // "nowprinting.gif": the product has no picture.
    assert_eq!(cpu.image_url, None);
    // Lazy picture: the spinner in `src`, the real picture in `data-src`.
    assert_eq!(
        hits[2].image_url.as_deref(),
        Some("https://img1.kakaku.k-img.com/images/productimage/ll/K0001804954.jpg")
    );
    assert_eq!(hits[1].category.as_deref(), Some("デスクトップパソコン"));

    let cpus: Vec<&str> = hits.iter().filter(|h| fits_kind(h, ComponentKind::Cpu)).map(|h| h.id.as_str()).collect();
    assert_eq!(cpus, ["K0001413995"]);
    // A PC never fits; a CPU does not fit a motherboard search; an unknown kind keeps the CPU.
    assert!(!fits_kind(&hits[1], ComponentKind::Other));
    assert!(!fits_kind(cpu, ComponentKind::Motherboard));
    assert!(fits_kind(cpu, ComponentKind::Other));

    // Complete mini PCs (category seen in the 12400F search sample) are never a component.
    let mini_pc = parse::SearchHit { category: Some("ミニPC・スティックPC".into()), ..cpu.clone() };
    assert!(!fits_kind(&mini_pc, ComponentKind::Cpu));
    assert!(!fits_kind(&mini_pc, ComponentKind::Other));
    // kakaku's external-drive category (search sample s_ST2000DM008) belongs to storage.
    let external = parse::SearchHit { category: Some("外付けHDD・ハードディスク".into()), ..cpu.clone() };
    assert!(fits_kind(&external, ComponentKind::Storage));
    assert!(!fits_kind(&external, ComponentKind::Cpu));
}

#[test]
fn search_lazy_pictures_use_data_src() {
    let hits = hits("search_ct1000mx500ssd1.html", 200);
    assert!(!hits.is_empty());
    for h in &hits {
        assert!(parse::is_item_id(&h.id), "{}", h.id);
        if let Some(url) = &h.image_url {
            assert!(!url.contains("loading.gif"), "{url}");
        }
    }
    assert!(hits.iter().any(|h| h.id == "K0001028335" && h.title.contains("CT1000MX500SSD1")));
}

#[test]
fn search_empty_result_is_404_page() {
    assert_eq!(parse_search(404, &fixture("search_empty_404.html")).unwrap(), SearchPage::NoResults);
    assert!(parse_search(200, "<html><body>maintenance</body></html>").is_err());
}

// ---- item page --------------------------------------------------------------------------------

#[test]
fn item_page_5600x() {
    let page = parse_item("K0001299539", &fixture("item_K0001299539_5600x.html")).unwrap();
    assert_eq!(page.title.as_deref(), Some("AMD Ryzen 5 5600X BOX"));
    assert_eq!(
        page.image_url.as_deref(),
        Some("https://img1.kakaku.k-img.com/images/productimage/fullscale/K0001299539.jpg")
    );
    assert_eq!(page.low_price_cents, Some(2_698_000));
    // 7 rows on the page (Amazon twice plus the "more shops" block), 4 shops.
    let shops: Vec<(u32, &str, i64)> =
        page.offers.iter().map(|o| (o.shop_id, o.shop_name.as_str(), o.price_cents / 100)).collect();
    assert_eq!(
        shops,
        [
            (2552, "PC-IDEA", 26_980),
            (1208, "Amazon.co.jp", 27_500),
            (2553, "PC-IDEA Plus", 28_400),
            (1496, "PC-IDEA", 28_400)
        ]
    );
    assert_eq!(page.offers[0].url, "https://kakaku.com/shop/2552/?pdid=K0001299539");
    assert_eq!(page.offers[0].in_stock, Some(true));

    let today = d(2026, 12, 19);
    let quote = quote_from_page(&page, parse::product_ref("K0001299539"), today).unwrap();
    assert_eq!(quote.lowest, yen(26_980));
    // Amazon left out: mean of 26,980 / 28,400 / 28,400.
    assert_eq!(quote.average, Some(Money::new(2_792_667, Currency::JPY)));
    assert_eq!(quote.offer_count, Some(4));
    assert_eq!(quote.offers.len(), 3);
    assert!(quote.offers.iter().all(|o| o.merchant != "Amazon.co.jp"));
    assert_eq!(quote.basis, QuoteBasis::LiveOffers);
    assert_eq!(quote.date, today);
}

#[test]
fn item_page_dedupes_shops_and_leaves_out_marketplaces() {
    let page = parse_item("K0001101158", &fixture("item_K0001101158_st2000.html")).unwrap();
    // 25 price rows for 16 shops; shops 2027 and 90 appear only in the "more shops" block.
    assert_eq!(page.offers.len(), 16);
    let ids: Vec<u32> = page.offers.iter().map(|o| o.shop_id).collect();
    assert!(ids.contains(&2027) && ids.contains(&90));
    let ones = page.offers.iter().find(|o| o.shop_id == 2027).unwrap();
    assert_eq!(ones.shop_name, "ＰＣワンズ");
    assert_eq!(ones.price_cents, 2_245_000);
    let rakuten = page.offers.iter().find(|o| o.shop_id == 2930).unwrap();
    assert_eq!(rakuten.shop_name, "楽天市場");
    assert_eq!(rakuten.in_stock, None, "問合せ says nothing definite");
    // The JSON-LD picture of this product is a shop's picture.
    assert_eq!(page.image_url.as_deref(), Some("https://nttxstore.jp/img/goods/L/CG15932982.jpg"));

    let counted = page.counted_offers();
    assert_eq!(counted.len(), 15);
    assert!(counted.iter().all(|o| o.merchant != "楽天市場"));
    let quote = quote_from_page(&page, parse::product_ref("K0001101158"), d(2026, 12, 19)).unwrap();
    assert_eq!(quote.lowest, yen(20_988));
    assert_eq!(quote.offer_count, Some(16));
    assert_eq!(quote.offers.len(), 5);
    // 20,988 / 21,200 / 21,480 / 21,480 / 21,980
    assert_eq!(quote.average, Some(Money::new(2_142_560, Currency::JPY)));
}

#[test]
fn item_page_sold_only_by_marketplaces_keeps_them() {
    let page = parse_item("K0001028335", &fixture("item_K0001028335_mx500.html")).unwrap();
    let ids: Vec<u32> = page.offers.iter().map(|o| o.shop_id).collect();
    assert_eq!(ids, EXCLUDED_SHOPS);
    let quote = quote_from_page(&page, parse::product_ref("K0001028335"), d(2026, 12, 19)).unwrap();
    assert_eq!(quote.lowest, yen(53_000));
    assert_eq!(Some(quote.lowest.cents), page.low_price_cents);
    assert_eq!(quote.offers.len(), 2);
}

#[test]
fn item_page_without_picture() {
    let page = parse_item("K0001413995", &fixture("item_K0001413995_12400f.html")).unwrap();
    // JSON-LD image is noimage_4_3.svg.
    assert_eq!(page.image_url, None);
    assert_eq!(page.low_price_cents, Some(2_597_000));
    assert_eq!(page.title.as_deref(), Some("Core i5 12400F BOX"));
    assert_eq!(page.offers.len(), 4);
    // Shops 2552 and 2553 are only in the "more shops" block: no <h3>, and their
    // setCatalystValue quotes are written as &#39;. The name must still be the shop's.
    let names: Vec<(u32, &str)> = page.offers.iter().map(|o| (o.shop_id, o.shop_name.as_str())).collect();
    assert_eq!(names, [(2027, "ＰＣワンズ"), (2552, "PC-IDEA"), (2553, "PC-IDEA Plus"), (1496, "PC-IDEA")]);
}

#[test]
fn item_page_without_offers() {
    let page = parse_item("K0001259406", &fixture("item_K0001259406_nooffers.html")).unwrap();
    assert_eq!(page.title.as_deref(), Some("ASUS ROG STRIX B550-F GAMING (WI-FI)"));
    assert_eq!(page.low_price_cents, None);
    assert!(page.offers.is_empty());
    let err = quote_from_page(&page, parse::product_ref("K0001259406"), d(2026, 12, 19)).unwrap_err();
    assert!(matches!(err, wmpcw_core::ProviderError::NoOffers), "{err:?}");
}

#[test]
fn item_page_of_another_product_or_garbage() {
    assert!(parse_item("K0000000001", &fixture("item_K0001259406_nooffers.html")).is_err());
    assert!(parse_item("K0001259406", "<html><title>Wayback Machine</title></html>").is_err());
}

// ---- price chart ------------------------------------------------------------------------------

#[test]
fn live_chart_5600x() {
    let chart = parse_chart(&fixture("ph_K0001299539_5600x_live.html")).unwrap();
    assert_eq!(chart.rows.len(), 731);
    assert_eq!(chart.rows.iter().filter(|r| r.prices.is_some()).count(), 709);
    assert_eq!(chart.window_start(), Some(d(2024, 12, 19)));
    assert_eq!(chart.window_end(), Some(d(2026, 12, 19)));
    let fp = chart.first_price.unwrap();
    assert_eq!((fp.month, fp.price_cents), (d(2020, 11, 1), 3_938_000));
    assert_eq!(
        chart.answer(d(2026, 12, 19)),
        DayAnswer::Price { date: d(2026, 12, 19), lowest_cents: 2_698_000, average_cents: 2_782_000 }
    );
    assert_eq!(
        chart.answer(d(2024, 12, 19)),
        DayAnswer::Price { date: d(2024, 12, 19), lowest_cents: 1_798_000, average_cents: 3_124_200 }
    );
    // Before the window, but the product was listed (2020-11): the chart cannot say.
    assert!(matches!(chart.answer(d(2021, 6, 18)), DayAnswer::NoData(_)));
    // Before the first listing month: not yet listed, from the 初値 box.
    assert_eq!(
        chart.answer(d(2019, 3, 1)),
        DayAnswer::NotYetListed { first_listed: d(2020, 11, 1), first_price_cents: Some(3_938_000) }
    );

    let history = history_from_chart(&chart, parse::product_ref("K0001299539"));
    assert_eq!(history.points.len(), 709);
    assert_eq!(history.currency, Currency::JPY);
    assert_eq!(history.first_listed, Some(d(2020, 11, 1)));
}

#[test]
fn archived_chart_5600x_answers_2021_06_18() {
    let chart = parse_chart(&fixture("wb_ph_K0001299539_20211016.html")).unwrap();
    assert_eq!(chart.rows.len(), 732);
    assert_eq!(chart.window_start(), Some(d(2019, 10, 16)));
    assert_eq!(chart.first_priced(), Some((d(2020, 11, 6), 3_880_900)));
    let answer = chart.answer(d(2021, 6, 18));
    assert_eq!(answer, DayAnswer::Price { date: d(2021, 6, 18), lowest_cents: 3_648_000, average_cents: 4_030_100 });
    // The chart reaches back before the first priced day and the box confirms the month.
    assert_eq!(
        chart.answer(d(2020, 6, 1)),
        DayAnswer::NotYetListed { first_listed: d(2020, 11, 6), first_price_cents: Some(3_880_900) }
    );

    let product = parse::product_ref("K0001299539");
    let basis = QuoteBasis::ArchiveSnapshot {
        captured: d(2021, 10, 16),
        url: "https://web.archive.org/web/20211016145208/https://kakaku.com/item/K0001299539/pricehistory/".into(),
    };
    match dated_price(&product, answer, basis.clone()) {
        DatedPrice::Price(q) => {
            assert_eq!(q.lowest, yen(36_480));
            assert_eq!(q.average, Some(yen(40_301)));
            assert_eq!(q.date, d(2021, 6, 18));
            assert_eq!(q.basis, basis);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn archived_chart_mx500_answers_2021_06_18() {
    let chart = parse_chart(&fixture("wb_ph_K0001028335_20220525.html")).unwrap();
    assert_eq!(
        chart.answer(d(2021, 6, 18)),
        DayAnswer::Price { date: d(2021, 6, 18), lowest_cents: 1_097_800, average_cents: 1_402_800 }
    );
    // A day after the copy was made, within the gap tolerance, gets the copy's last price.
    assert!(matches!(chart.answer(d(2022, 6, 10)), DayAnswer::Price { date, .. } if date == d(2022, 5, 26)));
    assert!(matches!(chart.answer(d(2022, 7, 1)), DayAnswer::NoData(_)));
}

#[test]
fn archived_chart_12400f_not_yet_listed() {
    let chart = parse_chart(&fixture("wb_ph_K0001413995_20220723.html")).unwrap();
    assert_eq!(chart.window_start(), Some(d(2020, 7, 23)));
    assert_eq!(
        chart.answer(d(2021, 6, 18)),
        DayAnswer::NotYetListed { first_listed: d(2022, 1, 5), first_price_cents: Some(2_480_000) }
    );
    // The week before the first price takes that price with its real date, earlier days do not.
    for day in [d(2021, 12, 29), d(2022, 1, 4)] {
        assert_eq!(
            chart.answer(day),
            DayAnswer::Price { date: d(2022, 1, 5), lowest_cents: 2_480_000, average_cents: 2_519_700 }
        );
    }
    assert!(matches!(chart.answer(d(2021, 12, 28)), DayAnswer::NotYetListed { .. }));
}

#[test]
fn live_chart_12400f_not_yet_listed_from_first_price_box() {
    let chart = parse_chart(&fixture("ph_K0001413995_12400f_live.html")).unwrap();
    assert_eq!(chart.rows.iter().filter(|r| r.prices.is_some()).count(), 731);
    assert_eq!(
        chart.answer(d(2021, 6, 18)),
        DayAnswer::NotYetListed { first_listed: d(2022, 1, 1), first_price_cents: Some(2_421_500) }
    );
    // Inside the first-price month but before the live window: unknown.
    assert!(matches!(chart.answer(d(2022, 1, 20)), DayAnswer::NoData(_)));
}

#[test]
fn relisted_product_is_not_called_new() {
    // B550 Tomahawk: first price in the window 2025-04-18, but listed since 2020-06.
    let chart = parse_chart(&fixture("ph_K0001259445_b550_live.html")).unwrap();
    assert_eq!(chart.first_priced().map(|(d, _)| d), Some(d(2025, 4, 18)));
    assert!(matches!(chart.answer(d(2025, 1, 1)), DayAnswer::NoData(_)), "{:?}", chart.answer(d(2025, 1, 1)));
    assert!(matches!(chart.answer(d(2020, 1, 1)), DayAnswer::NotYetListed { .. }));

    // RTX 3070 Gaming X Trio: priced only from 2025-12-02, no first-price box -> no evidence.
    let chart = parse_chart(&fixture("ph_K0001306492_3070trio_live.html")).unwrap();
    assert_eq!(chart.first_price, None);
    assert_eq!(chart.first_priced().map(|(d, _)| d), Some(d(2025, 12, 2)));
    match chart.answer(d(2025, 6, 1)) {
        DayAnswer::NoData(reason) => assert!(reason.contains("2025-12-02"), "{reason}"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(chart.answer(d(2025, 12, 3)), DayAnswer::Price { .. }));
    let history = history_from_chart(&chart, parse::product_ref("K0001306492"));
    assert_eq!(history.first_listed, None);
    assert_eq!(history.points.len(), 171);
}

#[test]
fn a_price_from_the_following_week_needs_a_day_inside_the_window() {
    // Priced on 2025-03-01, then again on 2025-04-10.
    let rows: Vec<String> = (0..=40)
        .map(|offset| {
            let day = d(2025, 3, 1).checked_add(jiff::Span::new().days(offset)).unwrap().strftime("%Y/%m/%d");
            match offset {
                0 | 40 => format!("{{date:'{day}', aveprice:{}, lowprice:{}}}", 200 + offset, 100 + offset),
                _ => format!("{{date:'{day}'}}"),
            }
        })
        .collect();
    let chart = parse_chart(&format!("var chartData = [\n{}\n];", rows.join(",\n"))).unwrap();
    assert_eq!(
        chart.answer(d(2025, 4, 3)),
        DayAnswer::Price { date: d(2025, 4, 10), lowest_cents: 14_000, average_cents: 24_000 }
    );
    assert!(matches!(chart.answer(d(2025, 4, 2)), DayAnswer::NoData(_)));
    // Within the look-back the earlier price wins.
    assert!(matches!(chart.answer(d(2025, 3, 20)), DayAnswer::Price { date, .. } if date == d(2025, 3, 1)));
    // Before the window an archived chart may have the exact day.
    assert!(matches!(chart.answer(d(2025, 2, 27)), DayAnswer::NoData(_)));
}

#[test]
fn chart_errors() {
    assert!(parse_chart("<html><title>Wayback Machine</title></html>").is_err());
    assert!(parse_chart("var chartData = [\n];").is_err());
    let chart =
        parse_chart("var chartData = [\n{date:'2026/12/18'},\n{date:'2026/12/19', aveprice:200, lowprice:100}\n];")
            .unwrap();
    assert_eq!(chart.rows.len(), 2);
    assert_eq!(chart.first_priced(), Some((d(2026, 12, 19), 10_000)));
}

#[test]
fn product_without_any_price_has_an_empty_chart() {
    // Live page of K0001259406 (価格情報無し), fetched 2026-12-19: no chartData, only the
    // "no data" picture. That is an answer ("no price history"), not a broken page.
    let chart = parse_chart(&fixture("ph_K0001259406_nodata_live.html")).unwrap();
    assert!(chart.rows.is_empty());
    assert_eq!(chart.first_price, None);
    assert_eq!(chart.window_start(), None);
    assert_eq!(chart.listing_start(), None);
    let answer = chart.answer(d(2025, 6, 1));
    assert!(matches!(&answer, DayAnswer::NoData(why) if why.contains("no price history")), "{answer:?}");
    let history = history_from_chart(&chart, parse::product_ref("K0001259406"));
    assert!(history.points.is_empty());
    assert_eq!(history.first_listed, None);
}
