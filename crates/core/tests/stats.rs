//! Offer statistics.

use wmpcw_core::stats::{AVERAGE_OVER_CHEAPEST, OfferStats, median, summarize_offers};
use wmpcw_model::{Currency, Money, Offer};

fn eur(cents: i64) -> Money {
    Money::new(cents, Currency::EUR)
}

fn offer(merchant: &str, cents: i64) -> Offer {
    Offer { merchant: merchant.into(), price: eur(cents), url: None, in_stock: None }
}

fn stock(merchant: &str, cents: i64, in_stock: bool) -> Offer {
    Offer { in_stock: Some(in_stock), ..offer(merchant, cents) }
}

fn merchants(stats: &OfferStats) -> Vec<&str> {
    stats.cheapest.iter().map(|o| o.merchant.as_str()).collect()
}

#[test]
fn median_odd_even_and_mixed_currencies() {
    assert_eq!(median(&[]), None);
    assert_eq!(median(&[eur(500)]), Some(eur(500)));
    assert_eq!(median(&[eur(300), eur(100), eur(200)]), Some(eur(200)));
    assert_eq!(median(&[eur(400), eur(100), eur(200), eur(300)]), Some(eur(250)));
    // Mean of the middle two, rounded half away from zero.
    assert_eq!(median(&[eur(100), eur(101)]), Some(eur(101)));
    assert_eq!(median(&[eur(100), Money::new(100, Currency::USD)]), None);
}

#[test]
fn geizhals_like_offer_list() {
    // Ryzen 5 5600X, prices as on a German comparison page, unsorted, one accessory-like outlier.
    let offers = vec![
        offer("Mindfactory", 14_253),
        offer("Alternate", 15_490),
        offer("Cyberport", 14_890),
        offer("Kabel-Adapter", 1_999),
        offer("Galaxus", 14_253),
        offer("Notebooksbilliger", 16_900),
        offer("Proshop", 15_190),
    ];
    let s = summarize_offers(&offers, 5).unwrap();
    assert_eq!(s.lowest, eur(14_253));
    // Mean of 142.53, 142.53, 148.90, 151.90, 154.90 = 148.152 -> 148.15
    assert_eq!(s.average, eur(14_815));
    assert_eq!(s.count, 6);
    // Equal prices keep the platform's order.
    assert_eq!(merchants(&s), vec!["Mindfactory", "Galaxus", "Cyberport", "Proshop", "Alternate"]);
    assert_eq!(summarize_offers(&offers, 2).unwrap().cheapest.len(), 2);
    assert_eq!(summarize_offers(&offers, 0).unwrap().cheapest.len(), 0);
    assert_eq!(AVERAGE_OVER_CHEAPEST, 5);
}

#[test]
fn outlier_rule_needs_four_offers() {
    // Three offers: the cheap one stays.
    let three = vec![offer("a", 1_000), offer("b", 10_000), offer("c", 11_000)];
    let s = summarize_offers(&three, 5).unwrap();
    assert_eq!((s.lowest, s.count), (eur(1_000), 3));
    // Exactly half the median is still plausible; below is not.
    let four = vec![offer("a", 5_000), offer("b", 4_999), offer("c", 10_000), offer("d", 10_000)];
    // median = (5000 + 10000) / 2 = 7500 -> limit 3750: nothing removed
    assert_eq!(summarize_offers(&four, 5).unwrap().count, 4);
    let four = vec![offer("a", 5_000), offer("b", 9_999), offer("c", 10_000), offer("d", 10_001)];
    // median = 10000 -> 5000 is exactly 50 %: kept
    assert_eq!(summarize_offers(&four, 5).unwrap().lowest, eur(5_000));
    let four = vec![offer("a", 4_999), offer("b", 9_999), offer("c", 10_000), offer("d", 10_001)];
    assert_eq!(summarize_offers(&four, 5).unwrap().lowest, eur(9_999));
}

#[test]
fn invalid_prices_and_other_currencies_are_ignored() {
    let offers = vec![
        offer("first", 20_000),
        offer("zero", 0),
        offer("negative", -100),
        Offer { price: Money::new(100, Currency::USD), ..offer("dollar", 0) },
        offer("second", 21_000),
    ];
    let s = summarize_offers(&offers, 5).unwrap();
    assert_eq!((s.lowest, s.count), (eur(20_000), 2));
    assert_eq!(s.average, eur(20_500));
    assert!(s.cheapest.iter().all(|o| o.price.currency == Currency::EUR));
    // The first offer's currency decides.
    let usd_first = vec![Offer { price: Money::new(100, Currency::USD), ..offer("dollar", 0) }, offer("euro", 50)];
    let s = summarize_offers(&usd_first, 5).unwrap();
    assert_eq!((s.lowest, s.count), (Money::new(100, Currency::USD), 1));
}

#[test]
fn out_of_stock_offers_only_count_when_nothing_else_is_left() {
    let mixed = vec![stock("gone", 9_000, false), stock("here", 10_000, true), offer("unknown", 11_000)];
    let s = summarize_offers(&mixed, 5).unwrap();
    assert_eq!((s.lowest, s.count), (eur(10_000), 2));
    assert_eq!(merchants(&s), vec!["here", "unknown"]);

    let all_gone = vec![stock("a", 9_000, false), stock("b", 10_000, false)];
    let s = summarize_offers(&all_gone, 5).unwrap();
    assert_eq!((s.lowest, s.count), (eur(9_000), 2));
}

#[test]
fn nothing_left_is_none() {
    assert_eq!(summarize_offers(&[], 5), None);
    assert_eq!(summarize_offers(&[offer("free", 0), offer("broken", -5)], 5), None);
}

#[test]
fn average_uses_at_most_five_cheapest() {
    let offers: Vec<Offer> = (0..8).map(|i| offer(&format!("m{i}"), 10_000 + i * 1_000)).collect();
    let s = summarize_offers(&offers, 10).unwrap();
    // 100, 110, 120, 130, 140 -> 120
    assert_eq!(s.average, eur(12_000));
    assert_eq!((s.count, s.cheapest.len()), (8, 8));
    // Single offer.
    let s = summarize_offers(&[offer("only", 12_345)], 5).unwrap();
    assert_eq!((s.lowest, s.average, s.count), (eur(12_345), eur(12_345), 1));
}
