//! Parser tests on trimmed copies of real Akakçe pages (research/europe-other samples and
//! verification downloads of 2026-12-19). No network.

use serde_json::json;
use wmpcw_core::ProviderError;
use wmpcw_model::{Currency, Date, DatedPrice, HistoryPoint, Money, ProductRef, QuoteBasis};
use wmpcw_provider_akakce::parse::{
    ProductPage, astro_decode, json_cents, parse_history, parse_product, parse_search, product_url, search_url,
};
use wmpcw_provider_akakce::{TR, dated_price_from_page, first_listed, history_from_page, quote_from_page};

const TRY: Currency = Currency::from_code(*b"TRY");

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn date(y: i16, m: i8, d: i8) -> Date {
    Date::new(y, m, d).unwrap()
}

fn try_(cents: i64) -> Money {
    Money::new(cents, TRY)
}

fn product_5600x() -> ProductRef {
    ProductRef {
        provider: "akakce".into(),
        id: "874451068".into(),
        url: "https://www.akakce.com/islemci/en-ucuz-amd-ryzen-5-5600x-alti-cekirdek-3-70-ghz-fiyati,874451068.html"
            .into(),
    }
}

// ---------------------------------------------------------------- search

#[test]
fn search_5600x_lists_product_pages_in_platform_order() {
    let candidates = parse_search(&fixture("search_5600x.html")).unwrap();
    // 32 entries on the page, 2 without a product page address; at most 20 are returned.
    assert_eq!(candidates.len(), 20);
    let first = &candidates[0];
    assert_eq!(first.product.provider, "akakce");
    assert_eq!(first.product.id, "874451068");
    assert_eq!(
        first.product.url,
        "https://www.akakce.com/islemci/en-ucuz-amd-ryzen-5-5600x-alti-cekirdek-3-70-ghz-fiyati,874451068.html"
    );
    assert_eq!(first.title, "AMD Ryzen 5 5600X Altı Çekirdek 3.70 GHz İşlemci");
    assert_eq!(first.price_hint, Some(try_(657_700)));
    assert_eq!(
        first.image_url.as_deref(),
        Some("https://cdn.akakce.com/x/amd/amd-ryzen-5-5600x-alti-cekirdek-3-70-ghz.jpg")
    );
    assert_eq!(first.score, 0);
    assert_eq!((first.mpn.as_deref(), first.gtin.as_deref()), (None, None));

    // Float prices in the JSON are read exactly.
    assert_eq!(candidates[2].product.id, "632259070");
    assert_eq!(candidates[2].price_hint, Some(try_(693_575)));
    assert_eq!(candidates[3].price_hint, Some(try_(1_656_264)));

    // `Technopc Q56110 ...` (code 1808256643) has no product page and is left out.
    assert!(candidates.iter().all(|c| c.product.id != "1808256643"));
    assert!(candidates.iter().all(|c| c.product.url.starts_with("https://www.akakce.com/")));
}

#[test]
fn search_rtx3070_skips_marketplace_items() {
    let candidates = parse_search(&fixture("search_rtx3070.html")).unwrap();
    // Three of the four entries are single marketplace listings (fans) without a product page.
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].product.id, "785082257");
    assert_eq!(candidates[0].title, "MSI RTX 3070 GAMING X TRIO 256 Bit GDDR6 8 GB Ekran Kartı");
    assert_eq!(candidates[0].price_hint, Some(try_(3_134_905)));
}

#[test]
fn search_mx500_reads_storage_results() {
    let candidates = parse_search(&fixture("search_mx500.html")).unwrap();
    assert!(!candidates.is_empty());
    assert_eq!(candidates[0].product.id, "193288888");
    assert!(candidates[0].title.contains("CT250MX500SSD1"));
    assert_eq!(candidates[0].price_hint, Some(try_(450_000)));
    assert!(candidates[0].product.url.contains("/ssd/"));
}

#[test]
fn search_without_results_is_empty_not_an_error() {
    assert_eq!(parse_search(&fixture("search_nomatch.html")).unwrap(), Vec::new());
}

