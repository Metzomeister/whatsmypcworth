//! Parser tests against real ZOL pages (live 2026-12-19 and Wayback copies 2019-2023), trimmed
//! to the relevant fragments with their GBK bytes unchanged (research/china/samples, verify/out).

use wmpcw_model::{ComponentKind, Currency, Date, Money};
use wmpcw_provider_zol::list::{self, ListItem};
use wmpcw_provider_zol::page::{ProductPage, Reference, SeriesPoint, decode, parse_product_page};
use wmpcw_provider_zol::value::{SeriesKind, ValueSource, page_series_value, page_value};
use wmpcw_provider_zol::{catalog, image, urls};

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    decode(&bytes)
}

fn page(name: &str) -> ProductPage {
    parse_product_page(&fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn d(text: &str) -> Date {
    text.parse().expect("date")
}

fn cny(yuan: i64) -> Money {
    Money::new(yuan * 100, Currency::CNY)
}

fn prices(offers: &[wmpcw_model::Offer]) -> Vec<i64> {
    offers.iter().map(|o| o.price.cents / 100).collect()
}

// ---- price page (live, current markup) ----------------------------------------------------------

#[test]
fn live_price_page_5600x() {
    let p = page("price_live_5600x_1342305.gbk.html");
    assert_eq!(p.id, Some(1342305));
    assert_eq!(p.title.as_deref(), Some("AMD Ryzen 5 5600X"));
    assert_eq!(p.category.as_deref(), Some("cpu"));
    assert_eq!(p.reference, Some(Reference::Price(151_000)));
    assert_eq!(prices(&p.shop_offers), vec![949, 1169, 899, 692]);
    assert_eq!(p.shop_offers[2].merchant, "AMD京东自营旗舰店");
    assert_eq!(p.shop_offers[2].url.as_deref(), Some("https://item.jd.com/100016046824.html"));
    assert_eq!(p.shop_offers[0].url.as_deref(), Some("https://item.jd.com/10025914155144.html"));
    assert_eq!(p.shop_offers[3].merchant, "础劲商贸城");
    assert_eq!(prices(&p.dealer_offers), vec![988]);
    assert_eq!(p.dealer_offers[0].merchant, "企业大学高校ai供货商");
    assert_eq!(p.dealer_offers[0].url.as_deref(), Some("https://s.zol.com.cn/shop_53571/36134155.html"));
    assert_eq!(p.reference_series.len(), 7);
    assert_eq!(p.reference_series.first().map(|s| (s.date, s.cents)), Some((d("2026-10-02"), 151_000)));
    assert_eq!(p.reference_series.last().map(|s| s.date), Some(d("2026-12-19")));
    assert!(p.jd_series.is_empty());
    assert_eq!(p.image_url, None, "the price page has no own product photo");
}

#[test]
fn live_price_page_12400f_jd_and_taobao_offers_and_two_dealers() {
    let p = page("price_live_12400f_1338644.gbk.html");
    assert_eq!(p.title.as_deref(), Some("Intel 酷睿 i5 12400F"));
    assert_eq!(p.reference, Some(Reference::Price(116_900)));
    assert_eq!(prices(&p.shop_offers), vec![989, 969, 1169, 1219]);
    assert_eq!(p.shop_offers[0].merchant, "英特尔京东自营旗舰店");
    assert_eq!(prices(&p.dealer_offers), vec![944, 1034]);
    assert!(p.reference_series.is_empty(), "live pages mostly carry only the popularity index");

    let v = page_value(Some(&p), None).expect("value");
    assert_eq!(v.source, ValueSource::Offers);
    assert_eq!(v.lowest, cny(944));
    // mean of 944, 969, 989, 1034, 1169
    assert_eq!(v.average, Some(cny(1021)));
    assert_eq!(v.offer_count, Some(6));
    assert_eq!(prices(&v.offers), vec![944, 969, 989, 1034, 1169]);
}

#[test]
fn sidebar_jd_links_of_other_products_are_not_offers() {
    // RTX 3060 Ti GAMING OC: no web-shop offer block, but `e=jd_` links of other products in
    // the side bar; only the three (placeholder) Beijing dealers count.
    let p = page("price_live_3060ti_1350373.gbk.html");
    assert!(fixture("price_live_3060ti_1350373.gbk.html").contains("e=jd_"));
    assert!(p.shop_offers.is_empty());
    assert_eq!(prices(&p.dealer_offers), vec![4674, 4674, 4674]);
    assert_eq!(p.reference, Some(Reference::Price(549_900)));
}

#[test]
fn opaque_tmall_listing_is_no_offer() {
    // Corsair RM750x: a Tmall module linking a search over RM1000x/RM850x/RM750x (¥1249) and
    // no Beijing dealer; the price comes from the overview's nationwide dealer range.
    let p = page("price_live_rm750x_1137355.gbk.html");
    assert!(p.offers().is_empty());
    assert_eq!(p.reference, Some(Reference::Price(77_000)));
    let overview = page("index_live_rm750x_1137355.gbk.html");
    assert_eq!(overview.title.as_deref(), Some("海盗船RM750x"));
    let v = page_value(Some(&p), Some(&overview)).expect("value");
    assert_eq!(v.source, ValueSource::DealerRange);
    assert_eq!(v.lowest, cny(755));
    assert_eq!(v.average, None);
    assert_eq!(v.offer_count, Some(5));
    // Without the overview only the reference price is left.
    let alone = page_value(Some(&p), None).expect("value");
    assert_eq!((alone.source, alone.lowest), (ValueSource::Reference, cny(770)));
}

#[test]
fn stale_reference_price_loses_to_dealers() {
    let p = page("price_live_rtx3070gxt_1338749.gbk.html");
    assert_eq!(p.title.as_deref(), Some("微星GeForce RTX 3070 GAMING X TRIO"));
    assert_eq!(p.reference, Some(Reference::Price(549_900)));
    assert!(p.reference_series.is_empty());
    let v = page_value(Some(&p), None).expect("value");
    assert_eq!((v.source, v.lowest), (ValueSource::Offers, cny(4674)));
}

#[test]
fn current_value_5600x() {
    let price = page("price_live_5600x_1342305.gbk.html");
    let overview = page("index_live_5600x_1342305.gbk.html");
    let v = page_value(Some(&price), Some(&overview)).expect("value");
    assert_eq!(v.lowest, cny(692));
    // mean of 692, 899, 949, 988, 1169 = 939.40
    assert_eq!(v.average, Some(Money::new(93_940, Currency::CNY)));
    assert_eq!(v.offer_count, Some(5));
    assert_eq!(v.offers.len(), 5);
}

// ---- overview pages ---------------------------------------------------------------------------

#[test]
fn live_overview_5600x() {
    let p = page("index_live_5600x_1342305.gbk.html");
    assert_eq!(p.id, Some(1342305));
    assert_eq!(p.title.as_deref(), Some("AMD Ryzen 5 5600X"));
    assert_eq!(p.reference, Some(Reference::Price(151_000)));
    assert_eq!(p.dealer_range, Some((85_400, 238_800)));
    assert_eq!(p.dealer_count, Some(13));
    assert_eq!(prices(&p.shop_offers), vec![1169]);
    assert_eq!(p.shop_offers[0].merchant, "京东");
    assert_eq!(p.shop_offers[0].url.as_deref(), Some("https://item.jd.com/10026189518309.html"));
    assert_eq!(p.image_url.as_deref(), Some("https://2c.zol-img.com.cn/product/220_280x210/748/ceAFZXHup6qN6.jpg"));
    // The trimmed overview keeps no breadcrumb; the category comes from the address there.
}

#[test]
fn live_overview_12400f_and_no_dealer_psu() {
    let p = page("index_live_12400f_1338644.gbk.html");
    assert_eq!(p.title.as_deref(), Some("Intel 酷睿 i5 12400F"));
    assert_eq!(p.reference, Some(Reference::Price(116_900)));
    assert_eq!(p.dealer_range, Some((51_000, 149_900)));
    assert_eq!(p.dealer_count, Some(16));
    assert_eq!(prices(&p.shop_offers), vec![989, 1169]);

    let psu = page("index_live_sp11_1257864.gbk.html");
    assert_eq!(psu.title.as_deref(), Some("be quiet! STRAIGHT POWER 11 750W"));
    assert_eq!(psu.dealer_range, None, "暂无商家报价");
    assert_eq!(psu.reference, Some(Reference::Price(99_900)));
    let v = page_value(None, Some(&psu)).expect("value");
    assert_eq!((v.source, v.lowest, v.average), (ValueSource::Reference, cny(999), None));

    let gpu = page("index_live_rtx3070gxt_1338749.gbk.html");
    assert_eq!(gpu.dealer_range, Some((467_400, 497_400)));
    assert_eq!(gpu.dealer_count, Some(10));
}

#[test]
fn archived_overview_2021_markup() {
    let p = page("index_wb20210622_lpx_1176570.gbk.html");
    assert_eq!(p.title.as_deref(), Some("海盗船复仇者LPX 16GB DDR4 3200（CMK16GX4M2B3200C16）"));
    assert_eq!(p.reference, Some(Reference::Price(65_900)));
    assert_eq!(p.dealer_range, Some((63_600, 198_900)));
    assert_eq!(p.dealer_count, Some(17));
    assert_eq!(prices(&p.shop_offers), vec![659]);
    assert_eq!(p.shop_offers[0].merchant, "京东");
    assert_eq!(p.shop_offers[0].url.as_deref(), Some("https://item.jd.com/2722809.html"));
    let v = page_value(None, Some(&p)).expect("value");
    assert_eq!((v.source, v.lowest, v.offer_count), (ValueSource::Offers, cny(659), Some(1)));
}

#[test]
fn not_yet_on_sale_statuses() {
    let concept = page("index_wb20220105_12400f_1338644.gbk.html");
    assert_eq!(concept.reference, Some(Reference::Status("概念产品".into())));
    assert!(concept.reference.as_ref().is_some_and(Reference::not_yet_on_sale));
    // The JD quick link says "预约抢购" (pre-order) - no price.
    assert!(concept.shop_offers.is_empty());
    assert_eq!(page_value(None, Some(&concept)), None);

    let soon = page("index_wb20190216_970evoplus_1252431.gbk.html");
    assert_eq!(soon.reference, Some(Reference::Status("即将上市".into())));
    assert!(soon.reference.as_ref().is_some_and(Reference::not_yet_on_sale));
    assert_eq!(page_value(None, Some(&soon)), None);

    let later = page("index_wb20230209_12400f_1338644.gbk.html");
    assert_eq!(later.reference, Some(Reference::Price(109_900)));
    let v = page_value(None, Some(&later)).expect("value");
    assert_eq!(v.lowest, cny(1099));
    assert!(!Reference::Status("停产".into()).not_yet_on_sale());
}

// ---- archived price pages: offers and series ---------------------------------------------------

#[test]
fn archived_price_page_2022_series_and_jd_module() {
    let p = page("price_wb20220118_5600x_1342305.gbk.html");
    assert_eq!(p.title.as_deref(), Some("AMD Ryzen 5 5600X"));
    assert_eq!(prices(&p.shop_offers), vec![1699]);
    assert_eq!(p.shop_offers[0].merchant, "京东");
    assert_eq!(prices(&p.dealer_offers), vec![2009]);
    assert_eq!(p.reference_series.len(), 7);
    let captured = d("2022-01-18");
    // Bracketed by two equal points: the price held.
    assert_eq!(
        page_series_value(&p, captured, d("2021-10-01")),
        Some((SeriesKind::Reference, d("2021-10-01"), 169_900))
    );
    // Between two different points: the nearer one within 21 days.
    assert_eq!(
        page_series_value(&p, captured, d("2021-08-01")),
        Some((SeriesKind::Reference, d("2021-07-23"), 173_900))
    );
    // Before the series starts: nothing (the notes' "no exact value" for 2021-06-18).
    assert_eq!(page_series_value(&p, captured, d("2021-06-18")), None);
}

#[test]
fn archived_price_page_2019_jd_daily_series() {
    let p = page("price_wb20190329_970evoplus_1252431.gbk.html");
    assert_eq!(p.title.as_deref(), Some("三星970 EVO Plus NVMe M.2（1TB）"));
    assert_eq!(p.reference, Some(Reference::Price(196_900)));
    assert_eq!(prices(&p.shop_offers), vec![1969, 2099]);
    assert_eq!(p.shop_offers[1].merchant, "Z商城");
    assert_eq!(p.jd_series.len(), 6);
    let captured = d("2019-03-29");
    assert_eq!(page_series_value(&p, captured, d("2019-03-26")), Some((SeriesKind::Jd, d("2019-03-26"), 196_900)));
    // Before JD's series: ZOL's reference series (2019-02-22 .. 2019-03-25, both 1969).
    assert_eq!(
        page_series_value(&p, captured, d("2019-03-01")),
        Some((SeriesKind::Reference, d("2019-03-01"), 196_900))
    );
}

#[test]
fn archived_price_page_2021_tomahawk() {
    let p = page("price_wb20210117_tomahawk_1327581.gbk.html");
    assert_eq!(p.title.as_deref(), Some("微星MAG B550 TOMAHAWK"));
    assert_eq!(prices(&p.shop_offers), vec![1399]);
    assert_eq!(p.shop_offers[0].url.as_deref(), Some("https://item.jd.com/100007577577.html"));
    let captured = d("2021-01-17");
    assert_eq!(page_series_value(&p, captured, d("2020-12-01")).map(|v| v.2), Some(139_900));
    assert_eq!(
        page_series_value(&p, captured, d("2020-10-20")),
        Some((SeriesKind::Reference, d("2020-10-09"), 119_900))
    );
    assert_eq!(page_series_value(&p, captured, d("2020-09-01")), None);
}

#[test]
fn not_a_product_page() {
    let err = parse_product_page(&fixture("list_cpu_amd.gbk.html")).expect_err("a listing is no product page");
    assert!(err.to_string().contains("h1"));
    assert!(parse_product_page("").is_err());
}

// ---- listing pages ------------------------------------------------------------------------------

fn items(name: &str) -> Vec<ListItem> {
    let items = list::parse_list(&fixture(name));
    assert!(!items.is_empty(), "{name}: no items");
    items
}

#[test]
fn amd_cpu_list() {
    let items = items("list_cpu_amd.gbk.html");
    let first = &items[0];
    assert_eq!((first.id, first.category.as_str(), first.title.as_str()), (2018967, "cpu", "AMD Ryzen 5 9600X"));
    let x = items.iter().find(|i| i.id == 1342305).expect("5600X listed");
    assert_eq!(x.title, "AMD Ryzen 5 5600X");
    assert!(x.image_url.as_deref().is_some_and(|u| u.starts_with("https://") && u.contains("zol-img.com.cn/product/")));
    let picked = list::select(&items, "AMD Ryzen 5 5600X", 20);
    assert_eq!(picked.first().map(|i| i.id), Some(1342305));
    assert!(picked.iter().all(|i| i.title.to_lowercase().contains("5600x")), "5600X3D / 5600 are other products");
}

#[test]
fn intel_cpu_list_blurb_removed() {
    let items = items("list_cpu_intel.gbk.html");
    assert_eq!(items[0].title, "Intel 酷睿 i5 14600KF", "the marketing blurb in <span> is cut off");
    assert_eq!(items[0].reference, Some(Reference::Price(249_900)));
    assert_eq!(items[0].shop_prices, vec![171_400, 174_500]);
    assert_eq!(items[0].price_hint(), Some(171_400));
    let picked = list::select(&items, "Intel Core i5-12400F", 20);
    assert_eq!(picked.first().map(|i| (i.id, i.title.as_str())), Some((1338644, "Intel 酷睿 i5 12400F")));
}

#[test]
fn motherboard_and_memory_filter_lists() {
    let boards = items("list_motherboard_msi_s8446.gbk.html");
    assert_eq!(boards.len(), 13, "the trimmed fixture keeps 13 of the 48 boards");
    let picked = list::select(&boards, "MSI MAG B550 TOMAHAWK", 20);
    assert!(picked.iter().any(|i| i.id == 1327581 && i.title == "微星MAG B550 TOMAHAWK"));

    let ram = items("list_memory_s8132.gbk.html");
    let picked = list::select(&ram, "Corsair Vengeance LPX 16GB DDR4 3200 CMK16GX4M2B3200C16", 20);
    assert_eq!(picked.first().map(|i| i.id), Some(1176570));
    assert!(picked.len() <= 20);
}

#[test]
fn list_addresses() {
    let path = |kind, text| list::list_path(kind, text);
    assert_eq!(path(ComponentKind::Gpu, "MSI GeForce RTX 3070 GAMING X TRIO").as_deref(), Some("vga/msi/s8467"));
    assert_eq!(path(ComponentKind::Gpu, "NVIDIA GeForce RTX 4070 Ti SUPER").as_deref(), Some("vga/nvidia/s11035"));
    assert_eq!(path(ComponentKind::Gpu, "Sapphire Pulse Radeon RX 7900 XTX").as_deref(), Some("vga/sapphire/s10741"));
    assert_eq!(path(ComponentKind::Gpu, "GeForce GTX 1660Ti").as_deref(), Some("vga/s8020"));
    assert_eq!(path(ComponentKind::Gpu, "Moore Threads MTT S80").as_deref(), Some("vga"));
    assert_eq!(path(ComponentKind::Cpu, "Intel Core i5-12400F").as_deref(), Some("cpu/intel"));
    assert_eq!(path(ComponentKind::Motherboard, "MSI MAG B550 TOMAHAWK").as_deref(), Some("motherboard/msi/s8446"));
    assert_eq!(
        path(ComponentKind::Motherboard, "ASUS ROG STRIX B550-F GAMING").as_deref(),
        Some("motherboard/asus/s8446")
    );
    assert_eq!(path(ComponentKind::Storage, "Seagate BarraCuda 2TB ST2000DM008").as_deref(), Some("hard_drives"));
    assert_eq!(path(ComponentKind::Storage, "Crucial MX500 1TB").as_deref(), Some("solid_state_drive/yingruida"));
    assert_eq!(path(ComponentKind::Storage, "WD Black SN850X 2TB").as_deref(), Some("solid_state_drive/wd"));
    assert_eq!(path(ComponentKind::PowerSupply, "be quiet! Straight Power 11 750W").as_deref(), Some("power/beqiuite"));
    assert_eq!(path(ComponentKind::Memory, "G.Skill Trident Z5 32GB").as_deref(), Some("memory/gskill"));
    assert_eq!(path(ComponentKind::Cooler, "Noctua NH-D15").as_deref(), Some("cooling_product"));
    assert_eq!(path(ComponentKind::NetworkCard, "Intel X550"), None);
    assert_eq!(
        list::list_address(ComponentKind::Gpu, "MSI RTX 3070").as_deref(),
        Some("https://detail.zol.com.cn/vga/msi/s8467/")
    );
}

/// Every maker slug and chip filter the router uses appears on ZOL's own pages.
#[test]
fn router_tables_match_zol_pages() {
    let pages = [
        ("cpu", fixture("makers_cpu.gbk.html")),
        ("vga", fixture("category_vga.gbk.html")),
        ("motherboard", fixture("makers_motherboard.gbk.html")),
        ("memory", fixture("makers_memory.gbk.html")),
        ("solid_state_drive", fixture("category_solid_state_drive.gbk.html")),
        ("power", fixture("makers_power.gbk.html")),
    ];
    let mut checked = 0;
    for (category, slug) in list::maker_slugs() {
        let html = &pages.iter().find(|(c, _)| *c == category).unwrap_or_else(|| panic!("no page for {category}")).1;
        assert!(html.contains(&format!("/{category}/{slug}/")), "/{category}/{slug}/ not on ZOL's page");
        checked += 1;
    }
    assert!(checked > 100);
    let vga = &pages[1].1;
    for filter in list::vga_chip_filters() {
        assert!(vga.contains(&format!("/vga/{filter}/")), "chip filter {filter} not on /vga/");
    }
}

// ---- built-in table ------------------------------------------------------------------------------

#[test]
fn built_in_table() {
    let ids = |category, text| catalog::lookup(category, text).iter().map(|k| k.id).collect::<Vec<_>>();
    assert_eq!(ids("cpu", "AMD Ryzen 5 5600X 6-Core Processor"), vec![1342305]);
    assert_eq!(ids("cpu", "AMD Ryzen 5 5600"), vec![1403088]);
    assert_eq!(ids("cpu", "AMD Ryzen 5 5600X3D"), Vec::<u64>::new());
    assert_eq!(ids("cpu", "Intel Core i5-12400F"), vec![1338644]);
    assert_eq!(ids("cpu", "Intel Core i5-12400"), Vec::<u64>::new());
    assert_eq!(ids("vga", "MSI GeForce RTX 3070 GAMING X TRIO 8G"), vec![1338749]);
    assert_eq!(ids("vga", "MSI GeForce RTX 3070 Ti GAMING X TRIO"), Vec::<u64>::new());
    assert_eq!(ids("vga", "Gigabyte GeForce RTX 3060 Ti GAMING OC PRO"), Vec::<u64>::new());
    assert_eq!(ids("memory", "CMK16GX4M2B3200C16"), vec![1176570]);
    assert_eq!(ids("solid_state_drive", "Samsung SSD 970 EVO Plus 1TB"), vec![1252431]);
    assert_eq!(ids("solid_state_drive", "MZ-V7S1T0BW"), vec![1252431]);
    assert_eq!(ids("hard_drives", "Seagate ST2000DM008"), vec![1211351]);
    assert_eq!(ids("motherboard", "ASUS ROG STRIX B550-F GAMING"), vec![1327733]);
    assert_eq!(ids("motherboard", "ASUS ROG STRIX B550-F GAMING WIFI"), vec![1325512]);
    assert_eq!(ids("motherboard", "ASUS ROG STRIX B550-F GAMING (WI-FI)"), vec![1325512]);
    assert_eq!(ids("power", "Corsair RM750x"), vec![1137355]);
    assert_eq!(ids("power", "Corsair RM750x 2021"), Vec::<u64>::new());
    assert_eq!(ids("cpu", "Corsair RM750x"), Vec::<u64>::new());
    for known in catalog::KNOWN {
        assert_eq!(urls::parse_product_address(&known.url()).map(|a| a.id), Some(known.id));
    }
}

// ---- addresses and pictures -------------------------------------------------------------------------

#[test]
fn product_addresses() {
    let a = urls::parse_product_address("https://detail.zol.com.cn/cpu/index1342305.shtml").expect("overview");
    assert_eq!((a.id, a.category.as_deref()), (1342305, Some("cpu")));
    let a = urls::parse_product_address("http://detail.zol.com.cn/1343/1342305/price.shtml").expect("price page");
    assert_eq!((a.id, a.category), (1342305, None));
    let a = urls::parse_product_address("detail.zol.com.cn/1339/1338644/param.shtml?x=1").expect("spec page");
    assert_eq!(a.id, 1338644);
    assert!(urls::parse_product_address("https://detail.zol.com.cn/1351/1350373/price_1.shtml").is_some());
    assert!(urls::parse_product_address("https://wap.zol.com.cn/1343/1342305/index.html").is_some());
    assert_eq!(urls::parse_product_address("https://detail.zol.com.cn/1999/1342305/price.shtml"), None, "wrong bucket");
    assert_eq!(urls::parse_product_address("https://detail.zol.com.cn/cpu/amd/"), None);
    assert_eq!(urls::parse_product_address("https://item.jd.com/100016046824.html"), None);
    assert_eq!(urls::price_url(1342305), "https://detail.zol.com.cn/1343/1342305/price.shtml");
    assert_eq!(urls::bucket(1176570), 1177);
    assert_eq!(urls::index_url("vga", 1338749), "https://detail.zol.com.cn/vga/index1338749.shtml");
}

#[test]
fn wayback_redirect_location() {
    // research/china/verify/out/r_cpu_index1338644.shtml_20210618.html.hdr
    let location = "https://web.archive.org/web/20220105043808id_/https://detail.zol.com.cn/cpu/index1338644.shtml";
    let (timestamp, date, original) = urls::parse_wayback_location(location).expect("capture");
    assert_eq!(timestamp, "20220105043808");
    assert_eq!(date, d("2022-01-05"));
    assert_eq!(original, "https://detail.zol.com.cn/cpu/index1338644.shtml");
    assert_eq!(
        urls::wayback_lookup_url("http://detail.zol.com.cn/cpu/index1338644.shtml", d("2021-06-18")),
        "https://web.archive.org/web/20210618120000id_/http://detail.zol.com.cn/cpu/index1338644.shtml"
    );
    assert!(urls::parse_wayback_location("/web/2022id_/x").is_none());
    assert_eq!(
        urls::archived_form("https://detail.zol.com.cn/1343/1342305/price.shtml"),
        "http://detail.zol.com.cn/1343/1342305/price.shtml"
    );
}

#[test]
fn picture_sizes_and_bytes() {
    assert_eq!(
        urls::large_image_url("https://2c.zol-img.com.cn/product/220_280x210/748/ceAFZXHup6qN6.jpg").as_deref(),
        Some("https://2c.zol-img.com.cn/product/220_800x600/748/ceAFZXHup6qN6.jpg")
    );
    assert_eq!(
        urls::large_image_url("https://2e.zol-img.com.cn/product/254_500x375/380/ceLe549gUtplc.jpg").as_deref(),
        Some("https://2e.zol-img.com.cn/product/254_800x600/380/ceLe549gUtplc.jpg")
    );
    assert_eq!(urls::large_image_url("https://2c.zol-img.com.cn/product/220_800x600/748/a.jpg"), None);
    assert_eq!(urls::large_image_url("https://icon.zol-img.com.cn/products/v4/b2c-icon/jd18.png"), None);

    // research/china/samples/zol_img_b550f_221_800x600.jpg and verify/out/img_mx500_800.png
    let jpeg = std::fs::read(format!("{}/tests/fixtures/img_b550f_221_800x600.head.bin", env!("CARGO_MANIFEST_DIR")))
        .expect("picture fixture");
    assert_eq!(image::sniff_image(&jpeg), Some("image/jpeg"));
    let png_named = std::fs::read(format!("{}/tests/fixtures/img_mx500_800.png.head.bin", env!("CARGO_MANIFEST_DIR")))
        .expect("picture fixture");
    assert_eq!(image::sniff_image(&png_named), Some("image/jpeg"), "a .png address serving JPEG bytes");
    assert_eq!(image::sniff_image(b"<html>302 Found</html>"), None);
    assert_eq!(image::sniff_image(b""), None);
}

/// Titles from the live `/vga/msi/s8467/` listing (2026-12-19), in ZOL's order.
#[test]
fn listing_preselection_prefers_the_named_variant() {
    let titles = [
        (1338718, "微星GeForce RTX 3070 VENTUS 2X"),
        (1353126, "微星GeForce RTX 3070 SUPRIM X 8G"),
        (1377215, "微星GeForce RTX 3070 GAMING Z TRIO 8G LHR"),
        (1338749, "微星GeForce RTX 3070 GAMING X TRIO"),
        (1338736, "微星GeForce RTX 3070 GAMING TRIO"),
        (1366000, "微星GeForce RTX 3060 VENTUS 2X"),
    ];
    let items: Vec<ListItem> = titles
        .iter()
        .map(|(id, title)| ListItem {
            id: *id,
            category: "vga".into(),
            title: (*title).into(),
            image_url: None,
            reference: None,
            shop_prices: Vec::new(),
        })
        .collect();
    let picked: Vec<u64> =
        list::select(&items, "MSI GeForce RTX 3070 GAMING X TRIO", 20).iter().map(|i| i.id).collect();
    assert_eq!(picked, vec![1338749, 1338736, 1377215, 1353126, 1338718]);
}

// ---- review additions ----------------------------------------------------------------------------

/// A long offer or dealer block (Chinese text after the price) must not be lost when the
/// block-length limit falls inside a multi-byte character.
#[test]
fn long_blocks_cut_inside_a_chinese_character_keep_their_offer() {
    for pad in 0..3 {
        let filler = format!("{}{}", "x".repeat(pad), "京东自营".repeat(900));
        let html = format!(
            r#"<h1 class="product-model__name">测试产品</h1>
<div class="section brand-seller"><div class="brand-seller--main brand-mol-jd brand-first">
<span class="brand-name"><a href="https://union-click.jd.com/jdc?e=jd_100016046824&p=1" title="京东店">京东店</a></span>
<a class="price" href="x"><font>￥</font>899</a>{filler}</div></div>
<div id="js_merchantList"><div class="merchant__item" data-mid="1">
<h3><a href="//s.zol.com.cn/shop_1/2.html" title="鼎好装机">鼎好装机</a></h3>
<div class="merchant__price"><span>￥944</span></div>{filler}</div>
<div class="section-header"></div>"#
        );
        let page = parse_product_page(&html).expect("page");
        assert_eq!(prices(&page.shop_offers), vec![899], "pad {pad}");
        assert_eq!(page.shop_offers[0].url.as_deref(), Some("https://item.jd.com/100016046824.html"));
        assert_eq!(prices(&page.dealer_offers), vec![944], "pad {pad}");
    }
}

#[test]
fn cpu_queries_without_the_maker_use_the_maker_list() {
    let path = |text| list::list_path(ComponentKind::Cpu, text);
    assert_eq!(path("Ryzen 5 5600X").as_deref(), Some("cpu/amd"));
    assert_eq!(path("AMD Ryzen 7 5800X3D 8-Core Processor").as_deref(), Some("cpu/amd"));
    assert_eq!(path("Pentium Gold G7400").as_deref(), Some("cpu/intel"));
    assert_eq!(path("Intel Core i5-12400F").as_deref(), Some("cpu/intel"));
    // "6-Core" of an AMD name does not make it Intel; no maker word keeps the category list.
    assert_eq!(path("5600X 6-Core").as_deref(), Some("cpu"));
}

/// The live 5600X page's reference series (¥1510 for months) is a stale list price: its own
/// shops sell at ¥692-1169, so the series must not price a past day.
#[test]
fn stale_reference_series_is_not_used() {
    let live = page("price_live_5600x_1342305.gbk.html");
    assert_eq!(live.reference_series.len(), 7);
    assert!(!wmpcw_provider_zol::value::reference_credible(&live));
    assert_eq!(page_series_value(&live, d("2026-12-19"), d("2026-11-01")), None);
    // Where reference and offers agree, the series counts.
    let archived = page("price_wb20220118_5600x_1342305.gbk.html");
    assert!(wmpcw_provider_zol::value::reference_credible(&archived));
    assert!(wmpcw_provider_zol::value::reference_credible(&page("price_wb20210117_tomahawk_1327581.gbk.html")));
}

#[test]
fn series_starting_within_the_following_week_is_used() {
    let point = |day: &str, yuan: i64| SeriesPoint { date: d(day), cents: yuan * 100 };
    let captured = d("2019-04-20");
    let p = ProductPage {
        jd_series: vec![point("2019-03-24", 1969), point("2019-03-25", 1969)],
        reference_series: vec![point("2019-03-20", 2099), point("2019-03-22", 2099)],
        ..ProductPage::default()
    };
    // JD's first price is at most seven days later ...
    assert_eq!(page_series_value(&p, captured, d("2019-03-17")), Some((SeriesKind::Jd, d("2019-03-24"), 196_900)));
    // ... or only the reference series is ...
    assert_eq!(
        page_series_value(&p, captured, d("2019-03-13")),
        Some((SeriesKind::Reference, d("2019-03-20"), 209_900))
    );
    // ... or neither.
    assert_eq!(page_series_value(&p, captured, d("2019-03-12")), None);
    // A reference value for the day itself beats a later JD price.
    assert_eq!(
        page_series_value(&p, captured, d("2019-03-21")),
        Some((SeriesKind::Reference, d("2019-03-21"), 209_900))
    );
}
