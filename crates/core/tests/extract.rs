//! Extraction helpers against real page fragments (tests/fixtures, copied from research/).

mod support;

use support::fixture;
use wmpcw_core::extract::{
    GenericProduct, balanced_json, decode_entities, extract_generic, json_ld_blocks, meta_content, parse_price,
    product_from_json_ld, strip_tags,
};
use wmpcw_model::Currency;

fn utf8(name: &str) -> String {
    String::from_utf8(fixture(name)).unwrap()
}

fn decoded(name: &str, label: &str) -> String {
    let encoding = encoding_rs::Encoding::for_label(label.as_bytes()).unwrap();
    encoding.decode(&fixture(name)).0.into_owned()
}

// ---- parse_price ------------------------------------------------------------------------------

#[test]
fn parse_price_formats_of_the_contract() {
    let cases: &[(&str, i64)] = &[
        ("1.234,56 €", 123_456),
        ("$1,234.56", 123_456),
        ("1 234,56", 123_456),
        ("1\u{a0}234,56 €", 123_456),
        ("1\u{202f}234,56 €", 123_456),
        ("¥45,980", 4_598_000),
        ("1'234.50", 123_450),
        ("279,-", 27_900),
        ("279", 27_900),
        ("4,674元", 467_400),
        ("1,299", 129_900),
        ("45.980", 4_598_000),
    ];
    for (text, cents) in cases {
        assert_eq!(parse_price(text), Some(*cents), "{text}");
    }
}

#[test]
fn parse_price_edge_cases() {
    let cases: &[(&str, Option<i64>)] = &[
        ("", None),
        ("free", None),
        ("€", None),
        ("0,99 €", Some(99)),
        (".99", Some(99)),
        ("12.5", Some(1250)),
        ("1,5", Some(150)),
        ("1.299,–", Some(129_900)),
        ("1.299.-", Some(129_900)),
        ("CHF 1’234.–", Some(123_400)),
        ("€ 1.234.567,89", Some(123_456_789)),
        ("₩1,234,567", Some(123_456_700)),
        ("1,23,456.00", Some(12_345_600)), // Indian grouping
        ("ab €\u{a0}282,00 (2021)", Some(28_200)),
        ("２７９円", Some(27_900)),
        ("１２，３４５円", Some(1_234_500)),
        ("Preis: 89,90 EUR inkl. MwSt.", Some(8_990)),
        ("2 x 199,00", Some(200)), // only the first number is read
        ("1 2345", Some(100)),     // a space before four digits is not grouping
        ("-15,00", Some(1_500)),   // signs are ignored
        ("1.23.456", Some(12_345_600)),
        ("99999999999999999999", None),
    ];
    for (text, cents) in cases {
        assert_eq!(parse_price(text), *cents, "{text}");
    }
}

// ---- entities / tags --------------------------------------------------------------------------

#[test]
fn decode_entities_named_numeric_and_broken() {
    assert_eq!(decode_entities("Fish &amp; Chips &lt;b&gt; &quot;x&quot; &#39;y&apos;"), "Fish & Chips <b> \"x\" 'y'");
    assert_eq!(decode_entities("ab &euro;&#xa0;282,00 (2021) &#124; Preis"), "ab €\u{a0}282,00 (2021) | Preis");
    assert_eq!(decode_entities("f&uuml;r &bull; G&uuml;nstig &#x2714; &#8658;"), "für • Günstig ✔ ⇒");
    assert_eq!(decode_entities("&#128;&#150;&#0;&#xD800;&#x110000;"), "€–\u{fffd}\u{fffd}\u{fffd}");
    assert_eq!(decode_entities("a&b &unknown; &amp &#xZZ; &;"), "a&b &unknown; &amp &#xZZ; &;");
    assert_eq!(decode_entities("&amp;lt;"), "&lt;");
    assert_eq!(decode_entities("nothing here"), "nothing here");
    assert_eq!(decode_entities("&szlig;&Auml;&yuml;&times;&divide;"), "ßÄÿ×÷");
}