#[test]
fn search_page_without_island_is_a_parse_error() {
    let err = parse_search("<html><body>Bakım çalışması</body></html>").unwrap_err();
    assert!(matches!(err, ProviderError::Parse(_)), "{err:?}");
}

#[test]
fn search_entry_without_offers_has_no_price_hint() {
    // Built from the real shape of an entry with `countOfPrices` 0 (search_5600x, "Xaser Ring").
    let props = json!({"searchData":[0,{"metadata":[0,{"status":[0,200]}],"productList":[0,{"products":[1,[
        [0,{"code":[0,1563439951],"price":[0,0],"countOfPrices":[0,0],"mkName":[0,"Xaser"],
            "name":[0,"Xaser Ring X100"],"url":[0,"/oyun-bilgisayari/en-ucuz-xaser-ring-x100-fiyati,1563439951.html"]}]
    ]]}]}]});
    let escaped = props.to_string().replace('&', "&amp;").replace('"', "&quot;");
    let html =
        format!(r#"<astro-island uid="x" component-export="SearchWrapper" props="{escaped}" ssr></astro-island>"#);
    let candidates = parse_search(&html).unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].price_hint, None);
}

#[test]
fn astro_decoding() {
    let raw = json!([0, {"a": [0, 5], "b": [1, [[0, "x"], [0, {"c": [0, true]}]]], "d": [3, "2026-01-01"]}]);
    assert_eq!(astro_decode(&raw), json!({"a": 5, "b": ["x", {"c": true}], "d": "2026-01-01"}));
}

#[test]
fn machine_numbers_to_cents() {
    assert_eq!(json_cents(&json!(6577)), Some(657_700));
    assert_eq!(json_cents(&json!(6935.75)), Some(693_575));
    assert_eq!(json_cents(&json!(16562.6)), Some(1_656_260));
    assert_eq!(json_cents(&json!("47601.69")), Some(4_760_169));
    assert_eq!(json_cents(&json!("1.005")), Some(101));
    assert_eq!(json_cents(&json!("6.577,00")), None);
    assert_eq!(json_cents(&json!(-5)), None);
    assert_eq!(json_cents(&json!(null)), None);
}

// ---------------------------------------------------------------- addresses

#[test]
fn product_addresses() {
    let canonical =
        "https://www.akakce.com/islemci/en-ucuz-amd-ryzen-5-5600x-alti-cekirdek-3-70-ghz-fiyati,874451068.html";
    assert_eq!(product_url(canonical), Some(("874451068".into(), canonical.into())));
    for variant in [
        "http://akakce.com/islemci/en-ucuz-amd-ryzen-5-5600x-alti-cekirdek-3-70-ghz-fiyati,874451068.html",
        "https://WWW.AKAKCE.COM/islemci/en-ucuz-amd-ryzen-5-5600x-alti-cekirdek-3-70-ghz-fiyati,874451068.html?x=1#y",
        "  www.akakce.com/islemci/en-ucuz-amd-ryzen-5-5600x-alti-cekirdek-3-70-ghz-fiyati,874451068.html ",
    ] {
        assert_eq!(product_url(variant).map(|p| p.0), Some("874451068".into()), "{variant}");
        assert_eq!(product_url(variant).map(|p| p.1), Some(canonical.into()), "{variant}");
    }
    for not_product in [
        "https://www.akakce.com/arama/?q=ryzen",
        "https://www.akakce.com/islemci.html",
        "https://www.akakce.com/c/?p=874451068",
        "https://www.akakce.com.evil.example/islemci/en-ucuz-x-fiyati,874451068.html",
        "https://evilakakce.com/islemci/en-ucuz-x-fiyati,874451068.html",
        "https://www.akakce.com/islemci/en-ucuz-x-fiyati,000.html",
    ] {
        assert_eq!(product_url(not_product), None, "{not_product}");
    }
}

#[test]
fn provider_parse_url_and_info() {
    let dir = tempfile::tempdir().unwrap();
    let http = wmpcw_core::Http::new(wmpcw_core::HttpConfig {
        cache_dir: Some(dir.path().to_path_buf()),
        ..wmpcw_core::HttpConfig::default()
    })
    .unwrap();
    let providers = wmpcw_provider_akakce::providers(&http);
    assert_eq!(providers.len(), 1);
    let akakce = &providers[0];
    assert_eq!(akakce.info().id, "akakce");
    assert_eq!(akakce.info().history, wmpcw_model::HistoryDepth::Days(180));
    assert!(akakce.info().searchable);
    assert_eq!(akakce.currency(TR), Some(TRY));
    assert_eq!(akakce.currency(wmpcw_model::Country::DE), None);
    let (country, product) = akakce
        .parse_url("https://akakce.com/islemci/en-ucuz-amd-ryzen-5-5600x-alti-cekirdek-3-70-ghz-fiyati,874451068.html")
        .unwrap();
    assert_eq!(country, TR);
    assert_eq!(product, product_5600x());
    assert!(akakce.parse_url("https://geizhals.de/a2416474.html").is_none());
}

#[test]
fn search_addresses_are_form_encoded() {
    assert_eq!(search_url("ryzen 5 5600x"), "https://www.akakce.com/arama/?q=ryzen+5+5600x");
    assert_eq!(search_url(" Samsung 990 Pro 1TB "), "https://www.akakce.com/arama/?q=Samsung+990+Pro+1TB");
    assert_eq!(search_url("a&b=c/ç"), "https://www.akakce.com/arama/?q=a%26b%3Dc%2F%C3%A7");
}

// ---------------------------------------------------------------- product page

#[test]
fn product_5600x_offers_and_picture() {
    let page = parse_product(&fixture("product_5600x.html")).unwrap();
    assert_eq!(page.id.as_deref(), Some("874451068"));
    assert_eq!(page.title.as_deref(), Some("AMD Ryzen 5 5600X Altı Çekirdek 3.70 GHz İşlemci"));
    assert_eq!(
        page.image_url.as_deref(),
        Some("https://cdn.akakce.com/z/amd/amd-ryzen-5-5600x-alti-cekirdek-3-70-ghz.jpg")
    );
    assert_eq!(page.low_price, Some(try_(657_700)));
    assert_eq!(page.offer_count, Some(200));
    let prices: Vec<i64> = page.offers.iter().map(|o| o.price.cents).collect();
    assert_eq!(prices, [657_700, 669_741, 675_181, 675_640, 679_900, 679_901, 684_073, 689_500, 693_575, 696_812]);
    assert_eq!(page.offers[0].merchant, "Amazon Türkiye/Magıc Teknolojı");
    assert_eq!(page.offers[0].in_stock, Some(true));
    assert!(page.offers[0].url.as_deref().unwrap().starts_with("https://www.amazon.com.tr/"));
    assert_eq!(page.offers[1].merchant, "Hepsiburada/Dfs Bilgisayar");
    assert_eq!(page.rendered_on, Some(date(2026, 12, 19)));
}

#[test]
fn current_quote_5600x() {
    let page = parse_product(&fixture("product_5600x.html")).unwrap();
    let quote = quote_from_page(&page, &product_5600x(), date(2026, 12, 19)).unwrap();
    assert_eq!(quote.basis, QuoteBasis::LiveOffers);
    assert_eq!(quote.date, date(2026, 12, 19));
    assert_eq!(quote.lowest, try_(657_700));
    // Mean of the five cheapest: (6577.00 + 6697.41 + 6751.81 + 6756.40 + 6799.00) / 5 = 6716.324
    assert_eq!(quote.average, Some(try_(671_632)));
    assert_eq!(quote.offer_count, Some(200));
    assert_eq!(quote.offers.len(), 5);
    assert_eq!(quote.product, product_5600x());
    assert_eq!(quote.title.as_deref(), Some("AMD Ryzen 5 5600X Altı Çekirdek 3.70 GHz İşlemci"));
    assert!(quote.image_url.is_some());
}