#[test]
fn strip_tags_examples() {
    assert_eq!(strip_tags("<b>Ryzen&nbsp;5</b> 5600X"), "Ryzen 5 5600X");
    assert_eq!(strip_tags("<td>AMD</td><td>Ryzen</td>"), "AMD Ryzen");
    assert_eq!(strip_tags("<span>1.234,</span><sup>56</sup> &euro;"), "1.234,56 €");
    assert_eq!(strip_tags("a<script>var x = '<b>';</script>b<!-- <i>c</i> -->d<style>p{}</style>"), "a b d");
    assert_eq!(strip_tags("<a title=\"x > y\" href=\"/\">link</a>\n\n  text"), "link text");
    assert_eq!(strip_tags("5 < 6 and 7 > 3"), "5 < 6 and 7 > 3");
    assert_eq!(strip_tags(""), "");
}

// ---- meta tags --------------------------------------------------------------------------------

#[test]
fn meta_content_on_geizhals() {
    let html = utf8("geizhals_5600x_microdata_og.html");
    assert_eq!(meta_content(&html, "og:price:amount").as_deref(), Some("282"));
    assert_eq!(meta_content(&html, "OG:PRICE:CURRENCY").as_deref(), Some("EUR"));
    assert_eq!(meta_content(&html, "og:image").as_deref(), Some("https://gzhls.at/i/25/24/2392524-n0.jpg"));
    let title = meta_content(&html, "og:title").unwrap();
    assert_eq!(
        title,
        "AMD Ryzen 5 5600X, 6C/12T, 3.70-4.60GHz, boxed ab €\u{a0}282,00 (2021) | Preisvergleich Geizhals Deutschland"
    );
    // `name=` instead of `property=`.
    assert!(meta_content(&html, "og:description").unwrap().starts_with("✔ Preisvergleich für AMD Ryzen 5 5600X"));
    assert_eq!(meta_content(&html, "og:price"), None);
    assert_eq!(meta_content(&html, "twitter:card"), None);
}

#[test]
fn meta_content_attribute_order_and_quotes() {
    let html = r#"<head><META content="Größe &gt; 5" NAME="description"><meta content='a "b"' property=og:x>
        <meta property=og:y content=plain /></head>"#;
    assert_eq!(meta_content(html, "description").as_deref(), Some("Größe > 5"));
    assert_eq!(meta_content(html, "og:x").as_deref(), Some("a \"b\""));
    assert_eq!(meta_content(html, "og:y").as_deref(), Some("plain"));
    assert_eq!(meta_content("<meta property=\"og:z\">", "og:z"), None);
}

// ---- JSON-LD ----------------------------------------------------------------------------------

#[test]
fn json_ld_guenstiger_aggregate_offer_with_string_prices() {
    let blocks = json_ld_blocks(&utf8("ld_guenstiger_product.html"));
    assert!(blocks.len() > 1, "top-level array flattened: {}", blocks.len());
    let p = product_from_json_ld(&blocks).unwrap();
    assert_eq!(p.name.as_deref(), Some("AMD Ryzen 5 5600X Boxed"));
    assert_eq!(p.image_url.as_deref(), Some("https://bilder.guenstiger.de/prodfoto/amdryzen55600xboxed.jpg"));
    assert_eq!((p.low_cents, p.high_cents), (Some(14_253), Some(29_699)));
    assert_eq!((p.currency, p.offer_count, p.source), (Some(Currency::EUR), Some(31), "json-ld"));
}

#[test]
fn json_ld_pricespy_async_attribute_and_number_prices() {
    let blocks = json_ld_blocks(&utf8("ld_pricespy_uk_product.html"));
    assert_eq!(blocks.len(), 3);
    let p = product_from_json_ld(&blocks).unwrap();
    assert_eq!(p.name.as_deref(), Some("AMD Ryzen 5 5600X 3.7GHz Socket AM4 Box"));
    assert_eq!((p.low_cents, p.high_cents, p.offer_count), (Some(12_399), Some(31_252), Some(6)));
    assert_eq!(p.currency, Some(Currency::GBP));
    assert_eq!(p.image_url.as_deref(), Some("https://media.pji.nu/d95598fb-f144-4231-97d1-476325bfd22e.webp"));
}

#[test]
fn json_ld_kakaku_shift_jis_page() {
    let blocks = json_ld_blocks(&decoded("ld_kakaku_item.sjis.html", "shift_jis"));
    assert_eq!(blocks.len(), 3);
    let p = product_from_json_ld(&blocks).unwrap();
    assert_eq!(p.name.as_deref(), Some("Ryzen 5 5600X BOX"));
    assert_eq!((p.low_cents, p.high_cents, p.offer_count), (Some(2_698_000), None, None));
    assert_eq!(p.currency, Some(Currency::JPY));
}

#[test]
fn json_ld_akakce_nested_offers_and_image_object() {
    let p = product_from_json_ld(&json_ld_blocks(&utf8("ld_akakce_product.html"))).unwrap();
    assert_eq!(p.name.as_deref(), Some("AMD Ryzen 5 5600X Altı Çekirdek 3.70 GHz İşlemci"));
    assert_eq!(
        p.image_url.as_deref(),
        Some("https://cdn.akakce.com/z/amd/amd-ryzen-5-5600x-alti-cekirdek-3-70-ghz.jpg")
    );
    assert_eq!((p.low_cents, p.high_cents, p.offer_count), (Some(657_700), Some(4_760_169), Some(200)));
    assert_eq!(p.currency, Some(Currency::TRY));
}

#[test]
fn json_ld_billiger_currency_only_in_nested_offers() {
    let blocks = json_ld_blocks(&utf8("ld_billiger_pricelist.html"));
    assert_eq!(blocks.len(), 6);
    let p = product_from_json_ld(&blocks).unwrap();
    assert_eq!(p.name.as_deref(), Some("AMD Ryzen 5 5600X 3,7-4,60 GHz Box (100-100000065BOX)"));
    assert_eq!((p.low_cents, p.high_cents, p.offer_count), (Some(14_253), Some(27_267), Some(38)));
    assert_eq!(p.currency, Some(Currency::EUR));
}