#[test]
fn current_quote_drops_implausible_offer() {
    // ST2000DM008: 7057, 7067, 7349, 9072.50 and an outlier 45139.25 (kept: only cheap ones are dropped).
    let page = parse_product(&fixture("product_st2000.html")).unwrap();
    assert_eq!(page.offer_count, Some(5));
    let quote = quote_from_page(&page, &product_ref(&page), date(2026, 12, 19)).unwrap();
    assert_eq!(quote.lowest, try_(705_700));
    assert_eq!(quote.average, Some(try_((705_700 + 706_700 + 734_900 + 907_250 + 4_513_925) / 5)));
    assert_eq!(
        quote.image_url.as_deref(),
        Some("https://cdn.akakce.com/z/seagate/seagate-3-5-2-tb-barracuda-st2000dm008-sata-3-0-7200-rpm-hard-disk.jpg")
    );
    assert_eq!(quote.title.as_deref(), Some("Seagate BarraCuda ST2000DM008 SATA 3.0 7200 RPM 3.5\" 2 TB Harddisk"));
}

#[test]
fn product_12400f_and_tomahawk() {
    let page = parse_product(&fixture("product_12400f.html")).unwrap();
    assert_eq!(page.low_price, Some(try_(579_120)));
    assert_eq!(page.offer_count, Some(310));
    assert_eq!(page.offers.len(), 10);
    assert_eq!(page.history.len(), 79);

    let page = parse_product(&fixture("product_tomahawk.html")).unwrap();
    assert_eq!(page.id.as_deref(), Some("776507303"));
    assert_eq!(page.offers.len(), 2);
    assert_eq!(page.history.len(), 14);
    assert_eq!(page.history[0], HistoryPoint { date: date(2026, 6, 23), lowest: try_(1_875_187) });
    let last = page.history.last().unwrap();
    assert_eq!((last.date, last.lowest), (date(2026, 12, 15), try_(3_401_700)));
    // Different picture address scheme on this product.
    assert_eq!(
        page.image_url.as_deref(),
        Some("https://cdn.akakce.com/msi/msi-mag-b550-tomahawk-amd-am4-ddr4-atx-z.jpg")
    );
}

#[test]
fn picture_prefers_akakce_cdn() {
    let html = r#"<script type="application/ld+json">{"@type":"Product","name":"X","sku":"1","image":[
        {"@type":"ImageObject","contentUrl":"https://n11scdn.akamaized.net/a1/1024/x.jpg"},
        {"@type":"ImageObject","contentUrl":"https://cdn.akakce.com/z/samsung/x.jpg"}]}</script>"#;
    assert_eq!(parse_product(html).unwrap().image_url.as_deref(), Some("https://cdn.akakce.com/z/samsung/x.jpg"));
    let html =
        r#"<script type="application/ld+json">{"@type":"Product","name":"X","image":["//img.example/a.jpg"]}</script>"#;
    assert_eq!(parse_product(html).unwrap().image_url.as_deref(), Some("https://img.example/a.jpg"));
}

#[test]
fn page_without_json_ld_product_is_a_parse_error() {
    assert!(matches!(parse_product("<html><title>Akakçe</title></html>"), Err(ProviderError::Parse(_))));
}

#[test]
fn product_without_offers_is_no_offers() {
    let html = r#"<script type="application/ld+json">{"@type":"Product","name":"X","sku":"1"}</script>"#;
    let page = parse_product(html).unwrap();
    let err = quote_from_page(&page, &product_5600x(), date(2026, 12, 19)).unwrap_err();
    assert!(matches!(err, ProviderError::NoOffers), "{err:?}");
}

// ---------------------------------------------------------------- history

#[test]
fn history_5600x_change_table() {
    let points = parse_history(&fixture("product_5600x.html")).unwrap();
    assert_eq!(points.len(), 57);
    assert_eq!(points[0], HistoryPoint { date: date(2026, 6, 23), lowest: try_(705_333) });
    assert_eq!(points[1], HistoryPoint { date: date(2026, 6, 27), lowest: try_(696_280) });
    assert_eq!(points.last(), Some(&HistoryPoint { date: date(2026, 12, 19), lowest: try_(657_700) }));
    assert!(points.windows(2).all(|w| w[0].date < w[1].date));
}

#[test]
fn history_without_table_is_empty_and_bad_rows_fail() {
    assert_eq!(parse_history("<html></html>").unwrap(), Vec::new());
    let broken = r#"<table class="graph_table"><tbody><tr><td>gestern</td><td>teuer</td></tr></tbody></table>"#;
    assert!(matches!(parse_history(broken), Err(ProviderError::Parse(_))));
}

#[test]
fn history_keeps_the_newest_entry_of_a_day() {
    let html = r#"<table class="graph_table"><tbody>
        <tr><td>02.07.2026</td><td><span class="pt_v8">1.100<i>,<!-- -->50 TL</i></span></td></tr>
        <tr><td>02.07.2026</td><td><span class="pt_v8">1.000<i>,00 TL</i></span></td></tr>
        <tr><td>01.07.2026</td><td><span class="pt_v9"> <!-- -->900<i>,<!-- -->00<!-- --> TL </i></span></td></tr>
        </tbody></table>"#;
    let points = parse_history(html).unwrap();
    assert_eq!(
        points,
        [
            HistoryPoint { date: date(2026, 7, 1), lowest: try_(90_000) },
            HistoryPoint { date: date(2026, 7, 2), lowest: try_(110_050) }
        ]
    );
}

#[test]
fn price_on_days_inside_the_window() {
    let page = parse_product(&fixture("product_tomahawk.html")).unwrap();
    let product = product_ref(&page);
    let today = date(2026, 12, 19);
    // The 23.06 price holds until the next change on 23.07.
    let DatedPrice::Price(quote) = dated_price_from_page(&page, &product, date(2026, 7, 10), today) else {
        panic!("expected a price")
    };
    assert_eq!(quote.lowest, try_(1_875_187));
    assert_eq!(quote.date, date(2026, 7, 10));
    assert_eq!(quote.basis, QuoteBasis::PriceHistory);
    assert_eq!(quote.average, None);
    assert!(quote.offers.is_empty());
    assert_eq!(quote.title.as_deref(), Some("MSI MAG B550 Tomahawk AMD AM4 DDR4 ATX Anakart"));
    // More than 21 days after a change is still that change's price (it is a change log).
    let DatedPrice::Price(quote) = dated_price_from_page(&page, &product, date(2026, 9, 30), today) else {
        panic!("expected a price")
    };
    assert_eq!(quote.lowest, try_(2_250_225));
    // On the change day itself, and today.
    let DatedPrice::Price(quote) = dated_price_from_page(&page, &product, date(2026, 12, 15), today) else {
        panic!("expected a price")
    };
    assert_eq!(quote.lowest, try_(3_401_700));
    let DatedPrice::Price(quote) = dated_price_from_page(&page, &product, today, today) else {
        panic!("expected a price")
    };
    assert_eq!(quote.lowest, try_(3_401_700));
}

#[test]
fn price_on_before_the_window_is_no_data() {
    let page = parse_product(&fixture("product_5600x.html")).unwrap();
    let today = date(2026, 12, 19);
    // The history reaches back to the window start: no evidence about earlier listing.
    assert_eq!(first_listed(&page, today), None);
    for day in [date(2026, 6, 15), date(2023, 3, 1), date(2021, 6, 18)] {
        match dated_price_from_page(&page, &product_5600x(), day, today) {
            DatedPrice::NoData { reason } => assert!(reason.contains("2026-06-23"), "{reason}"),
            other => panic!("{day}: expected NoData, got {other:?}"),
        }
    }
    // Up to a week before the first row its price is used, with the row's own date.
    for day in [date(2026, 6, 16), date(2026, 6, 22)] {
        match dated_price_from_page(&page, &product_5600x(), day, today) {
            DatedPrice::Price(quote) => {
                assert_eq!((quote.date, quote.lowest), (date(2026, 6, 23), try_(705_333)));
            }
            other => panic!("{day}: expected a price, got {other:?}"),
        }
    }
    let history = history_from_page(&page, &product_5600x(), today);
    assert_eq!(history.currency, TRY);
    assert_eq!(history.points.len(), 57);
    assert_eq!(history.first_listed, None);
}