#[test]
fn json_ld_graph_offer_arrays_and_broken_blocks() {
    let html = r#"
        <script type="application/ld+json">{ "broken": </script>
        <SCRIPT TYPE='application/ld+json'>
        {"@context":"https://schema.org","@graph":[
          {"@type":"WebPage","name":"Shop"},
          {"@type":"ProductModel","name":"Crucial MX500 &amp; more","mpn":"CT1000MX500SSD1","gtin13":649528785060,
           "image":["https://img.test/a.jpg","https://img.test/b.jpg"],
           "offers":[{"@type":"Offer","price":"89.90","priceCurrency":"EUR","availability":"InStock"},
                     {"@type":"Offer","price":79.5,"priceCurrency":"EUR"},
                     {"@type":"Offer","price":"75.00","priceCurrency":"USD"},
                     {"@type":"Offer","priceSpecification":{"price":"99.99","priceCurrency":"EUR"}}]}
        ]}
        </SCRIPT>
        <script type="application/ld+json">{"name":"line
break","offers":{"@type":"Offer","price":"1"}}</script>"#;
    let blocks = json_ld_blocks(html);
    assert_eq!(blocks.len(), 3, "{blocks:?}");
    let p = product_from_json_ld(&blocks).unwrap();
    assert_eq!(p.name.as_deref(), Some("Crucial MX500 & more"));
    assert_eq!((p.mpn.as_deref(), p.gtin.as_deref()), (Some("CT1000MX500SSD1"), Some("649528785060")));
    assert_eq!(p.image_url.as_deref(), Some("https://img.test/a.jpg"));
    assert_eq!((p.low_cents, p.high_cents, p.offer_count), (Some(7_950), Some(9_999), Some(3)));
    assert_eq!(p.currency, Some(Currency::EUR));
    // The block with a raw line break inside a string is still read.
    assert_eq!(blocks[2]["name"], "line break");
    let single = product_from_json_ld(&blocks[2..]).unwrap();
    assert_eq!((single.low_cents, single.offer_count), (Some(100), Some(1)));
    assert!(product_from_json_ld(&blocks[..1]).is_none());
    assert!(json_ld_blocks("<p>no scripts</p>").is_empty());
}

// ---- generic ----------------------------------------------------------------------------------

#[test]
fn extract_generic_geizhals_microdata_with_opengraph_fill() {
    let p = extract_generic(&utf8("geizhals_5600x_microdata_og.html")).unwrap();
    assert_eq!(p.source, "microdata");
    assert_eq!((p.low_cents, p.currency, p.offer_count), (Some(28_200), Some(Currency::EUR), Some(67)));
    assert_eq!(
        p.name.as_deref(),
        Some("AMD Ryzen 5 5600X, 6C/12T, 3.70-4.60GHz, boxed ab € 282,00 (2021) | Preisvergleich Geizhals Deutschland")
    );
    assert_eq!(p.image_url.as_deref(), Some("https://gzhls.at/i/25/24/2392524-n0.jpg"));
}

#[test]
fn extract_generic_prefers_json_ld() {
    let p = extract_generic(&utf8("ld_guenstiger_product.html")).unwrap();
    assert_eq!((p.source, p.low_cents), ("json-ld", Some(14_253)));
}

#[test]
fn extract_generic_falls_through_sources_and_fills_fields() {
    // JSON-LD without a price, microdata in element text, OpenGraph price as last resort.
    let html = r#"<head><meta property="og:title" content="Card &amp; Co"><meta property="og:image" content="https://i.test/x.png">
        <meta property="product:price:amount" content="249.00"><meta property="product:price:currency" content="EUR"></head>
        <script type="application/ld+json">{"@type":"Product","name":"MSI RTX 3070","offers":{"@type":"AggregateOffer"}}</script>
        <div itemscope itemtype="https://schema.org/Offer"><span itemprop="price">1.299,<sup>90</sup> €</span>
        <span itemprop="priceCurrency">EUR</span></div>"#;
    let p = extract_generic(html).unwrap();
    assert_eq!(p.source, "microdata");
    assert_eq!(p.low_cents, Some(129_990));
    assert_eq!(p.name.as_deref(), Some("MSI RTX 3070"), "filled from the (earlier) JSON-LD");
    assert_eq!(p.image_url.as_deref(), Some("https://i.test/x.png"));

    let og_only =
        r#"<meta property="og:price:amount" content="249.00"><meta property="og:price:currency" content="eur">"#;
    let p = extract_generic(og_only).unwrap();
    assert_eq!((p.source, p.low_cents, p.currency), ("opengraph", Some(24_900), Some(Currency::EUR)));

    assert_eq!(extract_generic("<html><title>No price</title></html>"), None);
    assert_eq!(extract_generic(r#"<meta property="og:title" content="x">"#), None);
    let _ = GenericProduct::default();
}

// ---- balanced_json ----------------------------------------------------------------------------

#[test]
fn balanced_json_on_pcpartpicker_chart_data() {
    let script = utf8("script_pcpartpicker_chart_data.js");
    let start = script.find("var chart_data").unwrap();
    let json = balanced_json(&script, start).unwrap();
    assert!(json.starts_with("[{\"label\":\"Newegg\""));
    assert!(json.ends_with("[1792824134000,null]]}]"));
    let value: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(value[0]["label"], "Newegg");
    assert_eq!(value[0]["data"][0][1], 13999);
}

#[test]
fn balanced_json_on_kakaku_single_quoted_js() {
    let script = decoded("script_kakaku_chartdata.sjis.js", "shift_jis");
    let array = balanced_json(&script, 0).unwrap();
    assert!(array.starts_with("[\r\n{date:'2024/12/19', aveprice:31242, lowprice:17980}"));
    assert!(array.ends_with("{date:'2026/12/19', aveprice:27820, lowprice:26980}\r\n]"));
    assert_eq!(array.matches("{date:").count(), 731);
    // Starting inside the array returns the next object.
    let open = script.find('[').unwrap();
    let second = balanced_json(&script, open + 1).unwrap();
    assert_eq!(second, "{date:'2024/12/19', aveprice:31242, lowprice:17980}");
}

#[test]
fn balanced_json_strings_escapes_and_errors() {
    let text = r#"x = {"a":"}]\"{","b":['x}',{"c":[1,2]}]}; y = [1"#;
    assert_eq!(balanced_json(text, 0), Some(r#"{"a":"}]\"{","b":['x}',{"c":[1,2]}]}"#));
    let at_y = text.find("y =").unwrap();
    assert_eq!(balanced_json(text, at_y), None, "not closed");
    assert_eq!(balanced_json("{[}]", 0), None, "mismatched");
    assert_eq!(balanced_json("no json", 0), None);
    assert_eq!(balanced_json("{}", 99), None);
    assert_eq!(balanced_json("ä{\"k\":\"ü\"}", 1), Some("{\"k\":\"ü\"}"), "start inside a multi-byte char");
}