#[test]
fn price_on_before_a_later_first_listing() {
    // A product whose table starts on 01.10.2026, three months into the window.
    let html = r#"<table class="graph_table"><tbody>
        <tr><td>05.11.2026</td><td><span class="pt_v8">2.400<i>,00 TL</i></span></td></tr>
        <tr><td>01.10.2026</td><td><span class="pt_v8">2.500<i>,00 TL</i></span></td></tr>
        </tbody></table><span class="table_info"> Bugün (19.12.2026) <b>X</b> ...</span>"#;
    let page = ProductPage {
        id: Some("1".into()),
        title: None,
        image_url: None,
        low_price: None,
        offer_count: None,
        offers: Vec::new(),
        history: parse_history(html).unwrap(),
        history_unreadable: false,
        rendered_on: Some(date(2026, 12, 19)),
    };
    let product =
        ProductRef { provider: "akakce".into(), id: "1".into(), url: "https://www.akakce.com/x/y,1.html".into() };
    assert_eq!(first_listed(&page, date(2026, 12, 20)), Some(date(2026, 10, 1)));
    assert_eq!(
        dated_price_from_page(&page, &product, date(2026, 8, 1), date(2026, 12, 20)),
        DatedPrice::NotYetListed { first_listed: date(2026, 10, 1), first_price: Some(try_(250_000)) }
    );
    assert_eq!(
        dated_price_from_page(&page, &product, date(2021, 6, 18), date(2026, 12, 20)),
        DatedPrice::NotYetListed { first_listed: date(2026, 10, 1), first_price: Some(try_(250_000)) }
    );
    // With no table at all there is no evidence and no data.
    let empty = ProductPage { history: Vec::new(), ..page };
    assert!(matches!(
        dated_price_from_page(&empty, &product, date(2026, 8, 1), date(2026, 12, 20)),
        DatedPrice::NoData { .. }
    ));
}

fn product_ref(page: &ProductPage) -> ProductRef {
    let id = page.id.clone().unwrap();
    ProductRef { provider: "akakce".into(), url: format!("https://www.akakce.com/x/y,{id}.html"), id }
}

// ---------------------------------------------------------------- review additions

/// A search page whose island has the given attribute order and the given products
/// (`[code, hasGraph, name]`).
fn island_page(attributes_props_first: bool, products: &[(u64, bool, &str)]) -> String {
    let items: Vec<String> = products
        .iter()
        .map(|(code, graph, name)| {
            format!(
                r#"[0,{{"code":[0,{code}],"price":[0,1000],"countOfPrices":[0,3],"name":[0,"{name}"],"hasGraph":[0,{graph}],"url":[0,"/x/en-ucuz-{code}-fiyati,{code}.html"]}}]"#
            )
        })
        .collect();
    let props = format!(r#"{{"searchData":[0,{{"productList":[0,{{"products":[1,[{}]]}}]}}]}}"#, items.join(","));
    let props = props.replace('"', "&quot;");
    if attributes_props_first {
        format!(r#"<astro-island props="{props}" uid="A" component-export="SearchWrapper"></astro-island>"#)
    } else {
        format!(r#"<astro-island uid="A" component-export="SearchWrapper" props="{props}"></astro-island>"#)
    }
}

#[test]
fn search_island_attributes_in_any_order() {
    for props_first in [false, true] {
        let found = parse_search(&island_page(props_first, &[(11, true, "A")])).unwrap();
        assert_eq!(found.len(), 1, "props_first={props_first}");
        assert_eq!(found[0].product.id, "11");
    }
    // Another island on the page does not count.
    let other = r#"<astro-island component-export="Header" props="{&quot;x&quot;:[0,1]}"></astro-island>"#;
    assert!(matches!(parse_search(other), Err(ProviderError::Parse(_))));
}

#[test]
fn search_puts_charted_products_before_assembled_pcs_and_keeps_the_platform_order() {
    let mut products: Vec<(u64, bool, &str)> = (1..=19).map(|n| (n, false, "PC with Ryzen 5 5600X")).collect();
    products.insert(0, (100, false, "Gaming PC"));
    products.push((200, true, "AMD Ryzen 5 5600X"));
    products.push((201, true, "AMD Ryzen 5 5600X Kutusuz"));
    let found = parse_search(&island_page(false, &products)).unwrap();
    assert_eq!(found.len(), 20);
    let ids: Vec<&str> = found.iter().map(|c| c.product.id.as_str()).collect();
    assert_eq!(&ids[..4], ["200", "201", "100", "1"]);
}

#[test]
fn history_table_with_several_classes_and_unreadable_table_keeps_the_current_price() {
    let html = r#"<table class="x graph_table wide"><tbody><tr><td>01.07.2026</td><td>900<i>,00 TL</i></td></tr></tbody></table>"#;
    assert_eq!(parse_history(html).unwrap().len(), 1);

    let page = fixture("product_5600x.html");
    let broken = page.replacen("<td>19.12.2026</td>", "<td>heute</td>", 1);
    // Only one row is bad: the others still count.
    assert_eq!(parse_product(&broken).unwrap().history.len(), parse_product(&page).unwrap().history.len() - 1);
    // Nothing readable: the page is still a product page with its offers, flagged.
    let mut hopeless = String::new();
    let start = page.find("<tbody>").unwrap();
    let end = page.find("</tbody>").unwrap();
    hopeless.push_str(&page[..start]);
    hopeless.push_str("<tbody><tr><td>gestern</td><td>teuer</td></tr>");
    hopeless.push_str(&page[end..]);
    let parsed = parse_product(&hopeless).unwrap();
    assert!(parsed.history.is_empty() && parsed.history_unreadable);
    assert!(!parsed.offers.is_empty());
    let product = product_ref(&parsed);
    assert!(quote_from_page(&parsed, &product, date(2026, 12, 19)).is_ok());
    assert!(matches!(
        dated_price_from_page(&parsed, &product, date(2026, 9, 1), date(2026, 12, 19)),
        DatedPrice::NoData { .. }
    ));
}

#[test]
fn price_on_a_future_day_is_no_data() {
    let page = parse_product(&fixture("product_5600x.html")).unwrap();
    let product = product_ref(&page);
    let today = date(2026, 12, 19);
    assert!(matches!(dated_price_from_page(&page, &product, date(2026, 12, 25), today), DatedPrice::NoData { .. }));
    assert!(matches!(dated_price_from_page(&page, &product, today, today), DatedPrice::Price(_)));
}

#[test]
fn product_addresses_with_nested_categories_and_junk() {
    let (id, url) = product_url("HTTPS://WWW.AKAKCE.COM/bilgisayar/ssd/en-ucuz-x-fiyati,42.html?s=1#a").unwrap();
    assert_eq!((id.as_str(), url.as_str()), ("42", "https://www.akakce.com/bilgisayar/ssd/en-ucuz-x-fiyati,42.html"));
    for bad in [
        "https://www.akakce.com/en-ucuz-x-fiyati,42.html",
        "https://www.akakce.com.evil.example/ssd/x,42.html",
        "https://evil.example/www.akakce.com/ssd/x,42.html",
        "https://www.akakce.com/ssd/x,0.html",
        "https://www.akakce.com/ssd/x,1234567890123456.html",
        "https://www.akakce.com/arama/?q=x,42.html",
        "",
    ] {
        assert_eq!(product_url(bad), None, "{bad}");
    }
}
